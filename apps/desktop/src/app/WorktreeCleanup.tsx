import { useEffect, useRef, useState } from "react";
import {
  cleanupWorktree, previewWorktreeCleanup, type WorktreeComparisonTarget, type WorktreeCleanupPreview,
} from "../bridge/worktrees";
import { useI18n, type MessageKey } from "../i18n";

const states: Record<WorktreeCleanupPreview["state"], MessageKey> = {
  ready: "worktree.cleanupReady",
  unavailable: "worktree.cleanupUnavailable",
  primary: "worktree.cleanupPrimary",
  active: "worktree.cleanupActive",
  locked: "worktree.cleanupLocked",
  detached: "worktree.cleanupDetached",
  sameBranch: "worktree.cleanupChooseBranch",
  operationInProgress: "worktree.cleanupOperation",
  submodules: "worktree.cleanupSubmodules",
  uncheckedFiles: "worktree.cleanupUnchecked",
  dirty: "worktree.cleanupDirty",
  unmerged: "worktree.cleanupUnmerged",
  terminalActive: "worktree.cleanupTerminal",
  sessionActive: "worktree.cleanupSession",
};

export function WorktreeCleanup({ workspaceId, path, branch, targets, onBack, onBusy, onRemoved }: {
  workspaceId: string;
  path: string;
  branch: string | null;
  targets: WorktreeComparisonTarget[];
  onBack: () => void;
  onBusy: (busy: boolean) => void;
  onRemoved: () => void;
}) {
  const { t } = useI18n();
  const branches = targets.filter((target) => target.reference.startsWith("refs/heads/")
    && target.reference !== `refs/heads/${branch}`);
  const [baseRef, setBaseRef] = useState(branches[0]?.reference ?? "");
  const [preview, setPreview] = useState<WorktreeCleanupPreview>();
  const [revision, setRevision] = useState(0);
  const [error, setError] = useState<MessageKey>();
  const [result, setResult] = useState<MessageKey>();
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const selector = useRef<HTMLSelectElement>(null);

  useEffect(() => { selector.current?.focus(); }, []);
  useEffect(() => {
    if (!baseRef) return;
    let current = true;
    void previewWorktreeCleanup(workspaceId, path, baseRef).then(
      (value) => { if (current) setPreview(value); },
      () => { if (current) setError("worktree.cleanupLoadFailed"); },
    );
    return () => { current = false; };
  }, [workspaceId, path, baseRef, revision]);

  async function confirm() {
    if (pending.current || !preview?.confirmation) return;
    pending.current = true;
    onBusy(true);
    setBusy(true);
    try {
      const { registrationRemoved } = await cleanupWorktree(workspaceId, path, baseRef, preview.confirmation);
      setResult(registrationRemoved ? "worktree.cleanupDone" : "worktree.cleanupRegistrationPending");
      onRemoved();
    } catch (failure) {
      const detail = failure instanceof Error ? failure.message : String(failure);
      setError(detail.includes('"code":"CONFLICT"') ? "worktree.cleanupChanged" : "worktree.cleanupFailed");
    } finally {
      pending.current = false;
      onBusy(false);
      setBusy(false);
    }
  }

  return (
    <div className="ae-dialog-body ae-worktree-review" aria-busy={busy}>
      <div className="ae-worktree-review-toolbar">
        <button type="button" className="ae-btn" disabled={busy} onClick={onBack}>{t("worktree.backToList")}</button>
        {!result && baseRef && <button type="button" className="ae-btn" disabled={busy} onClick={() => {
          setError(undefined);
          setPreview(undefined);
          setRevision((value) => value + 1);
        }}>{t("common.refresh")}</button>}
      </div>
      <dl className="ae-worktree-merge-branches">
        <dt>{t("worktree.sourceBranch")}</dt>
        <dd className="mono">{preview?.branch ?? branch ?? t("worktree.detached")}</dd>
        <dt>{t("worktree.cleanupPath")}</dt>
        <dd className="mono">{preview?.path ?? path}</dd>
        {baseRef && (
          <>
            <dt><label htmlFor="ae-cleanup-base">{t("worktree.cleanupBase")}</label></dt>
            <dd><select id="ae-cleanup-base" ref={selector} className="ae-input mono" value={baseRef}
              disabled={busy || Boolean(result)} onChange={(event) => {
                setPreview(undefined);
                setError(undefined);
                setBaseRef(event.target.value);
              }}>
              {branches.map((target) => <option key={target.reference} value={target.reference}>{target.label}</option>)}
            </select></dd>
          </>
        )}
      </dl>
      {error && <p role="alert" className="ae-error-inline">{t(error)}</p>}
      {result ? <p role="status">{t(result)}</p> : (
        <>
          {!baseRef && <p role="status">{t("worktree.cleanupChooseBranch")}</p>}
          {baseRef && !preview && !error && <p role="status">{t("common.loading")}</p>}
          {preview && <p role="status">{t(states[preview.state], { branch: preview.baseBranch })}</p>}
          {preview?.confirmation && (
            <>
              {preview.hasIgnoredFiles && <p>{t("worktree.cleanupIgnored")}</p>}
              <div>
                <button type="button" className="ae-btn primary" disabled={busy || Boolean(error)} onClick={() => void confirm()}>
                  {t(busy ? "worktree.cleanupWorking" : "worktree.cleanupConfirm")}
                </button>
              </div>
            </>
          )}
        </>
      )}
    </div>
  );
}
