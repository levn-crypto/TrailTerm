import { useEffect, useRef, useState } from "react";
import {
  fastForwardWorktree,
  previewWorktreeMerge,
  startWorktreeMerge,
  type WorktreeMergePreview,
  type WorktreeMergeResult,
  type WorktreeMergeStarted,
  type WorktreeMergeState,
} from "../../bridge/worktrees";
import { useI18n, type MessageKey } from "../../i18n";

const states: Record<WorktreeMergeState, MessageKey> = {
  ready: "worktree.mergeReady",
  sourceDetached: "worktree.mergeDetached",
  upToDate: "worktree.mergeUpToDate",
  diverged: "worktree.mergeDiverged",
  targetUnavailable: "worktree.mergeTargetUnavailable",
  operationInProgress: "worktree.mergeOperationInProgress",
  targetDirty: "worktree.mergeTargetDirty",
  signatureRequired: "worktree.mergeSignatureRequired",
  customMergeDriver: "worktree.mergeCustomDriver",
};

function mergeError(error: unknown): MessageKey {
  try {
    const parsed: unknown = JSON.parse(error instanceof Error ? error.message : String(error));
    if (typeof parsed === "object" && parsed !== null && "code" in parsed) {
      if (parsed.code === "CONFLICT") return "worktree.mergeStale";
      if (parsed.code === "NOT_FOUND") return "worktree.mergeRefMissing";
      if (parsed.code === "PERMISSION_DENIED") return "worktree.mergeIgnoredCollision";
    }
  } catch {
    // Other failures use the localized Git error.
  }
  return "worktree.mergeFailed";
}

export function WorktreeMerge({ workspaceId, path, targetRef, canSwitch, onBack, onBusy, onMerged, onReviewMerge }: {
  workspaceId: string;
  path: string;
  targetRef: string;
  canSwitch: () => boolean;
  onBack: () => void;
  onBusy: (busy: boolean) => void;
  onMerged: (result: WorktreeMergeResult) => void;
  onReviewMerge: (started: WorktreeMergeStarted) => Promise<void>;
}) {
  const { t } = useI18n();
  const [revision, setRevision] = useState(0);
  const [preview, setPreview] = useState<WorktreeMergePreview>();
  const [merged, setMerged] = useState<WorktreeMergeResult>();
  const [started, setStarted] = useState<WorktreeMergeStarted>();
  const [error, setError] = useState<MessageKey>();
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const back = useRef<HTMLButtonElement>(null);

  useEffect(() => { back.current?.focus(); }, []);
  useEffect(() => {
    let current = true;
    void previewWorktreeMerge(workspaceId, path, targetRef).then(
      (result) => { if (current) setPreview(result); },
      (failure: unknown) => { if (current) setError(mergeError(failure)); },
    );
    return () => { current = false; };
  }, [workspaceId, path, targetRef, revision]);

  const saveFirst = preview?.targetIsActive && !canSwitch();
  const regular = preview?.state === "diverged";

  async function confirm() {
    if (pending.current || !preview?.confirmation) return;
    if (preview.targetIsActive && !canSwitch()) {
      setError("worktree.saveFirst");
      return;
    }
    pending.current = true;
    onBusy(true);
    setBusy(true);
    try {
      if (regular) {
        setStarted(await startWorktreeMerge(workspaceId, path, targetRef, preview.confirmation));
      } else {
        const result = await fastForwardWorktree(workspaceId, path, targetRef, preview.confirmation);
        setMerged(result);
        onMerged(result);
      }
    } catch (failure) {
      setError(mergeError(failure));
    } finally {
      pending.current = false;
      onBusy(false);
      setBusy(false);
    }
  }

  async function reviewMerge(merge: WorktreeMergeStarted) {
    if (pending.current) return;
    if (!canSwitch()) {
      setError("worktree.saveFirst");
      return;
    }
    pending.current = true;
    onBusy(true);
    setBusy(true);
    setError(undefined);
    try {
      await onReviewMerge(merge);
    } catch {
      setError("worktree.mergeOpenFailed");
    } finally {
      pending.current = false;
      onBusy(false);
      setBusy(false);
    }
  }

  return (
    <div className="ae-dialog-body ae-worktree-review">
      <div className="ae-worktree-review-toolbar">
        <button ref={back} type="button" className="ae-btn" disabled={busy} onClick={onBack}>
          {t("worktree.backToComparison")}
        </button>
        <button type="button" className="ae-btn" disabled={busy || Boolean(started)} onClick={() => {
          setPreview(undefined);
          setError(undefined);
          setMerged(undefined);
          setRevision((value) => value + 1);
        }}>{t("common.refresh")}</button>
      </div>
      <h3>{t("worktree.mergePreview")}</h3>
      {!preview && !error && <p role="status">{t("common.loading")}</p>}
      {preview && (
        <>
          <dl className="ae-worktree-merge-branches">
            <dt>{t("worktree.sourceBranch")}</dt>
            <dd className="mono">{preview.sourceBranch ?? t("worktree.detached")} · {preview.sourceCommit.slice(0, 8)}</dd>
            <dt>{t("worktree.targetBranch")}</dt>
            <dd className="mono">{preview.targetBranch} · {preview.targetCommit.slice(0, 8)}</dd>
            {preview.targetPath && (
              <>
                <dt>{t("worktree.mergeTargetPath")}</dt>
                <dd className="mono">{preview.targetPath}</dd>
              </>
            )}
          </dl>
          {!merged && !started && <p role="status">{t(saveFirst ? "worktree.saveFirst" : states[preview.state])}</p>}
          {preview.incomingCount > 0 && (
            <>
              <h4>{t("worktree.mergeIncoming", { count: preview.incomingCount })}</h4>
              <ul className="ae-worktree-merge-commits ae-scroll">
                {preview.commits.map(({ id, subject }) => (
                  <li key={id}><code title={id}>{id.slice(0, 8)}</code> {subject}</li>
                ))}
              </ul>
              {preview.incomingCount > preview.commits.length &&
                <p className="ae-worktree-review-path">{t("worktree.mergeLimited", { count: preview.commits.length })}</p>}
            </>
          )}
          {merged && <p role="status">
            {t("worktree.mergeDone", { commit: merged.commit.slice(0, 8) })}
            {merged.targetIsActive && !merged.graph && <> {t("worktree.mergeGraphStale")}</>}
          </p>}
          {error && <p role="alert" className="ae-error-inline">{t(error)}</p>}
          {started && (
            <div>
              <p role="status">{t(started.conflicts ? "worktree.mergeConflicts" : "worktree.mergePrepared", { count: started.conflicts })}</p>
              <button type="button" className="ae-btn primary" disabled={busy} onClick={() => void reviewMerge(started)}>
                {t("worktree.mergeOpenReview")}
              </button>
            </div>
          )}
          {preview.confirmation && !merged && !started && (
            <div>
              <button type="button" className="ae-btn primary" disabled={busy || Boolean(error) || saveFirst}
                onClick={() => void confirm()}>
                {t(regular
                  ? busy ? "worktree.mergePreparing" : "worktree.mergeStart"
                  : busy ? "worktree.mergeWorking" : "worktree.mergeConfirm")}
              </button>
            </div>
          )}
        </>
      )}
      {!preview && error && <p role="alert" className="ae-error-inline">{t(error)}</p>}
    </div>
  );
}
