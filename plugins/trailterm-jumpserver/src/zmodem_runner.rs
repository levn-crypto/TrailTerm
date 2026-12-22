//! Stateful ZMODEM (`sz` download & `rz` upload) session driver for KoKo 443 WSS.
//! Guarantees atomic `.tmp` writes, strict CRC checks, user confirmation before any
//! disk I/O, and clean `ZCAN` abort so the remote shell never hangs.

use crate::zmodem::{
    self, ABORT_SEQ, CANFC32, CANFDX, CANOVIO, HeaderParse, MAX_TRANSFER_BYTES, SubpacketParse,
    ZABORT, ZACK, ZCAN, ZCRCE, ZCRCG, ZCRCQ, ZCRCW, ZDATA, ZEOF, ZFERR, ZFILE, ZFIN, ZRINIT,
    ZRPOS, ZRQINIT, ZSINIT, ZSKIP, encode_bin_header, encode_hex_header, encode_subpacket,
    parse_next_header, parse_subpacket, parse_zfile_info, sanitize_filename,
};
use serde_json::json;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub struct UploadJob {
    pub file_name: String,
    pub file_size: u64,
    pub local_path: PathBuf,
    pub offset: u64,
    pub use_crc32: bool,
}

pub struct ZActions {
    /// Raw ZMODEM frames to write to KoKo as WebSocket Binary frames (opcode 0x2).
    pub send_ws_bin: Vec<Vec<u8>>,
    /// JSON control events to push to the plugin UI over loopback WS (Text frames).
    pub ui_events: Vec<String>,
    /// Any non-ZMODEM bytes that should pass through to xterm.js.
    pub passthrough_term: Vec<u8>,
    /// If set, the async WS loop should stream this file in 4 KiB chunks to KoKo.
    pub start_upload: Option<UploadJob>,
}

impl ZActions {
    fn new() -> Self {
        Self {
            send_ws_bin: Vec::new(),
            ui_events: Vec::new(),
            passthrough_term: Vec::new(),
            start_upload: None,
        }
    }

    fn emit(&mut self, v: serde_json::Value) {
        self.ui_events.push(v.to_string());
    }
}

enum ZState {
    Idle,
    DlWaitZFile,
    DlWaitZFileData {
        use_crc32: bool,
    },
    DlWaitUserConfirm {
        file_name: String,
        file_size: u64,
        since: Instant,
    },
    DlWaitZData {
        file_name: String,
        file_size: u64,
        save_path: PathBuf,
        tmp_path: PathBuf,
        file: File,
        written: u64,
        last_progress: Instant,
    },
    DlReceivingData {
        file_name: String,
        file_size: u64,
        save_path: PathBuf,
        tmp_path: PathBuf,
        file: File,
        written: u64,
        use_crc32: bool,
        last_progress: Instant,
    },
    DlWaitZFin {
        last_file_name: String,
        last_file_size: u64,
    },
    UlWaitUserPick {
        use_crc32: bool,
        since: Instant,
    },
    UlWaitZrpos {
        file_name: String,
        file_size: u64,
        local_path: PathBuf,
        use_crc32: bool,
    },
    UlWaitZFin {
        file_name: String,
        file_size: u64,
        use_crc32: bool,
        sent_zfin: bool,
    },
}

pub struct ZmodemRunner {
    state: ZState,
    buf: Vec<u8>,
}

fn make_zrinit() -> Vec<u8> {
    encode_hex_header(ZRINIT, [0, 0, 0, CANFDX | CANOVIO | CANFC32])
}

fn make_tmp_path(save_path: &Path) -> PathBuf {
    let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut name = save_path
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_else(|| "download.bin".into());
    name.push(format!(".ttz.{n}.tmp"));
    save_path.with_file_name(name)
}

fn cleanup_tmp(path: &Path) {
    let _ = std::fs::remove_file(path);
}

