import { renamedExpansion, type PathRename } from "../../app/continuity";
import { useEffect, useMemo, useState, type CSSProperties } from "react";
import {
  createWorkspaceDir,
  createWorkspaceFile,
  deleteWorkspacePath,
  renameWorkspacePath,
  revealInFileManager,
} from "../../bridge/commands";
import { useI18n } from "../../i18n";
import { isGraphSourceFile } from "../editor/sourceLanguage";

interface TreeNode {
  name: string;
  path: string;
  isDir: boolean;
  children: TreeNode[];
}

function buildTree(paths: string[]): TreeNode[] {
  const root: TreeNode = { name: "", path: "", isDir: true, children: [] };
  for (const rel of paths) {
    const parts = rel.split("/").filter(Boolean);
    let cur = root;
    let acc = "";
    for (let i = 0; i < parts.length; i++) {
      const part = parts[i];
      acc = acc ? `${acc}/${part}` : part;
      const isDir = i < parts.length - 1;
      let next = cur.children.find((c) => c.name === part && c.isDir === isDir);
      if (!next) {
        next = { name: part, path: acc, isDir, children: [] };
        cur.children.push(next);
      }
      cur = next;
    }
  }
  const sortTree = (nodes: TreeNode[]) => {
    nodes.sort((a, b) => (a.isDir === b.isDir ? a.name.localeCompare(b.name) : a.isDir ? -1 : 1));
    for (const n of nodes) if (n.isDir) sortTree(n.children);
  };
  sortTree(root.children);
  return root.children;
}

function collectAllDirs(nodes: TreeNode[], out: Set<string>) {
  for (const n of nodes) {
    if (n.isDir) {
      out.add(n.path);
      collectAllDirs(n.children, out);
    }
  }
}

function FileTypeIcon({ name }: { name: string }) {
  const isTest = name.startsWith("test_") || name.endsWith("_test.py");
  const isPy = name.endsWith(".py");
  const isCfg = /\.(toml|json|ya?ml|ini|cfg)$/i.test(name);
  const col = isTest ? "var(--green)" : isPy ? "var(--blue)" : isCfg ? "var(--violet)" : "var(--ink-2)";
  return (
    <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke={col} strokeWidth="1.8" style={{ flexShrink: 0 }}>
      <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z" />
      {isPy || isTest ? <circle cx="12" cy="14" r="2.1" fill={col} /> : <path d="M14 2v6h6" />}
    </svg>
  );
}

export interface FileTreeProps {
  dirtyPaths?: string[];
  files: string[];
  modifiedStatus?: Record<string, string>;
  activePath: string | null;
  disabled: boolean;
  onOpenFile: (rel: string) => void;
  onFocusFileGraph?: (rel: string) => void;
  onInjectPath?: (rel: string) => void;
  onFilesMutated?: () => void;
  onRenamed: (change: PathRename) => Promise<void>;
  onOpenEnvViewer?: () => void;
  onCloseDrawer?: () => void;
  onNotify?: (msg: string) => void;
}

