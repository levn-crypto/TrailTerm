import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ModalDialog } from "../../app/ModalDialog";
import { SettingsPopover } from "../../app/SettingsPopover";
import {
  buildHandoffPacket,
  forkCliSession,
  listCliSessions,
  previewCliSession,
  refineHandoffPacket,
  type CliSessionPreviewDto,
  type CliSessionSummaryDto,
  type HandoffPacketDto,
} from "../../bridge/sessions";
import { useI18n } from "../../i18n";
import { isClaudeCrossWorkspace } from "./sessionForkHint";

interface Props {
  open: boolean;
  onClose: () => void;
  workspaceId?: string;
  allowedRoots?: string[];
  onForkStarted: (terminal: import("../../bridge/pty").PtySessionDto) => void;
  destination?: string;
  onInjectTerminal: (text: string) => Promise<boolean>;
  onNotify: (msg: string) => void;
}

interface PacketFeedback {
  needsSettings?: boolean;
  packet: HandoffPacketDto;
  error?: boolean;
  message: string;
}

function pad2(n: number): string {
  return String(n).padStart(2, "0");
}

function fmtSmartEpoch(secs: number, todayLabel: string, yesterdayLabel: string): string {
  if (!secs) return "";
  const d = new Date(secs * 1000);
  const now = new Date();
  const hhmm = `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
  const startToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const startTarget = new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  const diffDays = Math.round((startToday - startTarget) / 86_400_000);
  if (diffDays === 0) return `${todayLabel} ${hhmm}`;
  if (diffDays === 1) return `${yesterdayLabel} ${hhmm}`;
  return `${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${hhmm}`;
}

function fmtTurnTs(iso: string | null): string {
  if (!iso) return "";
  const ms = Date.parse(iso);
  if (Number.isNaN(ms)) return "";
  const d = new Date(ms);
  return `${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}

function cwdBasename(cwd: string | null): string {
  if (!cwd) return "";
  return cwd.split(/[\\/]/).filter(Boolean).pop() ?? cwd;
}

export function SessionInspectorModal({ open, onClose, onInjectTerminal, onNotify, destination, workspaceId, allowedRoots, onForkStarted }: Props) {
  const [settings, setSettings] = useState(false);
  const [sending, setSending] = useState(false);
  const [sendFailed, setSendFailed] = useState(false);
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  const { t, locale } = useI18n();
  const [provider, setProvider] = useState<"all" | "codex" | "claude" | "agy" | "opencode" | "pi">("all");
  const [includeAll, setIncludeAll] = useState(false);
  const [sessionQuery, setSessionQuery] = useState("");
  const [turnQuery, setTurnQuery] = useState("");
  const [newestFirst, setNewestFirst] = useState(true);
  const [filesExpanded, setFilesExpanded] = useState(false);
  const [expandedTurns, setExpandedTurns] = useState<Record<number, boolean>>({});

  const [sessions, setSessions] = useState<CliSessionSummaryDto[]>([]);
  const [loading, setLoading] = useState(false);
  const [selected, setSelected] = useState<CliSessionSummaryDto | null>(null);
  const [preview, setPreview] = useState<CliSessionPreviewDto | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewError, setPreviewError] = useState("");
  const [handoff, setHandoff] = useState<HandoffPacketDto | null>(null);
  const [draftFork, setDraftFork] = useState<{ file: string; ws: string; turn: number; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [refining, setRefining] = useState(false);
  const [copying, setCopying] = useState(false);
  const [aiFeedback, setAiFeedback] = useState<PacketFeedback | null>(null);
  const [copyFeedback, setCopyFeedback] = useState<PacketFeedback | null>(null);
  const packetPreview = useRef<HTMLPreElement>(null);

  async function selectSession(item: CliSessionSummaryDto) {
    setDraftFork(null);
    setSelected(item);
    setHandoff(null);
    setTurnQuery("");
    setFilesExpanded(false);
    setExpandedTurns({});
    setPreviewLoading(true);
    setPreviewError("");
    try {
      const prev = await previewCliSession(item.provider, item.filePath);
      if (mounted.current) setPreview(prev);
    } catch (err) {
      if (mounted.current) {
        setPreview(null);
        setPreviewError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (mounted.current) setPreviewLoading(false);
    }
  }

  async function refreshList() {
    setLoading(true);
    try {
      const list = await listCliSessions({ provider, includeAll, limit: 40 });
      if (!mounted.current) return;
      setSessions(list);
      const keep = selected && list.find((x) => x.filePath === selected.filePath);
      if (keep) {
        void selectSession(keep);
      } else if (list.length > 0) {
        void selectSession(list[0]);
      } else {
        setSelected(null);
        setPreview(null);
      }
    } catch {
      if (mounted.current) setSessions([]);
    } finally {
      if (mounted.current) setLoading(false);
    }
  }

  useEffect(() => {
    if (!open) return;
    setHandoff(null);
    void refreshList();
  }, [open, provider, includeAll]);

  async function handleGenerateHandoff(session: CliSessionSummaryDto | null, upToTurn?: number) {
    setBusy(true);
    setHandoff(null);
    try {
      const res = await buildHandoffPacket({
        provider: session?.provider,
        filePath: session?.filePath,
        upToTurn,
        locale,
      });
      setHandoff(res);
    } catch (err) {
      onNotify(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleRefineHandoff() {
    if (!handoff || refining) return;
    setRefining(true);
    setAiFeedback(null);
    try {
      if (handoff.kind === "workspace") {
        const result = await buildHandoffPacket({ locale, workspaceAi: true });
        setHandoff((current) => current === handoff ? result : current);
        setAiFeedback({ packet: result, message: t("sess.workspaceAiDone") });
        return;
      }
      const res = await refineHandoffPacket(handoff.markdown, locale);
      const result = { ...handoff, markdown: res.markdown, approxTokens: res.approxTokens };
      setHandoff((current) => current === handoff ? result : current);
      const sec = (res.elapsedMs / 1000).toFixed(1);
      const label = res.model ? `${res.provider} (${res.model})` : res.provider;
      setAiFeedback({ packet: result, message: t("sess.refinedDone", { provider: label, sec }) });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      setAiFeedback({
        packet: handoff,
        error: true,
        needsSettings: message === "workspace_ai_not_configured" || message === "workspace_ai_config_failed",
        message: message === "workspace_ai_not_configured" ? t("sess.workspaceAiNeedsApi")
          : message === "workspace_ai_config_failed" ? t("settings.aiLoadFailed")
          : message === "workspace_ai_request_failed" ? t("sess.workspaceAiRequestFailed")
            : message === "workspace_ai_failed" ? t("sess.workspaceAiFailed") : message,
      });
    } finally {
      setRefining(false);
    }
  }

  async function handleCopyHandoff() {
    if (!handoff || copying) return;
    const pre = packetPreview.current;
    setCopying(true);
    setCopyFeedback(null);
    try {
      await navigator.clipboard.writeText(handoff.markdown);
      setCopyFeedback({ packet: handoff, message: t("sess.copiedToast") });
    } catch {
      if (!pre || packetPreview.current !== pre || pre.textContent !== handoff.markdown) return;
      const selection = window.getSelection();
      if (selection) {
        const range = document.createRange();
        range.selectNodeContents(pre);
        pre.focus({ preventScroll: true });
        selection.removeAllRanges();
        selection.addRange(range);
      }
      setCopyFeedback({ packet: handoff, error: true, message: t(selection ? "sess.copySelected" : "sess.copyPacketFailed") });
    } finally {
      setCopying(false);
    }
  }

  async function deliver(text: string, success: string) {
    if (!mounted.current || sending) return;
    setSending(true);
    setSendFailed(false);
    const ok = await onInjectTerminal(text).catch(() => false);
    if (!mounted.current) return;
    setSending(false);
    if (!ok) { setSendFailed(true); return; }
    onNotify(success);
    onClose();
  }

  const contextOnly = selected?.provider === "agy";
  const claudeCrossWorkspace = isClaudeCrossWorkspace(selected?.provider, preview?.summary.cwd ?? selected?.cwd, allowedRoots);
  async function handleForkAtTurn(turnIndex: number, approvedContext?: string) {
    if (!workspaceId || !selected || busy || sending || !preview || preview.summary.sessionId !== selected.sessionId) return;
    const turn = preview.turns.find(item => item.turnIndex === turnIndex);
    if (!turn) return;
    setBusy(true);
    setDraftFork(null);
    setHandoff(null);
    try {
      const res = await forkCliSession({
        provider: selected.provider, filePath: selected.filePath, sessionId: selected.sessionId,
        workspaceId, upToTurn: turnIndex, messageId: turn.codexTurnId ?? turn.messageId, approvedContext,
      });
      if (res.mode === "forked") {
        onForkStarted(res.terminal);
        onNotify(t(approvedContext ? "sess.contextStarted" : "sess.agentForkStarted", { turn: turnIndex, agent: selected.provider }));
        onClose();
      } else if (res.mode === "preview") {
        setDraftFork({ file: selected.filePath, ws: workspaceId, turn: turnIndex, text: res.context });
      } else {
        onNotify(t("sess.forkFallback", { turn: turnIndex }));
        await handleGenerateHandoff(selected, turnIndex);
      }
    } catch (err) {
      onNotify(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  const filteredSessions = useMemo(() => {
    const q = sessionQuery.trim().toLowerCase();
    if (!q) return sessions;
    return sessions.filter((s) =>
      (s.lastPrompt ?? "").toLowerCase().includes(q) ||
      s.title.toLowerCase().includes(q) ||
      (s.cwd ?? "").toLowerCase().includes(q) ||
      s.sessionId.toLowerCase().includes(q) ||
      s.provider.toLowerCase().includes(q),
    );
  }, [sessions, sessionQuery]);

  const visibleTurns = useMemo(() => {
    if (!preview) return [];
    const q = turnQuery.trim().toLowerCase();
    const list = q
      ? preview.turns.filter((turn) =>
          turn.prompt.toLowerCase().includes(q) ||
          (turn.assistantReply ?? "").toLowerCase().includes(q) ||
          String(turn.turnIndex) === q,
        )
      : preview.turns;
    return newestFirst ? [...list].reverse() : list;
  }, [preview, turnQuery, newestFirst]);

  if (!open) return null;

  return createPortal(
    <div className="ae-modal-backdrop" onClick={onClose}>
      <div className="ae-modal ae-sess-modal" onClick={(e) => e.stopPropagation()}>
        <div className="ae-panel-head" style={{ gap: 8 }}>
          <strong>{t("sess.title")}</strong>
          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
            <button className="ae-icon-btn" onClick={() => void refreshList()} title={t("common.refresh")}>↻</button>
            <button className="ae-icon-btn" onClick={onClose} title={t("common.close")}>✕</button>
          </div>
        </div>

        {settings && (
          <ModalDialog title={t("settings.aiCommitTitle")} onClose={() => setSettings(false)}>
            <SettingsPopover open aiOnly onClose={() => setSettings(false)} />
          </ModalDialog>
        )}

        {sendFailed && (
          <div role="alert" className="ae-error-inline" style={{ margin: "6px 14px 0" }}>
            {t("sess.sendFailed")}
          </div>
        )}

        <div className="ae-sess-grid">
          <div className="ae-sess-side">
            <div className="ae-sess-side-head">
              <div className="ae-sess-search-row">
                <input
                  className="ae-input"
                  style={{ flex: 1, minWidth: 0, fontSize: 11.5, padding: "4px 8px" }}
                  value={sessionQuery}
                  onChange={(e) => setSessionQuery(e.target.value)}
                  placeholder={t("sess.searchSessions")}
                />
                <button
                  type="button"
                  className={`ae-sess-scope-btn ${includeAll ? "active" : ""}`}
                  onClick={() => setIncludeAll((v) => !v)}
                  aria-pressed={includeAll}
                >
                  {t("sess.allWorkspaces")}
                </button>
              </div>
              <div className="ae-sess-filter-row" role="tablist">
                {(["all", "codex", "claude", "agy", "opencode", "pi"] as const).map((p) => (
                  <button
                    key={p}
                    type="button"
                    role="tab"
                    aria-selected={provider === p}
                    className={`ae-sess-tab ${provider === p ? "active" : ""}`}
                    onClick={() => setProvider(p)}
                  >
                    {p === "all" ? t("sess.allProviders") : p}
                  </button>
                ))}
              </div>
            </div>
            <div className="ae-scroll" style={{ flex: 1, padding: "6px 6px 10px", display: "flex", flexDirection: "column", gap: 2 }}>
              {loading ? (
                <div className="ae-empty-hint">{t("common.loading")}</div>
              ) : filteredSessions.length === 0 ? (
                <div className="ae-empty-hint" style={{ fontSize: 11.5 }}>{t("sess.empty")}</div>
              ) : (
                filteredSessions.map((s) => {
                  const headline = s.lastPrompt?.trim() || s.title;
                  const showStart = s.turnCount > 1 && s.title && s.title !== headline;
                  const wsName = includeAll ? cwdBasename(s.cwd) : "";
                  return (
                    <button
                      key={s.filePath}
                      type="button"
                      className={`ae-sess-card ${selected?.filePath === s.filePath ? "active" : ""}`}
                      onClick={() => void selectSession(s)}
                    >
                      <div className="ae-sess-card-title">{headline}</div>
                      <div className="ae-sess-card-meta mono">
                        <span className={`ae-sess-dot ${s.provider}`} />
                        <span>{s.provider}</span>
                        {s.turnCount > 0 && (
                          <>
                            <span>·</span>
                            <span>{t("sess.turnsCount", { count: s.turnCount })}</span>
                          </>
                        )}
                        <span style={{ marginLeft: "auto" }}>
                          {fmtSmartEpoch(s.lastActiveSecs, t("sess.today"), t("sess.yesterday"))}
                        </span>
                      </div>
                      {(showStart || wsName) && (
                        <div className="ae-sess-card-sub">
                          {wsName ? `[${wsName}] ` : ""}
                          {showStart ? t("sess.startedWith", { title: s.title }) : ""}
                        </div>
                      )}
                    </button>
                  );
                })
              )}
            </div>
          </div>

          <div className="ae-sess-main">
            {draftFork && draftFork.file === selected?.filePath && draftFork.ws === workspaceId && (
              <section className="ae-fork-preview">
                <strong>{t("sess.contextTitle", { agent: selected.provider, turn: draftFork.turn })}</strong>
                <p>{t("sess.contextHint")}</p>
                <pre className="ae-pre" tabIndex={0}>{draftFork.text}</pre>
                <footer>
                  <button className="ae-btn" onClick={() => setDraftFork(null)}>{t("common.cancel")}</button>
                  <button className="ae-btn primary" disabled={busy} onClick={() => void handleForkAtTurn(draftFork.turn, draftFork.text)}>
                    {t("sess.contextSend")}
                  </button>
                </footer>
              </section>
            )}
            {handoff && (
              <div style={{ margin: "10px 14px 0", border: "1px solid rgba(37,99,235,0.28)", borderRadius: 10, padding: 10, background: "var(--blue-soft)", display: "flex", flexDirection: "column", gap: 8, flexShrink: 0 }}>
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                  <strong style={{ fontSize: 12, color: "var(--blue)" }}>
                    {t(handoff.kind === "workspace" ? "sess.workspaceHandoffTitle" : "sess.handoffTitle", {
                      tokens: handoff.approxTokens, files: handoff.changedFileCount,
                    })}
                  </strong>
                  <div style={{ display: "flex", gap: 5, flexWrap: "wrap" }}>
                    {!handoff.aiAnalyzed && (
                      <button
                        className="ae-btn"
                        style={{ padding: "2px 8px", fontSize: 11 }}
                        disabled={busy || refining}
                        title={handoff.kind === "workspace" ? t("sess.workspaceAiHint") : undefined}
                        aria-busy={refining}
                        onClick={() => void handleRefineHandoff()}
                      >
                        ✦ {refining ? t("sess.refining") : t(handoff.kind === "workspace" ? "sess.workspaceAiBtn" : "sess.refineBtn")}
                      </button>
                    )}
                    <button className="ae-btn" style={{ padding: "2px 8px", fontSize: 11 }} disabled={copying} onClick={() => void handleCopyHandoff()}>
                      {copying ? t("sess.copyingPacket") : t("sess.copyPacket")}
                    </button>
                    <button
                      className="ae-btn primary"
                      style={{ padding: "2px 8px", fontSize: 11 }}
                      disabled={!destination || sending || busy}
                      onClick={() => void deliver(handoff.markdown.replace(/[\r\n]+/g, " "), t("sess.packetFilled"))}
                    >
                      {t("sess.injectPacket")}
                    </button>
                    <button className="ae-icon-btn" style={{ width: 22, height: 22 }} onClick={() => setHandoff(null)} title={t("common.close")}>✕</button>
                  </div>
                </div>
                {refining && (
                  <div className="ae-handoff-feedback" role="status">
                    {t(handoff.kind === "workspace" ? "sess.workspaceAiWorking" : "sess.refining")}
                  </div>
                )}
                {[aiFeedback, copyFeedback].map((feedback, index) =>
                  feedback?.packet === handoff && (
                    <div key={index} className={feedback.error ? "ae-error-inline ae-handoff-feedback" : "ae-handoff-feedback"} role={feedback.error ? "alert" : "status"}>
                      {feedback.message}
                      {feedback.needsSettings && (
                        <button className="ae-btn" onClick={() => setSettings(true)}>
                          {t("settings.aiCommitTitle")} →
                        </button>
                      )}
                    </div>
                  ),
                )}
                <pre ref={packetPreview} tabIndex={-1} className="ae-pre" style={{ margin: 0, maxHeight: handoff.kind === "workspace" ? "44vh" : 180, fontSize: 11, whiteSpace: "pre-wrap" }}>
                  {handoff.markdown}
                </pre>
              </div>
            )}

            {previewLoading ? (
              <div className="ae-empty-hint" style={{ margin: "auto" }}>{t("common.loading")}</div>
            ) : previewError ? (
              <div className="ae-error-inline" style={{ margin: 14 }}>{previewError}</div>
            ) : preview ? (
              <>
                <div className="ae-sess-main-head">
                  <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: 10 }}>
                    <div style={{ minWidth: 0, flex: 1, fontWeight: 600, fontSize: 13.5, color: "var(--ink-0)", lineHeight: 1.4, wordBreak: "break-word" }}>
                      {preview.summary.lastPrompt?.trim() || preview.summary.title}
                    </div>
                    <div style={{ display: "flex", gap: 6, flexShrink: 0 }}>
                      {preview.summary.resumeCommand && (
                        <button
                          className="ae-btn primary"
                          style={{ padding: "4px 10px", fontSize: 11.5 }}
                          disabled={!destination || sending || busy}
                          onClick={() => void deliver(preview.summary.resumeCommand!, t("sess.resumeInjected"))}
                        >
                          {t("sess.resumeBtn")}
                        </button>
                      )}
                      <button
                        className="ae-btn"
                        style={{ padding: "4px 10px", fontSize: 11.5 }}
                        disabled={busy}
                        onClick={() => void handleGenerateHandoff(selected)}
                      >
                        {t("sess.handoffBtn")}
                      </button>
                    </div>
                  </div>

                  <div className="ae-sess-main-sub">
                    <div className="mono" style={{ fontSize: 10.5, color: "var(--ink-2)", display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                      <span className={`ae-sess-dot ${preview.summary.provider}`} />
                      <span>{preview.summary.provider}</span>
                      <span>·</span>
                      <span>{t("sess.turnsCount", { count: preview.summary.turnCount })}</span>
                      <span>·</span>
                      <span title={preview.summary.sessionId}>{fmtSmartEpoch(preview.summary.lastActiveSecs, t("sess.today"), t("sess.yesterday"))}</span>
                      {preview.touchedFiles.length > 0 && (
                        <>
                          <span>·</span>
                          <button
                            type="button"
                            className="ae-turn-expand"
                            onClick={() => setFilesExpanded((v) => !v)}
                          >
                            {t("sess.filesToggle", { count: preview.touchedFiles.length })} {filesExpanded ? "▴" : "▾"}
                          </button>
                        </>
                      )}
                    </div>

                    <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                      <input
                        className="ae-input"
                        style={{ width: 150, fontSize: 11, padding: "3px 8px" }}
                        value={turnQuery}
                        onChange={(e) => setTurnQuery(e.target.value)}
                        placeholder={t("sess.searchTurns")}
                      />
                      {turnQuery.trim() && (
                        <span className="mono" style={{ fontSize: 10.5, color: "var(--ink-2)", whiteSpace: "nowrap" }}>
                          {t("sess.turnMatchCount", { shown: visibleTurns.length, total: preview.turns.length })}
                        </span>
                      )}
                      <button
                        type="button"
                        className="ae-btn"
                        style={{ padding: "3px 8px", fontSize: 11, whiteSpace: "nowrap" }}
                        onClick={() => setNewestFirst((v) => !v)}
                      >
                        {newestFirst ? t("sess.sortNewest") : t("sess.sortOldest")}
                      </button>
                    </div>
                  </div>

                  {filesExpanded && preview.touchedFiles.length > 0 && (
                    <div style={{ display: "flex", flexWrap: "wrap", gap: 4, paddingTop: 2 }}>
                      {preview.touchedFiles.slice(0, 14).map((f) => (
                        <code key={f} style={{ fontSize: 10.5 }}>{f}</code>
                      ))}
                    </div>
                  )}
                  {preview.unsupportedReason && (
                    <div className="ae-error-inline" style={{ margin: 0 }}>{preview.unsupportedReason}</div>
                  )}
                </div>

                <div className="ae-sess-turns">
                  {visibleTurns.length === 0 ? (
                    <div className="ae-empty-hint" style={{ margin: "auto" }}>
                      {turnQuery.trim() ? t("sess.noTurnMatch", { query: turnQuery.trim() }) : t("sess.empty")}
                    </div>
                  ) : (
                    visibleTurns.map((turn) => {
                      const isExpanded = Boolean(expandedTurns[turn.turnIndex]);
                      const longPrompt = turn.prompt.length > 180;
                      const longReply = (turn.assistantReply?.length ?? 0) > 220;
                      const shownPrompt = isExpanded || !longPrompt ? turn.prompt : `${turn.prompt.slice(0, 180)}…`;
                      const shownReply = turn.assistantReply
                        ? (isExpanded || !longReply ? turn.assistantReply : `${turn.assistantReply.slice(0, 220)}…`)
                        : null;
                      const tsText = fmtTurnTs(turn.timestamp);
                      return (
                        <div key={turn.turnIndex} className="ae-turn-item">
                          <div className="ae-turn-head">
                            <span className="mono" style={{ fontSize: 10.5, color: "var(--ink-2)", display: "inline-flex", alignItems: "center", gap: 6 }}>
                              <span style={{ fontWeight: 600, color: "var(--ink-1)" }}>#{turn.turnIndex}</span>
                              {tsText && <span>· {tsText}</span>}
                            </span>
                            <button
                              className="ae-btn ae-turn-act"
                              style={{ padding: "2px 8px", fontSize: 10.5 }}
                              title={t(contextOnly ? "sess.contextTip" : claudeCrossWorkspace ? "sess.claudeCrossWsTip" : "sess.agentForkTip", { turn: turn.turnIndex })}
                              disabled={busy || sending || !workspaceId || previewLoading}
                              onClick={() => void (claudeCrossWorkspace ? handleGenerateHandoff(selected, turn.turnIndex) : handleForkAtTurn(turn.turnIndex))}
                            >
                              {t(busy ? "sess.forkBusy" : contextOnly ? "sess.contextBtn" : claudeCrossWorkspace ? "sess.handoffTurnBtn" : "sess.forkBtn")}
                            </button>
                          </div>
                          <div className="ae-turn-prompt">{shownPrompt}</div>
                          {shownReply && <div className="ae-turn-reply">{shownReply}</div>}
                          {(longPrompt || longReply) && (
                            <button
                              type="button"
                              className="ae-turn-expand"
                              onClick={() => setExpandedTurns((prev) => ({ ...prev, [turn.turnIndex]: !prev[turn.turnIndex] }))}
                            >
                              {isExpanded ? t("sess.collapseTurn") : t("sess.expandTurn")}
                            </button>
                          )}
                        </div>
                      );
                    })
                  )}
                </div>
              </>
            ) : !handoff ? (
              <div className="ae-empty-hint" style={{ margin: "auto" }}>{t("sess.selectHint")}</div>
            ) : null}
          </div>
        </div>

        <div className="ae-sess-foot">
          <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
            {destination ? t("sess.destination", { target: destination }) : t("sess.noTarget")}
          </span>
          <button
            className="ae-btn"
            style={{ padding: "3px 9px", fontSize: 11, flexShrink: 0 }}
            disabled={busy}
            onClick={() => void handleGenerateHandoff(null)}
          >
            {t("sess.handoffWorkspaceBtn")}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}