fn finalize_atomic(file: File, tmp_path: &Path, save_path: &Path) -> Result<(), String> {
    file.sync_all().map_err(|e| format!("同步写入失败: {e}"))?;
    drop(file);
    #[cfg(windows)]
    if save_path.exists() {
        let _ = std::fs::remove_file(save_path);
    }
    std::fs::rename(tmp_path, save_path).map_err(|e| {
        cleanup_tmp(tmp_path);
        format!("保存目标文件失败: {e}")
    })
}

impl ZmodemRunner {
    pub fn new() -> Self {
        Self {
            state: ZState::Idle,
            buf: Vec::new(),
        }
    }

    pub fn is_active(&self) -> bool {
        !matches!(self.state, ZState::Idle)
    }

    pub fn pending_download_name(&self) -> Option<String> {
        match &self.state {
            ZState::DlWaitUserConfirm { file_name, .. } => Some(file_name.clone()),
            _ => None,
        }
    }

    pub fn check_timeout(&mut self) -> ZActions {
        let mut acts = ZActions::new();
        let expired = match &self.state {
            ZState::DlWaitUserConfirm { since, .. } | ZState::UlWaitUserPick { since, .. } => {
                since.elapsed() > Duration::from_secs(60)
            }
            _ => false,
        };
        if expired {
            self.abort_internal(&mut acts, "ZMODEM 确认超时，已自动取消以恢复终端");
        }
        acts
    }

    pub fn cancel(&mut self, reason: &str) -> ZActions {
        let mut acts = ZActions::new();
        if self.is_active() {
            self.abort_internal(&mut acts, reason);
        }
        acts
    }

    fn abort_internal(&mut self, acts: &mut ZActions, msg: &str) {
        let old = std::mem::replace(&mut self.state, ZState::Idle);
        match old {
            ZState::DlWaitZData { file, tmp_path, .. }
            | ZState::DlReceivingData { file, tmp_path, .. } => {
                drop(file);
                cleanup_tmp(&tmp_path);
            }
            _ => {}
        }
        self.buf.clear();
        acts.send_ws_bin.push(ABORT_SEQ.to_vec());
        acts.emit(json!({ "type": "zmodem", "kind": "cancelled", "message": msg }));
    }

    pub fn accept_download(&mut self, save_path: PathBuf) -> ZActions {
        let mut acts = ZActions::new();
        let old = std::mem::replace(&mut self.state, ZState::Idle);
        let ZState::DlWaitUserConfirm {
            file_name,
            file_size,
            ..
        } = old
        else {
            self.state = old;
            return acts;
        };
        let tmp_path = make_tmp_path(&save_path);
        match File::create(&tmp_path) {
            Ok(file) => {
                acts.send_ws_bin
                    .push(encode_hex_header(ZRPOS, 0u32.to_le_bytes()));
                acts.emit(json!({
                    "type": "zmodem",
                    "kind": "progress",
                    "dir": "download",
                    "fileName": file_name,
                    "done": 0,
                    "total": file_size,
                }));
                self.state = ZState::DlWaitZData {
                    file_name,
                    file_size,
                    save_path,
                    tmp_path,
                    file,
                    written: 0,
                    last_progress: Instant::now(),
                };
            }
            Err(e) => {
                self.abort_internal(&mut acts, &format!("无法创建本地文件: {e}"));
            }
        }
        acts
    }

