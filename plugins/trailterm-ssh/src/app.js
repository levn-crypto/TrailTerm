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

  let hosts = [];
  const sessions = new Map(); // sessionId -> { sessionId, hostId, hostName, endpoint, username, ws, term, fitAddon, slotEl, sftpState, closed }
  let activeSessionId = null;
  let activeTab = 'ssh';
  let resizeObs = null;
  let editingHostId = null;
  let pendingKeyImport = null; // { importId, keyName }
  let previewText = '';
  let toastTimer = null;

  function activeSession() {
    return activeSessionId ? sessions.get(activeSessionId) || null : null;
  }

  function toast(msg, isErr = false) {
    const el = $('toast');
    el.textContent = msg;
    el.className = 'toast show' + (isErr ? ' err' : '');
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => el.classList.remove('show'), isErr ? 4500 : 2600);
  }

  function applyLocale() {
    document.querySelectorAll('[data-t]').forEach((el) => {
      const [zh, en] = el.dataset.t.split('|');
      el.textContent = isZh() ? zh : en;
    });
    $('sftpFilter').placeholder = tr('筛选文件名…', 'Filter files…');
    updateConnectBtn();
    updateRoBtn();
  }

  function termTheme() {
    const dark = root.dataset.theme === 'dark';
    return dark
      ? { background: '#13161b', foreground: '#e5e7eb', cursor: '#60a5fa', selectionBackground: 'rgba(59,130,246,0.35)' }
      : { background: '#faf8f3', foreground: '#1c2128', cursor: '#2563eb', selectionBackground: 'rgba(37,99,235,0.22)' };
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
      } catch (e) {
        toast(String(e.message || e), true);
      }
    }
  }

  function stripAnsiAndControl(str) {
    return str
      .replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, '')
      .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '')
      .replace(/[\x00-\x08\x0b-\x1f\x7f]/g, '')
      .trim();
  }

  function showPrompt({ title, html, inputType, inputPlaceholder, inputValue, okText, danger, hideOk }) {
    return new Promise((resolve) => {
      const dlg = $('dlgPrompt');
      $('promptTitle').textContent = title;
      $('promptBody').innerHTML = '';
      if (typeof html === 'string') {
        const p = document.createElement('div');
        p.textContent = html;
        p.style.cssText = 'font-size:12px;line-height:1.55;white-space:pre-wrap';
        $('promptBody').appendChild(p);
      } else if (html instanceof Node) {
        $('promptBody').appendChild(html);
      }
      const wrap = $('promptInputWrap');
      const inp = $('promptInput');
      if (inputType) {
        wrap.style.display = 'flex';
        inp.type = inputType;
        inp.placeholder = inputPlaceholder || '';
        inp.value = inputValue || '';
      } else {
        wrap.style.display = 'none';
        inp.value = '';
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
        inp.value = '';
        resolve(val);
      };
      okBtn.onclick = () => cleanup(inputType ? inp.value : true);
      $('btnPromptCancel').onclick = () => cleanup(null);
      dlg.oncancel = (e) => { e.preventDefault(); cleanup(null); };
      dlg.showModal();
      if (inputType) inp.focus();
    });
  }

  async function confirmSendToAgent(rawText) {
    const clean = stripAnsiAndControl(rawText);
    if (clean.length > 4096) return toast(tr('选区超过 4096 字符，未发送。请缩小选区或手动复制。', 'Not sent. Select up to 4096 characters or copy manually.'), true);
    if (!clean) return toast(tr('请先在终端选中输出内容', 'Select terminal text first'), true);
    const box = document.createElement('div');
    const warn = document.createElement('div');
    warn.className = 'hint';
    warn.textContent = tr(
      '已清理 ANSI 和控制字符。请核对内容与面板标题中的目标终端（不会自动回车）：',
      'ANSI and control characters removed. Check the text and the target in the pane title. No automatic Enter.'
    );
    const pre = document.createElement('pre');
    pre.className = 'code-box mono';
    pre.textContent = clean;
    box.append(warn, pre);
    const ok = await showPrompt({
      title: tr('确认发送到本地 Coding Agent 终端', 'Send to Local Agent Terminal'),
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

  // ---- Host Management & SSH Connection ----
  function renderHostSelector() {
    const sel = $('hostSel');
    const prev = sel.value;
    sel.innerHTML = '';
    if (!hosts.length) {
      sel.add(new Option(tr('暂无主机，请点击 ＋ 新建', 'No hosts — click + to add'), ''));
      $('btnEdit').disabled = true;
      $('btnDel').disabled = true;
      $('btnConn').disabled = true;
      return;
    }
    for (const h of hosts) {
      const label = `${h.name} (${h.username}@${h.host}:${h.port})`;
      sel.add(new Option(label, h.id));
    }
    if (hosts.some((h) => h.id === prev)) sel.value = prev;
    $('btnEdit').disabled = false;
    $('btnDel').disabled = false;
    $('btnConn').disabled = false;
    updateConnectBtn();
  }

  async function refreshHosts() {
    try {
      const data = await api('/api/hosts');
      hosts = data.hosts || [];
      renderHostSelector();
    } catch (e) {
      toast(e.message, true);
    }
  }

  function updateConnectBtn() {
    const btn = $('btnConn');
    btn.className = 'btn primary';
    btn.textContent = sessions.size > 0 ? tr('＋ 连接', '＋ Connect') : tr('连接', 'Connect');
  }

  function renderSessionTabs() {
    const bar = $('sessBar');
    bar.innerHTML = '';
    bar.classList.toggle('show', sessions.size > 0);
    for (const s of sessions.values()) {
      const tab = document.createElement('div');
      tab.className = 'sess-tab' + (s.sessionId === activeSessionId ? ' active' : '');
      tab.title = `${s.hostName} (${s.username}@${s.endpoint})`;
      const dot = document.createElement('span');
      dot.className = 'dot ' + (s.closed ? 'warn' : 'on');
      const lbl = document.createElement('span');
      lbl.className = 'lbl';
      lbl.textContent = s.hostName;
      const closeBtn = document.createElement('button');
      closeBtn.type = 'button';
      closeBtn.className = 'x';
      closeBtn.title = tr('断开此会话', 'Disconnect');
      closeBtn.textContent = '×';
      closeBtn.onclick = (e) => {
        e.stopPropagation();
        void doDisconnect(s.sessionId);
      };
      tab.onclick = () => switchSession(s.sessionId);
      tab.append(dot, lbl, closeBtn);
      bar.appendChild(tab);
    }
  }

  function fitActiveTerm() {
    const cur = activeSession();
    if (!cur || !cur.fitAddon || !cur.term || activeTab !== 'ssh') return;
    try {
      cur.fitAddon.fit();
      $('termSize').textContent = `${cur.term.cols}×${cur.term.rows}`;
      if (cur.ws && cur.ws.readyState === WebSocket.OPEN) {
        cur.ws.send(JSON.stringify({ type: 'resize', cols: cur.term.cols, rows: cur.term.rows }));
      }
    } catch {}
  }

  function switchSession(sid) {
    activeSessionId = sid && sessions.has(sid) ? sid : null;
    for (const s of sessions.values()) {
      if (s.slotEl) s.slotEl.classList.toggle('active', s.sessionId === activeSessionId);
    }
    const cur = activeSession();
    if (cur && hosts.some((h) => h.id === cur.hostId)) {
      $('hostSel').value = cur.hostId;
    }
    renderSessionTabs();
    updateStatusBar();
    updateRoBtn();
    if (cur) {
      $('sftpPath').value = cur.sftpState.path || '';
      $('sftpFilter').value = '';
      renderSftpRows();
      if (activeTab === 'ssh') {
        setTimeout(() => { fitActiveTerm(); if (cur.term) cur.term.focus(); }, 20);
      } else if (activeTab === 'sftp' && !cur.sftpState.path) {
        void loadSftpDir('');
      }
    }
  }

  function updateStatusBar() {
    const cur = activeSession();
    if (cur) {
      $('statusDot').className = 'dot ' + (cur.closed ? 'warn' : 'on');
      $('statusText').textContent = `${cur.hostName} · ${cur.username}@${cur.endpoint}` + (cur.closed ? tr('（已断开）', ' (closed)') : '');
      $('sshEmpty').style.display = 'none';
      $('sshLive').style.display = 'flex';
      $('sftpEmpty').style.display = 'none';
      $('sftpLive').style.display = 'flex';
    } else {
      $('statusDot').className = 'dot';
      $('statusText').textContent = tr('未连接', 'Disconnected');
      $('termSize').textContent = '';
      $('sshEmpty').style.display = 'block';
      $('sshLive').style.display = 'none';
      $('sftpEmpty').style.display = 'block';
      $('sftpLive').style.display = 'none';
    }
    updateConnectBtn();
  }

  function openHostEditor(host) {
    editingHostId = host ? host.id : null;
    pendingKeyImport = null;
    $('dlgHostTitle').textContent = host ? tr('编辑主机', 'Edit Host') : tr('新建主机', 'New Host');
    $('fName').value = host ? host.name : '';
    $('fHost').value = host ? host.host : '';
    $('fPort').value = host ? String(host.port) : '22';
    $('fUser').value = host ? host.username : 'root';
    $('fAuth').value = host ? host.authMethod : 'password';
    $('fPass').value = '';
    $('keyFileLabel').textContent = host && host.keyName ? host.keyName : tr('未选择', 'Not selected');
    syncAuthFields(host);
    $('dlgHost').showModal();
    $('fName').focus();
  }

  function syncAuthFields(host) {
    const isKey = $('fAuth').value === 'key';
    $('keyRow').style.display = isKey ? 'flex' : 'none';
    $('pwLabel').textContent = isKey
      ? tr('私钥口令（无口令可留空，支持粘贴）', 'Key passphrase (optional)')
      : tr('密码（支持粘贴，留空则连接时询问）', 'Password (leave blank to ask on connect)');
    const keepEl = $('keepRow');
    if (host && host.hasSecret) {
      keepEl.style.display = 'block';
      keepEl.textContent = tr(
        '已用系统凭据库加密保存；如不修改主机/用户名且留空，将保留原凭据。',
        'Credentials are stored in your OS credential vault. Leave blank to keep existing secret.'
      );
    } else {
      keepEl.style.display = 'none';
    }
  }

  function ensureResizeObserver() {
    if (resizeObs) return;
    resizeObs = new ResizeObserver(() => fitActiveTerm());
    resizeObs.observe($('termWrap'));
  }

  function mountSessionTerm(sess) {
    ensureResizeObserver();
    const slotEl = document.createElement('div');
    slotEl.className = 'term-slot';
    $('termWrap').appendChild(slotEl);
    const TerminalCtor = window.Terminal;
    const FitCtor = window.FitAddon && window.FitAddon.FitAddon;
    const term = new TerminalCtor({
      cursorBlink: true,
      fontSize: 13,
      fontFamily: 'Consolas, "Cascadia Mono", "JetBrains Mono", monospace',
      scrollback: 3500,
      theme: termTheme(),
    });
    const fitAddon = new FitCtor();
    term.loadAddon(fitAddon);
    term.open(slotEl);
    term.onData((data) => {
      if (sess.ws && sess.ws.readyState === WebSocket.OPEN) {
        sess.ws.send(new TextEncoder().encode(data));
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
    sess.slotEl = slotEl;
    sess.term = term;
    sess.fitAddon = fitAddon;
  }

  async function pasteIntoTerm(sess) {
    if (!sess || !sess.ws || sess.ws.readyState !== WebSocket.OPEN) return;
    try {
      const text = await navigator.clipboard.readText();
      if (!text) return;
      if (text.includes('\n')) {
        const ok = await showPrompt({
          title: tr('多行粘贴确认', 'Multiline Paste Warning'),
          html: tr(
            `剪贴板包含多行内容（${text.split('\n').length} 行），直接粘贴到远程终端可能会立即执行命令。确认粘贴？`,
            `Clipboard contains multiple lines and may execute immediately in SSH. Paste anyway?`
          ),
          okText: tr('确认粘贴', 'Paste'),
          danger: true,
        });
        if (!ok) return;
      }
      sess.ws.send(new TextEncoder().encode(text));
    } catch {
      toast(tr('无法读取剪贴板，请直接右键或 Ctrl+V', 'Clipboard read blocked'), true);
    }
  }

  function attachWs(sess, wsTicket) {
    if (sess.ws) { try { sess.ws.close(); } catch {} sess.ws = null; }
    if (!sess.term) mountSessionTerm(sess);
    const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    const sock = new WebSocket(`${proto}//${location.host}/ws?ticket=${encodeURIComponent(wsTicket)}`);
    sock.binaryType = 'arraybuffer';
    sess.ws = sock;
    sess.closed = false;
    sock.onopen = () => {
      if (activeSessionId === sess.sessionId) {
        fitActiveTerm();
        sess.term.focus();
      }
    };
    sock.onmessage = (ev) => {
      if (ev.data instanceof ArrayBuffer) {
        sess.term.write(new Uint8Array(ev.data));
      } else if (typeof ev.data === 'string') {
        sess.term.write(ev.data);
      }
    };
    sock.onclose = () => {
      if (sess.ws === sock) {
        sess.ws = null;
        sess.closed = true;
        if (sess.term && sessions.has(sess.sessionId)) {
          sess.term.writeln('\r\n\x1b[33m[SSH connection closed]\x1b[0m');
          renderSessionTabs();
          if (activeSessionId === sess.sessionId) updateStatusBar();
        }
      }
    };
  }

  async function doConnect(hostId, extra = {}) {
    if (!hostId) return;
    $('btnConn').disabled = true;
    try {
      const cur = activeSession();
      const cols = cur && cur.term ? cur.term.cols : 96;
      const rows = cur && cur.term ? cur.term.rows : 28;
      const res = await api('/api/ssh/connect', { hostId, cols, rows, ...extra });
      if (res.status === 'host_key_unknown') {
        const box = document.createElement('div');
        box.innerHTML = '';
        const p = document.createElement('div');
        p.style.fontSize = '12px';
        p.textContent = tr(
          `首次连接 ${res.host}:${res.port}，请核对服务器公钥指纹：`,
          `First connection to ${res.host}:${res.port}. Verify server host key:`
        );
        const code = document.createElement('pre');
        code.className = 'code-box mono';
        code.textContent = `${res.algorithm}\n${res.fingerprint}`;
        box.append(p, code);
        const ok = await showPrompt({
          title: tr('首次连接 · 主机指纹核验 (TOFU)', 'Verify Host Fingerprint (TOFU)'),
          html: box,
          okText: tr('信任并连接', 'Trust & Connect'),
        });
        if (ok) await doConnect(hostId, { ...extra, trustId: res.trust_id });
        return;
      }
      if (res.status === 'host_key_changed') {
        const box = document.createElement('div');
        const alert = document.createElement('div');
        alert.className = 'alert-box';
        alert.textContent = tr(
          `严重警告：主机 ${res.host}:${res.port} 的公钥指纹已变化！可能存在中间人攻击（MITM）或服务器重装。连接已被强制阻止。`,
          `WARNING: Host key for ${res.host}:${res.port} has CHANGED! Connection blocked.`
        );
        const code = document.createElement('pre');
        code.className = 'code-box mono';
        code.textContent = `Expected: ${res.expected_algorithm}\n${res.expected_fingerprint}\n\nReceived: ${res.received_algorithm}\n${res.received_fingerprint}`;
        box.append(alert, code);
        await showPrompt({
          title: tr('安全拦截 · 主机指纹不匹配', 'SECURITY BLOCK · Host Key Changed'),
          html: box,
          hideOk: true,
        });
        return;
      }
      if (res.status === 'connected') {
        const sess = {
          sessionId: res.session_id,
          hostId: res.host_id,
          hostName: res.host_name,
          endpoint: res.endpoint,
          username: res.username,
          ws: null,
          term: null,
          fitAddon: null,
          slotEl: null,
          closed: false,
          sftpState: { path: '', readOnly: true, entries: [] },
        };
        sessions.set(sess.sessionId, sess);
        switchSession(sess.sessionId);
        attachWs(sess, res.wsTicket);
        toast(tr(`已连接 ${sess.hostName}`, `Connected to ${sess.hostName}`));
      }
    } catch (e) {
      if (e.message === 'NEEDS_CREDENTIAL') {
        const pw = await showPrompt({
          title: tr('输入连接凭据', 'Enter Credential'),
          html: tr('此主机未保存密码，请输入本次连接密码（不会落盘保存）：', 'Enter password for this session (not saved):'),
          inputType: 'password',
          inputPlaceholder: tr('输入密码…', 'Password…'),
          okText: tr('连接', 'Connect'),
        });
        if (pw) await doConnect(hostId, { ...extra, runtimePassword: pw });
      } else {
        toast(e.message, true);
      }
    } finally {
      $('btnConn').disabled = !hosts.length;
    }
  }

  async function doDisconnect(sid) {
    const targetId = sid || activeSessionId;
    const sess = targetId ? sessions.get(targetId) : null;
    if (!sess) return;
    sessions.delete(targetId);
    if (sess.ws) { try { sess.ws.close(); } catch {} sess.ws = null; }
    if (sess.term) { try { sess.term.dispose(); } catch {} sess.term = null; }
    if (sess.slotEl) { sess.slotEl.remove(); sess.slotEl = null; }
    if (activeSessionId === targetId) {
      const keys = Array.from(sessions.keys());
      switchSession(keys.length ? keys[keys.length - 1] : null);
    } else {
      renderSessionTabs();
      updateConnectBtn();
    }
    try { await api('/api/ssh/disconnect', { sessionId: targetId }); } catch {}
    toast(tr(`已断开 ${sess.hostName}`, `Disconnected ${sess.hostName}`));
  }

  // ---- SFTP File Manager ----
  function updateRoBtn() {
    const cur = activeSession();
    const ro = cur ? cur.sftpState.readOnly : true;
    const b = $('btnRo');
    if (ro) {
      b.className = 'btn ro-on';
      b.textContent = tr('🔒 只读', '🔒 Read-Only');
    } else {
      b.className = 'btn ro-off';
      b.textContent = tr('🔓 已解锁', '🔓 Unlocked');
    }
    $('btnMkdir').disabled = !cur || ro;
    $('btnUpload').disabled = !cur || ro;
  }

  function fmtSize(n) {
    if (n < 1024) return `${n} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    if (n < 1024 * 1024 * 1024) return `${(n / 1048576).toFixed(1)} MB`;
    return `${(n / 1073741824).toFixed(2)} GB`;
  }

  function fmtTime(sec) {
    if (!sec) return '—';
    const d = new Date(sec * 1000);
    const p = (x) => String(x).padStart(2, '0');
    return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
  }

  function renderSftpRows() {
    const cur = activeSession();
    const tbody = $('sftpBody');
    tbody.innerHTML = '';
    if (!cur) return;
    const st = cur.sftpState;
    const q = $('sftpFilter').value.trim().toLowerCase();
    const list = q ? st.entries.filter((e) => e.name.toLowerCase().includes(q)) : st.entries;
    if (!list.length) {
      const trEl = document.createElement('tr');
      const td = document.createElement('td');
      td.colSpan = 5;
      td.style.cssText = 'text-align:center;padding:24px;color:var(--ink2)';
      td.textContent = tr('空目录或无匹配文件', 'Empty directory');
      trEl.appendChild(td);
      tbody.appendChild(trEl);
      return;
    }
    for (const item of list) {
      const row = document.createElement('tr');
      const tdName = document.createElement('td');
      tdName.className = 'name-cell';
      tdName.title = item.path;
      tdName.textContent = `${item.isDir ? '📁 ' : item.isSymlink ? '🔗 ' : '📄 '}${item.name}`;
      tdName.onclick = () => {
        if (item.isDir) void loadSftpDir(item.path);
        else void openPreview(item);
      };
      const tdSize = document.createElement('td');
      tdSize.className = 'mono';
      tdSize.textContent = item.isDir ? '—' : fmtSize(item.size);
      const tdPerm = document.createElement('td');
      tdPerm.className = 'mono';
      tdPerm.textContent = item.permissions;
      const tdTime = document.createElement('td');
      tdTime.className = 'mono';
      tdTime.textContent = fmtTime(item.mtime);
      const tdAct = document.createElement('td');
      const acts = document.createElement('span');
      acts.className = 'row-acts';
      if (!item.isDir) {
        const bPrev = document.createElement('button');
        bPrev.className = 'mini-btn';
        bPrev.textContent = tr('预览', 'View');
        bPrev.onclick = () => void openPreview(item);
        const bDl = document.createElement('button');
        bDl.className = 'mini-btn';
        bDl.textContent = tr('下载', 'Save');
        bDl.onclick = () => void downloadItem(item);
        acts.append(bPrev, bDl);
      }
      if (!st.readOnly) {
        const bRen = document.createElement('button');
        bRen.className = 'mini-btn';
        bRen.textContent = tr('改名', 'Rename');
        bRen.onclick = () => void renameItem(item);
        const bDel = document.createElement('button');
        bDel.className = 'mini-btn danger';
        bDel.textContent = tr('删除', 'Del');
        bDel.onclick = () => void deleteItem(item);
        acts.append(bRen, bDel);
      }
      tdAct.appendChild(acts);
      row.append(tdName, tdSize, tdPerm, tdTime, tdAct);
      tbody.appendChild(row);
    }
  }

  async function loadSftpDir(path) {
    const cur = activeSession();
    if (!cur) return;
    const sid = cur.sessionId;
    try {
      const res = await api('/api/sftp/list', { sessionId: sid, path: path || '' });
      cur.sftpState = { path: res.path, readOnly: res.readOnly, entries: res.entries || [] };
      if (activeSessionId === sid) {
        $('sftpPath').value = res.path;
        updateRoBtn();
        renderSftpRows();
      }
    } catch (e) {
      toast(e.message, true);
    }
  }

  async function openPreview(item) {
    const cur = activeSession();
    if (!cur) return;
    try {
      const res = await api('/api/sftp/preview', { sessionId: cur.sessionId, path: item.path });
      previewText = res.text || '';
      $('previewTitle').textContent = item.path + (res.truncated ? tr(' (仅显示前 256 KiB)', ' (truncated 256 KiB)') : '');
      $('previewCode').textContent = previewText;
      $('dlgPreview').showModal();
    } catch (e) {
      toast(e.message, true);
    }
  }

  async function downloadItem(item) {
    const cur = activeSession();
    if (!cur) return;
    try {
      const res = await api('/api/sftp/download', {
        sessionId: cur.sessionId,
        path: item.path,
        fileName: item.name,
      });
      if (res.cancelled) return;
      toast(tr(`下载完成 (${fmtSize(res.bytes)})`, `Downloaded (${fmtSize(res.bytes)})`));
    } catch (e) {
      toast(e.message, true);
    }
  }

  async function uploadFile(file) {
    const cur = activeSession();
    if (!cur || !file) return;
    if (cur.sftpState.readOnly) return toast(tr('请先解锁写入模式', 'Unlock write mode first'), true);
    const dir = cur.sftpState.path.replace(/\/+$/, '') || '';
    const remotePath = `${dir}/${file.name}`;
    const sid = cur.sessionId;
    const buf = await file.arrayBuffer();
    async function send(confirmId) {
      const url = `/api/sftp/upload?sessionId=${encodeURIComponent(sid)}&path=${encodeURIComponent(remotePath)}&confirmId=${encodeURIComponent(confirmId || '')}`;
      const res = await fetch(url, {
        method: 'POST',
        credentials: 'omit',
        headers: { 'X-TrailTerm-Plugin-Token': TOKEN, 'Content-Type': 'application/octet-stream' },
        body: buf,
      });
      const json = await res.json().catch(() => ({ ok: false, error: 'Upload failed' }));
      if (!res.ok || !json.ok) throw new Error(json.error || `HTTP ${res.status}`);
      return json.data;
    }
    try {
      const first = await send('');
      if (first.needsConfirm) {
        const ok = await showPrompt({
          title: tr('确认覆盖远程文件', 'Confirm Overwrite'),
          html: tr(`远程已存在 ${remotePath}，确认覆盖？（30 秒内有效）`, `Overwrite existing file ${remotePath}?`),
          okText: tr('确认覆盖', 'Overwrite'),
          danger: true,
        });
        if (!ok) return;
        await send(first.confirmId);
      }
      toast(tr(`上传成功：${file.name}`, `Uploaded: ${file.name}`));
      if (activeSessionId === sid) await loadSftpDir(cur.sftpState.path);
    } catch (e) {
      toast(e.message, true);
    }
  }

  async function renameItem(item) {
    const cur = activeSession();
    if (!cur) return;
    const next = await showPrompt({
      title: tr('重命名', 'Rename'),
      html: item.path,
      inputType: 'text',
      inputValue: item.name,
      okText: tr('重命名', 'Rename'),
    });
    if (!next || next === item.name || next.includes('/')) return;
    const parentDir = cur.sftpState.path.replace(/\/+$/, '') || '';
    try {
      await api('/api/sftp/rename', { sessionId: cur.sessionId, from: item.path, to: `${parentDir}/${next}` });
      toast(tr('重命名成功', 'Renamed'));
      if (activeSessionId === cur.sessionId) await loadSftpDir(cur.sftpState.path);
    } catch (e) { toast(e.message, true); }
  }

  async function deleteItem(item) {
    const cur = activeSession();
    if (!cur) return;
    try {
      const first = await api('/api/sftp/delete', {
        sessionId: cur.sessionId, path: item.path, isDir: item.isDir,
      });
      if (first.needsConfirm) {
        const ok = await showPrompt({
          title: tr('高危操作 · 确认删除', 'Confirm Delete'),
          html: tr(
            `确认永久删除远程${item.isDir ? '空目录' : '文件'}：\n${item.path}\n（此确认 30 秒内有效）`,
            `Permanently delete remote ${item.isDir ? 'empty folder' : 'file'}:\n${item.path}`
          ),
          okText: tr('确认删除', 'Delete'),
          danger: true,
        });
        if (!ok) return;
        await api('/api/sftp/delete', {
          sessionId: cur.sessionId, path: item.path, isDir: item.isDir, confirmId: first.confirmId,
        });
      }
      toast(tr('已删除', 'Deleted'));
      if (activeSessionId === cur.sessionId) await loadSftpDir(cur.sftpState.path);
    } catch (e) { toast(e.message, true); }
  }

  // ---- Wire Events ----
  document.querySelectorAll('.tab').forEach((btn) => {
    btn.onclick = () => {
      activeTab = btn.dataset.tab;
      document.querySelectorAll('.tab').forEach((b) => b.classList.toggle('active', b === btn));
      $('paneSsh').classList.toggle('active', activeTab === 'ssh');
      $('paneSftp').classList.toggle('active', activeTab === 'sftp');
      if (activeTab === 'ssh') {
        const cur = activeSession();
        if (cur) setTimeout(() => { fitActiveTerm(); if (cur.term) cur.term.focus(); }, 30);
      } else if (activeTab === 'sftp') {
        const cur = activeSession();
        if (cur && !cur.sftpState.path) void loadSftpDir('');
      }
    };
  });

  $('btnAdd').onclick = () => openHostEditor(null);
  $('btnEmptyAdd').onclick = () => openHostEditor(null);
  $('btnEdit').onclick = () => {
    const h = hosts.find((x) => x.id === $('hostSel').value);
    if (h) openHostEditor(h);
  };
  $('btnDel').onclick = async () => {
    const h = hosts.find((x) => x.id === $('hostSel').value);
    if (!h) return;
    const relatedIds = Array.from(sessions.values())
      .filter((s) => s.hostId === h.id)
      .map((s) => s.sessionId);
    const extraWarn = relatedIds.length
      ? tr(`（将同时断开该主机下已打开的 ${relatedIds.length} 个 SSH/SFTP 会话）`, ` (will also close ${relatedIds.length} active SSH/SFTP session(s))`)
      : '';
    const ok = await showPrompt({
      title: tr('删除主机配置', 'Delete Host'),
      html: tr(`确定删除「${h.name}」(${h.username}@${h.host}:${h.port})？${extraWarn}`, `Delete "${h.name}"?${extraWarn}`),
      okText: tr('删除', 'Delete'),
      danger: true,
    });
    if (!ok) return;
    try {
      await api('/api/hosts/delete', { id: h.id });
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
        updateConnectBtn();
      }
      await refreshHosts();
      toast(tr('已删除主机配置并清理关联会话', 'Host deleted and sessions closed'));
    } catch (e) { toast(e.message, true); }
  };
  $('btnConn').onclick = () => void doConnect($('hostSel').value);
  $('fAuth').onchange = () => syncAuthFields(hosts.find((x) => x.id === editingHostId));
  $('btnPickKey').onclick = async () => {
    try {
      const res = await api('/api/hosts/pick-key', {});
      if (res.cancelled) return;
      pendingKeyImport = { importId: res.importId, keyName: res.keyName };
      $('keyFileLabel').textContent = `${res.keyName} ✓`;
    } catch (e) { toast(e.message, true); }
  };
  $('btnHostCancel').onclick = () => $('dlgHost').close();
  async function submitHostForm(autoConnect) {
    if (!$('hostForm').reportValidity()) return;
    const old = hosts.find((x) => x.id === editingHostId);
    const pw = $('fPass').value;
    const authMethod = $('fAuth').value;
    const keepSecret = Boolean(old && old.hasSecret && !pw && !pendingKeyImport);
    try {
      const res = await api('/api/hosts/save', {
        id: editingHostId,
        name: $('fName').value.trim(),
        host: $('fHost').value.trim(),
        port: Number($('fPort').value) || 22,
        username: $('fUser').value.trim(),
        authMethod,
        password: pw || null,
        importId: pendingKeyImport ? pendingKeyImport.importId : null,
        keyName: pendingKeyImport ? pendingKeyImport.keyName : (old ? old.keyName : null),
        keepSecret,
        clearSecret: false,
      });
      $('fPass').value = '';
      $('dlgHost').close();
      await refreshHosts();
      if (res.host) {
        $('hostSel').value = res.host.id;
        if (autoConnect) {
          await doConnect(res.host.id);
          return;
        }
      }
      toast(tr('主机配置已加密保存', 'Host saved securely'));
    } catch (e) { toast(e.message, true); }
  }
  $('btnHostSaveOnly').onclick = () => void submitHostForm(false);
  $('hostForm').onsubmit = (ev) => {
    ev.preventDefault();
    void submitHostForm(true);
  };

  $('btnCopySel').onclick = () => {
    const cur = activeSession();
    void copyText(cur && cur.term ? cur.term.getSelection() : '');
  };
  $('btnSendTerm').onclick = () => {
    const cur = activeSession();
    void confirmSendToAgent(cur && cur.term ? cur.term.getSelection() : '');
  };
  $('btnClearTerm').onclick = () => {
    const cur = activeSession();
    if (cur && cur.term) cur.term.clear();
  };
  $('btnDisconnectCur').onclick = () => void doDisconnect(activeSessionId);
  $('btnReconnect').onclick = async () => {
    const cur = activeSession();
    if (!cur) return;
    const hid = cur.hostId;
    await doDisconnect(cur.sessionId);
    await doConnect(hid);
  };
  $('btnFp').onclick = async () => {
    const cur = activeSession();
    if (!cur) return;
    const h = hosts.find((x) => x.id === cur.hostId);
    if (!h) return;
    try {
      const res = await api('/api/hosts/fingerprint', { host: h.host, port: h.port });
      if (!res.trusted) return toast(tr('尚无记录的主机指纹', 'No trusted key recorded'));
      const code = document.createElement('pre');
      code.className = 'code-box mono';
      code.textContent = `${h.host}:${h.port}\n${res.algorithm}\n${res.fingerprint}`;
      const reset = await showPrompt({
        title: tr('已信任的主机指纹', 'Trusted Host Fingerprint'),
        html: code,
        okText: tr('重置信任', 'Reset Trust'),
        danger: true,
      });
      if (reset) {
        await api('/api/hosts/fingerprint/reset', {
          host: h.host, port: h.port, expectedFingerprint: res.fingerprint,
        });
        toast(tr('已重置该主机指纹，下次连接将重新核验', 'Host fingerprint reset'));
      }
    } catch (e) { toast(e.message, true); }
  };

  $('btnUpDir').onclick = () => {
    const cur = activeSession();
    if (!cur) return;
    const p = (cur.sftpState.path || '/').replace(/\/+$/, '');
    const idx = p.lastIndexOf('/');
    void loadSftpDir(idx <= 0 ? '/' : p.slice(0, idx));
  };
  $('btnGoDir').onclick = () => void loadSftpDir($('sftpPath').value.trim());
  $('sftpPath').onkeydown = (e) => { if (e.key === 'Enter') void loadSftpDir($('sftpPath').value.trim()); };
  $('btnRefreshDir').onclick = () => {
    const cur = activeSession();
    if (cur) void loadSftpDir(cur.sftpState.path);
  };
  $('sftpFilter').oninput = () => renderSftpRows();
  $('btnRo').onclick = async () => {
    const cur = activeSession();
    if (!cur) return;
    try {
      const res = await api('/api/sftp/readonly', { sessionId: cur.sessionId, readOnly: !cur.sftpState.readOnly });
      cur.sftpState.readOnly = res.readOnly;
      updateRoBtn();
      renderSftpRows();
      toast(res.readOnly ? tr('已恢复 SFTP 只读保护', 'SFTP locked read-only') : tr('已解锁 SFTP 写入（删除/覆盖仍需二次确认）', 'SFTP write unlocked'));
    } catch (e) { toast(e.message, true); }
  };
  $('btnMkdir').onclick = async () => {
    const cur = activeSession();
    if (!cur) return;
    const name = await showPrompt({
      title: tr('新建远程目录', 'New Remote Directory'),
      html: tr(`在 ${cur.sftpState.path} 下创建文件夹：`, `Create folder inside ${cur.sftpState.path}:`),
      inputType: 'text',
      inputPlaceholder: 'new_folder',
      okText: tr('创建', 'Create'),
    });
    if (!name || name.includes('/')) return;
    const base = cur.sftpState.path.replace(/\/+$/, '') || '';
    try {
      await api('/api/sftp/mkdir', { sessionId: cur.sessionId, path: `${base}/${name}` });
      toast(tr('目录已创建', 'Directory created'));
      if (activeSessionId === cur.sessionId) await loadSftpDir(cur.sftpState.path);
    } catch (e) { toast(e.message, true); }
  };
  $('btnUpload').onclick = () => $('uploadFileInp').click();
  $('uploadFileInp').onchange = (e) => {
    const f = e.target.files && e.target.files[0];
    e.target.value = '';
    if (f) void uploadFile(f);
  };
  const dropZone = $('sftpDrop');
  dropZone.ondragover = (e) => { e.preventDefault(); dropZone.classList.add('dragover'); };
  dropZone.ondragleave = () => dropZone.classList.remove('dragover');
  dropZone.ondrop = (e) => {
    e.preventDefault();
    dropZone.classList.remove('dragover');
    const f = e.dataTransfer && e.dataTransfer.files && e.dataTransfer.files[0];
    if (f) void uploadFile(f);
  };

  $('btnPrevCopy').onclick = () => void copyText(previewText);
  $('btnPrevSend').onclick = () => { $('dlgPreview').close(); void confirmSendToAgent(previewText); };
  $('btnPrevClose').onclick = () => $('dlgPreview').close();

  applyLocale();
  updateStatusBar();
  void refreshHosts();
})();
