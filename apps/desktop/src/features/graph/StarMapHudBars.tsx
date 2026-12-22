import { useEffect, useRef, useState } from "react";
import { ModalDialog } from "../../app/ModalDialog";
import { traceErrorStack } from "../../bridge/graphS24";
import { stackIssue, traceSummary } from "./traceSelection";
import type {
  EndpointChainDto,
  EndpointSummaryDto,
  GraphAnalyticsDto,
  ImpactRadiusDto,
  StackTraceDto,
} from "../../bridge/graphS24";
import { useI18n } from "../../i18n";

export type GraphFilterKind = "orphans" | "hubs" | "cycles" | null;

export interface StarMapHudBarsProps {
  mode: "project" | "file" | "api" | "diff";
  analytics: GraphAnalyticsDto | null;
  activeFilter: GraphFilterKind;
  onToggleFilter: (f: Exclude<GraphFilterKind, null>) => void;
  endpoints: EndpointSummaryDto[];
  activeChain: EndpointChainDto | null;
  onSelectEndpoint: (ep: EndpointSummaryDto) => void;
  impact: ImpactRadiusDto | null;
  impactLoading: boolean;
  changedCount: number;
  onOpenFile: (rel: string, range?: { startByte: number; endByte: number }, workspacePath?: string) => void;
  onInjectToTerminal: (cmd: string) => void;
  trace?: {
    result: StackTraceDto | null;
    onResult: (result: StackTraceDto | null) => void;
    onOpenLine: (path: string, line: number) => void;
    onSendToTerminal: (refs: string) => void;
    onReturn: () => void;
  };
}

export function StarMapHudBars(props: StarMapHudBarsProps) {
  return (
    <>
      {props.trace && <TraceHud {...props.trace} />}
      {!props.trace?.result && <ModeHud {...props} />}
    </>
  );
}

function TraceHud({ result, onResult, onOpenLine, onSendToTerminal, onReturn }: NonNullable<StarMapHudBarsProps["trace"]>) {
  const { t } = useI18n();
  const [editing, setEditing] = useState(false);
  const [rawStack, setRawStack] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const request = useRef(0);
  const summary = result && traceSummary(result);
  const frames = summary?.frames ?? [];

  useEffect(() => () => { request.current += 1; }, []);

  async function analyze() {
    if (!rawStack.trim() || busy) return;
    const issue = stackIssue(rawStack);
    if (issue) {
      setError(t(issue));
      return;
    }
    const ticket = ++request.current;
    setBusy(true);
    setError("");
    try {
      const result = await traceErrorStack(rawStack);
      if (ticket !== request.current) return;
      onResult(result);
      setEditing(false);
      setRawStack("");
    } catch {
      if (ticket === request.current) setError(t("trace.failed"));
    } finally {
      if (ticket === request.current) setBusy(false);
    }
  }

  return (
    <div className="ae-trace-hud">
      <div className="ae-trace-actions">
        <button className={`ae-hud-chip ${result ? "active" : ""}`} onClick={() => setEditing(true)}>{t("trace.title")}</button>
        {result && summary && <>
          {result.sourceLabel && <strong>{result.sourceLabel}</strong>}
          <span role="status">{t("trace.summary", { parsed: summary.parsed, matched: frames.length })}</span>
          {summary.filtered > 0 && <span>{t("trace.filtered", { count: summary.filtered })}</span>}
          {summary.missing > 0 && <span>{t("trace.missing", { count: summary.missing })}</span>}
          {summary.unindexed > 0 && <span>{t("trace.unindexed", { count: summary.unindexed })}</span>}
          {result.sourceSession && <button className="ae-btn" onClick={onReturn}>{t("trace.return")}</button>}
          {Boolean(result.terminalReferences) && <button className="ae-btn" onClick={() => onSendToTerminal(result.terminalReferences)}>{t(result.sourceSession ? "trace.sendSource" : "trace.send")}</button>}
          <button className="ae-btn" onClick={() => onResult(null)}>{t("trace.clear")}</button>
        </>}
      </div>
      {result && (frames.length ? (
        <ol className="ae-trace-frames">
          {frames.map((frame) => <li key={frame.index}>
            <button className="ae-btn mono" onClick={() => onOpenLine(frame.relativePath, frame.line)}>
              {frame.relativePath}:{frame.line}
            </button>
          </li>)}
        </ol>
      ) : <p className="ae-trace-empty">{t(summary?.parsed ? "trace.empty" : "trace.unrecognized")}</p>)}
      {editing && <ModalDialog title={t("trace.title")} onClose={() => { if (!busy) setEditing(false); }}>
        <form className="ae-dialog-body ae-trace-form" onSubmit={(event) => { event.preventDefault(); void analyze(); }}>
          <label htmlFor="ae-trace-stack">{t("trace.input")}</label>
          <textarea id="ae-trace-stack" className="mono" autoFocus rows={9} value={rawStack} disabled={busy}
            onChange={(event) => setRawStack(event.target.value)} spellCheck={false} />
          {error && <span role="alert">{error}</span>}
          <button type="submit" className="ae-btn primary" disabled={!rawStack.trim() || busy}>
            {t(busy ? "trace.loading" : "trace.analyze")}
          </button>
        </form>
      </ModalDialog>}
    </div>
  );
}

