import { useCallback, useEffect, useRef, useState } from "react";
import {
  applyAgentsMdSync,
  previewArchitectureSummary,
  type ArchitectureSummaryDto,
} from "../bridge/graphS24";
import { useI18n } from "../i18n";
import { ModalDialog } from "./ModalDialog";

function parseErrorMessage(error: unknown): string {
  const raw = error instanceof Error ? error.message : String(error);
  try {
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed === "object" && parsed !== null && "message" in parsed && typeof parsed.message === "string") {
      return parsed.message;
    }
  } catch {
    // Plain error string
  }
  return raw;
}

function DiffLines({ diff }: { diff: string }) {
  const lines = diff.split("\n");
  return (
    <pre
      className="mono ae-scroll"
      style={{
        margin: 0,
        padding: 10,
        borderRadius: 8,
        background: "var(--paper)",
        border: "1px solid var(--line)",
        fontSize: 11,
        lineHeight: 1.5,
        maxHeight: 260,
        overflow: "auto",
      }}
    >
      {lines.map((line, i) => {
        const isAdd = line.startsWith("+") && !line.startsWith("+++");
        const isDel = line.startsWith("-") && !line.startsWith("---");
        const isHunk = line.startsWith("@@");
        return (
          <div
            key={i}
            style={{
              background: isAdd ? "rgba(34, 197, 94, 0.14)" : isDel ? "rgba(239, 68, 68, 0.13)" : "transparent",
              color: isAdd ? "#166534" : isDel ? "#991b1b" : isHunk ? "var(--accent)" : "var(--ink-1)",
              padding: "0 4px",
              whiteSpace: "pre",
            }}
          >
            {line || " "}
          </div>
        );
      })}
    </pre>
  );
}

