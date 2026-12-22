//! Pure-Rust async SSH + SFTP session manager built on `russh 0.66` + `russh-sftp 4.0`.
//! Enforces strict TOFU host-key verification BEFORE any auth and per-session SFTP read-only policy.

use crate::profiles::ResolvedAuth;
use russh::client::{self, AuthResult, Config as SshConfig, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate, decode_secret_key};
use russh::{ChannelMsg, Disconnect};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::OpenFlags;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex as AsyncMutex, broadcast, mpsc};
use trailterm_ssh::known_hosts::{self, Decision, Endpoint, HostKey, PendingTrust};
use trailterm_ssh::sftp_policy::{Denied, PendingWrite, Permission, Policy, Write as SftpWrite};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CONCURRENT_SESSIONS: usize = 12;
const PREVIEW_MAX_BYTES: usize = 256 * 1024;
const RING_BACKLOG_BYTES: usize = 16 * 1024;
const PENDING_TRUST_TTL: Duration = Duration::from_secs(120);

static ID_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_id(prefix: &str) -> String {
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{prefix}_{nanos:x}_{seq}")
}

#[derive(Debug)]
enum HostCheckOutcome {
    Trusted,
    Unknown(PendingTrust),
    Changed { expected: HostKey, received: HostKey },
    Failed(String),
}

struct SshHandler {
    data_dir: PathBuf,
    endpoint: Endpoint,
    outcome: Arc<StdMutex<Option<HostCheckOutcome>>>,
}

impl client::Handler for SshHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let pk = server_public_key.public_key();
        let alg = pk.algorithm().as_str().to_string();
        let fp = pk.fingerprint(HashAlg::Sha256).to_string();
        let res = match HostKey::new(&alg, &fp) {
            Ok(hk) => match known_hosts::check(&self.data_dir, self.endpoint.clone(), hk) {
                Ok(Decision::Trusted) => {
                    *self.outcome.lock().unwrap() = Some(HostCheckOutcome::Trusted);
                    true
                }
                Ok(Decision::Confirm(pending)) => {
                    *self.outcome.lock().unwrap() = Some(HostCheckOutcome::Unknown(pending));
                    false
                }
                Err(known_hosts::Error::Changed { expected, received }) => {
                    *self.outcome.lock().unwrap() =
                        Some(HostCheckOutcome::Changed { expected, received });
                    false
                }
                Err(e) => {
                    *self.outcome.lock().unwrap() =
                        Some(HostCheckOutcome::Failed(format!("known_hosts error: {e:?}")));
                    false
                }
            },
            Err(e) => {
                *self.outcome.lock().unwrap() =
                    Some(HostCheckOutcome::Failed(format!("invalid server key: {e:?}")));
                false
            }
        };
        Ok(res)
    }
}

