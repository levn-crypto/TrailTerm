const params = new URLSearchParams(location.search);
const hash = new URLSearchParams(location.hash.replace(/^#/, ""));
const API_TOKEN = params.get("token") || "";
const BRIDGE_TOKEN = hash.get("bridge") || "";
/* TERMINAL_DELIVERY */
const HOST_ORIGINS = ["http://tauri.localhost", "https://tauri.localhost", "http://127.0.0.1:1420"];
const trDelivery = (zh, en) => (hash.get("locale") || "zh").startsWith("zh") ? zh : en;
const sendTerminal = createTerminalDelivery(BRIDGE_TOKEN, HOST_ORIGINS, showToast, trDelivery);
if (hash.get("theme")) document.documentElement.dataset.theme = hash.get("theme");
history.replaceState(null, "", "/");

window.addEventListener("message", (ev) => {
  if (window.parent === window || ev.source !== window.parent || !HOST_ORIGINS.includes(ev.origin)) return;
  if (ev.data && ev.data.type === "trailterm:host-state" && ev.data.theme) {
    document.documentElement.dataset.theme = ev.data.theme;
  }
});
for (const origin of HOST_ORIGINS) window.parent.postMessage({ type: "trailterm:ready", bridgeToken: BRIDGE_TOKEN }, origin);

const ENGINES = [
  { id: "mysql", label: "MySQL", port: 3306, kind: "sql" },
  { id: "postgres", label: "PostgreSQL", port: 5432, kind: "sql" },
  { id: "sqlite", label: "SQLite", port: 0, kind: "sql" },
  { id: "redis", label: "Redis", port: 6379, kind: "redis" },
  { id: "qdrant", label: "Qdrant", port: 6333, kind: "vector" },
  { id: "milvus", label: "Milvus", port: 19530, kind: "vector" },
  { id: "chroma", label: "Chroma", port: 8000, kind: "vector" },
];

const state = {
  connections: [],
  activeId: "",
  sideCollapsed: false,
  sideWidth: 206,
  sqlHeight: 175,
  ddlHeight: 200,
  loading: false,
  filter: "",
  // SQL
  databases: [],
  activeDb: "",
  tables: [],
  selectedTable: null,
  sqlTab: "data", // "data" | "sql" | "struct" | "ddl"
  sqlText: "",
  sqlHistory: [],
  sqlPage: 0,
  tableRes: null,
  sqlRes: null,
  ddlLoading: false,
  selectedCell: null,
  // Redis
  redisPattern: "*",
  redisCursor: "0",
  redisKeys: [],
  redisKeyDetail: null,
  redisCmd: "INFO server",
  redisExecRes: null,
  // Vector
  collections: [],
  selectedCol: "",
  points: [],
  vecQuery: "",
  vecTopK: 10,
  // Modals
  modal: null,
  confirm: null,
  cellModal: null,
};

let toastTimer = null;
function showToast(msg, isErr = false) {
  const el = document.getElementById("toast");
  if (!el || !msg) return;
  el.textContent = msg;
  el.className = `toast on${isErr ? " err" : ""}`;
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { el.className = "toast"; }, isErr ? 4500 : 1800);
}

function setLoading(on) {
  state.loading = on;
  const bar = document.getElementById("loadBar");
  if (bar) bar.classList.toggle("on", on);
}

function esc(s) {
  return String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;","'":"&#39;" }[c]));
}

async function api(method, path, body) {
  const resp = await fetch(path, {
    method,
    headers: { "X-TrailTerm-Token": API_TOKEN, ...(body !== undefined ? { "Content-Type": "application/json" } : {}) },
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  const data = await resp.json().catch(() => ({}));
  if (!resp.ok) throw new Error(data.error || `HTTP ${resp.status}`);
  return data;
}

async function copyText(text, label = "已复制到剪贴板", btnEl = null) {
  if (!text) return;
  let ok = false;
  try {
    await api("POST", "/api/clipboard/copy", { text });
    ok = true;
  } catch {
    try {
      await navigator.clipboard.writeText(text);
      ok = true;
    } catch {
      try {
        const ta = document.createElement("textarea");
        ta.value = text;
        ta.style.cssText = "position:fixed;left:-9999px;top:0;opacity:0";
        document.body.appendChild(ta);
        ta.focus(); ta.select();
        ok = document.execCommand("copy");
        document.body.removeChild(ta);
      } catch {}
    }
  }
  if (ok) {
    showToast(label, false);
    if (btnEl) {
      const orig = btnEl.textContent;
      btnEl.textContent = "✓ 已复制";
      setTimeout(() => { if (btnEl.isConnected) btnEl.textContent = orig; }, 1400);
    }
  } else {
    showToast("复制失败，请手动选中后按 Ctrl+C", true);
  }
}

function activeConn() { return state.connections.find((c) => c.id === state.activeId) || null; }
function engineKind(eng) { return (ENGINES.find((e) => e.id === eng) || {}).kind || "sql"; }

async function loadConnections(selectId) {
  try {
    const data = await api("GET", "/api/connections");
    state.connections = data.connections || [];
    if (selectId && state.connections.some((c) => c.id === selectId)) state.activeId = selectId;
    else if (!state.connections.some((c) => c.id === state.activeId)) state.activeId = state.connections[0]?.id || "";
    render();
    if (state.activeId) await refreshActive();
  } catch (e) { showToast(e.message, true); }
}

async function refreshActive() {
  const conn = activeConn(); if (!conn) return;
  setLoading(true);
  try {
    const kind = engineKind(conn.engine);
    if (kind === "sql") {
      const data = await api("POST", "/api/sql/schema", { connectionId: conn.id, database: state.activeDb || undefined });
      state.databases = data.databases || [];
      state.activeDb = data.activeDatabase || state.activeDb || "";
      state.tables = data.tables || [];
      if (state.selectedTable && !state.tables.some((t) => t.name === state.selectedTable.name && t.schema === state.selectedTable.schema)) {
        state.selectedTable = null; state.tableRes = null; state.selectedCell = null;
      }
    } else if (kind === "redis") {
      await scanRedis("0");
    } else {
      const data = await api("POST", "/api/vector/collections", { connectionId: conn.id });
      state.collections = data.collections || [];
      if (state.selectedCol && !state.collections.some((c) => c.name === state.selectedCol)) {
        state.selectedCol = ""; state.points = [];
      }
    }
  } catch (e) { showToast(e.message, true); }
  finally { setLoading(false); render(); }
}

async function loadTableDdl() {
  const conn = activeConn(); const tbl = state.selectedTable;
  if (!conn || !tbl || tbl.ddl) return;
  state.ddlLoading = true; setLoading(true); render();
  try {
    const data = await api("POST", "/api/sql/ddl", { connectionId: conn.id, schema: tbl.schema, table: tbl.name });
    tbl.ddl = data.ddl || "";
  } catch (e) { showToast(e.message, true); }
  finally { state.ddlLoading = false; setLoading(false); render(); }
}

async function browseSelectedTable() {
  const conn = activeConn(); const tbl = state.selectedTable;
  if (!conn || !tbl) return;
  setLoading(true);
  try {
    state.selectedCell = null;
    state.tableRes = await api("POST", "/api/sql/browse", {
      connectionId: conn.id, schema: tbl.schema, table: tbl.name, limit: 100, offset: state.sqlPage * 100,
    });
  } catch (e) { showToast(e.message, true); }
  finally { setLoading(false); render(); }
}

async function runSql(confirmed = false) {
  const conn = activeConn();
  const q = state.sqlText.trim();
  if (!conn || !q) return;
  setLoading(true);
  try {
    const res = await api("POST", "/api/sql/query", {
      connectionId: conn.id, sql: q, database: state.activeDb || undefined, confirmed,
    });
    if (res.requiresConfirm) {
      state.confirm = { reason: res.confirmReason || "确认执行此高危 SQL？", onConfirm: () => runSql(true) };
      renderModalsOnly();
    } else {
      state.selectedCell = null;
      state.sqlRes = res;
      state.sqlHistory = [q, ...state.sqlHistory.filter((x) => x !== q)].slice(0, 12);
      render();
    }
  } catch (e) { showToast(e.message, true); }
  finally { setLoading(false); }
}

async function scanRedis(cursor = "0") {
  const conn = activeConn(); if (!conn) return;
  setLoading(true);
  try {
    const data = await api("POST", "/api/redis/scan", {
      connectionId: conn.id, pattern: state.redisPattern || "*", cursor, count: 80,
    });
    state.redisCursor = data.cursor || "0";
    state.redisKeys = data.keys || [];
  } catch (e) { showToast(e.message, true); }
  finally { setLoading(false); render(); }
}

async function inspectRedisKey(key) {
  const conn = activeConn(); if (!conn) return;
  setLoading(true);
  try {
    state.redisKeyDetail = await api("POST", "/api/redis/key", { connectionId: conn.id, key });
  } catch (e) { showToast(e.message, true); }
  finally { setLoading(false); render(); }
}

async function execRedis(confirmed = false) {
  const conn = activeConn(); if (!conn || !state.redisCmd.trim()) return;
  setLoading(true);
  try {
    const res = await api("POST", "/api/redis/exec", { connectionId: conn.id, command: state.redisCmd, confirmed });
    if (res.requiresConfirm) {
      state.confirm = { reason: res.confirmReason || "确认执行此高危 Redis 命令？", onConfirm: () => execRedis(true) };
      renderModalsOnly();
    } else { state.redisExecRes = res; render(); }
  } catch (e) { showToast(e.message, true); }
  finally { setLoading(false); }
}

async function browseVectorCol() {
  const conn = activeConn(); if (!conn || !state.selectedCol) return;
  setLoading(true);
  try {
    const data = await api("POST", "/api/vector/browse", { connectionId: conn.id, collection: state.selectedCol, limit: 30 });
    state.points = data.points || [];
  } catch (e) { showToast(e.message, true); }
  finally { setLoading(false); render(); }
}

async function searchVector() {
  const conn = activeConn(); if (!conn || !state.selectedCol) return;
  let vec;
  try {
    const parsed = JSON.parse(state.vecQuery.trim());
    if (!Array.isArray(parsed) || !parsed.length) throw new Error("请输入合法 JSON 浮点数组，如 [0.12, -0.34, ...]");
    vec = parsed.map(Number);
  } catch (e) { showToast(e.message, true); return; }
  setLoading(true);
  try {
    const data = await api("POST", "/api/vector/search", {
      connectionId: conn.id, collection: state.selectedCol, vector: vec, limit: Number(state.vecTopK) || 10,
    });
    state.points = data.points || [];
    showToast(`已返回 Top ${state.points.length} 相似向量`);
  } catch (e) { showToast(e.message, true); }
  finally { setLoading(false); render(); }
}

async function sendSchemaToTerminal() {
  const conn = activeConn(); if (!conn) return;
  const kind = engineKind(conn.engine);
  let text = "";
  if (kind === "sql" && state.selectedTable) {
    const t = state.selectedTable;
    if (!t.ddl) {
      setLoading(true);
      try {
        const data = await api("POST", "/api/sql/ddl", { connectionId: conn.id, schema: t.schema, table: t.name });
        t.ddl = data.ddl || "";
      } catch (e) { showToast(e.message, true); return; }
      finally { setLoading(false); }
    }
    if (activeConn()?.id !== conn.id || state.selectedTable !== t) {
      return showToast(trDelivery("连接或表已变更，未发送", "Connection or table changed. Nothing sent."), true);
    }
    const raw = t.ddl || "";
    if (raw.length > 4096) {
      state.sqlTab = "ddl";
      render();
      return showToast(trDelivery("DDL 超过 4096 字符，未发送。点击「复制 DDL」复制完整内容。", "DDL exceeds 4096 characters. Not sent. Use Copy DDL for the full text."), true);
    }
    if (raw.trim()) text = raw;
    else text = `[${conn.engine.toUpperCase()} Table ${t.schema}.${t.name}] columns: ${(t.columns || []).map((c) => `${c.name}:${c.dataType}`).join(", ")}`;
  } else if (kind === "vector" && state.selectedCol) {
    const c = state.collections.find((x) => x.name === state.selectedCol);
    const sampleKeys = state.points[0]?.payload && typeof state.points[0].payload === "object"
      ? Object.keys(state.points[0].payload).join(", ") : "";
    text = `[${conn.engine.toUpperCase()} Collection ${state.selectedCol}] dim=${c?.dimension ?? "?"} dist=${c?.distance ?? "?"} payloadKeys=[${sampleKeys}]`;
  } else if (kind === "redis" && state.redisKeyDetail) {
    text = `[REDIS Key ${state.redisKeyDetail.key}] type=${state.redisKeyDetail.type} ttl=${state.redisKeyDetail.ttl}`;
  } else { showToast("请先在左侧选择一张表、集合或 Key", true); return; }
  sendTerminal(text);
}

function renderGrid(res, pageOffset) {
  if (!res) return `<div class="empty">点击左侧表名浏览数据，或切到「SQL」页签编写查询</div>`;
  if (!res.columns || !res.columns.length) {
    return `<div class="pad-wrap"><div class="card">执行完成 · 影响行数：<strong>${res.affectedRows ?? 0}</strong>（${res.elapsedMs} ms）</div></div>`;
  }
  const head = `<thead><tr><th class="rn">#</th>${res.columns.map((c) => `<th>${esc(c)}</th>`).join("")}</tr></thead>`;
  const body = `<tbody>` + res.rows.map((r, ri) => {
    const cells = r.map((v, ci) => {
      if (v === null) return `<td class="null-v" data-r="${ri}" data-c="${ci}">NULL</td>`;
      const s = typeof v === "object" ? JSON.stringify(v) : String(v);
      return `<td data-r="${ri}" data-c="${ci}" title="${esc(s)}">${esc(s)}</td>`;
    }).join("");
    return `<tr><td class="rn">${pageOffset + ri + 1}</td>${cells}</tr>`;
  }).join("") + `</tbody>`;
  return `<div class="grid-wrap"><table class="grid">${head}${body}</table></div>`;
}

function activeSqlRes() {
  return state.sqlTab === "sql" ? state.sqlRes : state.tableRes;
}

function renderSqlMain(conn) {
  const res = activeSqlRes();
  const tbl = state.selectedTable;
  const tab = state.sqlTab;
  const vecHint = tbl?.vectorColumns?.length
    ? `<button id="btnVecSql" class="pill vec" title="生成向量相似度查询">vec: ${esc(tbl.vectorColumns.join(","))}</button>` : "";
  const rightAct = tab === "data" && tbl
    ? `<button id="btnPrevPage" ${state.sqlPage <= 0 ? "disabled" : ""}>‹ 上页</button><span style="font-size:11px;color:var(--muted)">第 ${state.sqlPage + 1} 页</span><button id="btnNextPage" ${(state.tableRes?.rows?.length ?? 0) < 100 ? "disabled" : ""}>下页 ›</button>`
    : tab === "ddl" && tbl
      ? `<button id="btnCopyDdl" class="primary" ${!tbl.ddl ? "disabled" : ""}>复制 DDL</button>`
      : "";
  const subbar = `<div class="subbar">
    <div class="row">
      <div class="tabs">
        <button class="tab ${tab === "data" ? "active" : ""}" data-sqltab="data">数据</button>
        <button class="tab ${tab === "sql" ? "active" : ""}" data-sqltab="sql">SQL</button>
        <button class="tab ${tab === "struct" ? "active" : ""}" data-sqltab="struct">结构</button>
        <button class="tab ${tab === "ddl" ? "active" : ""}" data-sqltab="ddl">DDL</button>
      </div>
      ${vecHint}
    </div>
    <div class="row">${rightAct}</div>
    <div id="loadBar" class="load-bar ${state.loading ? "on" : ""}"></div>
  </div>`;

  let bodyHtml = "";
  if (tab === "sql") {
    const histSel = state.sqlHistory.length
      ? `<select id="sqlHist"><option value="">最近执行 (${state.sqlHistory.length})…</option>${state.sqlHistory.map((h, i) => `<option value="${i}">${esc(h.replace(/\s+/g, " ").slice(0, 64))}</option>`).join("")}</select>` : "";
    bodyHtml = `
      <div class="sql-pane" id="sqlPane" style="height:${state.sqlHeight}px">
        <textarea id="sqlInput" spellcheck="false" placeholder="输入 SQL 语句，按 Ctrl+Enter 执行…&#10;例如：SELECT * FROM ${tbl ? esc(tbl.name) : "your_table"} LIMIT 50;">${esc(state.sqlText)}</textarea>
        <div class="sql-tools">
          <button id="btnRunSql" class="primary">▶ 执行 (Ctrl+Enter)</button>
          <button id="btnClearSql">清空</button>
          ${histSel}
        </div>
      </div>
      <div class="h-split" id="sqlSplit" title="拖动调节 SQL 编辑区高度"></div>
      ${state.sqlRes ? renderGrid(state.sqlRes, 0) : `<div class="empty">暂无查询结果</div>`}`;
  } else if (tab === "struct") {
    if (!tbl) {
      bodyHtml = `<div class="empty">请先在左侧选择一张数据表，查看字段结构</div>`;
    } else {
      bodyHtml = `<div class="grid-wrap"><table class="grid"><thead><tr><th class="rn">#</th><th>列名</th><th>类型</th><th>可空</th><th>键</th></tr></thead><tbody>` +
        (tbl.columns || []).map((c, i) => `<tr><td class="rn">${i + 1}</td><td>${esc(c.name)}</td><td>${esc(c.dataType)}</td><td>${c.nullable ? "YES" : "NO"}</td><td>${esc(c.key)}</td></tr>`).join("") +
        `</tbody></table></div>`;
    }
  } else if (tab === "ddl") {
    if (!tbl) {
      bodyHtml = `<div class="empty">请先在左侧选择一张数据表，查看建表 DDL</div>`;
    } else {
      bodyHtml = `<pre class="ddl-pre">${state.ddlLoading ? "正在加载 DDL…" : esc(tbl.ddl || "（无 DDL 信息）")}</pre>`;
    }
  } else {
    bodyHtml = renderGrid(state.tableRes, state.sqlPage * 100);
  }
  const cellBar = `<div id="cellBar" class="cell-bar"><span class="pill" id="cellCol"></span><code id="cellVal"></code><button id="btnViewCell">查看</button><button id="btnCopyCell">复制</button></div>`;
  const footLeft = (tab === "data" || tab === "sql")
    ? (res ? `${res.rows?.length ?? 0} 行 · ${res.elapsedMs} ms${res.truncated ? "（上限 500 行）" : ""}` : "就绪")
    : (tbl ? `${tbl.columns?.length ?? 0} 列` : "就绪");
  return `${subbar}${bodyHtml}${cellBar}
    <div class="foot"><span>${footLeft}</span><span>${esc(conn.engine.toUpperCase())}${tbl ? ` · ${esc(tbl.schema)}.${esc(tbl.name)}` : ""}</span></div>`;
}

function renderRedisMain() {
  const d = state.redisKeyDetail;
  let valHtml = `<div class="empty">点击左侧 Redis Key 查看值，或在下方执行命令</div>`;
  if (d) {
    let pretty = typeof d.value === "string" ? d.value : JSON.stringify(d.value, null, 2);
    if (typeof d.value === "string") { try { pretty = JSON.stringify(JSON.parse(d.value), null, 2); } catch {} }
    valHtml = `<div class="card"><div class="row" style="justify-content:space-between"><strong style="font-family:var(--mono)">${esc(d.key)}</strong><div class="row"><span class="pill">${esc(d.type)} · TTL ${d.ttl}s</span><button id="btnCopyRedisVal">复制</button></div></div><pre>${esc(pretty)}</pre></div>`;
  }
  const execHtml = state.redisExecRes ? `<div class="card"><div style="font-size:11px;color:var(--muted)">命令结果 (${state.redisExecRes.elapsedMs} ms)</div><pre>${esc(JSON.stringify(state.redisExecRes.result, null, 2))}</pre></div>` : "";
  return `<div class="subbar"><strong style="font-size:12px">Redis 键值浏览器</strong><div id="loadBar" class="load-bar ${state.loading ? "on" : ""}"></div></div>
    <div class="pad-wrap">${valHtml}${execHtml}</div>
    <div class="sql-tools" style="border-top:1px solid var(--line);padding:7px 10px"><input id="redisCmd" style="flex:1;height:28px;font-family:var(--mono)" value="${esc(state.redisCmd)}" placeholder="例如: GET user:1 / HGETALL session:1 / INFO" /><button id="btnExecRedis" class="primary">执行</button></div>`;
}

function renderVectorMain(conn) {
  const pts = state.points || [];
  const cards = pts.length ? pts.map((p) => `
    <div class="card">
      <div class="row" style="justify-content:space-between;flex-wrap:wrap">
        <strong style="font-family:var(--mono)">ID: ${esc(p.id)}</strong>
        <div class="row">${p.score != null ? `<span class="pill vec">score: ${Number(p.score).toFixed(4)}</span>` : ""}${p.vectorDim ? `<span class="pill">${p.vectorDim}d</span>` : ""}</div>
      </div>
      ${p.vectorPreview ? `<div style="font:10.5px var(--mono);color:var(--muted);margin-top:4px">[${p.vectorPreview.map((x) => Number(x).toFixed(4)).join(", ")}${p.vectorDim > p.vectorPreview.length ? ", …" : ""}]</div>` : ""}
      <pre>${esc(JSON.stringify(p.payload, null, 2))}</pre>
    </div>`).join("") : `<div class="empty">点击左侧集合浏览向量记录，或在上方输入查询向量做 Top-K 相似度检索</div>`;
  return `<div class="subbar"><strong style="font-size:12px">${esc(conn.engine.toUpperCase())} 向量检索</strong><div id="loadBar" class="load-bar ${state.loading ? "on" : ""}"></div></div>
    <div class="sql-tools" style="padding:7px 10px;border-top:0;border-bottom:1px solid var(--line)"><input id="vecQuery" style="flex:1;height:28px;font-family:var(--mono)" value="${esc(state.vecQuery)}" placeholder="输入查询向量 JSON 数组，如 [0.01, -0.23, …]" /><input id="vecTopK" type="number" min="1" max="100" style="width:58px;height:28px" value="${esc(state.vecTopK)}" title="Top K" /><button id="btnSearchVec" class="primary">检索</button><button id="btnScrollVec">浏览</button></div>
    <div class="pad-wrap">${cards}</div>
    <div class="foot"><span>${pts.length} 条向量记录</span><span>${esc(conn.engine.toUpperCase())} · ${esc(state.selectedCol)}</span></div>`;
}

function renderSidebarItems(conn) {
  const kind = engineKind(conn.engine);
  const f = state.filter.trim().toLowerCase();
  if (kind === "sql") {
    const items = state.tables.filter((t) => !f || t.name.toLowerCase().includes(f));
    return items.length ? items.map((t) => {
      const idx = state.tables.indexOf(t);
      const act = state.selectedTable?.name === t.name && state.selectedTable?.schema === t.schema ? "active" : "";
      return `<div class="side-item ${act}" data-tbl="${idx}"><span class="name" title="${esc(t.schema)}.${esc(t.name)}">${esc(t.name)}</span>${t.vectorColumns?.length ? `<span class="pill vec">vec</span>` : `<span class="meta">${t.columns?.length || 0}</span>`}</div>`;
    }).join("") : `<div class="empty" style="padding:18px 8px">暂无匹配数据表</div>`;
  }
  if (kind === "redis") {
    return (state.redisKeys.length ? state.redisKeys.map((k) => `<div class="side-item ${state.redisKeyDetail?.key === k.key ? "active" : ""}" data-rkey="${esc(k.key)}"><span class="name" title="${esc(k.key)}">${esc(k.key)}</span><span class="meta">${esc(k.keyType)}</span></div>`).join("") : `<div class="empty" style="padding:18px 8px">无匹配 Key</div>`) +
      (state.redisCursor && state.redisCursor !== "0" ? `<button id="btnScanNext" style="margin:6px">加载下一批</button>` : "");
  }
  const cols = state.collections.filter((c) => !f || c.name.toLowerCase().includes(f));
  return cols.length ? cols.map((c) => `<div class="side-item ${state.selectedCol === c.name ? "active" : ""}" data-vcol="${esc(c.name)}"><span class="name" title="${esc(c.name)}">${esc(c.name)}</span><span class="meta">${c.dimension ? `${c.dimension}d` : ""}${c.pointsCount != null ? `·${c.pointsCount}` : ""}</span></div>`).join("") : `<div class="empty" style="padding:18px 8px">暂无向量集合</div>`;
}

function renderSidebar(conn) {
  const kind = engineKind(conn.engine);
  const cls = `side ${state.sideCollapsed ? "collapsed" : ""}`;
  const st = `style="width:${state.sideWidth}px"`;
  if (kind === "redis") {
    return `<div class="${cls}" id="sidePane" ${st}><div class="side-head"><input id="redisPat" value="${esc(state.redisPattern)}" placeholder="SCAN 匹配 (user:*)" /><button id="btnScan">搜</button></div><div class="side-list" id="sideList">${renderSidebarItems(conn)}</div></div>`;
  }
  const dbSel = kind === "sql" && state.databases.length > 0
    ? `<div class="side-head"><select id="dbSel">${state.databases.map((d) => `<option value="${esc(d)}" ${d === state.activeDb ? "selected" : ""}>🗄 ${esc(d)}</option>`).join("")}</select></div>` : "";
  const countTxt = kind === "sql" ? `共 ${state.tables.length} 张表` : `共 ${state.collections.length} 个集合`;
  return `<div class="${cls}" id="sidePane" ${st}>${dbSel}<div class="side-head"><input id="sideFilter" value="${esc(state.filter)}" placeholder="${kind === "sql" ? "筛选表名…" : "筛选集合…"}" /></div><div class="side-meta"><span id="sideCount">${countTxt}</span></div><div class="side-list" id="sideList">${renderSidebarItems(conn)}</div></div>`;
}

function openConnModal(existing) {
  const form = existing ? { ...existing, secret: "", clearSecret: false } : {
    id: "", name: "", engine: "mysql", host: "127.0.0.1", port: 3306,
    username: "root", database: "", filePath: "", baseUrl: "", readOnly: true, secret: "", clearSecret: false,
  };
  state.modal = { form, testing: false, testMsg: "", testErr: "" };
  renderModalsOnly();
}

function renderModalsOnly() {
  let html = "";
  if (state.modal) {
    const f = state.modal.form;
    const isSqlite = f.engine === "sqlite";
    const isVec = engineKind(f.engine) === "vector";
    html += `<div class="modal-bg"><div class="modal">
      <h3>${f.id ? "编辑数据库连接" : "新建数据库连接"}</h3>
      <div class="engines">${ENGINES.map((e) => `<button type="button" class="eng-btn ${f.engine === e.id ? "active" : ""}" data-eng="${e.id}">${e.label}</button>`).join("")}</div>
      <div class="field"><label>连接名称</label><input id="mName" value="${esc(f.name)}" placeholder="例如：本地业务库 / RAG Qdrant" /></div>
      ${isSqlite ? `<div class="field"><label>SQLite 文件路径</label><input id="mFile" value="${esc(f.filePath)}" placeholder="例如：D:\\project\\app.db" /></div>` :
        isVec ? `<div class="field"><label>服务地址 (HTTP / HTTPS)</label><input id="mUrl" value="${esc(f.baseUrl)}" placeholder="例如：http://127.0.0.1:${ENGINES.find((x)=>x.id===f.engine)?.port}" /></div>
          <div class="grid2"><div class="field"><label>数据库/Tenant (可选)</label><input id="mDb" value="${esc(f.database)}" placeholder="default" /></div><div class="field"><label>用户名 (Milvus 可选)</label><input id="mUser" value="${esc(f.username)}" placeholder="留空直传 Token" /></div></div>` :
        `<div class="grid2"><div class="field"><label>主机 Host</label><input id="mHost" value="${esc(f.host)}" placeholder="127.0.0.1" /></div><div class="field"><label>端口 Port</label><input id="mPort" type="number" value="${esc(f.port)}" /></div></div>
         <div class="grid2"><div class="field"><label>用户名</label><input id="mUser" value="${esc(f.username)}" placeholder="${f.engine === "redis" ? "可选 (Redis 6+)" : "root / postgres"}" /></div><div class="field"><label>${f.engine === "redis" ? "DB 编号 (0-15)" : f.engine === "mysql" ? "默认库 (可选，留空列全部)" : "数据库名 (可选)"}</label><input id="mDb" value="${esc(f.database)}" placeholder="${f.engine === "redis" ? "0" : "留空即可"}" /></div></div>`}
      ${!isSqlite ? `<div class="field"><label>${isVec ? "API Key / Token (DPAPI 加密)" : "密码 (DPAPI 加密)"}</label><input id="mSec" type="password" value="${esc(f.secret)}" placeholder="${f.hasSecret ? "已安全保存（留空不变）" : "留空表示无密码"}" /></div>` : ""}
      <label class="row" style="font-size:12px;cursor:pointer"><input id="mRo" type="checkbox" ${f.readOnly ? "checked" : ""} /> 🔒 默认只读保护（推荐，后端拦截写入与删库）</label>
      ${state.modal.testErr ? `<div style="padding:6px 9px;border-radius:6px;background:rgba(220,38,38,.1);color:var(--red);font-size:12px">${esc(state.modal.testErr)}</div>` : ""}
      ${state.modal.testMsg ? `<div style="padding:6px 9px;border-radius:6px;background:rgba(22,163,74,.1);color:var(--green);font-size:12px">${esc(state.modal.testMsg)}</div>` : ""}
      <div class="row" style="justify-content:flex-end;margin-top:2px">
        <button id="mTest" ${state.modal.testing ? "disabled" : ""}>${state.modal.testing ? "测试中…" : "测试连接"}</button>
        <button id="mCancel">取消</button>
        <button id="mSave" class="primary">保存</button>
      </div>
    </div></div>`;
  }
  if (state.confirm) {
    html += `<div class="modal-bg"><div class="modal"><h3>⚠️ 高危操作二次确认</h3><div style="font-size:12.5px;line-height:1.6">${esc(state.confirm.reason)}</div><div class="row" style="justify-content:flex-end"><button id="cCancel">取消</button><button id="cOk" class="danger">确认执行</button></div></div></div>`;
  }
  if (state.cellModal) {
    let txt = state.cellModal.text;
    try { txt = JSON.stringify(JSON.parse(txt), null, 2); } catch {}
    html += `<div class="modal-bg"><div class="modal"><h3>字段值：${esc(state.cellModal.col)}</h3><pre style="max-height:55vh">${esc(txt)}</pre><div class="row" style="justify-content:flex-end"><button id="cmCopy">复制</button><button id="cmClose" class="primary">关闭</button></div></div></div>`;
  }
  document.getElementById("modalRoot").innerHTML = html;
  bindModalEvents();
}

function render() {
  const prevGrid = document.querySelector(".grid-wrap");
  const prevSide = document.getElementById("sideList");
  const gridScroll = prevGrid ? { top: prevGrid.scrollTop, left: prevGrid.scrollLeft } : null;
  const sideScrollTop = prevSide ? prevSide.scrollTop : 0;
  const activeEl = document.activeElement;
  const focusSnap = activeEl && activeEl.id && (activeEl.tagName === "INPUT" || activeEl.tagName === "TEXTAREA")
    ? { id: activeEl.id, start: activeEl.selectionStart, end: activeEl.selectionEnd } : null;

  const conn = activeConn();
  const topbar = `<div class="topbar">
    ${conn ? `<button id="btnSide" class="icon ghost" title="收起/展开左侧栏">☰</button>` : ""}
    <select id="connSel">${state.connections.length ? state.connections.map((c) => `<option value="${esc(c.id)}" ${c.id === state.activeId ? "selected" : ""}>[${esc(c.engine.toUpperCase())}] ${esc(c.name)}</option>`).join("") : `<option value="">未添加连接</option>`}</select>
    <button id="btnNew" class="icon primary" title="新建连接">+</button>
    ${conn ? `<button id="btnEdit" class="icon" title="编辑连接">✎</button><button id="btnDel" class="icon danger" title="删除连接">✕</button>
      <span class="pill ${conn.readOnly ? "ro" : "rw"}">${conn.readOnly ? "🔒 只读" : "✎ 可写"}</span>
      <span class="spacer"></span>
      <button id="btnRefresh" class="icon" title="刷新">↻</button>
      <button id="btnSendSchema" title="发送当前表 DDL / 集合结构到面板标题中的目标终端">发给终端</button>` : ""}
  </div>`;
  let body = `<div class="empty" style="margin:auto">欢迎使用 <strong>TrailTerm Lite DB</strong><br/>MySQL · PostgreSQL (pgvector) · SQLite · Redis · Qdrant · Milvus · Chroma<br/>密码采用 Windows DPAPI 加密，默认只读保护。<br/><br/><button id="btnEmptyNew" class="primary">+ 新建数据库连接</button></div>`;
  if (conn) {
    const kind = engineKind(conn.engine);
    const main = kind === "sql" ? renderSqlMain(conn) : kind === "redis" ? renderRedisMain() : renderVectorMain(conn);
    body = `${renderSidebar(conn)}<div class="v-split" id="sideSplit" style="${state.sideCollapsed ? "display:none" : ""}"></div><div class="main">${main}</div>`;
  }
  document.getElementById("app").innerHTML = `${topbar}<div class="body">${body}</div>`;
  const nextGrid = document.querySelector(".grid-wrap");
  if (nextGrid && gridScroll) { nextGrid.scrollTop = gridScroll.top; nextGrid.scrollLeft = gridScroll.left; }
  const nextSide = document.getElementById("sideList");
  if (nextSide && sideScrollTop) nextSide.scrollTop = sideScrollTop;
  if (focusSnap) {
    const el = document.getElementById(focusSnap.id);
    if (el) {
      el.focus();
      if (typeof el.setSelectionRange === "function" && focusSnap.start != null) {
        try { el.setSelectionRange(focusSnap.start, focusSnap.end ?? focusSnap.start); } catch {}
      }
    }
  }
  bindEvents();
  renderModalsOnly();
}

function syncModalForm() {
  if (!state.modal) return;
  const f = state.modal.form;
  const val = (id) => document.getElementById(id)?.value;
  if (val("mName") !== undefined) f.name = val("mName");
  if (val("mHost") !== undefined) f.host = val("mHost");
  if (val("mPort") !== undefined) f.port = Number(val("mPort")) || 0;
  if (val("mUser") !== undefined) f.username = val("mUser");
  if (val("mDb") !== undefined) f.database = val("mDb");
  if (val("mFile") !== undefined) f.filePath = val("mFile");
  if (val("mUrl") !== undefined) f.baseUrl = val("mUrl");
  if (val("mSec") !== undefined) f.secret = val("mSec");
  const ro = document.getElementById("mRo");
  if (ro) f.readOnly = ro.checked;
}

function bindModalEvents() {
  const on = (id, ev, fn) => { const el = document.getElementById(id); if (el) el.addEventListener(ev, fn); };
  document.querySelectorAll("[data-eng]").forEach((el) => el.addEventListener("click", () => {
    syncModalForm(); const eng = ENGINES.find((x) => x.id === el.dataset.eng);
    if (!eng || !state.modal) return;
    state.modal.form.engine = eng.id; state.modal.form.port = eng.port;
    if (eng.kind === "vector" && !state.modal.form.baseUrl) state.modal.form.baseUrl = `http://127.0.0.1:${eng.port}`;
    if (eng.id === "postgres" && state.modal.form.username === "root") state.modal.form.username = "postgres";
    if (eng.id === "mysql" && state.modal.form.username === "postgres") state.modal.form.username = "root";
    renderModalsOnly();
  }));
  on("mCancel", "click", () => { state.modal = null; renderModalsOnly(); });
  on("mTest", "click", async () => {
    syncModalForm(); if (!state.modal) return;
    state.modal.testing = true; state.modal.testMsg = ""; state.modal.testErr = ""; renderModalsOnly();
    try { const r = await api("POST", "/api/connections/test", state.modal.form); state.modal.testMsg = r.message || "连接成功"; }
    catch (e) { state.modal.testErr = e.message; }
    finally { state.modal.testing = false; renderModalsOnly(); }
  });
  on("mSave", "click", async () => {
    syncModalForm(); if (!state.modal) return;
    try { const r = await api("POST", "/api/connections", state.modal.form); state.modal = null; renderModalsOnly(); await loadConnections(r.connection?.id); }
    catch (e) { state.modal.testErr = e.message; renderModalsOnly(); }
  });
  on("cCancel", "click", () => { state.confirm = null; renderModalsOnly(); });
  on("cOk", "click", () => { const fn = state.confirm?.onConfirm; state.confirm = null; renderModalsOnly(); if (fn) void fn(); });
  on("cmClose", "click", () => { state.cellModal = null; renderModalsOnly(); });
  on("cmCopy", "click", (e) => { if (state.cellModal) void copyText(state.cellModal.text, "已复制字段值", e.currentTarget); });
}

function bindSidebarListEvents() {
  document.querySelectorAll("[data-tbl]").forEach((el) => el.addEventListener("click", () => {
    const nextTbl = state.tables[Number(el.dataset.tbl)];
    state.selectedTable = nextTbl;
    state.sqlPage = 0;
    if (state.sqlTab === "ddl") { render(); void loadTableDdl(); }
    else if (state.sqlTab === "struct") { render(); }
    else if (state.sqlTab === "sql") {
      if (!state.sqlText.trim()) state.sqlText = `SELECT * FROM ${nextTbl.name} LIMIT 50;`;
      render();
    } else {
      void browseSelectedTable();
    }
  }));
  document.querySelectorAll("[data-rkey]").forEach((el) => el.addEventListener("click", () => void inspectRedisKey(el.dataset.rkey)));
  document.querySelectorAll("[data-vcol]").forEach((el) => el.addEventListener("click", () => { state.selectedCol = el.dataset.vcol; void browseVectorCol(); }));
  const nextBtn = document.getElementById("btnScanNext");
  if (nextBtn) nextBtn.addEventListener("click", () => void scanRedis(state.redisCursor));
}

function bindDrag(handleId, axis, onMove) {
  const h = document.getElementById(handleId);
  if (!h) return;
  h.addEventListener("pointerdown", (e) => {
    e.preventDefault();
    h.classList.add("drag");
    const start = axis === "x" ? e.clientX : e.clientY;
    const move = (ev) => onMove((axis === "x" ? ev.clientX : ev.clientY) - start);
    const up = () => {
      h.classList.remove("drag");
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  });
}

function selectCellInPlace(td) {
  const r = Number(td.dataset.r); const c = Number(td.dataset.c);
  const curRes = activeSqlRes();
  const val = curRes?.rows?.[r]?.[c];
  const col = curRes?.columns?.[c] || "";
  const text = val === null || val === undefined ? "NULL" : (typeof val === "object" ? JSON.stringify(val) : String(val));
  state.selectedCell = { rowIdx: r, col, text };
  document.querySelectorAll("table.grid tr.sel").forEach((el) => el.classList.remove("sel"));
  document.querySelectorAll("table.grid td.cell-sel").forEach((el) => el.classList.remove("cell-sel"));
  td.parentElement?.classList.add("sel");
  td.classList.add("cell-sel");
  const bar = document.getElementById("cellBar");
  const colEl = document.getElementById("cellCol");
  const valEl = document.getElementById("cellVal");
  if (bar && colEl && valEl) { colEl.textContent = col; valEl.textContent = text; bar.classList.add("on"); }
}

function bindEvents() {
  const on = (id, ev, fn) => { const el = document.getElementById(id); if (el) el.addEventListener(ev, fn); };
  on("btnSide", "click", () => {
    state.sideCollapsed = !state.sideCollapsed;
    document.getElementById("sidePane")?.classList.toggle("collapsed", state.sideCollapsed);
    const sp = document.getElementById("sideSplit");
    if (sp) sp.style.display = state.sideCollapsed ? "none" : "";
  });
  on("connSel", "change", (e) => {
    state.activeId = e.target.value;
    state.databases = []; state.activeDb = ""; state.tables = []; state.selectedTable = null; state.tableRes = null; state.sqlRes = null; state.selectedCell = null;
    state.redisKeys = []; state.redisKeyDetail = null; state.redisExecRes = null;
    state.collections = []; state.selectedCol = ""; state.points = [];
    void refreshActive();
  });
  on("dbSel", "change", (e) => { state.activeDb = e.target.value; state.selectedTable = null; state.tableRes = null; void refreshActive(); });
  on("btnNew", "click", () => openConnModal(null));
  on("btnEmptyNew", "click", () => openConnModal(null));
  on("btnEdit", "click", () => { const c = activeConn(); if (c) openConnModal(c); });
  on("btnDel", "click", async () => {
    const c = activeConn(); if (!c) return;
    await api("POST", "/api/connections/delete", { id: c.id });
    state.activeId = ""; await loadConnections();
  });
  on("btnRefresh", "click", () => void refreshActive());
  on("btnSendSchema", "click", () => void sendSchemaToTerminal());
  on("sideFilter", "input", (e) => {
    state.filter = e.target.value;
    const conn = activeConn(); const listEl = document.getElementById("sideList");
    if (conn && listEl) { listEl.innerHTML = renderSidebarItems(conn); bindSidebarListEvents(); }
  });
  bindSidebarListEvents();

  let baseSideW = state.sideWidth;
  bindDrag("sideSplit", "x", (dx) => {
    const pane = document.getElementById("sidePane");
    if (!pane) return;
    state.sideWidth = Math.max(140, Math.min(360, baseSideW + dx));
    pane.style.width = `${state.sideWidth}px`;
  });
  document.getElementById("sideSplit")?.addEventListener("pointerdown", () => { baseSideW = state.sideWidth; });

  let baseSqlH = state.sqlHeight;
  bindDrag("sqlSplit", "y", (dy) => {
    const pane = document.getElementById("sqlPane");
    if (!pane) return;
    state.sqlHeight = Math.max(100, Math.min(window.innerHeight - 180, baseSqlH + dy));
    pane.style.height = `${state.sqlHeight}px`;
  });
  document.getElementById("sqlSplit")?.addEventListener("pointerdown", () => { baseSqlH = state.sqlHeight; });

  document.querySelectorAll("[data-sqltab]").forEach((el) => el.addEventListener("click", () => {
    state.sqlTab = el.dataset.sqltab;
    state.selectedCell = null;
    if (state.sqlTab === "data" && state.selectedTable && !state.tableRes) void browseSelectedTable();
    else if (state.sqlTab === "ddl" && state.selectedTable) { render(); void loadTableDdl(); }
    else { render(); if (state.sqlTab === "sql") document.getElementById("sqlInput")?.focus(); }
  }));
  on("sqlInput", "input", (e) => { state.sqlText = e.target.value; });
  on("sqlInput", "keydown", (e) => { if ((e.ctrlKey || e.metaKey) && e.key === "Enter") { e.preventDefault(); void runSql(false); } });
  on("btnRunSql", "click", () => void runSql(false));
  on("btnClearSql", "click", () => {
    state.sqlText = "";
    state.sqlRes = null;
    state.selectedCell = null;
    render();
    document.getElementById("sqlInput")?.focus();
  });
  on("sqlHist", "change", (e) => {
    const idx = Number(e.target.value);
    if (!Number.isNaN(idx) && state.sqlHistory[idx]) {
      state.sqlText = state.sqlHistory[idx];
      const el = document.getElementById("sqlInput");
      if (el) { el.value = state.sqlText; el.focus(); }
    }
    e.target.value = "";
  });
  on("btnCopyDdl", "click", (e) => { if (state.selectedTable?.ddl) void copyText(state.selectedTable.ddl, "已复制建表 DDL", e.currentTarget); });
  on("btnPrevPage", "click", () => { if (state.sqlPage > 0) { state.sqlPage--; void browseSelectedTable(); } });
  on("btnNextPage", "click", () => { state.sqlPage++; void browseSelectedTable(); });
  on("btnVecSql", "click", () => {
    const t = state.selectedTable; const vc = t?.vectorColumns?.[0]; if (!t || !vc) return;
    state.sqlTab = "sql";
    state.sqlText = `SELECT *, (${vc} <=> '[0.0, 0.0, 0.0]') AS distance\nFROM "${t.schema}"."${t.name}"\nORDER BY distance ASC\nLIMIT 10;`;
    render();
  });

  document.querySelectorAll("table.grid td[data-r]").forEach((td) => {
    td.addEventListener("click", () => selectCellInPlace(td));
    td.addEventListener("dblclick", () => { selectCellInPlace(td); if (state.selectedCell) { state.cellModal = { col: state.selectedCell.col, text: state.selectedCell.text }; renderModalsOnly(); } });
  });
  on("btnViewCell", "click", () => { if (state.selectedCell) { state.cellModal = { col: state.selectedCell.col, text: state.selectedCell.text }; renderModalsOnly(); } });
  on("btnCopyCell", "click", (e) => { if (state.selectedCell) void copyText(state.selectedCell.text, "已复制单元格值", e.currentTarget); });

  on("redisPat", "input", (e) => { state.redisPattern = e.target.value; });
  on("redisPat", "keydown", (e) => { if (e.key === "Enter") void scanRedis("0"); });
  on("btnScan", "click", () => void scanRedis("0"));
  on("btnCopyRedisVal", "click", (e) => {
    const v = state.redisKeyDetail?.value;
    if (v !== undefined) void copyText(typeof v === "string" ? v : JSON.stringify(v, null, 2), "已复制键值", e.currentTarget);
  });
  on("redisCmd", "input", (e) => { state.redisCmd = e.target.value; });
  on("redisCmd", "keydown", (e) => { if (e.key === "Enter") void execRedis(false); });
  on("btnExecRedis", "click", () => void execRedis(false));
  on("vecQuery", "input", (e) => { state.vecQuery = e.target.value; });
  on("vecTopK", "input", (e) => { state.vecTopK = Number(e.target.value) || 10; });
  on("btnSearchVec", "click", () => void searchVector());
  on("btnScrollVec", "click", () => void browseVectorCol());
}

window.addEventListener("keydown", (e) => {
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "c" && state.selectedCell) {
    const sel = window.getSelection()?.toString();
    const tag = document.activeElement?.tagName;
    if (!sel && tag !== "INPUT" && tag !== "TEXTAREA") {
      e.preventDefault();
      void copyText(state.selectedCell.text, "已复制单元格值");
    }
  }
});

void loadConnections();