function ModeHud(props: StarMapHudBarsProps) {
  const { t } = useI18n();
  const [routeFilter, setRouteFilter] = useState("");

  if ((props.mode === "project" || props.mode === "file") && props.analytics) {
    const oCount = props.analytics.orphanNodeIds.length;
    const hCount = props.analytics.hubs.length;
    const cCount = props.analytics.cycleCount;
    return (
      <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap", padding: "5px 10px", borderBottom: "1px solid var(--line)", background: "rgba(250,249,246,0.88)", fontSize: 11 }}>
        <button
          className={`ae-chip ${props.activeFilter === "orphans" ? "active" : ""}`}
          title={t("graph.filterOrphansTip")}
          onClick={() => props.onToggleFilter("orphans")}
        >
          {t("graph.filterOrphans")} <span className="mono">{oCount}</span>
        </button>
        <button
          className={`ae-chip ${props.activeFilter === "hubs" ? "active" : ""}`}
          title={t("graph.filterHubsTip")}
          onClick={() => props.onToggleFilter("hubs")}
        >
          {t("graph.filterHubs")} <span className="mono">{hCount}</span>
        </button>
        <button
          className={`ae-chip ${props.activeFilter === "cycles" ? "active" : ""}`}
          style={cCount > 0 && props.activeFilter === "cycles" ? { borderColor: "var(--rose)", color: "var(--rose)", background: "var(--rose-soft)" } : undefined}
          title={t("graph.filterCyclesTip")}
          onClick={() => props.onToggleFilter("cycles")}
        >
          {t("graph.filterCycles")} <span className="mono">{cCount}</span>
        </button>
      </div>
    );
  }

  if (props.mode === "api") {
    const q = routeFilter.trim().toLowerCase();
    const visibleEps = props.endpoints.filter(
      (e) =>
        !q ||
        e.rawPath.toLowerCase().includes(q) ||
        e.handlerName.toLowerCase().includes(q) ||
        e.httpMethod.toLowerCase().includes(q),
    );
    return (
      <div style={{ padding: "6px 10px", borderBottom: "1px solid var(--line)", background: "rgba(255,255,255,0.92)", display: "flex", flexDirection: "column", gap: 6 }}>
        {props.endpoints.length === 0 ? (
          <div style={{ fontSize: 11.5, color: "var(--ink-2)" }}>{t("graph.noEndpoints")}</div>
        ) : (
          <>
            <input
              className="ae-input mono"
              style={{ fontSize: 11.5, padding: "4px 8px" }}
              value={routeFilter}
              onChange={(e) => setRouteFilter(e.target.value)}
              placeholder={t("graph.routeSearchPlaceholder")}
            />
            <div style={{ display: "flex", gap: 5, flexWrap: "wrap", maxHeight: 74, overflowY: "auto" }}>
              {!visibleEps.length && <>
                <span role="status">{t("search.noResults")}</span>
                <button className="ae-btn" onClick={() => setRouteFilter("")}>{t("search.clearFilters")}</button>
              </>}
              {visibleEps.slice(0, 24).map((ep) => {
                const active = props.activeChain?.endpoint.endpointId === ep.endpointId &&
                  props.activeChain.endpoint.workspacePath === ep.workspacePath;
                return (
                  <button
                    key={`${ep.workspacePath ?? ""}:${ep.endpointId}`}
                    className={`ae-chip mono ${active ? "active" : ""}`}
                    style={{ maxWidth: 280, fontSize: 11 }}
                    title={`${ep.workspaceLabel ? `[${ep.workspaceLabel}] ` : ""}${ep.framework} · ${ep.relativePath}`}
                    onClick={() => props.onSelectEndpoint(ep)}
                  >
                    {ep.isLinked && ep.workspaceLabel && <span style={{ color: "var(--accent)", marginRight: 4 }}>[{ep.workspaceLabel}]</span>}
                    <strong>{ep.httpMethod}</strong> {ep.rawPath}
                  </button>
                );
              })}
            </div>
            {props.activeChain && (
              <div style={{ display: "flex", alignItems: "center", gap: 5, flexWrap: "wrap", paddingTop: 4, borderTop: "1px solid var(--line)", fontSize: 10.5 }}>
                <span style={{ color: "var(--ink-2)" }}>{t("graph.chainSteps", { count: props.activeChain.steps.length })}</span>
                {props.activeChain.steps.slice(0, 10).map((st, idx) => {
                  const key = `${st.stage}:${st.label}:${idx}`;
                  const className = `ae-pill mono ${st.stage === "handler" ? "amber" : st.stage === "test" ? "good" : "accent"}`;
                  const label = st.label.includes(" #") ? t("graph.inlineCallback") : (st.label.split(".").pop() || t("graph.dynamicCallback"));
                  const range = st.byteStart === undefined || st.byteEnd === undefined
                    ? undefined : { startByte: st.byteStart, endByte: st.byteEnd };
                  const file = st.file;
                  return file
                    ? <button key={key} type="button" className={className} onClick={() => props.onOpenFile(file, range, st.workspacePath)}>{st.stage}: {label}</button>
                    : <span key={key} className={className}>{st.stage}: {label}</span>;
                })}
              </div>
            )}
            {props.activeChain && props.activeChain.frontendCalls.length > 0 && (
              <div style={{ display: "grid", gap: 4, maxHeight: 112, overflowY: "auto", fontSize: 11 }}>
                <span style={{ color: "var(--ink-2)" }}>{t("graph.frontendCalls", { count: props.activeChain.frontendCalls.length })}</span>
                {props.activeChain.frontendCalls.map((call) => (
                  <div key={`${call.workspacePath ?? ""}:${call.relativePath}:${call.startByte}`} style={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 5 }}>
                    <button
                      type="button"
                      className="ae-chip mono"
                      title={call.workspaceLabel ? `[${call.workspaceLabel}] ${call.relativePath}` : call.relativePath}
                      onClick={() => props.onOpenFile(call.relativePath, { startByte: call.startByte, endByte: call.endByte }, call.workspacePath)}
                    >
                      {call.callerLabel ?? call.relativePath} · {call.api} · {call.httpMethod} {call.normalizedPath}
                    </button>
                    {call.status === "ambiguous" && (
                      <>
                        <span className="ae-pill amber">{t("graph.apiAmbiguous")}</span>
                        {call.candidates.map((candidate) => (
                          <button
                            key={candidate.endpointId}
                            type="button"
                            className="ae-chip mono"
                            title={candidate.relativePath}
                            aria-pressed={candidate.endpointId === props.activeChain?.endpoint.endpointId}
                            onClick={() => props.onSelectEndpoint(candidate)}
                          >
                            {candidate.framework} · {candidate.handlerName}
                          </button>
                        ))}
                      </>
                    )}
                  </div>
                ))}
              </div>
            )}
          </>
        )}
      </div>
    );
  }

  if (props.mode === "diff") {
    return (
      <div style={{ padding: "6px 10px", borderBottom: "1px solid var(--line)", background: "rgba(255,255,255,0.92)", display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap", fontSize: 11.5 }}>
        {props.impactLoading || !props.impact || props.impact.changedNodeIds.length === 0 ? (
          <span style={{ color: "var(--ink-2)" }}>{t(props.impactLoading ? "common.loading"
            : !props.changedCount ? "graph.noChangedImpact" : props.impact ? "graph.unmapped" : "graph.notAnalyzed",
            { count: props.changedCount })}</span>
        ) : (
          <>
            <span style={{ color: "var(--ink-1)" }}>
              {t("graph.impactSummary", {
                count: props.changedCount,
                symbols: props.impact.affectedSymbols.length,
                endpoints: props.impact.affectedEndpoints.length,
                tests: props.impact.recommendedTests.length,
              })}
            </span>
            {props.impact.recommendedTests.length > 0 && (
              <button
                className="ae-btn primary"
                style={{ padding: "2px 8px", fontSize: 11 }}
                onClick={() => props.onInjectToTerminal(`pytest ${props.impact!.recommendedTests.join(" ")}`)}
              >
                {t("graph.sendTestsBtn")}
              </button>
            )}
            {(props.impact.crossRepoCallers?.length ?? 0) > 0 && (
              <div style={{ width: "100%", display: "flex", alignItems: "center", flexWrap: "wrap", gap: 5, paddingTop: 4, borderTop: "1px solid var(--line)", fontSize: 10.5 }}>
                <span style={{ color: "var(--accent)", fontWeight: 600 }}>
                  {t("linked.crossCallers", { count: props.impact.crossRepoCallers!.length })}
                </span>
                {props.impact.crossRepoCallers!.slice(0, 12).map((c) => (
                  <button
                    key={`${c.workspacePath}:${c.relativePath}:${c.startByte}`}
                    type="button"
                    className="ae-chip mono"
                    title={`[${c.workspaceLabel}] ${c.relativePath}`}
                    onClick={() => props.onOpenFile(c.relativePath, { startByte: c.startByte, endByte: c.endByte }, c.workspacePath)}
                  >
                    [{c.workspaceLabel}] {c.relativePath} · {c.httpMethod} {c.normalizedPath}
                  </button>
                ))}
              </div>
            )}
          </>
        )}
      </div>
    );
  }

  return null;
}