    pub fn accept_upload(&mut self, local_path: PathBuf) -> ZActions {
        let mut acts = ZActions::new();
        let old = std::mem::replace(&mut self.state, ZState::Idle);
        let ZState::UlWaitUserPick { use_crc32, .. } = old else {
            self.state = old;
            return acts;
        };
        let meta = match std::fs::metadata(&local_path) {
            Ok(m) if m.is_file() => m,
            Ok(_) => {
                self.abort_internal(&mut acts, "所选路径不是普通文件");
                return acts;
            }
            Err(e) => {
                self.abort_internal(&mut acts, &format!("读取本地文件失败: {e}"));
                return acts;
            }
        };
        let file_size = meta.len();
        if file_size > MAX_TRANSFER_BYTES {
            self.abort_internal(&mut acts, "本地文件超过 512 MB 安全上传上限");
            return acts;
        }
        let raw_name = local_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("upload.bin");
        let file_name = sanitize_filename(raw_name);
        let info = format!("{file_name}\0{file_size} 0 0 0 1 {file_size}\0");
        let mut pkt = encode_bin_header(ZFILE, [0, 0, 0, 0], use_crc32);
        pkt.extend_from_slice(&encode_subpacket(info.as_bytes(), ZCRCW, use_crc32));
        acts.send_ws_bin.push(pkt);
        acts.emit(json!({
            "type": "zmodem",
            "kind": "progress",
            "dir": "upload",
            "fileName": file_name,
            "done": 0,
            "total": file_size,
        }));
        self.state = ZState::UlWaitZrpos {
            file_name,
            file_size,
            local_path,
            use_crc32,
        };
        acts
    }
}

