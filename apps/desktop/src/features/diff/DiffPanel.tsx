import { useEffect, useState } from "react";
import {
  getRuntimeMode,
  getWorkspaceGitDiff,
  type GitDiffReportDto,
} from "../../bridge/commands";
import { useI18n } from "../../i18n";

export function DiffPanel(props: {
  workspaceVersion?: number;
  onOpenFile: (relativePath: string) => void;
}) {
  const { t } = useI18n();
  const isDesktop = getRuntimeMode() === "tauri-core";
  const [diff, setDiff] = useState<GitDiffReportDto | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");

  async function refreshDiff() {
    if (!isDesktop) return;
    setLoading(true);
    setError("");
    try {
      const d = await getWorkspaceGitDiff();
      setDiff(d);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    void refreshDiff();
  }, [props.workspaceVersion]);

  if (!isDesktop) {
    return (
      <section style={{ padding: 12 }}>
        <div className="ae-empty-hint">{t("git.desktopOnly")}</div>
      </section>
    );
  }

  return (
    <section style={{ padding: "10px 14px", display: "flex", flexDirection: "column", gap: 10 }}>
      <div style={{ display: "flex", gap: 8, alignItems: "center", justifyContent: "space-between", flexWrap: "wrap" }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <strong style={{ fontSize: 12.5 }}>{t("git.panelTitle")}</strong>
          {diff?.headCommit && (
            <span className="ae-pill mono" style={{ fontSize: 10.5 }}>
              HEAD {diff.headCommit.slice(0, 7)}
            </span>
          )}
        </div>
        <button className="ae-btn" disabled={loading} onClick={() => void refreshDiff()}>
          {loading ? t("common.loading") : t("common.refresh")}
        </button>
      </div>

      {error && <div className="ae-error-inline" style={{ margin: 0 }}>{error}</div>}
      {diff && !diff.isGitRepo && <div className="ae-empty-hint">{t("git.notRepo")}</div>}
      {diff && diff.isGitRepo && diff.files.length === 0 && (
        <div className="ae-empty-hint">
          {t("git.cleanTree", { head: diff.headCommit?.slice(0, 7) ?? "unborn" })}
        </div>
      )}

      {diff && diff.files.map((f) => (
        <div
          key={f.relativePath}
          style={{
            border: "1px solid var(--line)",
            borderRadius: 9,
            padding: 10,
            background: "var(--surface)",
            display: "flex",
            flexDirection: "column",
            gap: 6,
          }}
        >
          <div style={{ display: "flex", gap: 8, alignItems: "center", justifyContent: "space-between" }}>
            <div style={{ display: "flex", gap: 7, alignItems: "center", minWidth: 0 }}>
              <span className={`ae-st-pill ${f.status === "A" || f.status === "?" ? "ae-st-A" : "ae-st-M"}`}>
                {f.status}
              </span>
              <code style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                {f.relativePath}
              </code>
              <span className="mono" style={{ fontSize: 11, color: "var(--green)" }}>+{f.addedLines}</span>
              <span className="mono" style={{ fontSize: 11, color: "var(--rose)" }}>-{f.removedLines}</span>
            </div>
            <button className="ae-btn" style={{ flexShrink: 0 }} onClick={() => props.onOpenFile(f.relativePath)}>
              {t("git.openInSource")}
            </button>
          </div>
          {f.hunks.map((h, idx) => (
            <pre key={idx} className="ae-pre" style={{ margin: 0, maxHeight: 260 }}>
              {h.header + "\n" + h.lines.map((l) => (l.kind === "add" ? "+" : l.kind === "del" ? "-" : " ") + l.text).join("\n")}
            </pre>
          ))}
        </div>
      ))}
    </section>
  );
}