export function ArchSummaryDialog(props: {
  workspaceId: string;
  onClose: () => void;
  onOpenAgentsFile: () => void;
  onAgentsWritten: () => void;
  onNotify: (msg: string) => void;
}) {
  const { t } = useI18n();
  const [tab, setTab] = useState<"summary" | "agents">("summary");
  const [data, setData] = useState<ArchitectureSummaryDto | null>(null);
  const [loading, setLoading] = useState(true);
  const [applying, setApplying] = useState(false);
  const [error, setError] = useState("");
  const [applied, setApplied] = useState(false);
  const pendingRef = useRef(false);

  const loadPreview = useCallback(async () => {
    setLoading(true);
    setError("");
    try {
      const res = await previewArchitectureSummary(props.workspaceId);
      setData(res);
    } catch (err) {
      setError(`${t("arch.loadFailed")} ${parseErrorMessage(err)}`);
    } finally {
      setLoading(false);
    }
  }, [props.workspaceId, t]);

  useEffect(() => {
    void loadPreview();
  }, [loadPreview]);

  async function copyText(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      props.onNotify(t("arch.copied"));
    } catch {
      props.onNotify(t("arch.copyFailed"));
    }
  }

  async function handleApply() {
    if (!data || pendingRef.current || !data.agentsSync.changed || data.agentsSync.markerError) return;
    pendingRef.current = true;
    setApplying(true);
    setError("");
    try {
      await applyAgentsMdSync(props.workspaceId, data.agentsSync.baseHash, data.agentsSync.blockHash);
      setApplied(true);
      props.onNotify(t("arch.appliedToast"));
      props.onAgentsWritten();
      await loadPreview();
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      if (raw.includes('"code":"CONFLICT"')) {
        setError(t("arch.conflict"));
      } else {
        setError(`${t("arch.applyFailed")} ${parseErrorMessage(err)}`);
      }
    } finally {
      pendingRef.current = false;
      setApplying(false);
    }
  }

  const sync = data?.agentsSync;
  const modeLabel = sync
    ? sync.mode === "create"
      ? t("arch.modeCreate")
      : sync.mode === "append"
        ? t("arch.modeAppend")
        : sync.mode === "replace"
          ? t("arch.modeReplace")
          : ""
    : "";

  return (
    <ModalDialog
      title={t("arch.title")}
      className="ae-worktree-review-modal"
      onClose={() => { if (!applying) props.onClose(); }}
    >
      <div className="ae-dialog-body" style={{ display: "grid", gap: 10 }} aria-busy={loading || applying}>
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
          <div className="ae-seg" style={{ padding: 2 }}>
            <button type="button" className={`ae-hud-chip ${tab === "summary" ? "active" : ""}`} onClick={() => setTab("summary")}>
              {t("arch.tabSummary")}
            </button>
            <button type="button" className={`ae-hud-chip ${tab === "agents" ? "active" : ""}`} onClick={() => setTab("agents")}>
              {t("arch.tabAgents")}
            </button>
          </div>
          <button type="button" className="ae-btn" disabled={loading || applying} onClick={() => void loadPreview()}>
            {t("common.refresh")}
          </button>
        </div>

        {error && <p role="alert" className="ae-error-inline" style={{ margin: 0 }}>{error}</p>}
        {loading && !data && <p role="status" style={{ margin: 0, color: "var(--ink-2)" }}>{t("arch.loading")}</p>}

        {data && tab === "summary" && (
          <>
            <p style={{ margin: 0, fontSize: 12, color: "var(--ink-2)" }}>{t("arch.summaryHint")}</p>
            <pre
              className="mono ae-scroll"
              style={{
                margin: 0,
                padding: 10,
                borderRadius: 8,
                background: "var(--paper)",
                border: "1px solid var(--line)",
                fontSize: 11.5,
                lineHeight: 1.5,
                maxHeight: 320,
                overflow: "auto",
                whiteSpace: "pre-wrap",
              }}
            >
              {data.fullSummary}
            </pre>
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <button type="button" className="ae-btn primary" onClick={() => void copyText(data.fullSummary)}>
                {t("arch.copySummary")}
              </button>
            </div>
          </>
        )}

        {data && sync && tab === "agents" && (
          <>
            <p style={{ margin: 0, fontSize: 12, color: "var(--ink-2)" }}>{t("arch.agentsHint")}</p>
            {sync.markerError ? (
              <p role="alert" className="ae-error-inline" style={{ margin: 0 }}>{sync.markerError}</p>
            ) : !sync.changed ? (
              <>
                <p role="status" style={{ margin: 0, fontSize: 12, color: "var(--good)" }}>{t("arch.upToDate")}</p>
                <pre className="mono ae-scroll" style={{ margin: 0, padding: 10, borderRadius: 8, background: "var(--paper)", border: "1px solid var(--line)", fontSize: 11.5, maxHeight: 200, overflow: "auto", whiteSpace: "pre-wrap" }}>
                  {data.agentsBlock}
                </pre>
              </>
            ) : (
              <>
                <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap", fontSize: 11.5 }}>
                  <span className="ae-pill accent">{modeLabel}</span>
                </div>
                <DiffLines diff={sync.diff} />
              </>
            )}
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <div style={{ display: "flex", gap: 8 }}>
                <button type="button" className="ae-btn" onClick={() => void copyText(data.agentsBlock)}>
                  {t("arch.copyBlock")}
                </button>
                {(sync.exists || applied) && (
                  <button type="button" className="ae-btn" onClick={() => { props.onClose(); props.onOpenAgentsFile(); }}>
                    {t("arch.openAgents")}
                  </button>
                )}
              </div>
              <button
                type="button"
                className="ae-btn primary"
                disabled={applying || loading || !sync.changed || Boolean(sync.markerError)}
                onClick={() => void handleApply()}
              >
                {applying ? t("arch.applying") : t("arch.applyBtn")}
              </button>
            </div>
          </>
        )}
      </div>
    </ModalDialog>
  );
}