impl ZmodemRunner {
    /// Feeds bytes arriving from KoKo (`from_binary_frame = true` for WS opcode 0x2,
    /// `false` for `TERMINAL_DATA` text frames).
    pub fn feed(&mut self, incoming: &[u8], from_binary_frame: bool) -> ZActions {
        let mut acts = ZActions::new();
        if matches!(self.state, ZState::Idle) {
            if !from_binary_frame {
                let Some(idx) = zmodem::find_zmodem_start(incoming) else {
                    acts.passthrough_term.extend_from_slice(incoming);
                    return acts;
                };
                if idx > 0 {
                    acts.passthrough_term.extend_from_slice(&incoming[..idx]);
                }
                self.buf.extend_from_slice(&incoming[idx..]);
            } else {
                self.buf.extend_from_slice(incoming);
            }
        } else {
            self.buf.extend_from_slice(incoming);
        }

        // Guard against unbounded garbage accumulation
        if self.buf.len() > 2 * 1024 * 1024 {
            self.abort_internal(&mut acts, "ZMODEM 缓冲超限，已中止传输");
            return acts;
        }

        loop {
            match &mut self.state {
                ZState::Idle => match parse_next_header(&self.buf) {
                    HeaderParse::Header(hdr, consumed) => {
                        self.buf.drain(..consumed);
                        match hdr.frame_type {
                            ZRQINIT => {
                                acts.send_ws_bin.push(make_zrinit());
                                self.state = ZState::DlWaitZFile;
                            }
                            ZRINIT => {
                                let use_crc32 = (hdr.flags[3] & CANFC32) != 0;
                                self.state = ZState::UlWaitUserPick {
                                    use_crc32,
                                    since: Instant::now(),
                                };
                                acts.emit(json!({
                                    "type": "zmodem",
                                    "kind": "upload_request",
                                }));
                            }
                            _ => {
                                // Not an init header; ignore in Idle
                            }
                        }
                    }
                    HeaderParse::Aborted => {
                        self.buf.clear();
                        break;
                    }
                    HeaderParse::NeedMore => {
                        if from_binary_frame && self.buf.len() > 64 && zmodem::find_zmodem_start(&self.buf).is_none() {
                            acts.passthrough_term.append(&mut self.buf);
                        }
                        break;
                    }
                },
                ZState::DlWaitZFile => match parse_next_header(&self.buf) {
                    HeaderParse::Header(hdr, consumed) => {
                        self.buf.drain(..consumed);
                        match hdr.frame_type {
                            ZRQINIT => acts.send_ws_bin.push(make_zrinit()),
                            ZSINIT => {
                                // Drain optional ZSINIT attention string subpacket if already present
                                if let SubpacketParse::Data { consumed: sc, .. } =
                                    parse_subpacket(&self.buf, hdr.crc32_mode)
                                {
                                    self.buf.drain(..sc);
                                }
                                acts.send_ws_bin
                                    .push(encode_hex_header(ZACK, 0u32.to_le_bytes()));
                            }
                            ZFILE => {
                                self.state = ZState::DlWaitZFileData {
                                    use_crc32: hdr.crc32_mode,
                                };
                            }
                            ZFIN => {
                                acts.send_ws_bin.push(encode_hex_header(ZFIN, [0; 4]));
                                acts.send_ws_bin.push(b"OO".to_vec());
                                self.state = ZState::Idle;
                                self.buf.clear();
                                break;
                            }
                            ZABORT | ZCAN | ZFERR => {
                                self.abort_internal(&mut acts, "远端取消了 ZMODEM 下载");
                                break;
                            }
                            _ => {}
                        }
                    }
                    HeaderParse::Aborted => {
                        self.abort_internal(&mut acts, "远端中止了 ZMODEM 下载");
                        break;
                    }
                    HeaderParse::NeedMore => break,
                },
                ZState::DlWaitZFileData { use_crc32 } => {
                    let c32 = *use_crc32;
                    match parse_subpacket(&self.buf, c32) {
                        SubpacketParse::Data {
                            payload, consumed, ..
                        } => {
                            self.buf.drain(..consumed);
                            let (file_name, file_size) = parse_zfile_info(&payload);
                            if file_size > MAX_TRANSFER_BYTES {
                                acts.send_ws_bin.push(encode_hex_header(ZSKIP, [0; 4]));
                                self.abort_internal(&mut acts, "远端文件超过 512 MB 安全下载上限");
                                break;
                            }
                            acts.emit(json!({
                                "type": "zmodem",
                                "kind": "download_offer",
                                "fileName": file_name,
                                "fileSize": file_size,
                            }));
                            self.state = ZState::DlWaitUserConfirm {
                                file_name,
                                file_size,
                                since: Instant::now(),
                            };
                            break;
                        }
                        SubpacketParse::CrcError(consumed) => {
                            self.buf.drain(..consumed);
                            acts.send_ws_bin.push(make_zrinit());
                            self.state = ZState::DlWaitZFile;
                        }
                        SubpacketParse::Aborted => {
                            self.abort_internal(&mut acts, "远端中止了 ZMODEM 文件传输");
                            break;
                        }
                        SubpacketParse::NeedMore => break,
                    }
                }
                ZState::DlWaitUserConfirm { .. } | ZState::UlWaitUserPick { .. } => {
                    // Drain repeated retransmit frames from sz/rz while user decides
                    if self.buf.len() > 8192 {
                        self.buf.clear();
                    }
                    break;
                }
                _ => {
                    if !self.step_transfer(&mut acts) {
                        break;
                    }
                }
            }
        }
        acts
    }
}