export function FileTree(props: FileTreeProps) {
  const { t } = useI18n();
  const [filter, setFilter] = useState("");
  const [onlyModified, setOnlyModified] = useState(false);
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set(["pkg", "app", "src", "tests"]));
  const [ctxMenu, setCtxMenu] = useState<{ x: number; y: number; path: string; isDir: boolean } | null>(null);
  const [inlineOp, setInlineOp] = useState<{
    mode: "new-file" | "new-dir" | "rename";
    basePath: string;
    value: string;
  } | null>(null);
  const [busy, setBusy] = useState(false);

  const modMap = props.modifiedStatus ?? {};

  useEffect(() => {
    if (!ctxMenu) return;
    const hide = () => setCtxMenu(null);
    window.addEventListener("click", hide);
    return () => window.removeEventListener("click", hide);
  }, [ctxMenu]);

  const filtered = useMemo(() => {
    const q = filter.trim().toLowerCase();
    return props.files.filter((f) => {
      if (onlyModified && !modMap[f]) return false;
      return !q || f.toLowerCase().includes(q);
    });
  }, [props.files, filter, onlyModified, modMap]);

  const tree = useMemo(() => buildTree(filtered), [filtered]);
  const filtering = filter.trim().length > 0 || onlyModified;

  function hasModifiedDescendant(node: TreeNode): boolean {
    if (!node.isDir) return Boolean(modMap[node.path]);
    return node.children.some(hasModifiedDescendant);
  }

  function toggleDir(path: string) {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
  }

  function toggleAllDirs() {
    if (expanded.size > 0) {
      setExpanded(new Set());
    } else {
      const all = new Set<string>();
      collectAllDirs(tree, all);
      setExpanded(all);
    }
  }

  function draftBlocksChange(path: string) {
    const blocked = props.dirtyPaths?.some((item) => item === path || item.startsWith(path + "/"));
    if (blocked) props.onNotify?.(t("draft.saveFirst"));
    return blocked;
  }

  async function submitInlineOp() {
    if (!inlineOp || busy || props.disabled) return;
    const val = inlineOp.value.trim().replace(/^\/+|\/+$/g, "");
    if (!val) {
      setInlineOp(null);
      return;
    }
    setBusy(true);
    try {
      if (inlineOp.mode === "new-file") {
        await createWorkspaceFile(val);
        props.onNotify?.(t("files.toastCreatedFile", { path: val }));
        props.onFilesMutated?.();
        props.onOpenFile(val);
      } else if (inlineOp.mode === "new-dir") {
        await createWorkspaceDir(val);
        props.onNotify?.(t("files.toastCreatedDir", { path: val }));
        props.onFilesMutated?.();
      } else if (inlineOp.mode === "rename" && val !== inlineOp.basePath) {
        if (draftBlocksChange(inlineOp.basePath) || draftBlocksChange(val.replaceAll("\\", "/"))) return;
        const change = await renameWorkspacePath(inlineOp.basePath, val);
        setExpanded(prev => renamedExpansion(prev, change));
        await props.onRenamed(change);
      }
      setInlineOp(null);
    } catch (err) {
      props.onNotify?.(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleDelete(rel: string, isDir: boolean) {
    if (draftBlocksChange(rel)) return;
    const prompt = isDir
      ? t("files.confirmDeleteDir", { path: rel })
      : t("files.confirmDeleteFile", { path: rel });
    if (!window.confirm(prompt)) return;
    setBusy(true);
    try {
      await deleteWorkspacePath(rel);
      props.onNotify?.(t("files.toastTrashed", { path: rel }));
      props.onFilesMutated?.();
    } catch (err) {
      props.onNotify?.(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  function renderNodes(nodes: TreeNode[], depth: number) {
    return nodes.map((node) => {
      const pad = 8 + depth * 14;
      if (node.isDir) {
        const isOpen = filtering || expanded.has(node.path);
        const modDot = !isOpen && hasModifiedDescendant(node);
        return (
          <div key={node.path}>
            <div
              className="ae-tree-row"
              style={{ paddingLeft: pad }}
              onClick={() => toggleDir(node.path)}
              onContextMenu={(e) => {
                e.preventDefault();
                setCtxMenu({ x: e.clientX, y: e.clientY, path: node.path, isDir: true });
              }}
              title={node.path}
            >
              <svg className={`ae-tree-chev ${isOpen ? "open" : ""}`} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                <path d="m9 6 6 6-6 6" />
              </svg>
              <svg width="13.5" height="13.5" viewBox="0 0 24 24" fill="none" stroke={isOpen ? "var(--ink-1)" : "var(--ink-2)"} strokeWidth="1.7" style={{ flexShrink: 0 }}>
                <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
              </svg>
              <span className="ae-tree-name" style={{ fontWeight: 500, color: "var(--ink-0)" }}>{node.name}</span>
              {modDot && <i style={{ width: 5, height: 5, borderRadius: 99, background: "var(--amber)", flexShrink: 0 }} />}
            </div>
            {isOpen && (
              <div className="ae-tree-children" style={{ "--guide-x": `${pad + 6}px` } as CSSProperties}>
                {renderNodes(node.children, depth + 1)}
              </div>
            )}
          </div>
        );
      }
      const st = modMap[node.path];
      const active = props.activePath === node.path;
      return (
        <div
          key={node.path}
          className={`ae-tree-row ${active ? "active" : ""}`}
          style={{ paddingLeft: pad + 14 }}
          onClick={() => !props.disabled && props.onOpenFile(node.path)}
          onContextMenu={(e) => {
            e.preventDefault();
            setCtxMenu({ x: e.clientX, y: e.clientY, path: node.path, isDir: false });
          }}
          title={node.path}
        >
          <FileTypeIcon name={node.name} />
          <span className="ae-tree-name mono" style={{ fontSize: 11.5 }}>{node.name}</span>
          {props.dirtyPaths?.includes(node.path) && <span className="ae-draft-mark" title={t("editor.unsaved")}>●</span>}
          {st && <span className={`ae-tree-badge ae-st-pill ${st === "A" || st === "?" ? "ae-st-A" : "ae-st-M"}`}>{st}</span>}
          <span className="ae-tree-acts">
            {isGraphSourceFile(node.path) && props.onFocusFileGraph && (
              <button className="ae-mini-act" title={t("files.hoverGraph")} onClick={(e) => { e.stopPropagation(); props.onFocusFileGraph?.(node.path); }}>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9"><circle cx="12" cy="12" r="3" /><path d="M12 2v4M12 18v4M2 12h4M18 12h4" /></svg>
              </button>
            )}
            {props.onInjectPath && (
              <button className="ae-mini-act" title={t("files.hoverInject")} onClick={(e) => { e.stopPropagation(); props.onInjectPath?.(node.path); }}>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9"><path d="m5 12 14-7-4 14-3-5-7-2z" /></svg>
              </button>
            )}
          </span>
        </div>
      );
    });
  }

  return (
    <div className="ae-tree-wrap">
      <div className="ae-panel-head" style={{ gap: 6, padding: "6px 8px" }}>
        <input
          className="ae-input"
          style={{ flex: 1, minWidth: 0, height: 26, fontSize: 11.5, padding: "0 8px" }}
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          placeholder={t("files.filterPlaceholder")}
          aria-label={t("files.filterPlaceholder")}
        />
        <div style={{ display: "flex", alignItems: "center", gap: 2, flexShrink: 0 }}>
          <button className={`ae-icon-btn ${onlyModified ? "active" : ""}`} onClick={() => setOnlyModified((v) => !v)} title={t("files.onlyModified")}>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8"><circle cx="12" cy="12" r="4" /><path d="M12 2v4M12 18v4M4.93 4.93l2.83 2.83M16.24 16.24l2.83 2.83" /></svg>
          </button>
          <button className="ae-icon-btn" onClick={() => setInlineOp({ mode: "new-file", basePath: "", value: "" })} title={t("files.newFile")}>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8"><path d="M12 5v14M5 12h14" /></svg>
          </button>
          <button className="ae-icon-btn" onClick={toggleAllDirs} title={t("files.toggleAllDirs")}>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8"><path d="m7 9 5-5 5 5M7 15l5 5 5-5" /></svg>
          </button>
          {props.onCloseDrawer && (
            <button className="ae-icon-btn" onClick={props.onCloseDrawer} title={t("common.close")}>
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8"><path d="M18 6 6 18M6 6l12 12" /></svg>
            </button>
          )}
        </div>
      </div>

      {inlineOp && (
        <div style={{ padding: "6px 8px", borderBottom: "1px solid var(--line)", display: "flex", gap: 4 }}>
          <input
            autoFocus
            className="ae-input mono"
            style={{ fontSize: 11, height: 26 }}
            value={inlineOp.value}
            onChange={(e) => setInlineOp({ ...inlineOp, value: e.target.value })}
            onKeyDown={(e) => {
              if (e.key === "Enter") void submitInlineOp();
              if (e.key === "Escape") setInlineOp(null);
            }}
            placeholder={inlineOp.mode === "new-file" ? t("files.newFilePlaceholder") : inlineOp.mode === "new-dir" ? t("files.newDirPlaceholder") : t("files.renamePlaceholder")}
          />
          <button className="ae-btn primary" disabled={busy} onClick={() => void submitInlineOp()}>{t("common.confirm")}</button>
        </div>
      )}

      <div className="ae-scroll" style={{ flex: 1, padding: "6px 6px 10px" }}>
        {tree.length === 0 ? <div className="ae-empty-hint">{onlyModified ? t("files.emptyModified") : t("files.emptyMatch")}</div> : renderNodes(tree, 0)}
      </div>

      <div className="ae-drawer-foot">
        <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
          <svg width="11.5" height="11.5" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9"><rect x="4" y="11" width="16" height="10" rx="2" /><path d="M8 11V7a4 4 0 0 1 8 0v4" /></svg>
          {t("files.shieldNote")}
        </span>
        {props.onOpenEnvViewer && (
          <button
            type="button"
            className="ae-btn mono"
            style={{ padding: "2px 7px", fontSize: 10.5 }}
            title={t("env.triggerTip")}
            onClick={props.onOpenEnvViewer}
          >
            {t("env.trigger")}
          </button>
        )}
      </div>

      {ctxMenu && (
        <div className="ae-ctx-menu" style={{ left: ctxMenu.x, top: ctxMenu.y }} onClick={(e) => e.stopPropagation()}>
          <button className="ae-ctx-item" onClick={() => {
            const prefix = ctxMenu.isDir ? `${ctxMenu.path}/` : ctxMenu.path.includes("/") ? `${ctxMenu.path.slice(0, ctxMenu.path.lastIndexOf("/"))}/` : "";
            setInlineOp({ mode: "new-file", basePath: prefix, value: prefix });
            setCtxMenu(null);
          }}>{t("files.ctxNewFile")}</button>
          <button className="ae-ctx-item" onClick={() => {
            const prefix = ctxMenu.isDir ? `${ctxMenu.path}/` : ctxMenu.path.includes("/") ? `${ctxMenu.path.slice(0, ctxMenu.path.lastIndexOf("/"))}/` : "";
            setInlineOp({ mode: "new-dir", basePath: prefix, value: prefix });
            setCtxMenu(null);
          }}>{t("files.ctxNewDir")}</button>
          <button className="ae-ctx-item" onClick={() => { setInlineOp({ mode: "rename", basePath: ctxMenu.path, value: ctxMenu.path }); setCtxMenu(null); }}>{t("files.ctxRename")}</button>
          <button className="ae-ctx-item" onClick={() => { void navigator.clipboard.writeText(ctxMenu.path); props.onNotify?.(t("files.toastCopiedPath", { path: ctxMenu.path })); setCtxMenu(null); }}>{t("files.ctxCopyRel")}</button>
          <button className="ae-ctx-item" onClick={() => { void revealInFileManager(ctxMenu.path).catch((err) => props.onNotify?.(String(err))); setCtxMenu(null); }}>{t("files.ctxReveal")}</button>
          <button className="ae-ctx-item danger" onClick={() => { const p = ctxMenu.path; const d = ctxMenu.isDir; setCtxMenu(null); void handleDelete(p, d); }}>{t("files.ctxDelete")}</button>
        </div>
      )}
    </div>
  );
}
