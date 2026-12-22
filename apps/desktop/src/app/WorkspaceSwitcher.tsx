import { useEffect, useId, useState } from "react";
import { createPortal } from "react-dom";
import {
  browseLocalDirectories,
  loadRecentWorkspaces,
  openLocalWorkspace,
  saveRecentWorkspaces,
  type ActiveWorkspaceDto,
  type DirectoryBrowseDto,
} from "../bridge/commands";
import {
  linkWorkspaceDir,
  listLinkedWorkspaces,
  normDirKey,
  unlinkWorkspaceDir,
  type LinkedWorkspacesOverviewDto,
} from "../bridge/linkedWorkspaces";
import { useI18n } from "../i18n";

const RECENT_KEY = "ae:recent-workspaces";
const MAX_RECENT = 8;

function loadRecentLocal(): string[] {
  try {
    const raw = localStorage.getItem(RECENT_KEY);
    const parsed = raw ? (JSON.parse(raw) as unknown) : [];
    return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === "string").slice(0, MAX_RECENT) : [];
  } catch {
    return [];
  }
}

function mergeRecentList(primary: string[], secondary: string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const p of [...primary, ...secondary]) {
    const clean = p.trim();
    if (!clean) continue;
    const key = clean.replace(/\\/g, "/").toLowerCase();
    if (!seen.has(key)) {
      seen.add(key);
      out.push(clean);
      if (out.length >= MAX_RECENT) break;
    }
  }
  return out;
}

function persistRecentLocal(list: string[]) {
  try { localStorage.setItem(RECENT_KEY, JSON.stringify(list.slice(0, MAX_RECENT))); } catch { /* ignore */ }
}