impl ZmodemRunner {
    fn step_transfer(&mut self, acts: &mut ZActions) -> bool {
        let cur = std::mem::replace(&mut self.state, ZState::Idle);
        match cur {
            ZState::DlWaitZData {
                file_name,
                file_size,
                save_path,
                tmp_path,
                file,
                written,
                last_progress,
            } => match parse_next_header(&self.buf) {
                HeaderParse::Header(hdr, consumed) => {
                    self.buf.drain(..consumed);
                    match hdr.frame_type {
                        ZDATA => {
                            if hdr.pos() as u64 != written {
                                acts.send_ws_bin.push(encode_hex_header(
                                    ZRPOS,
                                    (written as u32).to_le_bytes(),
                                ));
                                self.state = ZState::DlWaitZData {
                                    file_name,
                                    file_size,
                                    save_path,
                                    tmp_path,
                                    file,
                                    written,
                                    last_progress,
                                };
                            } else {
                                self.state = ZState::DlReceivingData {
                                    file_name,
                                    file_size,
                                    save_path,
                                    tmp_path,
                                    file,
                                    written,
                                    use_crc32: hdr.crc32_mode,
                                    last_progress,
                                };
                            }
                            true
                        }
                        ZEOF => {
                            match finalize_atomic(file, &tmp_path, &save_path) {
                                Ok(()) => {
                                    acts.send_ws_bin.push(make_zrinit());
                                    acts.emit(json!({
                                        "type": "zmodem",
                                        "kind": "progress",
                                        "dir": "download",
                                        "fileName": file_name,
                                        "done": written,
                                        "total": file_size.max(written),
                                    }));
                                    self.state = ZState::DlWaitZFin {
                                        last_file_name: file_name,
                                        last_file_size: written,
                                    };
                                    true
                                }
                                Err(e) => {
                                    self.abort_internal(acts, &e);
                                    false
                                }
                            }
                        }
                        ZABORT | ZCAN | ZFERR => {
                            drop(file);
                            cleanup_tmp(&tmp_path);
                            self.abort_internal(acts, "远端中止了下载");
                            false
                        }
                        _ => {
                            self.state = ZState::DlWaitZData {
                                file_name,
                                file_size,
                                save_path,
                                tmp_path,
                                file,
                                written,
                                last_progress,
                            };
                            true
                        }
                    }
                }
                HeaderParse::Aborted => {
                    drop(file);
                    cleanup_tmp(&tmp_path);
                    self.abort_internal(acts, "远端取消了下载");
                    false
                }
                HeaderParse::NeedMore => {
                    self.state = ZState::DlWaitZData {
                        file_name,
                        file_size,
                        save_path,
                        tmp_path,
                        file,
                        written,
                        last_progress,
                    };
                    false
                }
            },
            ZState::DlReceivingData {
                file_name,
                file_size,
                save_path,
                tmp_path,
                mut file,
                mut written,
                use_crc32,
                mut last_progress,
            } => match parse_subpacket(&self.buf, use_crc32) {
                SubpacketParse::Data {
                    payload,
                    frame_end,
                    consumed,
                } => {
                    self.buf.drain(..consumed);
                    if written + payload.len() as u64 > MAX_TRANSFER_BYTES {
                        drop(file);
                        cleanup_tmp(&tmp_path);
                        self.abort_internal(acts, "下载数据超过 512 MB 安全上限，已中止");
                        return false;
                    }
                    if let Err(e) = file.write_all(&payload) {
                        drop(file);
                        cleanup_tmp(&tmp_path);
                        self.abort_internal(acts, &format!("写入本地文件失败: {e}"));
                        return false;
                    }
                    written += payload.len() as u64;
                    if last_progress.elapsed() >= Duration::from_millis(120) {
                        last_progress = Instant::now();
                        acts.emit(json!({
                            "type": "zmodem",
                            "kind": "progress",
                            "dir": "download",
                            "fileName": file_name,
                            "done": written,
                            "total": file_size.max(written),
                        }));
                    }
                    if frame_end == ZCRCQ || frame_end == ZCRCW {
                        acts.send_ws_bin
                            .push(encode_hex_header(ZACK, (written as u32).to_le_bytes()));
                    }
                    if frame_end == ZCRCE || frame_end == ZCRCW {
                        self.state = ZState::DlWaitZData {
                            file_name,
                            file_size,
                            save_path,
                            tmp_path,
                            file,
                            written,
                            last_progress,
                        };
                    } else {
                        self.state = ZState::DlReceivingData {
                            file_name,
                            file_size,
                            save_path,
                            tmp_path,
                            file,
                            written,
                            use_crc32,
                            last_progress,
                        };
                    }
                    true
                }
                SubpacketParse::CrcError(_) => {
                    self.buf.clear();
                    acts.send_ws_bin
                        .push(encode_hex_header(ZRPOS, (written as u32).to_le_bytes()));
                    self.state = ZState::DlWaitZData {
                        file_name,
                        file_size,
                        save_path,
                        tmp_path,
                        file,
                        written,
                        last_progress,
                    };
                    false
                }
                SubpacketParse::Aborted => {
                    drop(file);
                    cleanup_tmp(&tmp_path);
                    self.abort_internal(acts, "远端中止了下载");
                    false
                }
                SubpacketParse::NeedMore => {
                    self.state = ZState::DlReceivingData {
                        file_name,
                        file_size,
                        save_path,
                        tmp_path,
                        file,
                        written,
                        use_crc32,
                        last_progress,
                    };
                    false
                }
            },
            other => {
                self.state = other;
                self.step_finish_or_upload(acts)
            }
        }
    }
}

