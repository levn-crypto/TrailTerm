(() => {
  'use strict';

  const root = document.documentElement;
  const qs = new URLSearchParams(location.search);
  const hash = new URLSearchParams(location.hash.slice(1));
  const TOKEN = qs.get('token') || '';
  const BRIDGE_TOKEN = hash.get('bridge') || '';
  const HOST_ORIGINS = ['http://tauri.localhost', 'https://tauri.localhost', 'http://127.0.0.1:1420'];
  try { history.replaceState(null, '', '/'); } catch {}

  const $ = (id) => document.getElementById(id);
  const isZh = () => (root.lang || 'zh').toLowerCase().startsWith('zh');
  const tr = (zh, en) => (isZh() ? zh : en);
  const sendTerminal = createTerminalDelivery(BRIDGE_TOKEN, HOST_ORIGINS, toast, tr);

  let profiles = [];
  let assets = [];
  let currentUser = null;
  let activeView = 'assets'; // 'assets' | 'term'
  const sessions = new Map(); // sessionId -> { sessionId, profileId, assetId, assetName, ip, sysUserId, sysUserName, isV3Account, ws, term, fitAddon, slotEl, closed }
  let activeSessionId = null;
  let resizeObs = null;
  let editingProfileId = null;
  let toastTimer = null;

  function activeSession() {
    return activeSessionId ? sessions.get(activeSessionId) || null : null;
  }

  function toast(msg, isErr = false) {
    const el = $('toast');
    el.textContent = msg;
    el.className = 'toast show' + (isErr ? ' err' : '');
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => el.classList.remove('show'), isErr ? 5000 : 2600);
  }

  function termTheme() {
    const dark = root.dataset.theme === 'dark';
    return dark
      ? { background: '#13161b', foreground: '#e5e7eb', cursor: '#60a5fa', selectionBackground: 'rgba(59,130,246,0.35)' }
      : { background: '#faf8f3', foreground: '#1c2128', cursor: '#2563eb', selectionBackground: 'rgba(37,99,235,0.22)' };
  }

  function applyLocale() {
    document.querySelectorAll('[data-t]').forEach((el) => {
      const [zh, en] = el.dataset.t.split('|');
      el.textContent = isZh() ? zh : en;
    });
    $('assetSearch').placeholder = tr('搜索主机名 / IP / 备注（回车服务端检索）…', 'Search hostname / IP / comment…');
    updateTabCounters();
    updateStatusBar();
  }

  window.addEventListener('message', (ev) => {
    if (parent === window || ev.source !== parent || !HOST_ORIGINS.includes(ev.origin)) return;
    const d = ev.data;
    if (!d || d.type !== 'trailterm:host-state') return;
    if (d.theme === 'light' || d.theme === 'dark') {
      root.dataset.theme = d.theme;
      const th = termTheme();
      for (const s of sessions.values()) {
        if (s.term) s.term.options.theme = th;
      }
    }
    if (d.locale === 'zh' || d.locale === 'en') {
      root.lang = d.locale;
      applyLocale();
    }
  });
  if (parent !== window && BRIDGE_TOKEN) {
    for (const o of HOST_ORIGINS) {
      try { parent.postMessage({ type: 'trailterm:ready', bridgeToken: BRIDGE_TOKEN }, o); } catch {}
    }
  }

  async function api(path, body, method) {
    const m = method || (body !== undefined ? 'POST' : 'GET');
    const opts = {
      method: m,
      credentials: 'omit',
      redirect: 'error',
      headers: { 'X-TrailTerm-Plugin-Token': TOKEN },
    };
    if (body !== undefined) {
      opts.headers['Content-Type'] = 'application/json';
      opts.body = JSON.stringify(body);
    }
    const res = await fetch(path, opts);
    const json = await res.json().catch(() => ({ ok: false, error: 'Invalid response' }));
    if (!res.ok || !json.ok) throw new Error(json.error || `HTTP ${res.status}`);
    return json.data;
  }

  async function copyText(text) {
    if (!text) return toast(tr('没有可复制的内容', 'Nothing to copy'), true);
    try {
      await api('/api/clipboard/copy', { text });
      toast(tr('已复制到剪贴板', 'Copied to clipboard'));
    } catch {
      try {
        await navigator.clipboard.writeText(text);
        toast(tr('已复制到剪贴板', 'Copied to clipboard'));
      } catch (e) { toast(String(e.message || e), true); }
    }
  }

  function stripAnsi(str) {
    return str
      .replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, '')
      .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '')
      .replace(/[\x00-\x08\x0b-\x1f\x7f]/g, '')
      .trim();
  }

  function showPrompt({ title, html, okText, danger, hideOk }) {
    return new Promise((resolve) => {
      const dlg = $('dlgPrompt');
      $('promptTitle').textContent = title;
      $('promptBody').innerHTML = '';
      if (typeof html === 'string') {
        const p = document.createElement('div');
        p.style.cssText = 'font-size:12px;line-height:1.55;white-space:pre-wrap';
        p.textContent = html;
        $('promptBody').appendChild(p);
      } else if (html instanceof Node) {
        $('promptBody').appendChild(html);
      }
      const okBtn = $('btnPromptOk');
      okBtn.style.display = hideOk ? 'none' : '';
      okBtn.textContent = okText || tr('确定', 'Confirm');
      okBtn.className = 'btn ' + (danger ? 'danger' : 'primary');
      const cleanup = (val) => {
        okBtn.onclick = null;
        $('btnPromptCancel').onclick = null;
        dlg.oncancel = null;
        if (dlg.open) dlg.close();
        resolve(val);
      };
      okBtn.onclick = () => cleanup(true);
      $('btnPromptCancel').onclick = () => cleanup(false);
      dlg.oncancel = (e) => { e.preventDefault(); cleanup(false); };
      dlg.showModal();
    });
  }

  async function handleTlsError(errMsg, profileId) {
    if (errMsg.startsWith('TLS_CERT_UNTRUSTED:')) {
      const sha = errMsg.slice('TLS_CERT_UNTRUSTED:'.length).trim();
      const box = document.createElement('div');
      const p = document.createElement('div');
      p.style.fontSize = '12px';
      p.textContent = tr(
        '该 JumpServer 使用了自签名或内网私有 HTTPS 证书。请核对以下 SHA-256 指纹，确认无误后再固定信任：',
        'This JumpServer uses a self-signed or private CA TLS certificate. Verify SHA-256 fingerprint before pinning:'
      );
      const code = document.createElement('pre');
      code.className = 'code-box mono';
      code.textContent = `SHA-256: ${sha}`;
      box.append(p, code);
      const ok = await showPrompt({
        title: tr('HTTPS 证书指纹确认 (TOFU)', 'Verify TLS Certificate (TOFU)'),
        html: box,
        okText: tr('固定信任此证书', 'Pin Certificate'),
      });
      if (ok) {
        await api('/api/profiles/pin-cert', { profileId, sha256: sha });
        return true;
      }
      return false;
    }
    if (errMsg.startsWith('TLS_CERT_CHANGED:')) {
      const parts = errMsg.split(':');
      const box = document.createElement('div');
      const alert = document.createElement('div');
      alert.className = 'alert-box';
      alert.textContent = tr(
        '严重警告：JumpServer 的固定 HTTPS 证书指纹发生变化！连接已强制阻止。如确认服务器更换证书，请删除并重新添加配置。',
        'SECURITY BLOCK: Pinned TLS certificate has CHANGED!'
      );
      const code = document.createElement('pre');
      code.className = 'code-box mono';
      code.textContent = `Expected: ${parts[1] || ''}\nReceived: ${parts[2] || ''}`;
      box.append(alert, code);
      await showPrompt({ title: tr('安全拦截 · TLS 证书变化', 'TLS Certificate Changed'), html: box, hideOk: true });
      return false;
    }
    return null;
  }

  // ---- Profiles & Assets ----
  function switchView(view) {
    activeView = view;
    document.querySelectorAll('.tab').forEach((b) => b.classList.toggle('active', b.dataset.tab === view));
    $('paneAssets').classList.toggle('active', view === 'assets');
    $('paneTerm').classList.toggle('active', view === 'term');
    if (view === 'term') {
      const cur = activeSession();
      if (cur) setTimeout(() => { fitActiveTerm(); if (cur.term) cur.term.focus(); }, 25);
    }
  }

  function updateTabCounters() {
    $('tabTermBtn').textContent = sessions.size > 0
      ? tr(`终端 (${sessions.size})`, `Terminal (${sessions.size})`)
      : tr('终端', 'Terminal');
  }

  function renderProfileSelect() {
    const sel = $('profSel');
    const prev = sel.value;
    sel.innerHTML = '';
    if (!profiles.length) {
      sel.add(new Option(tr('暂无 JumpServer，点击 ＋ 添加', 'No JumpServer — click +'), ''));
      $('btnEdit').disabled = true;
      $('btnDel').disabled = true;
      $('btnLoad').disabled = true;
      $('assetsEmpty').style.display = 'block';
      $('assetsLive').style.display = 'none';
      return;
    }
    for (const p of profiles) {
      sel.add(new Option(`${p.name} (${p.baseUrl.replace(/^https?:\/\//, '')})`, p.id));
    }
    if (profiles.some((p) => p.id === prev)) sel.value = prev;
    $('btnEdit').disabled = false;
    $('btnDel').disabled = false;
    $('btnLoad').disabled = false;
  }

  async function refreshProfiles(autoLoad = false) {
    try {
      const res = await api('/api/profiles');
      profiles = res.profiles || [];
      renderProfileSelect();
      if (autoLoad && profiles.length > 0 && $('profSel').value) {
        void loadAssets($('profSel').value, '');
      }
    } catch (e) { toast(e.message, true); }
  }

  function renderAssets() {
    const listEl = $('assetList');
    listEl.innerHTML = '';
    const q = $('assetSearch').value.trim().toLowerCase();
    const filtered = q
      ? assets.filter((a) => `${a.hostname} ${a.ip} ${a.comment} ${a.platform}`.toLowerCase().includes(q))
      : assets;
    $('assetCount').textContent = `${filtered.length}/${assets.length}`;
    if (!filtered.length) {
      const d = document.createElement('div');
      d.className = 'empty-state';
      d.style.padding = '36px 16px';
      d.textContent = tr('暂无匹配的授权资产（可按回车在 JumpServer 服务端检索）', 'No matching assets');
      listEl.appendChild(d);
      return;
    }
    for (const a of filtered) {
      const row = document.createElement('div');
      row.className = 'asset-row';
      const info = document.createElement('div');
      info.className = 'asset-info';
      const name = document.createElement('div');
      name.className = 'asset-name';
      name.textContent = a.hostname;
      const meta = document.createElement('div');
      meta.className = 'asset-meta mono';
      const ipSpan = document.createElement('span');
      ipSpan.textContent = a.ip;
      meta.appendChild(ipSpan);
      if (a.platform) {
        const tag = document.createElement('span');
        tag.className = 'tag';
        tag.textContent = a.platform;
        meta.appendChild(tag);
      }
      if (a.comment) {
        const c = document.createElement('span');
        c.style.fontFamily = 'inherit';
        c.textContent = a.comment;
        meta.appendChild(c);
      }
      info.append(name, meta);
      const btn = document.createElement('button');
      btn.className = 'btn primary';
      btn.textContent = tr('连接', 'Connect');
      btn.onclick = () => void startAssetConnect(a);
      row.ondblclick = () => void startAssetConnect(a);
      row.append(info, btn);
      listEl.appendChild(row);
    }
  }

  async function loadAssets(profileId, search) {
    if (!profileId) return;
    $('btnLoad').disabled = true;
    try {
      const uRes = await api('/api/jms/verify', { profileId });
      currentUser = uRes.user || null;
      $('userBadge').textContent = currentUser ? `${currentUser.name || currentUser.username}` : '';
      const aRes = await api('/api/jms/assets', {
        profileId,
        search: search || '',
        userId: currentUser?.id || '',
      });
      assets = aRes.assets || [];
      $('assetsEmpty').style.display = 'none';
      $('assetsLive').style.display = 'flex';
      renderAssets();
      updateStatusBar();
      toast(tr(`已加载 ${assets.length} 台授权资产`, `Loaded ${assets.length} assets`));
    } catch (e) {
      const pinned = await handleTlsError(String(e.message || e), profileId);
      if (pinned === true) {
        await loadAssets(profileId, search);
        return;
      }
      if (pinned === null) toast(e.message, true);
    } finally {
      $('btnLoad').disabled = !profiles.length;
    }
  }

  async function startAssetConnect(asset) {
    const profileId = $('profSel').value;
    if (!profileId) return;
    try {
      const res = await api('/api/jms/system-users', {
        profileId,
        assetId: asset.id,
        userId: currentUser?.id || '',
      });
      const allUsers = res.systemUsers || [];
      const sshUsers = allUsers.filter((u) => !u.protocol || u.protocol.toLowerCase().includes('ssh'));
      const list = sshUsers.length ? sshUsers : allUsers;
      if (!list.length) return toast(tr('该资产没有可用的 SSH 系统用户权限', 'No SSH system users available'), true);
      if (list.length === 1) {
        await openTerminalTab(profileId, asset, list[0]);
        return;
      }
      // Multiple system users: let user choose cleanly
      const wrap = document.createElement('div');
      wrap.className = 'sys-list';
      const hint = document.createElement('div');
      hint.className = 'hint';
      hint.textContent = `${asset.hostname} (${asset.ip})`;
      wrap.appendChild(hint);
      let picked = null;
      const dlg = $('dlgPrompt');
      for (const u of list) {
        const b = document.createElement('button');
        b.type = 'button';
        b.className = 'btn sys-btn';
        const left = document.createElement('span');
        left.textContent = `${u.name || u.username}`;
        const right = document.createElement('span');
        right.className = 'hint mono';
        right.textContent = `${u.username || ''} · ${u.protocol}`;
        b.append(left, right);
        b.onclick = () => { picked = u; dlg.close(); };
        wrap.appendChild(b);
      }
      await showPrompt({ title: tr('选择登录系统用户', 'Select System User'), html: wrap, hideOk: true });
      if (picked) await openTerminalTab(profileId, asset, picked);
    } catch (e) { toast(e.message, true); }
  }

  // ---- Multi-Tab KoKo WSS Terminal ----
  function ensureResizeObserver() {
    if (resizeObs) return;
    resizeObs = new ResizeObserver(() => fitActiveTerm());
    resizeObs.observe($('termWrap'));
  }

  function fitActiveTerm() {
    const cur = activeSession();
    if (!cur || !cur.fitAddon || !cur.term || activeView !== 'term') return;
    try {
      cur.fitAddon.fit();
      $('termSize').textContent = `${cur.term.cols}×${cur.term.rows}`;
      if (cur.ws && cur.ws.readyState === WebSocket.OPEN) {
        cur.ws.send(JSON.stringify({ type: 'resize', cols: cur.term.cols, rows: cur.term.rows }));
      }
    } catch {}
  }

  function renderSessionTabs() {
    const bar = $('sessBar');
    bar.innerHTML = '';
    bar.classList.toggle('show', sessions.size > 0);
    for (const s of sessions.values()) {
      const tab = document.createElement('div');
      tab.className = 'sess-tab' + (s.sessionId === activeSessionId ? ' active' : '');
      tab.title = `${s.assetName} (${s.ip}) · ${s.sysUserName}`;
      const dot = document.createElement('span');
      dot.className = 'dot ' + (s.closed ? 'warn' : 'on');
      const lbl = document.createElement('span');
      lbl.className = 'lbl';
      lbl.textContent = `${s.assetName} (${s.sysUserName})`;
      const x = document.createElement('button');
      x.type = 'button';
      x.className = 'x';
      x.textContent = '×';
      x.onclick = (e) => { e.stopPropagation(); void disconnectSession(s.sessionId); };
      tab.onclick = () => { switchSession(s.sessionId); switchView('term'); };
      tab.append(dot, lbl, x);
      bar.appendChild(tab);
    }
    updateTabCounters();
  }

  function updateStatusBar() {
    const cur = activeSession();
    if (cur) {
      $('statusDot').className = 'dot ' + (cur.closed ? 'warn' : 'on');
      $('statusText').textContent = `${cur.assetName} (${cur.ip}) · ${cur.sysUserName}` + (cur.closed ? tr('（已断开）', ' (closed)') : '');
      $('termEmpty').style.display = 'none';
      $('termLive').style.display = 'flex';
    } else {
      $('statusDot').className = currentUser ? 'dot on' : 'dot';
      $('statusText').textContent = currentUser
        ? tr(`已认证 JumpServer · ${assets.length} 台资产`, `Authenticated · ${assets.length} assets`)
        : tr('未连接', 'Not connected');
      $('termSize').textContent = '';
      $('termEmpty').style.display = 'block';
      $('termLive').style.display = 'none';
    }
  }

  function switchSession(sid) {
    activeSessionId = sid && sessions.has(sid) ? sid : null;
    for (const s of sessions.values()) {
      if (s.slotEl) s.slotEl.classList.toggle('active', s.sessionId === activeSessionId);
    }
    renderSessionTabs();
    updateStatusBar();
    const cur = activeSession();
    if (cur && activeView === 'term') {
      setTimeout(() => { fitActiveTerm(); if (cur.term) cur.term.focus(); }, 20);
    }
  }

  async function pasteIntoTerm(sess) {
    if (!sess || !sess.ws || sess.ws.readyState !== WebSocket.OPEN) return;
    try {
      const text = await navigator.clipboard.readText();
      if (!text) return;
      if (text.includes('\n')) {
        const ok = await showPrompt({
          title: tr('多行粘贴警告', 'Multiline Paste Warning'),
          html: tr(`剪贴板含 ${text.split('\n').length} 行内容，粘贴到线上堡垒机可能会立即执行命令，确认粘贴？`, 'Multiline paste may execute immediately on remote server. Continue?'),
          okText: tr('确认粘贴', 'Paste'),
          danger: true,
        });
        if (!ok) return;
      }
      sess.ws.send(new TextEncoder().encode(text));
    } catch {
      toast(tr('剪贴板读取受限，请直接 Ctrl+V', 'Clipboard read blocked'), true);
    }
  }

  async function openTerminalTab(profileId, asset, sysUser) {
    try {
      const cur = activeSession();
      const cols = cur && cur.term ? cur.term.cols : 96;
      const rows = cur && cur.term ? cur.term.rows : 28;
      const res = await api('/api/jms/connect', {
        profileId,
        assetId: asset.id,
        systemUserId: sysUser.id,
        isV3Account: Boolean(sysUser.isV3Account),
        cols,
        rows,
      });
      ensureResizeObserver();
      const slotEl = document.createElement('div');
      slotEl.className = 'term-slot';
      $('termWrap').appendChild(slotEl);
      const term = new window.Terminal({
        cursorBlink: true,
        fontSize: 13,
        fontFamily: 'Consolas, "Cascadia Mono", "JetBrains Mono", monospace',
        scrollback: 3500,
        theme: termTheme(),
      });
      const fitAddon = new window.FitAddon.FitAddon();
      term.loadAddon(fitAddon);
      term.open(slotEl);

      const sess = {
        sessionId: res.sessionId,
        profileId,
        asset,
        sysUser,
        assetName: asset.hostname,
        ip: asset.ip,
        sysUserName: sysUser.username || sysUser.name,
        ws: null,
        term,
        fitAddon,
        slotEl,
        closed: false,
      };
      term.onData((d) => {
        if (sess.ws && sess.ws.readyState === WebSocket.OPEN) {
          sess.ws.send(new TextEncoder().encode(d));
        }
      });
      term.attachCustomKeyEventHandler((ev) => {
        if (ev.type === 'keydown' && ev.ctrlKey && ev.shiftKey && ev.code === 'KeyC') {
          void copyText(term.getSelection());
          return false;
        }
        if (ev.type === 'keydown' && ev.ctrlKey && ev.shiftKey && ev.code === 'KeyV') {
          void pasteIntoTerm(sess);
          return false;
        }
        return true;
      });

      const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
      const sock = new WebSocket(`${proto}//${location.host}/ws?ticket=${encodeURIComponent(res.wsTicket)}`);
      sock.binaryType = 'arraybuffer';
      sess.ws = sock;
      sock.onopen = () => {
        if (activeSessionId === sess.sessionId) {
          fitActiveTerm();
          term.focus();
        }
      };
      sock.onmessage = (ev) => {
        if (ev.data instanceof ArrayBuffer) {
          term.write(new Uint8Array(ev.data));
        } else if (typeof ev.data === 'string') {
          try {
            const msg = JSON.parse(ev.data);
            if (msg && msg.type === 'zmodem') {
              void handleZmodemEvent(sess, msg);
              return;
            }
          } catch {}
          term.write(ev.data);
        }
      };
      sock.onclose = () => {
        if (sess.ws === sock) {
          sess.ws = null;
          sess.closed = true;
          if (sessions.has(sess.sessionId)) {
            term.writeln('\r\n\x1b[33m[JumpServer session closed]\x1b[0m');
            renderSessionTabs();
            if (activeSessionId === sess.sessionId) updateStatusBar();
          }
        }
      };

      sessions.set(sess.sessionId, sess);
      switchView('term');
      switchSession(sess.sessionId);
      toast(tr(`已连接 ${sess.assetName}`, `Connected ${sess.assetName}`));
    } catch (e) { toast(e.message, true); }
  }

  let zmodemSessionId = null;
  let zmodemPromptBusy = false;

  function fmtBytes(n) {
    const v = Number(n) || 0;
    if (v < 1024) return `${v} B`;
    if (v < 1024 * 1024) return `${(v / 1024).toFixed(1)} KB`;
    return `${(v / (1024 * 1024)).toFixed(2)} MB`;
  }

  function setZBar(show, label, done, total) {
    const bar = $('zBar');
    if (!show) {
      bar.classList.remove('show');
      zmodemSessionId = null;
      return;
    }
    bar.classList.add('show');
    $('zBarLabel').textContent = label;
    const pct = total > 0 ? Math.min(100, Math.round((done * 100) / total)) : 0;
    $('zBarFill').style.width = `${pct}%`;
    $('zBarStat').textContent = total > 0 ? `${fmtBytes(done)} / ${fmtBytes(total)} (${pct}%)` : fmtBytes(done);
  }

  async function handleZmodemEvent(sess, msg) {
    const sid = sess.sessionId;
    if (msg.kind === 'download_offer') {
      if (zmodemPromptBusy) return;
      zmodemPromptBusy = true;
      try {
        const box = document.createElement('div');
        const p1 = document.createElement('div');
        p1.textContent = tr(
          `远端主机 (${sess.assetName}) 发起 ZMODEM 下载 (sz)，请确认文件名无误后选择本地保存路径：`,
          `Remote host (${sess.assetName}) offers a ZMODEM download (sz). Confirm before saving:`
        );
        const info = document.createElement('div');
        info.className = 'code-box mono';
        info.textContent = `${msg.fileName || 'download.bin'}  (${fmtBytes(msg.fileSize)})`;
        box.append(p1, info);
        const ok = await showPrompt({
          title: tr('确认 ZMODEM 下载 (sz)', 'Confirm ZMODEM Download (sz)'),
          html: box,
          okText: tr('选择保存位置', 'Choose Save Path'),
        });
        if (ok) {
          zmodemSessionId = sid;
          await api('/api/jms/zmodem/accept-download', { sessionId: sid });
        } else {
          await api('/api/jms/zmodem/cancel', { sessionId: sid });
        }
      } catch (e) {
        toast(e.message, true);
        try { await api('/api/jms/zmodem/cancel', { sessionId: sid }); } catch {}
      } finally {
        zmodemPromptBusy = false;
      }
      return;
    }
    if (msg.kind === 'upload_request') {
      if (zmodemPromptBusy) return;
      zmodemPromptBusy = true;
      try {
        const ok = await showPrompt({
          title: tr('确认 ZMODEM 上传 (rz)', 'Confirm ZMODEM Upload (rz)'),
          html: tr(
            `远端主机 (${sess.assetName}) 正在等待接收文件 (rz)。点击下方按钮选择要上传的本地文件（单文件上限 512 MB）：`,
            `Remote host (${sess.assetName}) is waiting for a file (rz). Choose a local file to upload (max 512 MB):`
          ),
          okText: tr('选择本地文件', 'Choose File'),
        });
        if (ok) {
          zmodemSessionId = sid;
          await api('/api/jms/zmodem/accept-upload', { sessionId: sid });
        } else {
          await api('/api/jms/zmodem/cancel', { sessionId: sid });
        }
      } catch (e) {
        toast(e.message, true);
        try { await api('/api/jms/zmodem/cancel', { sessionId: sid }); } catch {}
      } finally {
        zmodemPromptBusy = false;
      }
      return;
    }
    if (msg.kind === 'progress') {
      zmodemSessionId = sid;
      const prefix = msg.dir === 'upload' ? tr('上传 rz', 'Upload rz') : tr('下载 sz', 'Download sz');
      setZBar(true, `${prefix}: ${msg.fileName || ''}`, msg.done || 0, msg.total || 0);
      return;
    }
    if (msg.kind === 'complete') {
      setZBar(false);
      const act = msg.dir === 'upload' ? tr('已上传', 'Uploaded') : tr('已下载', 'Downloaded');
      toast(`${act} ${msg.fileName || ''} (${fmtBytes(msg.fileSize)})`);
      if (sess.term && activeSessionId === sid) sess.term.focus();
      return;
    }
    if (msg.kind === 'cancelled') {
      setZBar(false);
      if (msg.message) toast(msg.message, true);
      if (sess.term && activeSessionId === sid) sess.term.focus();
    }
  }

  async function disconnectSession(sid) {
    const id = sid || activeSessionId;
    const sess = id ? sessions.get(id) : null;
    if (!sess) return;
    if (zmodemSessionId === id) setZBar(false);
    sessions.delete(id);
    if (sess.ws) { try { sess.ws.close(); } catch {} sess.ws = null; }
    if (sess.term) { try { sess.term.dispose(); } catch {} sess.term = null; }
    if (sess.slotEl) { sess.slotEl.remove(); sess.slotEl = null; }
    if (activeSessionId === id) {
      const keys = Array.from(sessions.keys());
      switchSession(keys.length ? keys[keys.length - 1] : null);
    } else {
      renderSessionTabs();
    }
    try { await api('/api/jms/disconnect', { sessionId: id }); } catch {}
  }

  async function confirmSendToAgent(raw) {
    const clean = stripAnsi(raw);
    if (clean.length > 4096) return toast(tr('选区超过 4096 字符，未发送。请缩小选区或手动复制。', 'Not sent. Select up to 4096 characters or copy manually.'), true);
    if (!clean) return toast(tr('请先在终端选中要发送的日志', 'Select terminal text first'), true);
    const box = document.createElement('div');
    const warn = document.createElement('div');
    warn.className = 'hint';
    warn.textContent = tr(
      '堡垒机日志可能含敏感信息。请核对内容与面板标题中的目标终端（不会自动回车）：',
      'Review production output below for sensitive info before injecting into local agent terminal (no auto-Enter):'
    );
    const pre = document.createElement('pre');
    pre.className = 'code-box mono';
    pre.textContent = clean;
    box.append(warn, pre);
    const ok = await showPrompt({
      title: tr('确认发送到本地终端', 'Confirm Send to Agent'),
      html: box,
      okText: tr('填入终端', 'Inject'),
    });
    if (!ok) return;
    if (parent !== window && BRIDGE_TOKEN) {
      sendTerminal(clean);
    } else {
      await copyText(clean);
    }
  }

  function openProfileEditor(prof) {
    editingProfileId = prof ? prof.id : null;
    $('dlgProfTitle').textContent = prof ? tr('编辑 JumpServer', 'Edit JumpServer') : tr('添加 JumpServer', 'Add JumpServer');
    $('fName').value = prof ? prof.name : '';
    $('fUrl').value = prof ? prof.baseUrl : '';
    $('fAkId').value = prof ? prof.accessKeyId : '';
    $('fAkSec').value = '';
    $('fOrg').value = prof ? (prof.orgId || '') : '';
    const keepEl = $('keepHint');
    if (prof && prof.hasSecret) {
      keepEl.style.display = 'block';
      keepEl.textContent = tr('Secret 已由系统凭据库加密存盘；未改地址和 Key ID 时留空将保留原 Secret。', 'Secret is stored in your OS credential vault. Leave blank to keep existing secret.');
    } else {
      keepEl.style.display = 'none';
    }
    $('dlgProfile').showModal();
    $('fName').focus();
  }

  // ---- Wire Events ----
  document.querySelectorAll('.tab').forEach((b) => { b.onclick = () => switchView(b.dataset.tab); });
  $('btnBackAssets').onclick = () => switchView('assets');
  $('btnAdd').onclick = () => openProfileEditor(null);
  $('btnEmptyAdd').onclick = () => openProfileEditor(null);
  $('btnEdit').onclick = () => {
    const p = profiles.find((x) => x.id === $('profSel').value);
    if (p) openProfileEditor(p);
  };
  $('btnDel').onclick = async () => {
    const p = profiles.find((x) => x.id === $('profSel').value);
    if (!p) return;
    const relatedIds = Array.from(sessions.values())
      .filter((s) => s.profileId === p.id)
      .map((s) => s.sessionId);
    const extraWarn = relatedIds.length
      ? tr(`（将同时关闭该堡垒机下已打开的 ${relatedIds.length} 个终端会话）`, ` (will also close ${relatedIds.length} active terminal session(s))`)
      : '';
    const ok = await showPrompt({
      title: tr('删除 JumpServer 配置', 'Delete Profile'),
      html: tr(`确定删除「${p.name}」(${p.baseUrl})？${extraWarn}`, `Delete "${p.name}"?${extraWarn}`),
      okText: tr('删除', 'Delete'),
      danger: true,
    });
    if (!ok) return;
    try {
      await api('/api/profiles/delete', { id: p.id });
      for (const sid of relatedIds) {
        const sess = sessions.get(sid);
        if (!sess) continue;
        sessions.delete(sid);
        if (sess.ws) { try { sess.ws.close(); } catch {} sess.ws = null; }
        if (sess.term) { try { sess.term.dispose(); } catch {} sess.term = null; }
        if (sess.slotEl) { sess.slotEl.remove(); sess.slotEl = null; }
      }
      if (activeSessionId && !sessions.has(activeSessionId)) {
        const keys = Array.from(sessions.keys());
        switchSession(keys.length ? keys[keys.length - 1] : null);
      } else {
        renderSessionTabs();
      }
      assets = [];
      currentUser = null;
      $('userBadge').textContent = '';
      $('assetSearch').value = '';
      $('assetList').innerHTML = '';
      $('assetCount').textContent = '';
      await refreshProfiles(false);
      if (sessions.size === 0) switchView('assets');
      updateStatusBar();
      if (profiles.length > 0 && $('profSel').value) {
        void loadAssets($('profSel').value, '');
      }
      toast(tr('已删除配置并清理关联会话', 'Deleted profile and closed sessions'));
    } catch (e) { toast(e.message, true); }
  };
  $('btnLoad').onclick = () => void loadAssets($('profSel').value, $('assetSearch').value.trim());
  $('profSel').onchange = () => void loadAssets($('profSel').value, '');
  $('assetSearch').oninput = () => renderAssets();
  $('assetSearch').onkeydown = (e) => {
    if (e.key === 'Enter') void loadAssets($('profSel').value, $('assetSearch').value.trim());
  };
  $('btnSearch').onclick = () => void loadAssets($('profSel').value, $('assetSearch').value.trim());

  $('btnProfCancel').onclick = () => $('dlgProfile').close();
  $('profForm').onsubmit = async (ev) => {
    ev.preventDefault();
    const old = profiles.find((x) => x.id === editingProfileId);
    const sec = $('fAkSec').value.trim();
    const keepSecret = Boolean(old && old.hasSecret && !sec);
    try {
      const res = await api('/api/profiles/save', {
        id: editingProfileId,
        name: $('fName').value.trim(),
        baseUrl: $('fUrl').value.trim(),
        accessKeyId: $('fAkId').value.trim(),
        accessKeySecret: sec || null,
        orgId: $('fOrg').value.trim(),
        keepSecret,
      });
      $('fAkSec').value = '';
      $('dlgProfile').close();
      await refreshProfiles(false);
      if (res.profile) {
        $('profSel').value = res.profile.id;
        await loadAssets(res.profile.id, '');
      }
    } catch (e) { toast(e.message, true); }
  };

  $('btnCopySel').onclick = () => { const c = activeSession(); void copyText(c && c.term ? c.term.getSelection() : ''); };
  $('btnZCancel').onclick = async () => {
    const sid = zmodemSessionId || activeSessionId;
    if (sid) { try { await api('/api/jms/zmodem/cancel', { sessionId: sid }); } catch {} }
    setZBar(false);
  };
  $('btnSendTerm').onclick = () => { const c = activeSession(); void confirmSendToAgent(c && c.term ? c.term.getSelection() : ''); };
  $('btnClearTerm').onclick = () => { const c = activeSession(); if (c && c.term) c.term.clear(); };
  $('btnDisconnect').onclick = () => void disconnectSession(activeSessionId);
  $('btnReconnect').onclick = async () => {
    const c = activeSession();
    if (!c) return;
    const { profileId, asset, sysUser } = c;
    await disconnectSession(c.sessionId);
    await openTerminalTab(profileId, asset, sysUser);
  };

  applyLocale();
  void refreshProfiles(true);
})();
