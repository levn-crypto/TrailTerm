import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { searchWorkspaceSymbols, type SymbolSummaryDto } from "../../bridge/commands";
import {
  applyWorkspaceReplace,
  searchWorkspaceText,
  type ReplaceReportDto,
  type SearchResultDto,
} from "../../bridge/searchGit";
import { useI18n } from "../../i18n";
import { buildPreview, hitKey, problemPaths, replaceReasonKey, type SearchRequest } from "./replacePreview";

import { SessionMemory, type SearchLocation } from "../../app/continuity";

const searches = new SessionMemory<SearchRequest & { replaceText: string; replaceOpen: boolean; top: number }>();

export interface GlobalSearchDrawerProps {
  rootPath: string;
  restoreLocation?: SearchLocation;
  captureSearch: { current: (() => SearchLocation) | null };
  workspaceId: string;
  draftPaths: string[];
  files: string[];
  initialReplaceOpen?: boolean;
  onOpenFileAtByte: (rel: string, byteStart: number, byteEnd: number) => void;
  onOpenSymbol: (sym: SymbolSummaryDto) => void;
  onFocusSymbolGraph: (sym: SymbolSummaryDto) => void;
  onOpenFile: (rel: string) => void;
  onWorkspaceMutated: () => void;
  onClose: () => void;
  onNotify: (msg: string) => void;
}

interface Review {
  request: SearchRequest;
  report?: ReplaceReportDto;
  onlyPaths?: string[];
  failure?: "search.workspaceChanged" | "search.replaceFailed";
}