impl ZmodemRunner {
    fn step_finish_or_upload(&mut self, acts: &mut ZActions) -> bool {
        let cur = std::mem::replace(&mut self.state, ZState::Idle);
        match cur {
            ZState::DlWaitZFin {
                last_file_name,
                last_file_size,
            } => match parse_next_header(&self.buf) {
                HeaderParse::Header(hdr, consumed) => {
                    self.buf.drain(..consumed);
                    match hdr.frame_type {
                        ZFIN => {
                            acts.send_ws_bin.push(encode_hex_header(ZFIN, [0; 4]));
                            acts.send_ws_bin.push(b"OO".to_vec());
                            self.buf.clear();
                            acts.emit(json!({
                                "type": "zmodem",
                                "kind": "complete",
                                "dir": "download",
                                "fileName": last_file_name,
                                "fileSize": last_file_size,
                            }));
                            false
                        }
                        ZFILE => {
                            self.state = ZState::DlWaitZFileData {
                                use_crc32: hdr.crc32_mode,
                            };
                            true
                        }
                        _ => {
                            self.state = ZState::DlWaitZFin {
                                last_file_name,
                                last_file_size,
                            };
                            true
                        }
                    }
                }
                HeaderParse::Aborted => {
                    self.buf.clear();
                    false
                }
                HeaderParse::NeedMore => {
                    self.state = ZState::DlWaitZFin {
                        last_file_name,
                        last_file_size,
                    };
                    false
                }
            },
            ZState::UlWaitZrpos {
                file_name,
                file_size,
                local_path,
                use_crc32,
            } => match parse_next_header(&self.buf) {
                HeaderParse::Header(hdr, consumed) => {
                    self.buf.drain(..consumed);
                    match hdr.frame_type {
                        ZRPOS => {
                            let offset = (hdr.pos() as u64).min(file_size);
                            acts.start_upload = Some(UploadJob {
                                file_name: file_name.clone(),
                                file_size,
                                local_path,
                                offset,
                                use_crc32,
                            });
                            self.state = ZState::UlWaitZFin {
                                file_name,
                                file_size,
                                use_crc32,
                                sent_zfin: false,
                            };
                            false
                        }
                        ZSKIP => {
                            acts.send_ws_bin.push(encode_hex_header(ZFIN, [0; 4]));
                            self.buf.clear();
                            acts.emit(json!({
                                "type": "zmodem",
                                "kind": "cancelled",
                                "message": "远端拒绝覆盖同名文件（如需覆盖请使用 rz -y）",
                            }));
                            false
                        }
                        ZABORT | ZCAN | ZFERR => {
                            self.abort_internal(acts, "远端中止了上传");
                            false
                        }
                        _ => {
                            self.state = ZState::UlWaitZrpos {
                                file_name,
                                file_size,
                                local_path,
                                use_crc32,
                            };
                            true
                        }
                    }
                }
                HeaderParse::Aborted => {
                    self.abort_internal(acts, "远端取消了上传");
                    false
                }
                HeaderParse::NeedMore => {
                    self.state = ZState::UlWaitZrpos {
                        file_name,
                        file_size,
                        local_path,
                        use_crc32,
                    };
                    false
                }
            },
            ZState::UlWaitZFin {
                file_name,
                file_size,
                use_crc32,
                mut sent_zfin,
            } => match parse_next_header(&self.buf) {
                HeaderParse::Header(hdr, consumed) => {
                    self.buf.drain(..consumed);
                    match hdr.frame_type {
                        ZRINIT if !sent_zfin => {
                            sent_zfin = true;
                            acts.send_ws_bin.push(encode_hex_header(ZFIN, [0; 4]));
                            self.state = ZState::UlWaitZFin {
                                file_name,
                                file_size,
                                use_crc32,
                                sent_zfin,
                            };
                            true
                        }
                        ZFIN => {
                            acts.send_ws_bin.push(b"OO".to_vec());
                            self.buf.clear();
                            acts.emit(json!({
                                "type": "zmodem",
                                "kind": "complete",
                                "dir": "upload",
                                "fileName": file_name,
                                "fileSize": file_size,
                            }));
                            false
                        }
                        ZABORT | ZCAN | ZFERR => {
                            self.abort_internal(acts, "远端中止了上传");
                            false
                        }
                        _ => {
                            self.state = ZState::UlWaitZFin {
                                file_name,
                                file_size,
                                use_crc32,
                                sent_zfin,
                            };
                            true
                        }
                    }
                }
                HeaderParse::Aborted => {
                    self.abort_internal(acts, "远端取消了上传");
                    false
                }
                HeaderParse::NeedMore => {
                    self.state = ZState::UlWaitZFin {
                        file_name,
                        file_size,
                        use_crc32,
                        sent_zfin,
                    };
                    false
                }
            },
            other => {
                self.state = other;
                false
            }
        }
    }
}

