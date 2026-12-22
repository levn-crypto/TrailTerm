import { useEffect, useRef, useState } from "react";
import {
  compareWorktree,
  getWorktreeFileDiff,
  type WorktreeComparison as ComparisonReport,
  type WorktreeComparisonTarget,
  type WorktreeDiffScope,
  type WorktreeFileDiff,
  type WorktreeMergeResult,
  type WorktreeMergeStarted,
} from "../../bridge/worktrees";
import { useI18n, type MessageKey } from "../../i18n";
import { SideBySideDiffViewer } from "../editor/GitDiffStrip";
import { WorktreeMerge } from "./WorktreeMerge";

const scopes: [WorktreeDiffScope, MessageKey][] = [
  ["committed", "worktree.committed"],
  ["staged", "git.stagedSection"],
  ["unstaged", "worktree.unstaged"],
];
const skipped: Record<Exclude<WorktreeFileDiff["kind"], "text">, MessageKey> = {
  noText: "worktree.noTextDiff",
  tooLarge: "worktree.largeDiff",
  unmerged: "worktree.unmergedDiff",
};

function errorLabel(error: unknown): MessageKey {
  try {
    const parsed: unknown = JSON.parse(error instanceof Error ? error.message : String(error));
    if (typeof parsed === "object" && parsed !== null && "code" in parsed) {
      if (parsed.code === "CONFLICT") return "worktree.diffChanged";
      if (parsed.code === "NOT_FOUND") return "worktree.noCommonBase";
    }
  } catch {
    // Plain IPC errors use the generic comparison message.
  }
  return "worktree.compareFailed";
}

