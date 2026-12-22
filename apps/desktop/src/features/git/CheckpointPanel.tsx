import { restoreGuard } from "./restoreGuard";
import { useState } from "react";
import { ModalDialog } from "../../app/ModalDialog";
import {
  checkpointClearAll,
  checkpointCreate,
  checkpointDelete,
  checkpointRestore,
  checkpointPreview,
  type RestorePreview,
  type RestoreIssue,
  type CheckpointRestoreReportDto,
  type CheckpointSummaryDto,
} from "../../bridge/checkpoint";
import { useI18n, type MessageKey } from "../../i18n";

interface Props {
  workspaceId: string;
  draftPaths: string[];
  checkpoints: CheckpointSummaryDto[];
  busy: boolean;
  onCompareCheckpoint: (cp: CheckpointSummaryDto) => void;
  onDeletedCheckpoint?: (checkpointId: string | null) => void;
  onRefresh: () => Promise<void>;
  onWorkspaceRestored: () => void;
  onNotify: (msg: string) => void;
}

function fmtTime(unixSecs: number): string {
  const d = new Date(unixSecs * 1000);
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  const hh = String(d.getHours()).padStart(2, "0");
  const mi = String(d.getMinutes()).padStart(2, "0");
  return `${mm}-${dd} ${hh}:${mi}`;
}

