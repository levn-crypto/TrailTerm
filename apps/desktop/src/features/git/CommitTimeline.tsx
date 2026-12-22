import { createPortal } from "react-dom";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  gitCherryPick,
  gitCommitDetail,
  gitCreateBranchAt,
  gitCreateTag,
  gitLogHistory,
  gitResetToCommit,
  gitRevertCommit,
  type CommitEntryDto,
} from "../../bridge/searchGit";
import { useI18n } from "../../i18n";
import {
  buildCommitGraph,
  classifyCommitRefs,
  type ClassifiedRef,
  type CommitGraphRow,
  type GraphSegment,
} from "./commitGraph";

const ROW_H = 28;
const MID_Y = ROW_H / 2;
const LANE_W = 14;
const PAD_L = 10;
const PAGE_STEP = 60;
const MAX_LIMIT = 200;

function cx(col: number): number {
  return PAD_L + col * LANE_W;
}

function parseErr(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err);
  try {
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed === "object" && parsed !== null && "message" in parsed && typeof parsed.message === "string") {
      return parsed.message;
    }
  } catch {
    // plain text
  }
  return raw;
}

function formatDateShort(tsSec: number): string {
  if (!tsSec) return "";
  const d = new Date(tsSec * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  const now = new Date();
  return d.getFullYear() === now.getFullYear()
    ? `${pad(d.getMonth() + 1)}-${pad(d.getDate())}`
    : `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

function formatTsFull(tsSec: number): string {
  if (!tsSec) return "";
  const d = new Date(tsSec * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function renderSeg(seg: GraphSegment, y0: number, y1: number, key: string) {
  const x1 = cx(seg.fromCol);
  const x2 = cx(seg.toCol);
  if (seg.fromCol === seg.toCol) {
    return <line key={key} x1={x1} y1={y0} x2={x2} y2={y1} stroke={seg.color} strokeWidth={1.75} />;
  }
  const dy = y1 - y0;
  const d = `M ${x1} ${y0} C ${x1} ${y0 + dy * 0.65}, ${x2} ${y0 + dy * 0.35}, ${x2} ${y1}`;
  return <path key={key} d={d} fill="none" stroke={seg.color} strokeWidth={1.75} />;
}

function CommitGraphSvg({ row }: { row: CommitGraphRow }) {
  const width = PAD_L + Math.max(1, row.rowCols) * LANE_W;
  const nodeX = cx(row.lane);
  return (
    <svg className="ae-tl-graph" width={width} height={ROW_H} viewBox={`0 0 ${width} ${ROW_H}`} aria-hidden="true">
      {row.topLines.map((s, idx) => renderSeg(s, 0, MID_Y, `t${idx}`))}
      {row.bottomLines.map((s, idx) => renderSeg(s, MID_Y, ROW_H, `b${idx}`))}
      {row.isHead ? (
        <>
          <circle cx={nodeX} cy={MID_Y} r={5.4} fill="var(--tl-bg, var(--surface))" />
          <circle cx={nodeX} cy={MID_Y} r={4.1} fill="var(--tl-bg, var(--surface))" stroke={row.color} strokeWidth={2.2} />
        </>
      ) : row.isMerge ? (
        <>
          <circle cx={nodeX} cy={MID_Y} r={5.2} fill="var(--tl-bg, var(--surface))" />
          <circle cx={nodeX} cy={MID_Y} r={4} fill="var(--tl-bg, var(--surface))" stroke={row.color} strokeWidth={1.6} />
          <circle cx={nodeX} cy={MID_Y} r={1.7} fill={row.color} />
        </>
      ) : (
        <>
          <circle cx={nodeX} cy={MID_Y} r={4.6} fill="var(--tl-bg, var(--surface))" />
          <circle cx={nodeX} cy={MID_Y} r={3.3} fill={row.color} />
        </>
      )}
    </svg>
  );
}

function refBadgeStyle(ref: ClassifiedRef, laneColor: string): React.CSSProperties | undefined {
  if (ref.kind === "head") {
    return { background: laneColor, borderColor: laneColor, color: "#ffffff" };
  }
  if (ref.kind === "remote") {
    return {
      background: `color-mix(in srgb, ${laneColor} 14%, transparent)`,
      borderColor: `color-mix(in srgb, ${laneColor} 38%, transparent)`,
      color: laneColor,
      fontWeight: 550,
    };
  }
  if (ref.kind === "branch") {
    return {
      background: `color-mix(in srgb, ${laneColor} 10%, transparent)`,
      borderColor: `color-mix(in srgb, ${laneColor} 32%, transparent)`,
      color: laneColor,
      fontWeight: 550,
    };
  }
  return undefined;
}

type PromptState =
  | { kind: "branch"; commit: CommitEntryDto }
  | { kind: "tag"; commit: CommitEntryDto }
  | null;

export function CommitTimeline(props: {
  workspaceVersion?: number;
  highlightHash?: string | null;
  hasDrafts?: boolean;
  disabled?: boolean;
  onOpenFile: (rel: string) => void;
  onMutated?: () => Promise<void>;
  onNotify?: (msg: string) => void;
}) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [allBranches, setAllBranches] = useState(true);
  const [limit, setLimit] = useState(PAGE_STEP);
  const [reloadTick, setReloadTick] = useState(0);
  const [commits, setCommits] = useState<CommitEntryDto[]>([]);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [expandedHash, setExpandedHash] = useState<string | null>(props.highlightHash ?? null);
  const [patchCache, setPatchCache] = useState<Record<string, string>>({});
  const [loadingPatch, setLoadingPatch] = useState<string | null>(null);
  const [ctxMenu, setCtxMenu] = useState<{ x: number; y: number; commit: CommitEntryDto } | null>(null);
  const [promptState, setPromptState] = useState<PromptState>(null);
  const [promptInput, setPromptInput] = useState("");
  const [tagPushRemote, setTagPushRemote] = useState(false);
  const sentinelRef = useRef<HTMLDivElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (props.highlightHash) setExpandedHash(props.highlightHash);
  }, [props.highlightHash]);

  useEffect(() => {
    let alive = true;
    const trimmed = query.trim();
    const delay = trimmed ? 160 : 0;
    const timer = window.setTimeout(() => {
      setLoading(true);
      void gitLogHistory({ limit, offset: 0, query: trimmed || undefined, allBranches })
        .then((res) => { if (alive) setCommits(res); })
        .catch(() => { if (alive) setCommits([]); })
        .finally(() => { if (alive) setLoading(false); });
    }, delay);
    return () => { alive = false; window.clearTimeout(timer); };
  }, [query, allBranches, limit, reloadTick, props.workspaceVersion]);

  // Seamless scroll-to-bottom auto-loading (replaces "Load more" button)
  const canAutoLoad = !loading && commits.length >= limit && limit < MAX_LIMIT;
  useEffect(() => {
    const el = sentinelRef.current;
    if (!el || !canAutoLoad) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          setLimit((n) => Math.min(MAX_LIMIT, n + PAGE_STEP));
        }
      },
      { rootMargin: "120px" },
    );
    observer.observe(el);
    return () => observer.disconnect();
  }, [canAutoLoad]);

  useEffect(() => {
    if (!ctxMenu) return;
    const close = () => setCtxMenu(null);
    const onPointer = (e: PointerEvent) => {
      if (!menuRef.current?.contains(e.target as Node)) close();
    };
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") close(); };
    window.addEventListener("pointerdown", onPointer, true);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("resize", close);
    window.addEventListener("scroll", close, true);
    return () => {
      window.removeEventListener("pointerdown", onPointer, true);
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("resize", close);
      window.removeEventListener("scroll", close, true);
    };
  }, [ctxMenu]);

  const showGraph = !query.trim();
  const graphRows = useMemo(() => (showGraph ? buildCommitGraph(commits) : []), [commits, showGraph]);

  async function loadPatch(hash: string) {
    if (patchCache[hash]) return;
    setLoadingPatch(hash);
    try {
      const res = await gitCommitDetail(hash);
      setPatchCache((prev) => ({ ...prev, [hash]: res.patch }));
    } finally {
      setLoadingPatch(null);
    }
  }

  async function runCommitAction(fn: () => Promise<void>, changesFiles = true) {
    if (busy || props.disabled) return;
    if (changesFiles && props.hasDrafts) {
      props.onNotify?.(t("draft.saveFirst"));
      return;
    }
    setBusy(true);
    setError("");
    try {
      await fn();
      setReloadTick((v) => v + 1);
      await props.onMutated?.();
    } catch (err) {
      setError(parseErr(err));
    } finally {
      setBusy(false);
    }
  }

  function copyHash(val: string) {
    void navigator.clipboard?.writeText(val).catch(() => undefined);
    props.onNotify?.(t("git.ctxCopiedHash", { hash: val }));
  }

  function openContextMenu(e: React.MouseEvent, commit: CommitEntryDto) {
    e.preventDefault();
    const menuW = 240;
    const menuH = 260;
    const x = Math.min(e.clientX, window.innerWidth - menuW - 8);
    const y = Math.min(e.clientY, window.innerHeight - menuH - 8);
    setCtxMenu({ x: Math.max(8, x), y: Math.max(8, y), commit });
  }

  return (
    <div style={{ padding: "8px 10px 12px", display: "flex", flexDirection: "column", gap: 8 }}>
      {error && <div className="ae-error-inline" role="alert" style={{ margin: 0 }}>{error}</div>}

      <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
        <input
          className="ae-input"
          style={{ flex: 1, fontSize: 11.5 }}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t("git.historyFilter")}
        />
        {query && (
          <button type="button" className="ae-icon-btn" title={t("common.close")} aria-label={t("common.close")} onClick={() => setQuery("")}>
            ✕
          </button>
        )}
        <button
          type="button"
          className={`ae-btn${allBranches ? " active" : ""}`}
          style={{ padding: "3px 8px", fontSize: 11 }}
          onClick={() => { setAllBranches((v) => !v); setLimit(PAGE_STEP); }}
        >
          {allBranches ? t("git.historyAllBranches") : t("git.historyCurrentBranch")}
        </button>
      </div>

      {promptState && (
        <form
          className="ae-git-inline-form"
          style={{ padding: "6px 8px", borderRadius: 7, background: "var(--paper)", border: "1px solid var(--line)" }}
          onSubmit={(e) => {
            e.preventDefault();
            const val = promptInput.trim();
            if (!val) return;
            const current = promptState;
            setPromptState(null);
            if (current.kind === "branch") {
              void runCommitAction(async () => {
                const created = await gitCreateBranchAt(val, current.commit.hash);
                props.onNotify?.(t("git.ctxBranchCreated", { branch: created, hash: current.commit.shortHash }));
              });
            } else {
              void runCommitAction(async () => {
                const created = await gitCreateTag(val, current.commit.hash, tagPushRemote);
                props.onNotify?.(t(tagPushRemote ? "git.ctxTagCreatedPushed" : "git.ctxTagCreated", { tag: created }));
              }, false);
            }
          }}
        >
          <span style={{ fontSize: 11, fontWeight: 600, color: "var(--ink-1)", whiteSpace: "nowrap" }}>
            {promptState.kind === "branch"
              ? t("git.ctxBranchAtPrompt", { hash: promptState.commit.shortHash })
              : t("git.ctxTagPrompt", { hash: promptState.commit.shortHash })}
          </span>
          <input
            className="ae-input mono"
            autoFocus
            style={{ flex: "1 1 140px", fontSize: 11.5 }}
            value={promptInput}
            onChange={(e) => setPromptInput(e.target.value)}
            onKeyDown={(e) => { if (e.key === "Escape") setPromptState(null); }}
            placeholder={promptState.kind === "branch" ? t("git.newBranchPlaceholder") : t("git.ctxTagPlaceholder")}
          />
          {promptState.kind === "tag" && (
            <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 11, color: "var(--ink-2)", userSelect: "none" }}>
              <input type="checkbox" checked={tagPushRemote} onChange={(e) => setTagPushRemote(e.target.checked)} />
              <span>{t("git.ctxTagPush")}</span>
            </label>
          )}
          <button type="submit" className="ae-btn primary" style={{ padding: "3px 8px", fontSize: 11 }} disabled={busy || !promptInput.trim()}>
            {t("common.confirm")}
          </button>
          <button type="button" className="ae-icon-btn" title={t("common.cancel")} onClick={() => setPromptState(null)}>✕</button>
        </form>
      )}

      {loading && commits.length === 0 ? (
        <div className="ae-empty-hint">{t("common.loading")}</div>
      ) : commits.length === 0 ? (
        <div className="ae-empty-hint">{t("git.noCommits")}</div>
      ) : (
        <>
          <div className="ae-timeline">
            {commits.map((c, idx) => {
              const row = showGraph ? graphRows[idx] : undefined;
              const isHead = row ? row.isHead : c.refs.some((r) => r === "HEAD" || r.startsWith("HEAD -> "));
              const isOpen = expandedHash === c.hash || expandedHash === c.shortHash;
              const refs = classifyCommitRefs(c.refs);
              const visibleRefs = refs.slice(0, 2);
              const extraRefs = refs.length - visibleRefs.length;
              const laneColor = row?.color ?? "var(--blue)";
              const detailRailW = row && row.afterLanes.length > 0
                ? PAD_L + (Math.max(...row.afterLanes.map((l) => l.col)) + 1) * LANE_W
                : PAD_L + LANE_W;

              return (
                <div key={c.hash} className="ae-tl-entry">
                  <div
                    className={`ae-tl-row${isOpen ? " open" : ""}`}
                    onClick={() => setExpandedHash(isOpen ? null : c.hash)}
                    onContextMenu={(e) => openContextMenu(e, c)}
                    title={`${c.shortHash} · ${c.author} · ${formatTsFull(c.timestamp)}\n${c.subject}`}
                  >
                    {row ? (
                      <CommitGraphSvg row={row} />
                    ) : (
                      <svg className="ae-tl-graph" width={20} height={ROW_H} viewBox={`0 0 20 ${ROW_H}`} aria-hidden="true">
                        <circle cx={10} cy={MID_Y} r={3.2} fill={isHead ? "var(--blue)" : "var(--ink-2)"} opacity={isHead ? 1 : 0.6} />
                      </svg>
                    )}
                    <div className="ae-tl-content">
                      <span className={`ae-tl-subj${isHead ? " head" : ""}`}>{c.subject}</span>
                      <span className="ae-tl-author">{c.author}</span>
                      <span className="ae-tl-spacer" />
                      {visibleRefs.length > 0 && (
                        <span className="ae-tl-refs">
                          {visibleRefs.map((r) => (
                            <span
                              key={r.raw}
                              className={`ae-tl-ref${r.kind === "head" ? " head" : ""}`}
                              style={refBadgeStyle(r, laneColor)}
                              title={r.raw}
                            >
                              {r.label}
                            </span>
                          ))}
                          {extraRefs > 0 && (
                            <span className="ae-tl-ref" title={refs.map((r) => r.raw).join(", ")}>
                              +{extraRefs}
                            </span>
                          )}
                        </span>
                      )}
                      <span className="ae-tl-date mono">{formatDateShort(c.timestamp)}</span>
                    </div>
                  </div>

                  {isOpen && (
                    <div className="ae-tl-detail-wrap" onClick={(e) => e.stopPropagation()}>
                      {row && (
                        <div className="ae-tl-detail-rail" style={{ width: detailRailW }}>
                          <svg width={detailRailW} height="100%" style={{ position: "absolute", inset: 0, display: "block" }} aria-hidden="true">
                            {row.afterLanes.map((l) => (
                              <line key={l.col} x1={cx(l.col)} y1={0} x2={cx(l.col)} y2="100%" stroke={l.color} strokeWidth={1.75} />
                            ))}
                          </svg>
                        </div>
                      )}
                      <div className="ae-tl-detail">
                        <div className="ae-tl-detail-meta">
                          <code style={{ fontSize: 10.5, cursor: "pointer" }} title={t("git.ctxCopyFullHash")} onClick={() => copyHash(c.hash)}>{c.shortHash}</code>
                          <span>{c.author}</span>
                          <span className="mono">{formatTsFull(c.timestamp)}</span>
                          {c.parents.length > 1 && <span className="mono">merge ({c.parents.length})</span>}
                        </div>
                        {c.files.map((f) => (
                          <div key={f.relativePath} className="ae-git-row" style={{ padding: "2px 6px" }} onClick={() => props.onOpenFile(f.relativePath)} title={f.relativePath}>
                            <span className="mono ae-git-fdir" style={{ color: "var(--blue)" }}>{f.relativePath}</span>
                            <span className="ae-git-stats mono">
                              {f.binary ? "BIN" : (
                                <>
                                  {f.added > 0 && <span style={{ color: "var(--green)" }}>+{f.added}</span>}
                                  {f.removed > 0 && <span style={{ color: "var(--rose)" }}>-{f.removed}</span>}
                                </>
                              )}
                            </span>
                          </div>
                        ))}
                        <div style={{ marginTop: 2 }}>
                          {patchCache[c.hash] ? (
                            <pre className="ae-pre" style={{ margin: 0, maxHeight: 280 }}>{patchCache[c.hash]}</pre>
                          ) : (
                            <button type="button" className="ae-btn" style={{ padding: "2px 8px", fontSize: 11 }} disabled={loadingPatch === c.hash} onClick={() => void loadPatch(c.hash)}>
                              {loadingPatch === c.hash ? t("git.loadingPatch") : t("git.viewDiff")}
                            </button>
                          )}
                        </div>
                      </div>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
          {canAutoLoad && <div ref={sentinelRef} style={{ height: 1 }} aria-hidden="true" />}
        </>
      )}

      {ctxMenu && createPortal(
        <div
          ref={menuRef}
          className="ae-ctx-menu"
          role="menu"
          style={{ left: ctxMenu.x, top: ctxMenu.y, minWidth: 220 }}
          onClick={(e) => e.stopPropagation()}
        >
          <button type="button" className="ae-ctx-item" onClick={() => { copyHash(ctxMenu.commit.shortHash); setCtxMenu(null); }}>
            {t("git.ctxCopyShortHash", { hash: ctxMenu.commit.shortHash })}
          </button>
          <button type="button" className="ae-ctx-item" onClick={() => { copyHash(ctxMenu.commit.hash); setCtxMenu(null); }}>
            {t("git.ctxCopyFullHash")}
          </button>
          <div style={{ height: 1, background: "var(--line)", margin: "3px 4px" }} />
          <button
            type="button"
            className="ae-ctx-item"
            disabled={busy || props.disabled}
            onClick={() => {
              const target = ctxMenu.commit;
              setCtxMenu(null);
              void runCommitAction(async () => {
                await gitCherryPick(target.hash);
                props.onNotify?.(t("git.ctxCherryPickDone", { hash: target.shortHash }));
              });
            }}
          >
            {t("git.ctxCherryPick")}
          </button>
          <button
            type="button"
            className="ae-ctx-item"
            disabled={busy || props.disabled}
            onClick={() => {
              setPromptState({ kind: "branch", commit: ctxMenu.commit });
              setPromptInput("");
              setCtxMenu(null);
            }}
          >
            {t("git.ctxBranchAt")}
          </button>
          <button
            type="button"
            className="ae-ctx-item"
            disabled={busy || props.disabled}
            onClick={() => {
              setPromptState({ kind: "tag", commit: ctxMenu.commit });
              setPromptInput("");
              setTagPushRemote(false);
              setCtxMenu(null);
            }}
          >
            {t("git.ctxCreateTag")}
          </button>
          <div style={{ height: 1, background: "var(--line)", margin: "3px 4px" }} />
          <button
            type="button"
            className="ae-ctx-item"
            disabled={busy || props.disabled}
            onClick={() => {
              const target = ctxMenu.commit;
              setCtxMenu(null);
              if (!window.confirm(t("git.ctxRevertConfirm", { hash: target.shortHash, subject: target.subject }))) return;
              void runCommitAction(async () => {
                await gitRevertCommit(target.hash);
                props.onNotify?.(t("git.ctxRevertDone", { hash: target.shortHash }));
              });
            }}
          >
            {t("git.ctxRevert")}
          </button>
          <button
            type="button"
            className="ae-ctx-item"
            disabled={busy || props.disabled}
            onClick={() => {
              const target = ctxMenu.commit;
              setCtxMenu(null);
              if (!window.confirm(t("git.ctxResetConfirm", { hash: target.shortHash }))) return;
              void runCommitAction(async () => {
                await gitResetToCommit(target.hash, "soft");
                props.onNotify?.(t("git.ctxResetDone", { hash: target.shortHash, mode: "soft" }));
              }, false);
            }}
          >
            {t("git.ctxResetSoft")}
          </button>
          <button
            type="button"
            className="ae-ctx-item"
            disabled={busy || props.disabled}
            onClick={() => {
              const target = ctxMenu.commit;
              setCtxMenu(null);
              if (!window.confirm(t("git.ctxResetConfirm", { hash: target.shortHash }))) return;
              void runCommitAction(async () => {
                await gitResetToCommit(target.hash, "mixed");
                props.onNotify?.(t("git.ctxResetDone", { hash: target.shortHash, mode: "mixed" }));
              }, false);
            }}
          >
            {t("git.ctxResetMixed")}
          </button>
        </div>,
        document.body,
      )}
    </div>
  );
}