/// Streams a local file in 4 KiB ZMODEM subpackets without loading the whole file into memory.
pub struct UploadStreamer {
    file: File,
    pub file_name: String,
    pub file_size: u64,
    pub sent: u64,
    use_crc32: bool,
    header_sent: bool,
    eof_sent: bool,
}

impl UploadStreamer {
    pub fn open(job: UploadJob) -> Result<Self, String> {
        let mut file = File::open(&job.local_path).map_err(|e| format!("打开上传文件失败: {e}"))?;
        if job.offset > 0 {
            file.seek(SeekFrom::Start(job.offset))
                .map_err(|e| format!("定位文件偏移失败: {e}"))?;
        }
        Ok(Self {
            file,
            file_name: job.file_name,
            file_size: job.file_size,
            sent: job.offset,
            use_crc32: job.use_crc32,
            header_sent: false,
            eof_sent: false,
        })
    }

    /// Returns `Ok(Some(bytes_to_send))` for the next WS binary frame, or `Ok(None)` when ZEOF was sent.
    pub fn next_frame(&mut self) -> Result<Option<Vec<u8>>, String> {
        if self.eof_sent {
            return Ok(None);
        }
        let mut out = Vec::new();
        if !self.header_sent {
            self.header_sent = true;
            out.extend_from_slice(&encode_bin_header(
                ZDATA,
                (self.sent as u32).to_le_bytes(),
                self.use_crc32,
            ));
        }
        let mut chunk = [0u8; 4096];
        let n = self
            .file
            .read(&mut chunk)
            .map_err(|e| format!("读取本地文件失败: {e}"))?;
        if n == 0 {
            self.eof_sent = true;
            if !out.is_empty() {
                // Empty file: close ZDATA with empty ZCRCE then send ZEOF
                out.extend_from_slice(&encode_subpacket(&[], ZCRCE, self.use_crc32));
            }
            out.extend_from_slice(&encode_bin_header(
                ZEOF,
                (self.sent as u32).to_le_bytes(),
                self.use_crc32,
            ));
            return Ok(Some(out));
        }
        self.sent += n as u64;
        let is_last = self.sent >= self.file_size;
        let frame_end = if is_last { ZCRCE } else { ZCRCG };
        out.extend_from_slice(&encode_subpacket(&chunk[..n], frame_end, self.use_crc32));
        if is_last {
            self.eof_sent = true;
            out.extend_from_slice(&encode_bin_header(
                ZEOF,
                (self.sent as u32).to_le_bytes(),
                self.use_crc32,
            ));
        }
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sz_download_end_to_end_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "tt-jms-ztest-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let save_path = dir.join("hello.bin");

        let mut runner = ZmodemRunner::new();
        // 1. Remote `sz` sends ZRQINIT
        let a1 = runner.feed(&encode_hex_header(ZRQINIT, [0; 4]), true);
        assert_eq!(a1.send_ws_bin.len(), 1); // ZRINIT sent

        // 2. Remote `sz` sends ZFILE + info subpacket
        let mut zfile = encode_bin_header(ZFILE, [0; 4], true);
        let payload = b"hello\x18world\x00\xff12345!";
        let info = format!("../evil/hello.bin\0{} 0 0 0\0", payload.len());
        zfile.extend_from_slice(&encode_subpacket(info.as_bytes(), ZCRCW, true));
        let a2 = runner.feed(&zfile, true);
        assert_eq!(runner.pending_download_name().as_deref(), Some("hello.bin"));
        assert!(a2.ui_events[0].contains("download_offer"));

        // 3. User accepts download -> ZRPOS(0)
        let a3 = runner.accept_download(save_path.clone());
        assert_eq!(a3.send_ws_bin.len(), 1);

        // 4. Remote sends ZDATA + subpacket + ZEOF + ZFIN
        let mut stream = encode_bin_header(ZDATA, 0u32.to_le_bytes(), true);
        stream.extend_from_slice(&encode_subpacket(payload, ZCRCE, true));
        stream.extend_from_slice(&encode_bin_header(ZEOF, (payload.len() as u32).to_le_bytes(), true));
        let a4 = runner.feed(&stream, true);
        assert_eq!(a4.send_ws_bin.len(), 1); // ZRINIT after ZEOF
        let a5 = runner.feed(&encode_hex_header(ZFIN, [0; 4]), true);
        assert!(a5.ui_events.iter().any(|e| e.contains("\"complete\"")));
        assert!(!runner.is_active());
        assert_eq!(std::fs::read(&save_path).unwrap(), payload);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rz_upload_end_to_end_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "tt-jms-rztest-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let src_path = dir.join("up.txt");
        let content = b"upload payload with special bytes \x18\x11\x13@\r\n!";
        std::fs::write(&src_path, content).unwrap();

        let mut runner = ZmodemRunner::new();
        // 1. Remote `rz` sends ZRINIT
        let a1 = runner.feed(&make_zrinit(), true);
        assert!(a1.ui_events[0].contains("upload_request"));

        // 2. User picks local file -> ZFILE sent
        let a2 = runner.accept_upload(src_path.clone());
        assert_eq!(a2.send_ws_bin.len(), 1);

        // 3. Remote replies ZRPOS(0) -> UploadJob returned
        let a3 = runner.feed(&encode_hex_header(ZRPOS, 0u32.to_le_bytes()), true);
        let mut streamer = UploadStreamer::open(a3.start_upload.unwrap()).unwrap();
        let mut wire = Vec::new();
        while let Some(frame) = streamer.next_frame().unwrap() {
            wire.extend_from_slice(&frame);
        }
        assert!(wire.len() > content.len());

        // 4. Remote confirms with ZRINIT then ZFIN
        let a4 = runner.feed(&make_zrinit(), true);
        assert_eq!(a4.send_ws_bin.len(), 1); // ZFIN
        let a5 = runner.feed(&encode_hex_header(ZFIN, [0; 4]), true);
        assert!(a5.ui_events.iter().any(|e| e.contains("\"complete\"")));
        assert!(!runner.is_active());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