export function CheckpointPanel(props: Props) {
  const { t } = useI18n();
  const [label, setLabel] = useState("");
  const [working, setWorking] = useState(false);
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [preview, setPreview] = useState<{ cp: CheckpointSummaryDto; paths?: string[]; plan: RestorePreview; acknowledged: boolean; workspaceId: string } | null>(null);
  const [result, setResult] = useState<{ report: CheckpointRestoreReportDto; skipped: RestoreIssue[] } | null>(null);
  const backup = props.checkpoints.find(cp => cp.checkpointId === result?.report.preRestoreCheckpointId);
  const plan = preview?.plan;
  const guard = preview && preview.workspaceId === props.workspaceId
    ? restoreGuard(preview.plan, props.draftPaths, preview.acknowledged)
    : null;

  function fileList(title: string, paths: string[]) {
    return (
      <details className="ae-commit-scope" open={paths.length > 0 && paths.length <= 5}>
        <summary>{title} · {paths.length}</summary>
        {paths.map(path => <div key={path}><code>{path}</code></div>)}
      </details>
    );
  }

  function problems(items: RestoreIssue[]) {
    return items.length > 0 && (
      <div className="ae-review-warning">
        {t("cp.notRestored", { count: items.length })}
        {items.map(item => <div key={item.path}><code>{item.path}</code> · {t(`cp.reason.${item.reason}`)}</div>)}
      </div>
    );
  }

  async function handleCreate() {
    if (working || props.busy) return;
    setWorking(true);
    try {
      const cp = await checkpointCreate(props.workspaceId, label.trim() || undefined);
      setLabel("");
      props.onNotify(t(cp.fileCount ? "cp.createdToast" : "cp.zero", { label: cp.label, count: cp.fileCount }));
      await props.onRefresh();
    } catch {
      props.onNotify(t("cp.createFailed"));
    } finally {
      setWorking(false);
    }
  }

  async function handleRestore(cp: CheckpointSummaryDto, singlePath?: string) {
    if (working || props.busy || !cp.fileCount) return;
    const paths = singlePath ? [singlePath] : undefined;
    setWorking(true);
    try {
      const plan = await checkpointPreview(props.workspaceId, cp.checkpointId, paths);
      setPreview({ cp, paths, plan, acknowledged: false, workspaceId: props.workspaceId });
    } catch {
      props.onNotify(t("cp.previewFailed"));
    } finally {
      setWorking(false);
    }
  }

  async function confirmRestore() {
    if (working || props.busy || !preview || !guard?.allowed) return;
    setWorking(true);
    setPreview(null);
    setResult(null);
    try {
      const report = await checkpointRestore(props.workspaceId, preview.cp.checkpointId, preview.plan.revision, preview.paths);
      setResult({ report, skipped: preview.plan.skipped });
      props.onNotify(t("cp.outcome", { writes: report.restoredFiles.length, trash: report.removedFiles.length,
        failed: report.failed.length + preview.plan.skipped.length }));
      await props.onRefresh();
      if (report.restoredFiles.length || report.removedFiles.length) props.onWorkspaceRestored();
    } catch (err) {
      props.onNotify(t(String(err) === "checkpoint_changed" ? "cp.changed" : "cp.restoreFailed"));
    } finally {
      setWorking(false);
    }
  }

  async function handleDelete(cp: CheckpointSummaryDto) {
    if (working || props.busy) return;
    if (!window.confirm(t("cp.deleteConfirm", { label: cp.label }))) return;
    setWorking(true);
    try {
      await checkpointDelete(cp.checkpointId);
      props.onDeletedCheckpoint?.(cp.checkpointId);
      props.onNotify(t("cp.deletedToast", { label: cp.label }));
      await props.onRefresh();
    } catch (err) {
      props.onNotify(err instanceof Error ? err.message : String(err));
    } finally {
      setWorking(false);
    }
  }

  async function handleClearAll() {
    if (working || props.busy || props.checkpoints.length === 0) return;
    if (!window.confirm(t("cp.clearAllConfirm", { count: props.checkpoints.length }))) return;
    setWorking(true);
    try {
      const res = await checkpointClearAll();
      props.onDeletedCheckpoint?.(null);
      props.onNotify(t("cp.clearedToast", { count: res.deletedCount }));
      await props.onRefresh();
    } catch (err) {
      props.onNotify(err instanceof Error ? err.message : String(err));
    } finally {
      setWorking(false);
    }
  }

  return (
    <div className="ae-scroll" style={{ flex: 1, padding: "10px 14px", display: "flex", flexDirection: "column", gap: 8 }}>
      <div className="ae-git-commit">
        <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
          <input
            className="ae-input"
            style={{ flex: 1, fontSize: 11.5 }}
            value={label}
            onChange={(e) => setLabel(e.target.value)}
            onKeyDown={(e) => { if (e.key === "Enter") void handleCreate(); }}
            placeholder={t("cp.labelPlaceholder")}
          />
          <button type="button" className="ae-btn primary" style={{ padding: "3px 9px", fontSize: 11 }} title={t("cp.scope")} disabled={working || props.busy} onClick={() => void handleCreate()}>
            {working ? t("cp.creating") : t("cp.createBtn")}
          </button>
          {props.checkpoints.length > 1 && (
            <button
              type="button"
              className="ae-btn"
              style={{ padding: "3px 8px", fontSize: 11, color: "var(--ink-2)" }}
              disabled={working || props.busy}
              onClick={() => void handleClearAll()}
            >
              {t("cp.clearAllBtn")}
            </button>
          )}
        </div>
      </div>

      {preview && plan && guard && (
        <ModalDialog title={t("cp.previewTitle", { label: preview.cp.label })} onClose={() => setPreview(null)}>
          <div className="ae-dialog-body">
            <p>{t("cp.scope")}</p>
            <p className={plan.baseHead !== plan.currentHead ? "ae-review-warning" : ""}>
              {t(plan.baseHead !== plan.currentHead ? "cp.headChanged" : plan.baseHead ? "cp.headSame" : "cp.noHead")}
              {" "}<code>{plan.baseHead?.slice(0, 8) ?? "—"} → {plan.currentHead?.slice(0, 8) ?? "—"}</code>
            </p>
            {fileList(t("cp.overwrites"), plan.overwrites)}
            {fileList(t("cp.recreate"), guard.recreate)}
            {fileList(t("cp.trash"), plan.trash)}
            {fileList(t("cp.unchanged"), plan.unchanged)}
            {fileList(t("cp.outside"), plan.outside)}
            {problems(plan.skipped)}
            <p>{guard.hasDraft ? t("draft.saveFirst") : guard.count ? t("cp.backupFirst") : t("cp.nothing")}</p>
            {guard.count > 0 && !guard.hasDraft && (
              <label className="ae-review-warning">
                <input type="checkbox" checked={preview.acknowledged}
                  onChange={event => setPreview({ ...preview, acknowledged: event.currentTarget.checked })} />
                {t("cp.acknowledge")}
              </label>
            )}
            <div className="ae-draft-actions">
              <button className="ae-btn" onClick={() => setPreview(null)}>{t("common.cancel")}</button>
              <button className="ae-btn primary" disabled={working || props.busy || !guard.allowed}
                onClick={() => void confirmRestore()}>{t("cp.confirmWrite", { count: guard.count })}</button>
            </div>
          </div>
        </ModalDialog>
      )}
      {result && (
        <div className="ae-restore-outcome" role="status">
          <strong>{t("cp.outcome", { writes: result.report.restoredFiles.length, trash: result.report.removedFiles.length,
            failed: result.report.failed.length + result.skipped.length })}</strong>
          {problems([...result.skipped, ...result.report.failed])}
          {fileList(t("cp.written"), result.report.restoredFiles)}
          {fileList(t("cp.trashed"), result.report.removedFiles)}
          {backup && <button className="ae-btn" onClick={() => {
            setExpanded(prev => ({ ...prev, [backup.checkpointId]: true }));
            document.getElementById(`checkpoint-${backup.checkpointId}`)?.scrollIntoView({ block: "nearest" });
          }}>{t("cp.viewBackup")}</button>}
          <button className="ae-btn" onClick={() => setResult(null)}>{t("common.close")}</button>
        </div>
      )}
      {props.checkpoints.length === 0 ? (
        <div className="ae-empty-hint">{t("cp.empty")}</div>
      ) : (
        <div style={{ display: "flex", flexDirection: "column", gap: 2 }}>
          {props.checkpoints.map((cp) => {
            const isOpen = Boolean(expanded[cp.checkpointId]);
            const kindClass =
              cp.triggerKind === "pre_restore"
                ? "amber"
                : cp.triggerKind === "auto_batch"
                  ? "good"
                  : "";
            return (
              <div key={cp.checkpointId} id={`checkpoint-${cp.checkpointId}`}>
                <div
                  className="ae-git-row"
                  onClick={() => setExpanded((prev) => ({ ...prev, [cp.checkpointId]: !prev[cp.checkpointId] }))}
                  title={`${cp.label} · ${t("cp.fileCount", { count: cp.fileCount })} · ${fmtTime(cp.createdAt)}`}
                >
                  <span className={`ae-git-sec-chev${isOpen ? " open" : ""}`} aria-hidden="true">▸</span>
                  {cp.triggerKind !== "manual" && (
                    <span className={`ae-pill mono ${kindClass}`} style={{ fontSize: 9.5, flexShrink: 0 }}>
                      {t(`cp.kind.${cp.triggerKind}` as MessageKey)}
                    </span>
                  )}
                  <span className="ae-git-fname" style={{ overflow: "hidden", textOverflow: "ellipsis", maxWidth: "52%" }}>
                    {cp.label}
                  </span>
                  <span className="ae-git-fdir">
                    {cp.fileCount ? t("cp.fileCount", { count: cp.fileCount }) : t("cp.zero")} · {fmtTime(cp.createdAt)}
                  </span>
                  <span className="ae-git-row-acts" onClick={(e) => e.stopPropagation()}>
                    {cp.fileCount > 0 && (
                      <>
                        <button type="button" className="ae-btn" style={{ padding: "1px 6px", fontSize: 10.5 }} disabled={working} onClick={() => props.onCompareCheckpoint(cp)}>
                          {t("cp.compareBtn")}
                        </button>
                        <button type="button" className="ae-btn" style={{ padding: "1px 6px", fontSize: 10.5, color: "var(--amber)" }} disabled={working} onClick={() => void handleRestore(cp)}>
                          {t("cp.restoreAllBtn", { count: cp.fileCount })}
                        </button>
                      </>
                    )}
                    <button
                      type="button"
                      className="ae-mini-act"
                      style={{ color: "var(--rose)" }}
                      title={t("cp.deleteBtn")}
                      aria-label={t("cp.deleteBtn")}
                      disabled={working}
                      onClick={() => void handleDelete(cp)}
                    >
                      ✕
                    </button>
                  </span>
                </div>
                {isOpen && cp.files.length > 0 && (
                  <div className="ae-tl-detail" style={{ marginTop: 2, paddingTop: 4 }}>
                    {cp.files.map((rel) => (
                      <div key={rel} className="ae-git-row" style={{ cursor: "default", padding: "3px 6px" }}>
                        <span className="mono ae-git-fdir" style={{ color: "var(--ink-0)" }} title={rel}>{rel}</span>
                        <span className="ae-git-row-acts">
                          <button
                            type="button"
                            className="ae-btn"
                            style={{ padding: "1px 6px", fontSize: 10.5 }}
                            disabled={working}
                            onClick={() => void handleRestore(cp, rel)}
                          >
                            {t("cp.restoreFileBtn")}
                          </button>
                        </span>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