export function WorkspaceSwitcher(props: {
  saving: boolean;
  workspace: ActiveWorkspaceDto | null;
  linkedOverview: LinkedWorkspacesOverviewDto;
  onLinkedChanged: (next: LinkedWorkspacesOverviewDto) => void;
  onNotify?: (msg: string) => void;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onSwitched: (next: ActiveWorkspaceDto) => void;
}) {
  const { t } = useI18n();
  const [browse, setBrowse] = useState<DirectoryBrowseDto | null>(null);
  const [pathInput, setPathInput] = useState("");
  const [selectedPath, setSelectedPath] = useState("");
  const [filterText, setFilterText] = useState("");
  const [showHidden, setShowHidden] = useState(false);
  const [recent, setRecent] = useState<string[]>(() => loadRecentLocal());
  const [dropdownOpen, setDropdownOpen] = useState(false);
  const dropdownId = useId();
  const [pickerMode, setPickerMode] = useState<"open" | "link">("open");
  const [loadingDir, setLoadingDir] = useState(false);
  const [switching, setSwitching] = useState(false);
  const [error, setError] = useState("");

  async function navigate(target?: string) {
    setLoadingDir(true);
    setError("");
    setFilterText("");
    try {
      const res = await browseLocalDirectories(target);
      setBrowse(res);
      setPathInput(res.currentPath);
      setSelectedPath(res.currentPath);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoadingDir(false);
    }
  }

  useEffect(() => {
    let active = true;
    void loadRecentWorkspaces().then((disk) => {
      if (!active) return;
      const merged = mergeRecentList(disk, loadRecentLocal());
      setRecent(merged);
      persistRecentLocal(merged);
    });
    return () => { active = false; };
  }, []);

  useEffect(() => {
    const root = props.workspace && !props.workspace.isFixture ? props.workspace.rootPath : null;
    if (!root) return;
    setRecent((prev) => {
      const next = mergeRecentList([root], prev);
      persistRecentLocal(next);
      void saveRecentWorkspaces(next);
      return next;
    });
  }, [props.workspace]);

  useEffect(() => {
    if (!dropdownOpen) return;
    if (props.workspace && !props.workspace.isFixture) {
      void listLinkedWorkspaces(props.workspace.workspaceId).then(props.onLinkedChanged).catch(() => {});
    }
    const onOutside = () => setDropdownOpen(false);
    window.addEventListener("click", onOutside);
    return () => window.removeEventListener("click", onOutside);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dropdownOpen]);

  useEffect(() => {
    if (props.open) {
      setDropdownOpen(false);
      void loadRecentWorkspaces().then((disk) => {
        const merged = mergeRecentList(disk, loadRecentLocal());
        setRecent(merged);
        persistRecentLocal(merged);
      });
      void navigate(undefined);
    }
  }, [props.open]);

  function removeRecentPath(targetPath: string) {
    const key = targetPath.replace(/\\/g, "/").toLowerCase();
    const next = recent.filter((p) => p.replace(/\\/g, "/").toLowerCase() !== key);
    setRecent(next);
    persistRecentLocal(next);
    void saveRecentWorkspaces(next);
  }

  async function handleToggleLink(targetPath: string, currentlyLinked: boolean) {
    if (!props.workspace || switching) return;
    setSwitching(true);
    setError("");
    try {
      const next = currentlyLinked
        ? await unlinkWorkspaceDir(props.workspace.workspaceId, targetPath)
        : await linkWorkspaceDir(props.workspace.workspaceId, targetPath);
      props.onLinkedChanged(next);
      const label = targetPath.split(/[\\/]/).filter(Boolean).pop() ?? targetPath;
      props.onNotify?.(t(currentlyLinked ? "linked.unlinkedToast" : "linked.linkedToast", { label }));
      if (!currentlyLinked) {
        const updated = mergeRecentList([targetPath], recent);
        setRecent(updated);
        persistRecentLocal(updated);
        void saveRecentWorkspaces(updated);
      }
      if (pickerMode === "link" && props.open) {
        props.onOpenChange(false);
      }
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      let msg = raw;
      try {
        const parsed = JSON.parse(raw) as { message?: string };
        if (parsed.message) msg = parsed.message;
      } catch { /* plain text */ }
      setError(msg);
      props.onNotify?.(msg);
    } finally {
      setSwitching(false);
    }
  }

  async function handleOpen(targetPath: string) {
    const clean = targetPath.trim();
    if (!clean || switching) return;
    if (props.saving) {
      props.onNotify?.(t("worktree.saveFirst"));
      return;
    }
    setSwitching(true);
    setError("");
    try {
      const next = await openLocalWorkspace(clean);
      const updated = mergeRecentList([next.rootPath], recent);
      setRecent(updated);
      persistRecentLocal(updated);
      void saveRecentWorkspaces(updated);
      setDropdownOpen(false);
      props.onSwitched(next);
      props.onOpenChange(false);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSwitching(false);
    }
  }

  const allEntries = browse?.entries ?? [];
  const hiddenCount = allEntries.filter((e) => e.name.startsWith(".")).length;
  const q = filterText.trim().toLowerCase();
  const visibleEntries = allEntries.filter((e) => {
    if (!showHidden && e.name.startsWith(".")) return false;
    if (q && !e.name.toLowerCase().includes(q)) return false;
    return true;
  });

  const modalNode = props.open ? createPortal(
    <div className="ae-modal-backdrop" onClick={() => !switching && props.onOpenChange(false)}>
      <div
        className="ae-modal ae-picker-modal"
        onClick={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          const target = e.target as HTMLElement | null;
          if (e.key === "Escape" && !switching) {
            e.preventDefault();
            props.onOpenChange(false);
          } else if (
            e.key === "Backspace" &&
            target?.tagName !== "INPUT" &&
            browse?.parentPath &&
            !loadingDir &&
            !switching
          ) {
            e.preventDefault();
            void navigate(browse.parentPath);
          }
        }}
      >
        <div className="ae-modal-head">
          <strong>{t(pickerMode === "link" ? "linked.modalLinkTitle" : "ws.modalTitle")}</strong>
          <button className="ae-icon-btn" disabled={switching} onClick={() => props.onOpenChange(false)} title={`${t("common.close")} (Esc)`}>✕</button>
        </div>

        <div className="ae-picker-body">
          <aside className="ae-picker-side ae-scroll">
            {browse && browse.roots.length > 0 && (
              <div className="ae-picker-group">
                <div className="ae-picker-group-label">{t("ws.quickRoots")}</div>
                {browse.roots.map((r) => (
                  <button
                    key={r.path}
                    type="button"
                    className={`ae-picker-side-item ${browse.currentPath.toLowerCase() === r.path.toLowerCase() ? "active" : ""}`}
                    disabled={switching}
                    title={r.path}
                    onClick={() => void navigate(r.path)}
                  >
                    {r.label}
                  </button>
                ))}
              </div>
            )}

            {recent.length > 0 && (
              <div className="ae-picker-group">
                <div className="ae-picker-group-label">{t("ws.recent")}</div>
                {recent.map((rp) => (
                  <button
                    key={rp}
                    type="button"
                    className={`ae-picker-side-item ${selectedPath.toLowerCase() === rp.toLowerCase() ? "active" : ""}`}
                    disabled={switching}
                    title={rp}
                    onClick={() => void (pickerMode === "link" ? handleToggleLink(rp, false) : handleOpen(rp))}
                  >
                    {rp.split(/[\\/]/).filter(Boolean).pop() ?? rp}
                  </button>
                ))}
              </div>
            )}
          </aside>

          <div className="ae-picker-main">
            <div className="ae-picker-toolbar">
              <button
                type="button"
                className="ae-icon-btn"
                style={{ width: 28, height: 28, flexShrink: 0 }}
                disabled={!browse?.parentPath || loadingDir || switching}
                title={t("ws.parentDir")}
                aria-label={t("ws.parentDir")}
                onClick={() => browse?.parentPath && void navigate(browse.parentPath)}
              >
                ↑
              </button>
              <input
                className="ae-input mono"
                style={{ flex: 1, minWidth: 0, height: 28, fontSize: 12, padding: "0 8px" }}
                value={pathInput}
                disabled={switching}
                onChange={(e) => { setPathInput(e.target.value); setSelectedPath(e.target.value); }}
                onKeyDown={(e) => { if (e.key === "Enter") void navigate(pathInput); }}
                placeholder={t("ws.pathPlaceholder")}
              />
              <input
                className="ae-input"
                style={{ width: 132, height: 28, fontSize: 11.5, padding: "0 8px", flexShrink: 0 }}
                value={filterText}
                onChange={(e) => setFilterText(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && visibleEntries.length === 1) {
                    void navigate(visibleEntries[0].path);
                  }
                }}
                placeholder={t("ws.filterPlaceholder")}
              />
              {hiddenCount > 0 && (
                <button
                  type="button"
                  className={`ae-icon-btn mono ${showHidden ? "active" : ""}`}
                  style={{ width: 28, height: 28, flexShrink: 0, fontSize: 13 }}
                  title={t("ws.showHidden", { count: hiddenCount })}
                  aria-label={t("ws.showHidden", { count: hiddenCount })}
                  aria-pressed={showHidden}
                  onClick={() => setShowHidden((v) => !v)}
                >
                  .*
                </button>
              )}
            </div>

            {error && <div className="ae-error-inline">{error}</div>}

            <div className="ae-dir-list ae-scroll">
              {loadingDir && <div className="ae-empty-hint">{t("ws.readingDir")}</div>}
              {!loadingDir && browse && visibleEntries.length === 0 && (
                <div className="ae-empty-hint">
                  {allEntries.length === 0 ? t("ws.noSubdirs") : t("ws.noFilteredDirs")}
                </div>
              )}
              {!loadingDir && visibleEntries.map((entry) => (
                <div
                  key={entry.path}
                  className={`ae-dir-row ${selectedPath === entry.path ? "selected" : ""}`}
                  onClick={() => { setSelectedPath(entry.path); setPathInput(entry.path); }}
                  onDoubleClick={() => void navigate(entry.path)}
                >
                  <span className="ae-dir-icon">
                    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                      <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
                    </svg>
                  </span>
                  <span className="ae-dir-name">{entry.name}</span>
                  <button
                    type="button"
                    className="ae-dir-enter-subtle"
                    title={t("ws.enterDir")}
                    aria-label={t("ws.enterDir")}
                    onClick={(e) => { e.stopPropagation(); void navigate(entry.path); }}
                  >
                    ›
                  </button>
                </div>
              ))}
            </div>
          </div>
        </div>

        <div className="ae-modal-foot">
          <div className="ae-modal-selected mono" title={selectedPath}>
            {selectedPath || t("ws.unselected")}
          </div>
          <div style={{ display: "flex", gap: 8, flexShrink: 0 }}>
            <button className="ae-btn" disabled={switching} onClick={() => props.onOpenChange(false)}>{t("common.cancel")}</button>
            <button
              className="ae-btn primary"
              disabled={!selectedPath.trim() || switching}
              onClick={() => void (pickerMode === "link" ? handleToggleLink(selectedPath, false) : handleOpen(selectedPath))}
            >
              {switching ? t("ws.indexing") : t(pickerMode === "link" ? "linked.linkThisDir" : "ws.openThisDir")}
            </button>
          </div>
        </div>
      </div>
    </div>,
    document.body,
  ) : null;

  const activeNorm = props.workspace ? normDirKey(props.workspace.rootPath) : "";
  const linkedItems = props.linkedOverview.items;
  const linkedKeySet = new Set(linkedItems.map((item) => normDirKey(item.path)));
  const canLink = Boolean(props.workspace && !props.workspace.isFixture);
  const workspaceLabel = props.workspace?.isFixture ? t("ws.sampleProject")
    : (props.linkedOverview.activeLabel || props.workspace?.label || t("ws.openProject"));

  return (
    <div className="ae-ws-wrap">
      <button
        type="button"
        className="ae-ws-trigger"
        onClick={(e) => {
          e.stopPropagation();
          if (props.open) {
            props.onOpenChange(false);
          } else {
            setDropdownOpen((v) => !v);
          }
        }}
        title={props.workspace ? `${props.workspace.rootPath}\n${t("ws.triggerTooltip")}` : t("ws.triggerTooltip")}
        aria-label={`${workspaceLabel} · ${t("ws.triggerTooltip")}`}
        aria-expanded={dropdownOpen}
        aria-controls={dropdownOpen ? dropdownId : undefined}
      >
        <span className="ae-ws-dot" aria-hidden="true" />
        <span className="ae-ws-label">{workspaceLabel}</span>
        {linkedItems.length > 0 && (
          <span className="ae-ws-linked-count mono" aria-hidden="true">
            +{linkedItems.length}
          </span>
        )}
        <svg className="ae-ws-caret" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.4" aria-hidden="true">
          <path d="m3 4.5 3 3 3-3" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      </button>
      {dropdownOpen && (
        <div
          id={dropdownId}
          className="ae-popover ae-ws-menu"
          onClick={(e) => e.stopPropagation()}
        >
          {linkedItems.length > 0 && (
            <div className="ae-ws-sec">
              <div className="ae-ws-sec-label">{t("linked.sectionTitle", { count: linkedItems.length })}</div>
              <div className="ae-ws-list ae-scroll" style={{ maxHeight: 150 }}>
                {linkedItems.map((item) => (
                  <div key={item.path} className="ae-ws-item">
                    <button
                      type="button"
                      className="ae-ws-item-main"
                      disabled={switching || !item.available}
                      title={item.path}
                      onClick={() => void handleOpen(item.path)}
                    >
                      <span className="ae-ws-item-title">
                        <span className="ae-ws-item-name">{item.label}</span>
                        {item.isGitRepo && item.branch && (
                          <span className="mono ae-ws-item-meta">{item.branch}</span>
                        )}
                        {item.changedCount > 0 && (
                          <span className="ae-count-pill">{item.changedCount}</span>
                        )}
                      </span>
                      <span className="mono ae-ws-item-path">{item.path}</span>
                    </button>
                    <div className="ae-ws-item-acts always">
                      <button
                        type="button"
                        className="ae-ws-act active"
                        disabled={switching}
                        title={t("linked.unlinkTip")}
                        aria-label={t("linked.unlinkTip")}
                        onClick={() => void handleToggleLink(item.path, true)}
                      >
                        <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71" /><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71" /></svg>
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            </div>
          )}

          <div className="ae-ws-sec">
            {recent.length === 0 ? (
              <div className="ae-ws-empty">{t("ws.recentEmpty")}</div>
            ) : (
              <div className="ae-ws-list ae-scroll" style={{ maxHeight: 280 }}>
                {recent.map((rp) => {
                  const key = normDirKey(rp);
                  const isCur = key === activeNorm;
                  const isLinked = linkedKeySet.has(key);
                  const label = rp.split(/[\\/]/).filter(Boolean).pop() ?? rp;
                  return (
                    <div key={rp} className={`ae-ws-item ${isCur ? "current" : ""}`}>
                      <button
                        type="button"
                        className="ae-ws-item-main"
                        disabled={switching || isCur}
                        title={rp}
                        onClick={() => void handleOpen(rp)}
                      >
                        <span className="ae-ws-item-title">
                          <span className="ae-ws-item-name">{label}</span>
                        </span>
                        <span className="mono ae-ws-item-path">{rp}</span>
                      </button>
                      {isCur ? (
                        <span className="ae-ws-check" aria-hidden="true">✓</span>
                      ) : (
                        <div className={`ae-ws-item-acts ${isLinked ? "always" : ""}`}>
                          {canLink && (
                            <button
                              type="button"
                              className={`ae-ws-act ${isLinked ? "active" : ""}`}
                              disabled={switching}
                              title={t(isLinked ? "linked.unlinkTip" : "linked.linkTip")}
                              aria-label={t(isLinked ? "linked.unlinkTip" : "linked.linkTip")}
                              onClick={() => void handleToggleLink(rp, isLinked)}
                            >
                              <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71" /><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71" /></svg>
                            </button>
                          )}
                          <button
                            type="button"
                            className="ae-ws-act"
                            title={t("ws.removeRecentTip")}
                            aria-label={t("ws.removeRecentTip")}
                            onClick={() => removeRecentPath(rp)}
                          >
                            ✕
                          </button>
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>

          <div className="ae-ws-foot">
            <button
              type="button"
              className="ae-ws-foot-btn"
              onClick={() => {
                setPickerMode("open");
                setDropdownOpen(false);
                props.onOpenChange(true);
              }}
            >
              <svg width="13.5" height="13.5" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" /></svg>
              <span>{t("ws.browseDirs")}</span>
            </button>
            {canLink && (
              <button
                type="button"
                className="ae-ws-foot-btn"
                onClick={() => {
                  setPickerMode("link");
                  setDropdownOpen(false);
                  props.onOpenChange(true);
                }}
              >
                <svg width="13.5" height="13.5" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71" /><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71" /></svg>
                <span>{t("linked.linkOtherBtn")}</span>
              </button>
            )}
          </div>
        </div>
      )}
      {modalNode}
    </div>
  );
}
