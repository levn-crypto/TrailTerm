import { lazy, Suspense, useEffect, useRef, useState } from "react";
import type { ActiveWorkspaceDto } from "../bridge/commands";
import { activateWorktree, createWorktree, listWorktrees, type WorktreeMergeResult, type WorktreeOverview } from "../bridge/worktrees";
import { useI18n } from "../i18n";
import { ModalDialog } from "./ModalDialog";
import { WorktreeCleanup } from "./WorktreeCleanup";

const WorktreeComparison = lazy(async () => ({
  default: (await import("../features/git/WorktreeComparison")).WorktreeComparison,
}));

function errorDetail(error: unknown): string {
  const value = error instanceof Error ? error.message : String(error);
  try {
    const parsed: unknown = JSON.parse(value);
    if (typeof parsed === "object" && parsed !== null && "message" in parsed && typeof parsed.message === "string") {
      return parsed.message;
    }
  } catch {
    // Git can also return plain text.
  }
  return value;
}

export function WorktreeDialog({ workspaceId, onSwitched, onMerged, onReviewMerge, onClose, canSwitch }: {
  workspaceId: string;
  onSwitched: (workspace: ActiveWorkspaceDto) => void;
  onMerged: (result: WorktreeMergeResult) => void;
  onReviewMerge: (next: ActiveWorkspaceDto) => void;
  onClose: () => void;
  canSwitch: () => boolean;
}) {
  const { t } = useI18n();
  const [overview, setOverview] = useState<WorktreeOverview | null>(null);
  const [branch, setBranch] = useState("");
  const [base, setBase] = useState("HEAD");
  const [directory, setDirectory] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [comparisonPath, setComparisonPath] = useState<string | null>(null);
  const [cleanupItem, setCleanupItem] = useState<WorktreeOverview["items"][number] | null>(null);
  const pending = useRef(false);
  const merging = useRef(false);
  const compareButtons = useRef(new Map<string, HTMLButtonElement>());
  const returnFocus = useRef<string | null>(null);

  useEffect(() => {
    let current = true;
    void listWorktrees(workspaceId).then((result) => {
      if (current) setOverview(result);
    }, (error: unknown) => {
      if (current) setError(errorDetail(error));
    });
    return () => { current = false; };
  }, [workspaceId]);

  useEffect(() => {
    if (comparisonPath === null && !cleanupItem && returnFocus.current !== null) {
      compareButtons.current.get(returnFocus.current)?.focus();
      returnFocus.current = null;
    }
  }, [comparisonPath, cleanupItem]);

  async function switchTo(path?: string) {
    if (pending.current) return;
    if (!canSwitch()) {
      setError(t("worktree.saveFirst"));
      return;
    }
    pending.current = true;
    setBusy(true);
    setError("");
    let created: string | undefined;
    try {
      const target = path ?? await createWorktree(workspaceId, branch.trim(), base.trim(), directory.trim());
      if (!path) created = target;
      const next = await activateWorktree(workspaceId, target);
      onSwitched(next);
    } catch (failure) {
      setError(errorDetail(failure));
      if (created) {
        setBranch("");
        setDirectory("");
        const updated = await listWorktrees(workspaceId).catch(() => null);
        if (updated) setOverview(updated);
      }
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }

  const slug = branch.trim().replace(/[^A-Za-z0-9_-]/gu, "-") || "branch";
  const defaultDirectory = overview ? `${overview.defaultParent}/${overview.defaultPrefix}-${slug}` : "";
  return (
    <ModalDialog title={t(comparisonPath ? "worktree.compare" : cleanupItem ? "worktree.cleanup" : "worktree.title")}
      className={comparisonPath ? "ae-worktree-review-modal" : undefined}
      onClose={() => { if (!pending.current && !merging.current) onClose(); }}>
      {cleanupItem && overview ? (
        <WorktreeCleanup workspaceId={workspaceId} path={cleanupItem.path} branch={cleanupItem.branch}
          targets={overview.comparisonTargets} onBusy={(busy) => { merging.current = busy; }}
          onBack={() => { returnFocus.current = cleanupItem.path; setCleanupItem(null); }}
          onRemoved={() => {
            setOverview((current) => current && { ...current, items: current.items.filter((item) => item.path !== cleanupItem.path) });
            void listWorktrees(workspaceId).then(setOverview, () => {});
          }} />
      ) : comparisonPath && overview ? (
        <Suspense fallback={<p className="ae-dialog-body" role="status">{t("common.loading")}</p>}>
          <WorktreeComparison workspaceId={workspaceId} path={comparisonPath} targets={overview.comparisonTargets}
            canSwitch={canSwitch} onMergeBusy={(busy) => { merging.current = busy; }} onMerged={onMerged}
            onReviewMerge={async (merge) => {
              onReviewMerge(await activateWorktree(workspaceId, merge.targetPath));
            }}
            onBack={() => { returnFocus.current = comparisonPath; setComparisonPath(null); }} />
        </Suspense>
      ) : (
      <div className="ae-dialog-body" aria-busy={busy}>
        {error && <p role="alert">{t("worktree.failed")} <span className="mono">{error}</span></p>}
        {!overview && !error && <p role="status">{t("worktree.loading")}</p>}
        {overview && (
          <>
            <div style={{ display: "grid", gap: 5, maxHeight: 230, overflowY: "auto", marginBottom: 14 }}>
              {overview.items.map((item) => (
                <div key={item.path} className="ae-worktree-row">
                <button type="button" className={`ae-btn ${item.active ? "primary" : ""}`}
                  disabled={busy || item.active || !item.available} aria-current={item.active ? "true" : undefined}
                  onClick={() => void switchTo(item.path)} title={item.path}
                  style={{ display: "grid", justifyItems: "start", textAlign: "left" }}>
                  <strong>
                    {item.branch ?? t("worktree.detached")}
                    {item.primary && <small style={{ marginLeft: 7, fontWeight: 400 }}>{t("worktree.primary")}</small>}
                  </strong>
                  <span className="mono" style={{ fontSize: 11, overflowWrap: "anywhere" }}>{item.path}</span>
                </button>
                <div className="ae-worktree-row-actions">
                <button type="button" className="ae-btn" disabled={busy || !item.available || !overview.comparisonTargets.length}
                  ref={(element) => {
                    if (element) compareButtons.current.set(item.path, element);
                    else compareButtons.current.delete(item.path);
                  }}
                  onClick={() => setComparisonPath(item.path)} title={item.path}>{t("worktree.compare")}</button>
                {!item.primary && !item.active && item.available && <button type="button" className="ae-btn"
                  disabled={busy} title={item.path} onClick={() => setCleanupItem(item)}>{t("worktree.cleanup")}</button>}
                </div>
                </div>
              ))}
            </div>
            <form style={{ display: "grid", gap: 8 }} onSubmit={(event) => { event.preventDefault(); void switchTo(); }}>
              <label style={{ display: "grid", gap: 3 }}>
                {t("worktree.branch")}
                <input className="ae-input mono" value={branch} required disabled={busy} maxLength={128}
                  onChange={(event) => setBranch(event.target.value)} spellCheck={false} />
              </label>
              <label style={{ display: "grid", gap: 3 }}>
                {t("worktree.base")}
                <input className="ae-input mono" value={base} required disabled={busy} maxLength={256}
                  onChange={(event) => setBase(event.target.value)} spellCheck={false} />
              </label>
              <label style={{ display: "grid", gap: 3 }}>
                {t("worktree.directory")}
                <input className="ae-input mono" value={directory} placeholder={defaultDirectory} disabled={busy}
                  onChange={(event) => setDirectory(event.target.value)} spellCheck={false} />
              </label>
              <button type="submit" className="ae-btn primary" disabled={busy || !branch.trim() || !base.trim()}>
                {t(busy ? "worktree.working" : "worktree.createAndOpen")}
              </button>
            </form>
          </>
        )}
      </div>
      )}
    </ModalDialog>
  );
}