pub enum PtyCmd {
    Data(Vec<u8>),
    Resize(u32, u32),
    Close,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ConnectOutcome {
    Connected {
        session_id: String,
        host_id: String,
        host_name: String,
        endpoint: String,
        username: String,
    },
    HostKeyUnknown {
        trust_id: String,
        host: String,
        port: u16,
        algorithm: String,
        fingerprint: String,
    },
    HostKeyChanged {
        host: String,
        port: u16,
        expected_algorithm: String,
        expected_fingerprint: String,
        received_algorithm: String,
        received_fingerprint: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpEntryDto {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub permissions: String,
    pub mtime: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpListDto {
    pub path: String,
    pub read_only: bool,
    pub entries: Vec<SftpEntryDto>,
}

struct StoredPendingTrust {
    pending: PendingTrust,
    created: Instant,
}

struct ActiveSession {
    host_id: String,
    handle: Handle<SshHandler>,
    pty_tx: mpsc::Sender<PtyCmd>,
    out_tx: broadcast::Sender<Vec<u8>>,
    backlog: Arc<StdMutex<VecDeque<u8>>>,
    sftp: AsyncMutex<Option<Arc<SftpSession>>>,
    policy: StdMutex<Policy>,
    pending_writes: StdMutex<HashMap<String, PendingWrite>>,
}

struct WsTicket {
    session_id: String,
    expires: Instant,
}

pub struct SessionHub {
    data_dir: PathBuf,
    sessions: AsyncMutex<HashMap<String, Arc<ActiveSession>>>,
    pending_trusts: StdMutex<HashMap<String, StoredPendingTrust>>,
    ws_tickets: StdMutex<HashMap<String, WsTicket>>,
}

impl SessionHub {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            sessions: AsyncMutex::new(HashMap::new()),
            pending_trusts: StdMutex::new(HashMap::new()),
            ws_tickets: StdMutex::new(HashMap::new()),
        }
    }

    pub fn issue_ws_ticket(&self, session_id: &str) -> String {
        let mut map = self.ws_tickets.lock().unwrap();
        let now = Instant::now();
        map.retain(|_, v| v.expires > now);
        let ticket = next_id("wst");
        map.insert(
            ticket.clone(),
            WsTicket {
                session_id: session_id.to_string(),
                expires: now + Duration::from_secs(15),
            },
        );
        ticket
    }

    pub fn consume_ws_ticket(&self, ticket: &str) -> Option<String> {
        let mut map = self.ws_tickets.lock().unwrap();
        let rec = map.remove(ticket)?;
        (rec.expires > Instant::now()).then_some(rec.session_id)
    }

    pub fn accept_pending_trust(&self, trust_id: &str) -> Result<(), String> {
        let stored = {
            let mut map = self.pending_trusts.lock().unwrap();
            let now = Instant::now();
            map.retain(|_, v| now.duration_since(v.created) < PENDING_TRUST_TTL);
            map.remove(trust_id)
        }
        .ok_or_else(|| "主机指纹确认已过期，请重新连接".to_string())?;
        stored
            .pending
            .confirm()
            .map_err(|e| format!("保存主机指纹失败: {e:?}"))
    }

    pub async fn connect(
        &self,
        auth: ResolvedAuth,
        cols: u32,
        rows: u32,
    ) -> Result<ConnectOutcome, String> {
        if self.sessions.lock().await.len() >= MAX_CONCURRENT_SESSIONS {
            return Err(format!("单面板最多同时保持 {MAX_CONCURRENT_SESSIONS} 个 SSH 会话，请先关闭不用的标签"));
        }
        let endpoint = Endpoint::new(&auth.host.host, auth.host.port)
            .map_err(|_| "无效的主机或端口".to_string())?;
        let outcome_slot = Arc::new(StdMutex::new(None));
        let handler = SshHandler {
            data_dir: self.data_dir.clone(),
            endpoint: endpoint.clone(),
            outcome: Arc::clone(&outcome_slot),
        };
        let cfg = Arc::new(SshConfig {
            inactivity_timeout: Some(Duration::from_secs(600)),
            keepalive_interval: Some(Duration::from_secs(20)),
            keepalive_max: 3,
            ..Default::default()
        });
        let addr = (auth.host.host.as_str(), auth.host.port);
        let connect_res = tokio::time::timeout(
            CONNECT_TIMEOUT,
            client::connect(cfg, addr, handler),
        )
        .await
        .map_err(|_| "连接超时（15 秒），请检查主机地址、端口或网络".to_string())?;

        let mut handle = match connect_res {
            Ok(h) => h,
            Err(err) => {
                if let Some(outcome) = outcome_slot.lock().unwrap().take() {
                    match outcome {
                        HostCheckOutcome::Unknown(pending) => {
                            let alg = pending.key().algorithm().to_string();
                            let fp = pending.key().fingerprint().to_string();
                            let trust_id = next_id("trust");
                            self.pending_trusts.lock().unwrap().insert(
                                trust_id.clone(),
                                StoredPendingTrust {
                                    pending,
                                    created: Instant::now(),
                                },
                            );
                            return Ok(ConnectOutcome::HostKeyUnknown {
                                trust_id,
                                host: endpoint.host().to_string(),
                                port: endpoint.port(),
                                algorithm: alg,
                                fingerprint: fp,
                            });
                        }
                        HostCheckOutcome::Changed { expected, received } => {
                            return Ok(ConnectOutcome::HostKeyChanged {
                                host: endpoint.host().to_string(),
                                port: endpoint.port(),
                                expected_algorithm: expected.algorithm().to_string(),
                                expected_fingerprint: expected.fingerprint().to_string(),
                                received_algorithm: received.algorithm().to_string(),
                                received_fingerprint: received.fingerprint().to_string(),
                            });
                        }
                        HostCheckOutcome::Failed(msg) => return Err(msg),
                        HostCheckOutcome::Trusted => {}
                    }
                }
                return Err(format!("SSH 握手失败: {err}"));
            }
        };

        // Authenticate ONLY after TOFU verification passed
        let mut last_methods = String::new();
        let authed = if auth.host.auth_method == "key" {
            let pem = auth
                .private_key_pem
                .as_deref()
                .ok_or_else(|| "缺少私钥内容".to_string())?;
            let pass_opt = (!auth.password.is_empty()).then_some(auth.password.as_str());
            let key = Arc::new(
                decode_secret_key(pem, pass_opt)
                    .map_err(|e| format!("私钥解析失败（请检查格式或口令）: {e}"))?,
            );
            let best = handle
                .best_supported_rsa_hash()
                .await
                .map_err(|e| format!("协商算法失败: {e}"))?
                .flatten();
            let mut candidates: Vec<Option<HashAlg>> = Vec::new();
            if key.algorithm().is_rsa() {
                for alg in [best, Some(HashAlg::Sha256), Some(HashAlg::Sha512), None] {
                    if !candidates.contains(&alg) {
                        candidates.push(alg);
                    }
                }
            } else {
                candidates.push(None);
            }
            let mut ok = false;
            for alg in candidates {
                match handle
                    .authenticate_publickey(
                        &auth.host.username,
                        PrivateKeyWithHashAlg::new(Arc::clone(&key), alg),
                    )
                    .await
                {
                    Ok(AuthResult::Success) => {
                        ok = true;
                        break;
                    }
                    Ok(AuthResult::Failure { remaining_methods, .. }) => {
                        last_methods = format!("{remaining_methods:?}");
                    }
                    Err(e) => return Err(format!("私钥认证失败: {e}")),
                }
            }
            ok
        } else {
            let res = handle
                .authenticate_password(&auth.host.username, &auth.password)
                .await
                .map_err(|e| format!("密码认证失败: {e}"))?;
            match res {
                AuthResult::Success => true,
                AuthResult::Failure { remaining_methods, .. } => {
                    last_methods = format!("{remaining_methods:?}");
                    // Multi-round keyboard-interactive fallback (handles PAM empty-prompt rounds)
                    let mut ki_res = handle
                        .authenticate_keyboard_interactive_start(&auth.host.username, None)
                        .await;
                    let mut ki_ok = false;
                    for _ in 0..6 {
                        match ki_res {
                            Ok(KeyboardInteractiveAuthResponse::Success) => {
                                ki_ok = true;
                                break;
                            }
                            Ok(KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. }) => {
                                let answers = if prompts.is_empty() {
                                    Vec::new()
                                } else {
                                    vec![auth.password.clone(); prompts.len()]
                                };
                                ki_res = handle
                                    .authenticate_keyboard_interactive_respond(answers)
                                    .await;
                            }
                            Ok(KeyboardInteractiveAuthResponse::Failure { remaining_methods, .. }) => {
                                last_methods = format!("{remaining_methods:?}");
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    ki_ok
                }
            }
        };
        if !authed {
            let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
            let detail = if last_methods.is_empty() {
                String::new()
            } else {
                format!("（服务器允许: {last_methods}）")
            };
            return Err(format!(
                "认证被服务器拒绝，请检查用户名、密码或私钥{detail}"
            ));
        }

        // Open Channel 1: Interactive PTY
        let mut channel = handle
            .channel_open_session()
            .await
            .map_err(|e| format!("打开 SSH 会话通道失败: {e}"))?;
        let cols = cols.clamp(20, 400);
        let rows = rows.clamp(6, 160);
        channel
            .request_pty(true, "xterm-256color", cols, rows, 0, 0, &[])
            .await
            .map_err(|e| format!("申请 PTY 失败: {e}"))?;
        channel
            .request_shell(true)
            .await
            .map_err(|e| format!("启动远程 Shell 失败: {e}"))?;

        let (pty_tx, mut pty_rx) = mpsc::channel::<PtyCmd>(256);
        let (out_tx, _) = broadcast::channel::<Vec<u8>>(256);
        let backlog = Arc::new(StdMutex::new(VecDeque::with_capacity(RING_BACKLOG_BYTES)));

        let out_tx_clone = out_tx.clone();
        let backlog_clone = Arc::clone(&backlog);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    msg = channel.wait() => {
                        match msg {
                            Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                                let slice = data.as_ref();
                                {
                                    let mut ring = backlog_clone.lock().unwrap();
                                    for &b in slice {
                                        if ring.len() >= RING_BACKLOG_BYTES {
                                            ring.pop_front();
                                        }
                                        ring.push_back(b);
                                    }
                                }
                                let _ = out_tx_clone.send(slice.to_vec());
                            }
                            Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => break,
                            _ => {}
                        }
                    }
                    cmd = pty_rx.recv() => {
                        match cmd {
                            Some(PtyCmd::Data(bytes)) => {
                                if channel.data(&bytes[..]).await.is_err() {
                                    break;
                                }
                            }
                            Some(PtyCmd::Resize(c, r)) => {
                                let _ = channel.window_change(c.clamp(20, 400), r.clamp(6, 160), 0, 0).await;
                            }
                            Some(PtyCmd::Close) | None => {
                                let _ = channel.eof().await;
                                let _ = channel.close().await;
                                break;
                            }
                        }
                    }
                }
            }
        });

