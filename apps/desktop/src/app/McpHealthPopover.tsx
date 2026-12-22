import { useEffect, useRef, useState } from "react";
import {
  configureCliMcp,
  getMcpHealthReport,
  healthCheckSafe,
  type McpCliClientId,
  type McpHealthReportDto,
} from "../bridge/mcpHelper";
import type { McpCliCheckDto } from "../bridge/commands";
import { useI18n } from "../i18n";

function resolveClientId(check: McpCliCheckDto): McpCliClientId {
  if (check.id) return check.id;
  const lower = check.cli.toLowerCase();
  if (lower.includes("claude")) return "claude";
  if (lower.includes("agy") || lower.includes("gemini")) return "agy";
  if (lower.includes("opencode")) return "opencode";
  if (lower === "pi") return "pi";
  return "codex";
}

function snippetForClient(report: McpHealthReportDto, client: McpCliClientId): string {
  const matched = report.cliChecks.find((c) => resolveClientId(c) === client);
  if (matched?.snippet) return matched.snippet;
  if (client === "codex") return report.codexConfigSnippet;
  if (client === "agy" && report.agyConfigSnippet) return report.agyConfigSnippet;
  return report.configSnippet;
}

export function McpHealthPopover(props: {
  open: boolean;
  workspaceId?: string;
  onHealth: (value: boolean | null) => void;
  onClose: () => void;
  onOpenArchSummary?: () => void;
  onNotify: (msg: string) => void;
}) {
  const { t } = useI18n();
  const [report, setReport] = useState<McpHealthReportDto | null>(null);
  const [checking, setChecking] = useState(false);
  const request = useRef(0);
  const [failed, setFailed] = useState(false);
  const [healthOk, setHealthOk] = useState<boolean | null>(null);
  const [busyClient, setBusyClient] = useState<McpCliClientId | null>(null);
  const [manualOpen, setManualOpen] = useState(false);
  const [client, setClient] = useState<McpCliClientId>("codex");

  async function refresh(silent = false) {
    const ticket = ++request.current;
    setFailed(false);
    if (!silent) {
      props.onHealth(null);
      setChecking(true);
    }
    try {
      const [rep, ok] = await Promise.all([getMcpHealthReport(), healthCheckSafe()]);
      if (ticket !== request.current) return;
      if (rep.workspaceId !== props.workspaceId) throw new Error();
      setReport(rep);
      if (rep.cliChecks.length > 0) {
        setClient((cur) =>
          rep.cliChecks.some((c) => resolveClientId(c) === cur) ? cur : resolveClientId(rep.cliChecks[0]),
        );
      }
      setHealthOk(ok);
      props.onHealth(ok && rep.ipcReady);
    } catch {
      if (ticket !== request.current) return;
      setFailed(true);
      props.onHealth(false);
    } finally {
      if (ticket === request.current) setChecking(false);
    }
  }

  useEffect(() => {
    if (props.open && props.workspaceId) {
      setManualOpen(false);
      void refresh();
    }
    return () => { request.current++; };
  }, [props.open, props.workspaceId]);

  if (!props.open) return null;

  async function toggleCli(check: McpCliCheckDto) {
    const id = resolveClientId(check);
    const nextEnabled = !check.configured;
    setBusyClient(id);
    try {
      await configureCliMcp(id, nextEnabled);
      await refresh(true);
      props.onNotify(
        t(nextEnabled ? "mcp.connectedToast" : "mcp.disconnectedToast", { cli: check.cli }),
      );
    } catch (err) {
      props.onNotify(t("mcp.configureFailed", { cli: check.cli, err: String(err) }));
    } finally {
      setBusyClient(null);
    }
  }

  async function copyConfig() {
    if (!report) return;
    try {
      await navigator.clipboard.writeText(snippetForClient(report, client));
      props.onNotify(t("mcp.copiedToast"));
    } catch {
      props.onNotify(t("mcp.copyFailedToast"));
    }
  }

  const ready = Boolean(report?.ipcReady && healthOk);

  return (
    <div className="ae-popover right" style={{ width: 320 }} onClick={(e) => e.stopPropagation()}>
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: 6 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 7 }}>
          <span className={`ae-live-dot ${checking ? "unknown" : ready ? "" : "warn"}`} />
          <strong style={{ fontSize: 13 }}>{t("mcp.title")}</strong>
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
          {props.onOpenArchSummary && (
            <button
              className="ae-btn"
              title={t("arch.triggerTip")}
              onClick={() => {
                props.onClose();
                props.onOpenArchSummary?.();
              }}
            >
              {t("arch.trigger")}
            </button>
          )}
          <button className="ae-icon-btn" onClick={props.onClose} title={t("common.close")}>✕</button>
        </div>
      </div>

      <p style={{ margin: "0 0 10px", fontSize: 11.5, color: "var(--ink-2)", lineHeight: 1.45 }}>
        {t("mcp.subtitle")}
      </p>

      {failed ? (
        <p role="alert" style={{ margin: "6px 0", fontSize: 11.5 }}>{t("mcp.failed")}</p>
      ) : report ? (
        <div style={{ display: "flex", flexDirection: "column", gap: 6, fontSize: 11.5 }}>
          {report.cliChecks.length === 0 ? (
            <div style={{ color: "var(--ink-2)", padding: "6px 0" }}>{t("mcp.cliBrowserNote")}</div>
          ) : (
            report.cliChecks.map((c) => {
              const id = resolveClientId(c);
              const busy = busyClient === id;
              return (
                <div
                  key={c.cli}
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 8,
                    padding: "7px 9px",
                    borderRadius: 8,
                    background: "var(--paper)",
                    border: "1px solid var(--line)",
                  }}
                >
                  <div style={{ minWidth: 0 }}>
                    <div style={{ fontSize: 12, fontWeight: 500, color: "var(--ink-0)" }}>{c.cli}</div>
                    <div className="mono" style={{ fontSize: 10.5, color: "var(--ink-2)" }}>
                      {c.configHint}
                    </div>
                  </div>
                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                    {c.configured && (
                      <span className="ae-pill good" style={{ fontSize: 10.5 }}>
                        {t("mcp.cliRegistered")}
                      </span>
                    )}
                    <button
                      className={c.configured ? "ae-btn" : "ae-btn primary"}
                      style={{ height: 24, padding: "0 9px", fontSize: 11 }}
                      disabled={busyClient !== null}
                      onClick={() => void toggleCli(c)}
                    >
                      {busy
                        ? t("mcp.working")
                        : c.configured
                          ? t("mcp.disconnectBtn")
                          : t("mcp.connectBtn")}
                    </button>
                  </div>
                </div>
              );
            })
          )}

          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              marginTop: 4,
              paddingTop: 8,
              borderTop: "1px solid var(--line)",
            }}
          >
            <button
              type="button"
              style={{
                background: "none",
                border: "none",
                padding: 0,
                fontSize: 11,
                color: "var(--ink-2)",
                cursor: "pointer",
              }}
              onClick={() => setManualOpen((v) => !v)}
            >
              {t("mcp.manualConfig")} {manualOpen ? "▾" : "▸"}
            </button>
            <button
              type="button"
              style={{
                background: "none",
                border: "none",
                padding: 0,
                fontSize: 11,
                color: "var(--ink-2)",
                cursor: checking ? "default" : "pointer",
              }}
              disabled={checking}
              onClick={() => void refresh()}
            >
              {checking ? t("mcp.checking") : t("mcp.selfCheck")}
            </button>
          </div>

          {manualOpen && (
            <div style={{ display: "flex", flexDirection: "column", gap: 6, paddingTop: 2 }}>
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                <select
                  className="ae-input"
                  style={{ height: 26, fontSize: 11, flex: 1 }}
                  value={client}
                  onChange={(e) => setClient(e.target.value)}
                >
                  {report.cliChecks.length > 0 ? (
                    report.cliChecks.map((c) => {
                      const id = resolveClientId(c);
                      return (
                        <option key={id} value={id}>
                          {c.cli}
                        </option>
                      );
                    })
                  ) : (
                    <>
                      <option value="codex">Codex CLI</option>
                      <option value="claude">Claude Code</option>
                      <option value="agy">AGY / Gemini</option>
                      <option value="opencode">OpenCode</option>
                      <option value="pi">Pi</option>
                    </>
                  )}
                </select>
                <button className="ae-btn" style={{ height: 26 }} onClick={() => void copyConfig()}>
                  {t("mcp.copyShort")}
                </button>
              </div>
              <pre
                className="mono ae-scroll"
                style={{
                  margin: 0,
                  padding: 8,
                  borderRadius: 7,
                  background: "var(--paper)",
                  border: "1px solid var(--line)",
                  fontSize: 10.5,
                  maxHeight: 115,
                }}
              >
                {snippetForClient(report, client)}
              </pre>
            </div>
          )}
        </div>
      ) : (
        <div className="ae-empty-hint">{t("mcp.loadingStatus")}</div>
      )}
    </div>
  );
}