export function GlobalSearchDrawer(props: GlobalSearchDrawerProps) {
  const { t } = useI18n();
  const [saved] = useState(() => {
    const previous = searches.get(props.workspaceId);
    return props.restoreLocation ? { ...previous, ...props.restoreLocation } : previous;
  });
  const [hit, setHit] = useState(props.restoreLocation?.hit);
  const [tab, setTab] = useState<"text" | "symbols">(props.initialReplaceOpen ? "text" : saved?.tab ?? "text");
  const [query, setQuery] = useState(saved?.query ?? "");
  const queryInput = useRef<HTMLInputElement>(null);
  const [replaceOpen, setReplaceOpen] = useState(props.initialReplaceOpen || saved?.replaceOpen || false);
  const [replaceText, setReplaceText] = useState(saved?.replaceText ?? "");
  const [pathPrefix, setPathPrefix] = useState(saved?.pathPrefix ?? "");
  const [caseSensitive, setCaseSensitive] = useState(saved?.caseSensitive ?? false);
  const [wholeWord, setWholeWord] = useState(saved?.wholeWord ?? false);
  const [useRegex, setUseRegex] = useState(saved?.useRegex ?? false);

  const [textResult, setTextResult] = useState<SearchResultDto | null>(null);
  const [symbols, setSymbols] = useState<SymbolSummaryDto[]>([]);
  const [excluded, setExcluded] = useState<Set<string>>(() => new Set());
  const [loading, setLoading] = useState(false);
  const [replacing, setReplacing] = useState(false);
  const [error, setError] = useState("");
  const request = useMemo<SearchRequest>(() => ({
    workspaceId: props.workspaceId, tab, query: query.trim(), pathPrefix: pathPrefix.trim(),
    caseSensitive, wholeWord, useRegex,
  }), [props.workspaceId, tab, query, pathPrefix, caseSensitive, wholeWord, useRegex]);
  const [lastReview, setLastReview] = useState<Review | null>(null);
  const review = lastReview?.request === request ? lastReview : null;
  const inFlight = useRef(false);
  const activeRequest = useRef<SearchRequest | null>(null);
  const [restored] = useState(() => saved ? request : null);
  const list = useRef<HTMLDivElement>(null);
  const pendingTop = useRef(saved?.tab === tab ? saved.top : 0);
  useLayoutEffect(() => {
    props.captureSearch.current = () => ({ ...request, query, pathPrefix, top: list.current?.scrollTop ?? 0, hit });
    return () => { props.captureSearch.current = null; };
  }, [props.captureSearch, request, query, pathPrefix, hit]);
  useLayoutEffect(() => {
    if (request !== restored) pendingTop.current = 0;
  }, [request, restored]);
  useLayoutEffect(() => {
    if (!list.current || (!textResult && !symbols.length) || !pendingTop.current) return;
    list.current.scrollTop = pendingTop.current;
    pendingTop.current = 0;
  }, [textResult, symbols]);
  useLayoutEffect(() => {
    const el = list.current;
    return () => searches.save(request.workspaceId, {
      ...request, query, pathPrefix, replaceText, replaceOpen, top: pendingTop.current || el?.scrollTop || 0,
    });
  }, [request, query, pathPrefix, replaceText, replaceOpen]);

  useEffect(() => {
    if (props.initialReplaceOpen) {
      setTab("text");
      setReplaceOpen(true);
    }
  }, [props.initialReplaceOpen]);

  // Invalidate before paint, including when clearing the input. Only the next
  // read is debounced, never the revocation of the previous preview.
  useLayoutEffect(() => {
    activeRequest.current = request;
    let current = true;
    setTextResult(null);
    setSymbols([]);
    setError("");
    setExcluded(new Set());
    const { workspaceId, query, tab, pathPrefix, ...options } = request;
    const run = Boolean(workspaceId && query && !replacing);
    setLoading(run);
    const timer = run ? window.setTimeout(async () => {
      try {
        if (tab === "text") {
          const result = await searchWorkspaceText(workspaceId, {
            ...options, query, pathPrefix: pathPrefix || undefined, maxMatches: 1000, onlyPaths: review?.onlyPaths,
          });
          if (!current || result.query !== query) return;
          if (review || request === restored) {
            // Refreshed matches may be new. Don't automatically select retries.
            setExcluded(new Set(result.files.flatMap((f) => f.hits.map((h) => hitKey(f.relativePath, h.byteStart)))));
          }
          setTextResult(result);
        } else {
          const result = await searchWorkspaceSymbols(query, 40);
          if (current) setSymbols(result.items);
        }
      } catch (err) {
        if (current) setError(err instanceof Error ? err.message : String(err));
      } finally {
        if (current) setLoading(false);
      }
    }, review ? 0 : 180) : undefined;
    return () => {
      current = false;
      activeRequest.current = null;
      window.clearTimeout(timer);
    };
  }, [request, review, replacing]);

  const preview = useMemo(() => replaceOpen && textResult
    ? buildPreview(request, textResult, replaceText, excluded, props.draftPaths) : null,
    [request, textResult, replaceOpen, replaceText, excluded, props.draftPaths]);
  const selectedCount = preview?.changes.size ?? 0;
  const report = review?.report;
  const issues = report ? [...report.skippedConflicts, ...report.failed] : [];
  const blocked = textResult?.files.some((file) => props.draftPaths.includes(file.relativePath));

  const fileMatches = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q || tab !== "symbols") return [];
    return props.files.filter((f) => f.toLowerCase().includes(q)).slice(0, 20);
  }, [props.files, query, tab]);

  function toggleHit(rel: string, byteStart: number) {
    const k = hitKey(rel, byteStart);
    setExcluded((prev) => {
      const next = new Set(prev);
      if (next.has(k)) next.delete(k);
      else next.add(k);
      return next;
    });
  }

  function toggleFile(rel: string, starts: number[]) {
    setExcluded((prev) => {
      const next = new Set(prev);
      const allOff = starts.every((s) => next.has(hitKey(rel, s)));
      for (const s of starts) {
        const k = hitKey(rel, s);
        if (allOff) next.delete(k);
        else next.add(k);
      }
      return next;
    });
  }

  function summary(rep: ReplaceReportDto) {
    return t(rep.failed.length || rep.skippedConflicts.length ? "search.replaceSummary" : "search.replaceDone", {
      files: rep.replacedFiles.length, count: rep.totalReplacements,
      conflicts: rep.skippedConflicts.length, failed: rep.failed.length,
    });
  }

  async function handleReplaceSelected() {
    if (!preview?.items.length || preview.request !== activeRequest.current || loading || inFlight.current) return;
    inFlight.current = true;
    setReplacing(true);
    try {
      const rep = await applyWorkspaceReplace(request.workspaceId, preview.items);
      if (!activeRequest.current) return;
      if (rep.replacedFiles.length) props.onWorkspaceMutated();
      props.onNotify(summary(rep));
      setLastReview({ request, report: rep, onlyPaths: review?.onlyPaths });
    } catch (err) {
      if (!activeRequest.current) return;
      const failure = String(err) === "search_workspace_changed" ? "search.workspaceChanged" : "search.replaceFailed";
      props.onNotify(t(failure));
      setLastReview({ request, onlyPaths: review?.onlyPaths, failure });
    } finally {
      inFlight.current = false;
      setReplacing(false);
    }
  }

  const filters = tab === "text" ? [
    pathPrefix.trim(), caseSensitive && t("search.caseTip"), wholeWord && t("search.wordTip"),
    useRegex && t("search.regexTip"), review?.onlyPaths?.length && t("search.restricted"),
  ].filter(Boolean) : [];
  const emptyResults = error ? null : <div className="ae-empty-hint ae-search-empty">
    <strong role="status">{t("search.noResults")}</strong>
    <code>{props.rootPath}</code>
    {filters.length > 0 && <span>{filters.join(" · ")}</span>}
    <button className="ae-btn" onClick={() => {
      if (filters.length) {
        setPathPrefix(""); setCaseSensitive(false); setWholeWord(false); setUseRegex(false);
        setLastReview(null);
        setReplaceOpen(false);
      } else setQuery("");
      queryInput.current?.focus();
    }}>{t(filters.length ? "search.clearFilters" : "search.clearQuery")}</button>
  </div>;

  return (
    <div style={{ display: "flex", flexDirection: "column", flex: 1, minHeight: 0 }}>
      <div className="ae-panel-head">
        <div className="ae-seg" style={{ padding: 2 }}>
          <button className={`ae-hud-chip ${tab === "text" ? "active" : ""}`} style={{ padding: "2px 8px", fontSize: 11 }} onClick={() => setTab("text")}>
            {t("search.tabText")}
          </button>
          <button className={`ae-hud-chip ${tab === "symbols" ? "active" : ""}`} style={{ padding: "2px 8px", fontSize: 11 }} onClick={() => setTab("symbols")}>
            {t("search.tabSymbols")}
          </button>
        </div>
        <button className="ae-icon-btn" onClick={props.onClose} title={t("common.close")}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8"><path d="M18 6 6 18M6 6l12 12" /></svg>
        </button>
      </div>

      <div style={{ padding: "8px 10px", borderBottom: "1px solid var(--line)", display: "flex", flexDirection: "column", gap: 6 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 4 }}>
          {tab === "text" && (
            <button
              className="ae-icon-btn"
              style={{ width: 22, height: 26, flexShrink: 0 }}
              title={t("search.toggleReplaceTip")}
              onClick={() => setReplaceOpen((v) => !v)}
            >
              <span style={{ fontSize: 10, transform: replaceOpen ? "rotate(90deg)" : "none", transition: "transform 120ms" }}>▸</span>
            </button>
          )}
          <input
            ref={queryInput}
            autoFocus
            className="ae-input mono"
            style={{ flex: 1, fontSize: 11.5 }}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={tab === "text" ? t("search.textPlaceholder") : t("search.emptyPrompt")}
          />
        </div>

        {tab === "text" && replaceOpen && (
          <div style={{ display: "flex", alignItems: "center", gap: 4, paddingLeft: 26 }}>
            <input
              className="ae-input mono"
              style={{ flex: 1, fontSize: 11.5 }}
              value={replaceText}
              onChange={(e) => setReplaceText(e.target.value)}
              placeholder={t("search.replacePlaceholder")}
            />
            <button
              className="ae-btn primary"
              style={{ padding: "4px 8px", fontSize: 11 }}
              disabled={loading || replacing || selectedCount === 0}
              onClick={() => void handleReplaceSelected()}
            >
              {replacing ? t("search.replacing") : t("search.replaceSelected", { count: selectedCount })}
            </button>
          </div>
        )}

        {tab === "text" && (
          <div style={{ display: "flex", alignItems: "center", gap: 4 }}>
            <input
              className="ae-input mono"
              style={{ flex: 1, fontSize: 11, padding: "3px 7px" }}
              value={pathPrefix}
              onChange={(e) => setPathPrefix(e.target.value)}
              placeholder={t("search.pathFilterPlaceholder")}
            />
            <button className={`ae-icon-btn ${caseSensitive ? "active" : ""}`} title={t("search.caseTip")} onClick={() => setCaseSensitive((v) => !v)}>Aa</button>
            <button className={`ae-icon-btn ${wholeWord ? "active" : ""}`} title={t("search.wordTip")} onClick={() => setWholeWord((v) => !v)}>ab</button>
            <button className={`ae-icon-btn ${useRegex ? "active" : ""}`} title={t("search.regexTip")} onClick={() => setUseRegex((v) => !v)}>.*</button>
          </div>
        )}

        <div style={{ fontSize: 11, color: "var(--ink-2)", display: "flex", justifyContent: "space-between", alignItems: "center" }}>
          <span>
            {loading
              ? t("search.searching")
              : tab === "text" && textResult
                ? t("search.textStats", { matches: textResult.totalMatches, files: textResult.totalFiles, ms: textResult.elapsedMs })
                : tab === "symbols"
                  ? t("search.stats", { symbols: symbols.length, files: fileMatches.length })
                  : t("search.skipNote")}
          </span>
          {tab === "text" && textResult?.truncated && <span className="ae-pill warn">{t("search.truncatedBadge")}</span>}
        </div>
        {error && <div className="ae-error-inline" role="alert" style={{ margin: 0, fontSize: 11 }}>
          {error === "search_workspace_changed" ? t("search.workspaceChanged") : error}
        </div>}
        {replaceOpen && textResult && !preview && <div role="alert">{t("search.invalidPreview")}</div>}
        {replaceOpen && textResult?.truncated && <small>{t("search.loadedOnly")}</small>}
        {replaceOpen && blocked && <small>{t("search.draftsSkipped")}</small>}
        {review && (
          <div className="ae-replace-report" role="status">
            {review.failure && <strong>{t(review.failure)}</strong>}
            {report && <strong>{summary(report)}</strong>}
            {issues.length > 0 && (
              <details open>
                <summary>{t("search.notReplaced", { count: issues.length })}</summary>
                <ul>{issues.map((item, i) => (
                  <li key={i}><code>{item.relativePath || t("search.workspace")}</code> · {t(replaceReasonKey(item.reason))}</li>
                ))}</ul>
              </details>
            )}
            {textResult && textResult.totalMatches > 0 && <div>{t("search.reselect")}</div>}
            {review.onlyPaths ? (
              <div>{t("search.issuesOnly")} <button type="button" className="ae-btn"
                onClick={() => setLastReview({ request })}>{t("search.allResults")}</button></div>
            ) : report && problemPaths(report).length > 0 && (
              <button type="button" className="ae-btn" disabled={replacing}
                onClick={() => setLastReview({ request, report, onlyPaths: problemPaths(report) })}>
                {t("search.recheck")}
              </button>
            )}
          </div>
        )}
      </div>

      <div ref={list} className="ae-scroll" style={{ flex: 1, padding: "8px 10px", display: "flex", flexDirection: "column", gap: 7 }}>
        {!query.trim() ? (
          <div className="ae-empty-hint">{tab === "text" ? t("search.emptyTextPrompt") : t("search.emptyPrompt")}</div>
        ) : tab === "text" ? (
          textResult && textResult.files.length > 0 ? (
            textResult.files.map((file) => {
              const starts = file.hits.map((h) => h.byteStart);
              const locked = props.draftPaths.includes(file.relativePath);
              const allChecked = !locked && starts.every((s) => preview?.changes.has(hitKey(file.relativePath, s)));
              return (
                <div key={file.relativePath} style={{ flexShrink: 0, border: "1px solid var(--line)", borderRadius: 8, background: "var(--surface)", overflow: "hidden" }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 6, padding: "5px 8px", background: "var(--paper)", borderBottom: "1px solid var(--line)", fontSize: 11 }}>
                    {replaceOpen && (
                      <input type="checkbox" disabled={locked || !preview || replacing} aria-label={file.relativePath}
                        checked={allChecked} onChange={() => toggleFile(file.relativePath, starts)} />
                    )}
                    <span className="mono" style={{ flex: 1, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", fontWeight: 600 }} title={file.relativePath}>
                      {file.relativePath}
                    </span>
                    {replaceOpen && locked && <small className="ae-pill amber">{t("editor.unsaved")}</small>}
                    <span className="ae-pill mono" style={{ fontSize: 9.5 }}>{file.hits.length}</span>
                  </div>
                  {file.hits.map((h) => {
                    const nextStr = preview?.changes.get(hitKey(file.relativePath, h.byteStart));
                    const checked = nextStr !== undefined;
                    return (
                      <div
                        key={h.byteStart}
                        className={hit === hitKey(file.relativePath, h.byteStart) ? "ae-current-hit" : undefined}
                        onClick={() => {
                          setHit(hitKey(file.relativePath, h.byteStart));
                          props.onOpenFileAtByte(file.relativePath, h.byteStart, h.byteEnd);
                        }}
                        style={{ display: "flex", alignItems: "flex-start", gap: 6, padding: "4px 8px", cursor: "pointer", borderBottom: "1px solid rgba(24,24,27,0.04)", fontSize: 11 }}
                      >
                        {replaceOpen && (
                          <input
                            type="checkbox"
                            disabled={locked || !preview || replacing}
                            aria-label={`${file.relativePath} L${h.line}:${h.col}`}
                            checked={checked}
                            onClick={(e) => e.stopPropagation()}
                            onChange={() => toggleHit(file.relativePath, h.byteStart)}
                          />
                        )}
                        <span className="mono" style={{ color: "var(--ink-2)", minWidth: 28, flexShrink: 0 }}>L{h.line}</span>
                        <div className="mono" style={{ flex: 1, minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", color: "var(--ink-1)" }} title={h.lineText}>
                          {replaceOpen && checked ? (
                            <>
                              <span style={{ textDecoration: "line-through", color: "var(--rose)", background: "var(--rose-soft)", padding: "0 2px", borderRadius: 3 }}>{h.matchText}</span>
                              <span> → </span>
                              <span style={{ color: "var(--green)", background: "var(--green-soft)", padding: "0 2px", borderRadius: 3 }}>{nextStr || "∅"}</span>
                              <span style={{ marginLeft: 6, color: "var(--ink-2)" }}>{h.lineText}</span>
                            </>
                          ) : (
                            h.lineText
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              );
            })
          ) : !loading ? (
            emptyResults
          ) : null
        ) : symbols.length === 0 && fileMatches.length === 0 && !loading ? (
          emptyResults
        ) : (
          <>
            {symbols.map((sym) => (
              <div
                key={sym.id}
                onClick={() => props.onOpenSymbol(sym)}
                style={{ padding: "7px 9px", borderRadius: 8, background: "var(--surface)", border: "1px solid var(--line)", cursor: "pointer", display: "flex", flexDirection: "column", gap: 3 }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                  <span className="mono" style={{ fontSize: 11.5, fontWeight: 600, color: "var(--blue)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{sym.label}</span>
                  <div style={{ display: "flex", gap: 4, flexShrink: 0 }}>
                    <span className="ae-pill" style={{ fontSize: 9.5 }}>{sym.kind}</span>
                    <button className="ae-mini-act" title={t("search.focusGraph")} onClick={(e) => { e.stopPropagation(); props.onFocusSymbolGraph(sym); }}>◎</button>
                  </div>
                </div>
                <div className="mono" style={{ fontSize: 10.5, color: "var(--ink-2)" }}>{sym.file}</div>
              </div>
            ))}
            {fileMatches.map((rel) => (
              <div key={rel} onClick={() => props.onOpenFile(rel)} className="mono" style={{ padding: "6px 9px", borderRadius: 7, background: "var(--surface)", border: "1px solid var(--line)", cursor: "pointer", fontSize: 11.5 }}>
                {rel}
              </div>
            ))}
          </>
        )}
      </div>
    </div>
  );
}