        let session_id = next_id("ssh");
        let active = Arc::new(ActiveSession {
            host_id: auth.host.id.clone(),
            handle,
            pty_tx,
            out_tx,
            backlog,
            sftp: AsyncMutex::new(None),
            policy: StdMutex::new(Policy::default()),
            pending_writes: StdMutex::new(HashMap::new()),
        });
        self.sessions
            .lock()
            .await
            .insert(session_id.clone(), active);

        Ok(ConnectOutcome::Connected {
            session_id,
            host_id: auth.host.id,
            host_name: auth.host.name,
            endpoint: format!("{}:{}", endpoint.host(), endpoint.port()),
            username: auth.host.username,
        })
    }

    async fn get_session(&self, session_id: &str) -> Result<Arc<ActiveSession>, String> {
        self.sessions
            .lock()
            .await
            .get(session_id)
            .cloned()
            .ok_or_else(|| "SSH 会话未连接或已断开".to_string())
    }

    pub async fn attach_pty(
        &self,
        session_id: &str,
    ) -> Result<(mpsc::Sender<PtyCmd>, broadcast::Receiver<Vec<u8>>, Vec<u8>), String> {
        let sess = self.get_session(session_id).await?;
        let rx = sess.out_tx.subscribe();
        let snap: Vec<u8> = sess.backlog.lock().unwrap().iter().copied().collect();
        Ok((sess.pty_tx.clone(), rx, snap))
    }

    pub async fn disconnect(&self, session_id: &str) {
        if let Some(sess) = self.sessions.lock().await.remove(session_id) {
            let _ = sess.pty_tx.send(PtyCmd::Close).await;
            if let Some(sftp) = sess.sftp.lock().await.take() {
                let _ = sftp.close().await;
            }
            let _ = sess
                .handle
                .disconnect(Disconnect::ByApplication, "", "en")
                .await;
        }
    }

    pub async fn disconnect_by_host(&self, host_id: &str) {
        let ids: Vec<String> = {
            let guard = self.sessions.lock().await;
            guard
                .iter()
                .filter(|(_, s)| s.host_id == host_id)
                .map(|(k, _)| k.clone())
                .collect()
        };
        if !ids.is_empty() {
            let id_set: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
            self.ws_tickets
                .lock()
                .unwrap()
                .retain(|_, v| !id_set.contains(v.session_id.as_str()));
            for id in ids {
                self.disconnect(&id).await;
            }
        }
    }

    #[allow(dead_code)]
    pub async fn disconnect_all(&self) {
        let ids: Vec<String> = self.sessions.lock().await.keys().cloned().collect();
        for id in ids {
            self.disconnect(&id).await;
        }
    }

    async fn ensure_sftp(sess: &ActiveSession) -> Result<Arc<SftpSession>, String> {
        let mut guard = sess.sftp.lock().await;
        if let Some(existing) = guard.as_ref() {
            return Ok(Arc::clone(existing));
        }
        let ch = sess
            .handle
            .channel_open_session()
            .await
            .map_err(|e| format!("打开 SFTP 通道失败: {e}"))?;
        ch.request_subsystem(true, "sftp")
            .await
            .map_err(|e| format!("服务器未启用 SFTP 子系统: {e}"))?;
        let sftp = SftpSession::new(ch.into_stream())
            .await
            .map_err(|e| format!("初始化 SFTP 会话失败: {e}"))?;
        let arc = Arc::new(sftp);
        *guard = Some(Arc::clone(&arc));
        Ok(arc)
    }

    pub async fn sftp_set_readonly(&self, session_id: &str, read_only: bool) -> Result<bool, String> {
        let sess = self.get_session(session_id).await?;
        let mut policy = sess.policy.lock().unwrap();
        if read_only {
            policy.lock();
            sess.pending_writes.lock().unwrap().clear();
        } else {
            policy.unlock();
        }
        Ok(policy.is_read_only())
    }

    pub async fn sftp_list(&self, session_id: &str, path: &str) -> Result<SftpListDto, String> {
        let sess = self.get_session(session_id).await?;
        let sftp = Self::ensure_sftp(&sess).await?;
        let target = if path.trim().is_empty() {
            sftp.canonicalize(".")
                .await
                .unwrap_or_else(|_| "/".to_string())
        } else {
            sftp.canonicalize(path.trim())
                .await
                .map_err(|e| format!("无法访问目录: {e}"))?
        };
        let rd = sftp
            .read_dir(&target)
            .await
            .map_err(|e| format!("读取目录失败: {e}"))?;
        let mut entries = Vec::new();
        for entry in rd {
            let name = entry.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let ft = entry.file_type();
            let meta = entry.metadata();
            let full_path = if target == "/" {
                format!("/{name}")
            } else {
                format!("{}/{name}", target.trim_end_matches('/'))
            };
            entries.push(SftpEntryDto {
                name,
                path: full_path,
                is_dir: ft.is_dir(),
                is_symlink: ft.is_symlink(),
                size: meta.size.unwrap_or(0),
                permissions: meta
                    .permissions
                    .map(|m| format!("{:04o}", m & 0o7777))
                    .unwrap_or_else(|| "----".to_string()),
                mtime: meta.mtime.unwrap_or(0) as u64,
            });
        }
        entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        let read_only = sess.policy.lock().unwrap().is_read_only();
        Ok(SftpListDto {
            path: target,
            read_only,
            entries,
        })
    }

    pub async fn sftp_preview(&self, session_id: &str, remote_path: &str) -> Result<(String, bool, u64), String> {
        let sess = self.get_session(session_id).await?;
        let sftp = Self::ensure_sftp(&sess).await?;
        let meta = sftp
            .metadata(remote_path)
            .await
            .map_err(|e| format!("读取文件属性失败: {e}"))?;
        let total = meta.size.unwrap_or(0);
        let mut file = sftp
            .open(remote_path)
            .await
            .map_err(|e| format!("打开远程文件失败: {e}"))?;
        let mut buf = Vec::with_capacity((total as usize).min(PREVIEW_MAX_BYTES + 1));
        let mut chunk = [0u8; 16384];
        while buf.len() <= PREVIEW_MAX_BYTES {
            let n = file
                .read(&mut chunk)
                .await
                .map_err(|e| format!("读取远程文件失败: {e}"))?;
            if n == 0 {
                break;
            }
            let take = n.min(PREVIEW_MAX_BYTES + 1 - buf.len());
            buf.extend_from_slice(&chunk[..take]);
        }
        let truncated = buf.len() > PREVIEW_MAX_BYTES || total as usize > PREVIEW_MAX_BYTES;
        if buf.len() > PREVIEW_MAX_BYTES {
            buf.truncate(PREVIEW_MAX_BYTES);
        }
        if buf.contains(&0) {
            return Err("检测到二进制文件，暂不支持文本预览（请使用下载）".to_string());
        }
        let text = String::from_utf8_lossy(&buf).into_owned();
        Ok((text, truncated, total))
    }

    fn authorize_sftp_write(
        sess: &ActiveSession,
        op: SftpWrite,
        confirm_id: Option<&str>,
    ) -> Result<Result<SftpWrite, String>, String> {
        if let Some(cid) = confirm_id {
            let pending = sess
                .pending_writes
                .lock()
                .unwrap()
                .remove(cid)
                .ok_or_else(|| "确认令牌无效或已过期，请重试".to_string())?;
            let policy = sess.policy.lock().unwrap();
            return match policy.confirm(pending) {
                Ok(approved) => Ok(Ok(approved)),
                Err(Denied::Expired) => Err("高危操作确认已超时（30 秒），请重新操作".to_string()),
                Err(Denied::ReadOnly | Denied::WrongSession) => {
                    Err("SFTP 当前已锁定为只读，请先解锁".to_string())
                }
                Err(_) => Err("操作被安全策略拒绝".to_string()),
            };
        }
        let policy = sess.policy.lock().unwrap();
        match policy.request(op) {
            Ok(Permission::Execute(approved)) => Ok(Ok(approved)),
            Ok(Permission::Confirm(pending)) => {
                let cid = next_id("sftpc");
                sess.pending_writes.lock().unwrap().insert(cid.clone(), pending);
                Ok(Err(cid))
            }
            Err(Denied::ReadOnly) => Err("SFTP 处于只读保护状态，请先点击「解锁写入」".to_string()),
            Err(Denied::InvalidPath) => Err("非法远程路径（禁止越权、空名或删除根目录）".to_string()),
            Err(_) => Err("操作被安全策略拒绝".to_string()),
        }
    }

    pub async fn sftp_mkdir(&self, session_id: &str, remote_path: &str) -> Result<(), String> {
        let sess = self.get_session(session_id).await?;
        let approved = match Self::authorize_sftp_write(&sess, SftpWrite::MakeDirectory(remote_path.to_string()), None)? {
            Ok(SftpWrite::MakeDirectory(p)) => p,
            _ => return Err("策略状态异常".to_string()),
        };
        let sftp = Self::ensure_sftp(&sess).await?;
        sftp.create_dir(&approved)
            .await
            .map_err(|e| format!("新建目录失败: {e}"))
    }

    pub async fn sftp_rename(&self, session_id: &str, from: &str, to: &str) -> Result<(), String> {
        let sess = self.get_session(session_id).await?;
        let sftp = Self::ensure_sftp(&sess).await?;
        if sftp.try_exists(to).await.unwrap_or(false) {
            return Err("目标路径已存在，禁止静默覆盖".to_string());
        }
        let (src, dst) = match Self::authorize_sftp_write(
            &sess,
            SftpWrite::RenameExclusive {
                from: from.to_string(),
                to: to.to_string(),
            },
            None,
        )? {
            Ok(SftpWrite::RenameExclusive { from, to }) => (from, to),
            _ => return Err("策略状态异常".to_string()),
        };
        sftp.rename(&src, &dst)
            .await
            .map_err(|e| format!("重命名失败: {e}"))
    }

    /// Returns `Ok(None)` when deleted, or `Ok(Some(confirm_id))` when confirmation is required.
    pub async fn sftp_delete(
        &self,
        session_id: &str,
        remote_path: &str,
        is_dir: bool,
        confirm_id: Option<&str>,
    ) -> Result<Option<String>, String> {
        let sess = self.get_session(session_id).await?;
        let op = if is_dir {
            SftpWrite::RemoveEmptyDirectory(remote_path.to_string())
        } else {
            SftpWrite::DeleteFile(remote_path.to_string())
        };
        let approved = match Self::authorize_sftp_write(&sess, op, confirm_id)? {
            Ok(w) => w,
            Err(cid) => return Ok(Some(cid)),
        };
        let sftp = Self::ensure_sftp(&sess).await?;
        match approved {
            SftpWrite::DeleteFile(p) => sftp
                .remove_file(&p)
                .await
                .map_err(|e| format!("删除文件失败: {e}"))?,
            SftpWrite::RemoveEmptyDirectory(p) => sftp
                .remove_dir(&p)
                .await
                .map_err(|e| format!("删除空目录失败（仅支持删除空目录）: {e}"))?,
            _ => return Err("确认操作与目标不匹配".to_string()),
        }
        Ok(None)
    }

    /// Uploads bytes to `remote_path`. Returns `Ok(None)` on success or `Ok(Some(confirm_id))` if overwrite confirmation is required.
    pub async fn sftp_upload(
        &self,
        session_id: &str,
        remote_path: &str,
        bytes: &[u8],
        confirm_id: Option<&str>,
    ) -> Result<Option<String>, String> {
        let sess = self.get_session(session_id).await?;
        let sftp = Self::ensure_sftp(&sess).await?;
        let exists = sftp.try_exists(remote_path).await.unwrap_or(false);
        let op = if exists {
            SftpWrite::ReplaceFile(remote_path.to_string())
        } else {
            SftpWrite::CreateExclusive(remote_path.to_string())
        };
        let approved = match Self::authorize_sftp_write(&sess, op, confirm_id)? {
            Ok(w) => w,
            Err(cid) => return Ok(Some(cid)),
        };
        let (path, flags) = match approved {
            SftpWrite::CreateExclusive(p) => (
                p,
                OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
            ),
            SftpWrite::ReplaceFile(p) => (
                p,
                OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
            ),
            _ => return Err("确认操作与目标不匹配".to_string()),
        };
        let mut f = sftp
            .open_with_flags(&path, flags)
            .await
            .map_err(|e| format!("打开远程目标文件失败: {e}"))?;
        for chunk in bytes.chunks(64 * 1024) {
            f.write_all(chunk)
                .await
                .map_err(|e| format!("上传写入失败: {e}"))?;
        }
        f.shutdown()
            .await
            .map_err(|e| format!("上传收尾失败: {e}"))?;
        Ok(None)
    }

    /// Streams remote SFTP file to a unique temp file beside `local_path`, then atomically renames.
    pub async fn sftp_download_to_path(
        &self,
        session_id: &str,
        remote_path: &str,
        local_path: &Path,
    ) -> Result<u64, String> {
        let sess = self.get_session(session_id).await?;
        let sftp = Self::ensure_sftp(&sess).await?;
        let mut remote = sftp
            .open(remote_path)
            .await
            .map_err(|e| format!("打开远程文件失败: {e}"))?;
        let parent = local_path
            .parent()
            .ok_or_else(|| "无效的本地保存路径".to_string())?;
        let tmp_name = format!(".trailterm-dl-{}.tmp", next_id("dl"));
        let tmp_path = parent.join(tmp_name);
        let mut local = tokio::fs::File::create(&tmp_path)
            .await
            .map_err(|e| format!("创建本地临时文件失败: {e}"))?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            let n = match remote.read(&mut buf).await {
                Ok(n) => n,
                Err(e) => {
                    drop(local);
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err(format!("读取远程流失败: {e}"));
                }
            };
            if n == 0 {
                break;
            }
            if let Err(e) = local.write_all(&buf[..n]).await {
                drop(local);
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err(format!("写入本地文件失败: {e}"));
            }
            total += n as u64;
        }
        if let Err(e) = local.sync_all().await {
            drop(local);
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(format!("刷盘失败: {e}"));
        }
        drop(local);
        if let Err(e) = tokio::fs::rename(&tmp_path, local_path).await {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(format!("保存目标文件失败: {e}"));
        }
        Ok(total)
    }
}