export function WorktreeComparison({ workspaceId, path, targets, onBack, canSwitch, onMergeBusy, onMerged, onReviewMerge }: {
  workspaceId: string;
  path: string;
  targets: WorktreeComparisonTarget[];
  onBack: () => void;
  canSwitch: () => boolean;
  onMergeBusy: (busy: boolean) => void;
  onMerged: (result: WorktreeMergeResult) => void;
  onReviewMerge: (started: WorktreeMergeStarted) => Promise<void>;
}) {
  const { t } = useI18n();
  const [targetRef, setTargetRef] = useState(targets[0]?.reference ?? "");
  const [scope, setScope] = useState<WorktreeDiffScope>("committed");
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [revision, setRevision] = useState(0);
  const [showMerge, setShowMerge] = useState(false);
  const [summary, setSummary] = useState<{ key: string; report?: ComparisonReport; error?: MessageKey }>();
  const [preview, setPreview] = useState<{ key: string; diff?: WorktreeFileDiff; error?: MessageKey }>();
  const targetSelect = useRef<HTMLSelectElement>(null);
  const summaryKey = JSON.stringify([workspaceId, path, targetRef, revision]);
  const currentSummary = summary?.key === summaryKey ? summary : undefined;
  const report = currentSummary?.report;
  const files = report?.[scope] ?? [];
  const currentFile = files.find((file) => file.relativePath === selectedPath) ?? files[0];
  const relativePath = currentFile?.relativePath;
  const previewKey = JSON.stringify([summaryKey, scope, relativePath]);
  const currentPreview = preview?.key === previewKey ? preview : undefined;

  useEffect(() => { if (!showMerge) targetSelect.current?.focus(); }, [showMerge]);

  useEffect(() => {
    if (!targetRef) return;
    let alive = true;
    void compareWorktree(workspaceId, path, targetRef).then(
      (report) => { if (alive) setSummary({ key: summaryKey, report }); },
      (error: unknown) => { if (alive) setSummary({ key: summaryKey, error: errorLabel(error) }); },
    );
    return () => { alive = false; };
  }, [workspaceId, path, targetRef, summaryKey]);

  useEffect(() => {
    if (!report || !relativePath) return;
    let alive = true;
    void getWorktreeFileDiff({
      workspaceId, path, targetRef, headCommit: report.headCommit, targetCommit: report.targetCommit, scope, relativePath,
    }).then(
      (diff) => { if (alive) setPreview({ key: previewKey, diff }); },
      (error: unknown) => { if (alive) setPreview({ key: previewKey, error: errorLabel(error) }); },
    );
    return () => { alive = false; };
  }, [workspaceId, path, targetRef, scope, relativePath, report, previewKey]);

  if (showMerge) {
    return <WorktreeMerge workspaceId={workspaceId} path={path} targetRef={targetRef}
      canSwitch={canSwitch} onBusy={onMergeBusy} onMerged={onMerged} onReviewMerge={onReviewMerge}
      onBack={() => { setShowMerge(false); setRevision((value) => value + 1); }} />;
  }

  const patch = currentPreview?.diff;
  const head = report?.headCommit.slice(0, 8) ?? "";
  const base = report?.baseCommit.slice(0, 8) ?? "";
  const left = scope === "committed" ? t("worktree.commonBase", { commit: base })
    : scope === "staged" ? `HEAD · ${head}`
    : currentFile?.status === "?" ? t("worktree.newFileBase") : t("worktree.index");
  const right = scope === "committed" ? `HEAD · ${head}`
    : scope === "staged" ? t("worktree.index") : t("worktree.disk");

  return (
    <div className="ae-dialog-body ae-worktree-review">
      <div className="ae-worktree-review-toolbar">
        <button type="button" className="ae-btn" onClick={onBack}>{t("worktree.backToList")}</button>
        <label>
          {t("worktree.targetBranch")}
          <select ref={targetSelect} className="ae-input mono" value={targetRef} onChange={(event) => setTargetRef(event.target.value)}>
            {targets.map((target) => <option key={target.reference} value={target.reference}>{target.label}</option>)}
          </select>
        </label>
        <label>
          {t("worktree.diffScope")}
          <select className="ae-input" value={scope}
            onChange={(event) => { setScope(event.target.value as WorktreeDiffScope); setSelectedPath(null); }}>
            {scopes.map(([value, label]) => (
              <option key={value} value={value}>{t(label)}{report ? ` (${report[value].length})` : ""}</option>
            ))}
          </select>
        </label>
        <button type="button" className="ae-btn" onClick={() => setRevision((value) => value + 1)}>{t("common.refresh")}</button>
        <button type="button" className="ae-btn" disabled={!targetRef.startsWith("refs/heads/")}
          onClick={() => setShowMerge(true)}>{t("worktree.mergePreview")}</button>
      </div>
      <div className="ae-worktree-review-path mono" title={path}>{path}</div>
      {currentSummary?.error && <p role="alert" className="ae-error-inline">{t(currentSummary.error)}</p>}
      {!currentSummary && <p role="status">{t("common.loading")}</p>}
      {report && files.length === 0 && <p className="ae-empty-hint">{t("worktree.noScopeChanges")}</p>}
      {report && currentFile && (
        <div className="ae-worktree-review-grid">
          <ul className="ae-scroll ae-worktree-review-files" aria-label={t("git.changesSection")}>
            {files.map((file) => (
              <li key={file.relativePath}>
                <button type="button" className={`ae-btn mono ${file.relativePath === relativePath ? "primary" : ""}`}
                  title={file.relativePath} aria-pressed={file.relativePath === relativePath}
                  onClick={() => setSelectedPath(file.relativePath)}>
                  <span className={`ae-st-pill ${file.status === "D" ? "ae-st-D" : "ae-st-M"}`}>{file.status}</span>
                  <span>{file.relativePath}</span>
                </button>
              </li>
            ))}
          </ul>
          <div className="ae-worktree-review-preview">
            {currentPreview?.error && <p role="alert" className="ae-error-inline">{t(currentPreview.error)}</p>}
            {!currentPreview && <p role="status">{t("common.loading")}</p>}
            {patch && (patch.kind === "text"
              ? <SideBySideDiffViewer key={previewKey} currentText={null} diffFile={patch.file}
                activeHunkIdx={-1} scrollTrigger={0} leftTitle={left} rightTitle={right} />
              : <p className="ae-empty-hint">{t(skipped[patch.kind])}</p>)}
          </div>
        </div>
      )}
    </div>
  );
}
