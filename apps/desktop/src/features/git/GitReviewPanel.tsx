import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { reviewKey, SessionMemory } from "../../app/continuity";
import { IntervalReview } from "./IntervalReview";
import { FileImpactButton } from "./FileImpactContext";
import { isGraphSourceFile } from "../editor/sourceLanguage";
import { applyOptimisticStage, type StageOp } from "./gitOptimistic";
import { testEvidenceKey } from "../tests/testFreshness";
import { workspaceTestEvidence, type TestEvidence } from "../../bridge/commands";
import {
  getRuntimeMode,
  getWorkspaceGitDiff,
  type GitDiffFileDto,
  type GitDiffReportDto,
} from "../../bridge/commands";
import {
  getGitStatusSummary,
  gitCommitStaged,
  gitDiscardFiles,
  gitFetchRepo,
  gitGenerateCommitMessage,
  gitLastCommitMessage,
  gitPreCommitAudit,
  gitPullRepo,
  gitPushRepo,
  gitSemanticSplit,
  gitStageGroup,
  type SemanticSplitReportDto,
  gitStageFiles,
  gitUnstageFiles,
  type GitFileStatusDto,
  type GitStatusSummaryDto,
  type PreCommitAuditDto,
  type SemanticCommitGroupDto,
} from "../../bridge/searchGit";
import type { ReviewNote } from "../editor/reviewNotes";
import {
  checkpointCreate,
  checkpointDiff,
  checkpointList,
  gitDiffAgainstMain,
  type CheckpointSummaryDto,
} from "../../bridge/checkpoint";
import { useI18n, type MessageKey } from "../../i18n";
import { CheckpointPanel } from "./CheckpointPanel";
import { CommitTimeline } from "./CommitTimeline";
import { BranchStashTab } from "./BranchStashTab";
import { buildCrossTerminalDiffBrief } from "../../bridge/linkedWorkspaces";
import type { LiveTerminalTarget } from "../terminal/TerminalStage";
import {
  completeWorktreeMerge, getWorktreeMergeProgress, stageWorktreeResolution, type WorktreeMergeProgress,
} from "../../bridge/worktrees";

const reviews = new SessionMemory<{ message: string; scope: string; baseline: string; top: number }>();

function TestEvidenceRow({ workspaceId, dirty }: { workspaceId: string; dirty: boolean }) {
  const { t, locale } = useI18n();
  const [failed, setFailed] = useState(false);
  const [record, setRecord] = useState<TestEvidence | null>(null);
  const [pending, setPending] = useState(true);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let active = true;
    setPending(true);
    setFailed(false);
    const timer = window.setTimeout(() => {
      workspaceTestEvidence(workspaceId, true)
        .then(value => { if (active) setRecord(value); })
        .catch(() => { if (active) { setRecord(null); setFailed(true); } })
        .finally(() => { if (active) setPending(false); });
    }, 350);
    return () => { active = false; window.clearTimeout(timer); };
  }, [workspaceId, attempt]);
  return <div style={{ fontSize: 12, overflowWrap: "anywhere" }}>
    {record && <div>{t("git.lastTest")} · {new Date(record.endedAtMs).toLocaleString(locale)} · <code>{record.target}</code> · {record.run} / {record.test}</div>}
    <span>{pending ? t("common.loading") : failed ? t("tests.checkFailed") :
      !record ? t("git.noEvidence") : t(testEvidenceKey(record.freshness, dirty))}</span>{" "}
    <button type="button" className="ae-hud-chip" disabled={pending} onClick={() => setAttempt(n => n + 1)}>
      {t("git.checkTests")}
    </button>
  </div>;
}

export interface GitReviewPanelProps {
  workspaceId?: string;
  workspaceLabel?: string;
  canChangeMerge: () => boolean;
  draftPaths: string[];
  workspaceVersion?: number;
  initialTab?: "changes" | "history";
  highlightCommit?: string | null;
  showBackToGraph: boolean;
  onBackToGraph: () => void;
  onClose: () => void;
  visible: boolean;
  selectedPath?: string;
  onOpenFile: (relativePath: string, line?: number) => void;
  onOpenFileDiff: (relativePath: string, diffFile: GitDiffFileDto | null, status: string) => void;
  reviewNotes?: ReviewNote[];
  onOpenReviewNote: (note: ReviewNote) => void;
  onRemoveReviewNote?: (id: string) => void;
  reviewNoteActions?: ReactNode;
  liveTerminals?: LiveTerminalTarget[];
  onSendToTerminal?: (text: string, targetSessionId: string) => Promise<boolean>;
  onStatusSynced?: () => void;
  onGitMutated: () => void;
  onNotify: (msg: string) => void;
}

function gitStatusSignature(st: GitStatusSummaryDto): string {
  return JSON.stringify([
    st.isGitRepo,
    st.branch,
    st.headCommit,
    st.ahead,
    st.behind,
    st.staged.map((f) => `${f.relativePath}:${f.status}:${f.conflicted ? 1 : 0}`),
    st.unstaged.map((f) => `${f.relativePath}:${f.status}:${f.conflicted ? 1 : 0}`),
  ]);
}

function splitFilePath(rel: string): { name: string; dir: string } {
  const idx = rel.lastIndexOf("/");
  if (idx < 0) return { name: rel, dir: "" };
  return { name: rel.slice(idx + 1), dir: rel.slice(0, idx) };
}

function statusPillClass(f: GitFileStatusDto): string {
  if (f.conflicted || f.status === "D") return "ae-st-D";
  if (f.status === "U" || f.status === "A" || f.status === "?") return "ae-st-A";
  return "ae-st-M";
}

export function GitReviewPanel(props: GitReviewPanelProps) {
  const { t, locale } = useI18n();
  const isDesktop = getRuntimeMode() === "tauri-core";
  const [tab, setTab] = useState<"changes" | "branches" | "checkpoints" | "history">(props.initialTab ?? "changes");
  const [stashCount, setStashCount] = useState(0);
  const [moreOpen, setMoreOpen] = useState(false);
  const [sendDiffOpen, setSendDiffOpen] = useState(false);
  const [showBaseline, setShowBaseline] = useState(false);
  const [showInterval, setShowInterval] = useState(false);
  const [showTestEvidence, setShowTestEvidence] = useState(false);
  const [stagedCollapsed, setStagedCollapsed] = useState(false);
  const [unstagedCollapsed, setUnstagedCollapsed] = useState(false);
  const moreRef = useRef<HTMLDivElement>(null);
  const stageQueueRef = useRef<Promise<void>>(Promise.resolve());
  const pendingStagesRef = useRef(0);
  const skipNextVersionRef = useRef(false);
  const [unsentBrief, setUnsentBrief] = useState("");
  const sending = useRef(false);
  useEffect(() => {
    if (!moreOpen) return;
    const onOutside = (e: PointerEvent) => {
      if (e.target instanceof Node && !moreRef.current?.contains(e.target)) {
        setMoreOpen(false);
        setSendDiffOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        setMoreOpen(false);
        setSendDiffOpen(false);
      }
    };
    window.addEventListener("pointerdown", onOutside);
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("pointerdown", onOutside);
      window.removeEventListener("keydown", onKey, true);
    };
  }, [moreOpen]);
  // The panel is keyed by workspace. Don't forward a late summary after unmount.
  const panelOpen = useRef(false);
  useLayoutEffect(() => {
    panelOpen.current = props.visible;
    return () => { panelOpen.current = false; };
  }, [props.visible]);
  const [status, setStatus] = useState<GitStatusSummaryDto | null>(null);
  const [merge, setMerge] = useState<WorktreeMergeProgress | null>(null);
  const [diff, setDiff] = useState<GitDiffReportDto | null>(null);
  const [checkpoints, setCheckpoints] = useState<CheckpointSummaryDto[]>([]);
  const [baseline, setBaseline] = useState<string>("head");
  const [baselineDiff, setBaselineDiff] = useState<GitDiffReportDto | null>(null);
  const [mainBranchName, setMainBranchName] = useState<string>("main");
  const [audit, setAudit] = useState<PreCommitAuditDto | null>(null);
  const [commitMsg, setCommitMsg] = useState("");
  const [candidate, setCandidate] = useState("");
  const [draftScope, setDraftScope] = useState("");
  const reviewList = useRef<HTMLDivElement>(null);
  const key = status?.isGitRepo ? reviewKey(props.workspaceId, status.branch, status.headCommit) : "";
  const scope = JSON.stringify([status?.headCommit, !!status?.staged.length, status?.staged.length ? status.staged : status?.unstaged]);
  const currentKey = useRef("");
  const [owner, setOwner] = useState("");
  const generation = useRef(0);
  const refresh = useRef(0);
  const comparison = useRef(0);
  const lastSigRef = useRef("");
  const busyRef = useRef(false);
  useLayoutEffect(() => {
    currentKey.current = key;
    setOwner(key);
    generation.current++;
    const saved = reviews.get(key);
    setCommitMsg(saved?.message ?? "");
    setDraftScope(saved?.scope ?? "");
    setCandidate("");
    setMsgWarn(false);
    setAmendLast(false);
    const base = saved?.baseline ?? "head";
    setBaseline(base.startsWith("cp:") && !checkpoints.some(cp => cp.fileCount && "cp:" + cp.checkpointId === base) ? "head" : base);
  }, [key]);

  useLayoutEffect(() => {
    if (!key || tab !== "changes") return;
    const el = reviewList.current;
    if (el) el.scrollTop = reviews.get(key)?.top ?? 0;
    return () => {
      const saved = reviews.get(key);
      if (saved && el) saved.top = el.scrollTop;
    };
  }, [key, tab]);

  useLayoutEffect(() => {
    if (!key || owner !== key) return;
    const saved = reviews.get(key);
    if (saved && saved.message === commitMsg && saved.baseline === baseline && saved.scope === draftScope) return;
    reviews.save(key, { message: commitMsg, scope: draftScope, baseline, top: saved?.top ?? 0 });
  }, [commitMsg, draftScope, baseline, key, owner]);
  const [msgWarn, setMsgWarn] = useState(false);
  const [amendLast, setAmendLast] = useState(false);
  const [confirmHigh, setConfirmHigh] = useState(false);
  const [busy, setBusy] = useState(false);
  busyRef.current = busy;
  const [genBusy, setGenBusy] = useState(false);
  const [splitMode, setSplitMode] = useState(false);
  const [split, setSplit] = useState<SemanticSplitReportDto | null>(null);
  const [pendingGroup, setPendingGroup] = useState<SemanticCommitGroupDto | null>(null);
  const [error, setError] = useState("");
  const msgInputRef = useRef<HTMLTextAreaElement | null>(null);

  useEffect(() => {
    if (props.initialTab) setTab(props.initialTab);
  }, [props.initialTab, props.highlightCommit]);

  const diffMap = useMemo(() => {
    const map = new Map<string, GitDiffFileDto>();
    for (const f of diff?.files ?? []) map.set(f.relativePath, f);
    return map;
  }, [diff]);

  useLayoutEffect(() => {
    if (owner !== key) return;
    if (baseline === "head") {
      setBaselineDiff(null);
      return;
    }
    setBaselineDiff(null);
    void loadBaselineDiff(baseline);
    return () => { comparison.current++; };
  }, [baseline, status, owner, key]);

  async function loadBaselineDiff(nextBaseline: string) {
    const id = ++comparison.current;
    if (!isDesktop || nextBaseline === "head") {
      setBaselineDiff(null);
      return;
    }
    try {
      if (nextBaseline === "main") {
        const res = await gitDiffAgainstMain();
        if (id !== comparison.current) return;
        if (res.baseBranch) setMainBranchName(res.baseBranch);
        setBaselineDiff(res.report);
      } else if (nextBaseline.startsWith("cp:")) {
        const cpId = nextBaseline.slice(3);
        const rep = await checkpointDiff(cpId);
        if (id !== comparison.current) return;
        setBaselineDiff(rep);
      }
    } catch (err) {
      if (id === comparison.current) setError(err instanceof Error ? err.message : String(err));
    }
  }

  async function refreshAll(opts?: { prefetchedStatus?: GitStatusSummaryDto; skipCheckpoints?: boolean }) {
    const id = ++refresh.current;
    if (!isDesktop) return;
    setError("");
    try {
      // Phase 1: fast git status first so the file list updates immediately (~20ms).
      const st = opts?.prefetchedStatus ?? await getGitStatusSummary();
      if (id !== refresh.current || !panelOpen.current) return;
      lastSigRef.current = gitStatusSignature(st);
      setStatus(st);

      // Phase 2: diff, merge progress, audit, and checkpoints in parallel without blocking interaction.
      const hasAnyChanges = st.staged.length > 0 || st.unstaged.length > 0;
      const [df, cps, mg, aud] = await Promise.all([
        st.isGitRepo && hasAnyChanges ? getWorkspaceGitDiff().catch(() => null) : Promise.resolve(null),
        opts?.skipCheckpoints ? Promise.resolve(null) : checkpointList(30).catch(() => []),
        st.isGitRepo && props.workspaceId ? getWorktreeMergeProgress(props.workspaceId).catch(() => null) : Promise.resolve(null),
        st.isGitRepo && hasAnyChanges ? gitPreCommitAudit(st.staged.length > 0).catch(() => null) : Promise.resolve(null),
      ]);
      if (id !== refresh.current || !panelOpen.current) return;
      setDiff(df);
      if (cps !== null) setCheckpoints(cps);
      setMerge(mg);
      setAudit(aud);
      setConfirmHigh(false);
    } catch (err) {
      if (id === refresh.current) setError(err instanceof Error ? err.message : String(err));
    }
  }

  useEffect(() => {
    if (!props.visible) return;
    if (skipNextVersionRef.current) {
      skipNextVersionRef.current = false;
      return;
    }
    void refreshAll();
  }, [props.workspaceVersion, props.visible]);

  // Keep the open Git panel live even for non-indexed files (.rs/.css/.md/untracked)
  // or external terminal edits, without re-rendering when nothing changed.
  useEffect(() => {
    if (!props.visible || !isDesktop) return;
    let active = true;
    let checking = false;
    const poll = async () => {
      if (!active || checking || busyRef.current || pendingStagesRef.current > 0 || document.hidden) return;
      checking = true;
      try {
        const st = await getGitStatusSummary();
        if (!active || !panelOpen.current || pendingStagesRef.current > 0) return;
        const sig = gitStatusSignature(st);
        if (sig !== lastSigRef.current) {
          lastSigRef.current = sig;
          void refreshAll({ prefetchedStatus: st, skipCheckpoints: true });
          props.onStatusSynced?.();
        }
      } catch {
        // ignore transient git lock errors while external command writes index
      } finally {
        checking = false;
      }
    };
    const timer = window.setInterval(() => void poll(), 2000);
    const onFocus = () => void poll();
    window.addEventListener("focus", onFocus);
    return () => {
      active = false;
      window.clearInterval(timer);
      window.removeEventListener("focus", onFocus);
    };
  }, [props.visible, isDesktop]);

  async function sendDiff(term: LiveTerminalTarget) {
    if (busy || sending.current || !props.onSendToTerminal) return;
    sending.current = true;
    setBusy(true);
    setSendDiffOpen(false);
    let brief = unsentBrief;
    try {
      if (!brief) brief = await buildCrossTerminalDiffBrief(locale, props.workspaceId);
      if (!panelOpen.current) return;
      const sent = await props.onSendToTerminal(brief, term.sessionId);
      if (!panelOpen.current) return;
      if (!sent) {
        setUnsentBrief(brief);
        props.onNotify(t("linked.sendDiffFailed"));
        return;
      }
      setUnsentBrief("");
      props.onNotify(t("linked.sendDiffSent", { term: `${term.title} (${term.dirLabel})` }));
    } catch {
      if (!panelOpen.current) return;
      setUnsentBrief(brief);
      props.onNotify(t(brief ? "linked.sendDiffFailed" : "linked.briefFailed"));
    } finally {
      sending.current = false;
      setBusy(false);
    }
  }

  async function runAction(fn: () => Promise<void>) {
    setBusy(true);
    setError("");
    try {
      await fn();
      await refreshAll();
      skipNextVersionRef.current = true;
      props.onGitMutated();
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setError(msg);
      props.onNotify(msg);
    } finally {
      setBusy(false);
    }
  }

  function runOptimisticStage(op: StageOp, fn: () => Promise<void>) {
    if (merge) {
      void runAction(fn);
      return;
    }
    setError("");
    setStatus((prev) => applyOptimisticStage(prev, op));
    pendingStagesRef.current += 1;
    stageQueueRef.current = stageQueueRef.current
      .then(async () => {
        await fn();
      })
      .catch((err) => {
        const msg = err instanceof Error ? err.message : String(err);
        setError(msg);
        props.onNotify(msg);
      })
      .finally(() => {
        pendingStagesRef.current = Math.max(0, pendingStagesRef.current - 1);
        if (pendingStagesRef.current === 0 && panelOpen.current) {
          void refreshAll({ skipCheckpoints: true });
          props.onStatusSynced?.();
        }
      });
  }

  async function changeMerge(action: "finish" | "abort") {
    if (!merge || !props.workspaceId || busy) return;
    if (!props.canChangeMerge()) {
      props.onNotify(t("worktree.saveFirst"));
      return;
    }
    if (action === "abort" && !window.confirm(t("worktree.mergeAbortConfirm"))) return;
    const workspaceId = props.workspaceId;
    await runAction(async () => {
      try {
        const head = await completeWorktreeMerge(workspaceId, merge.id, action);
        props.onNotify(action === "finish"
          ? t("worktree.mergeFinished", { commit: head.slice(0, 8) })
          : t("worktree.mergeAborted"));
      } catch {
        throw new Error(t("worktree.mergeActionFailed"));
      }
    });
  }

  async function stageFile(path: string) {
    if (merge && props.workspaceId) {
      if (!props.canChangeMerge()) {
        props.onNotify(t("worktree.saveFirst"));
        return;
      }
      try {
        await stageWorktreeResolution(props.workspaceId, merge.id, path);
      } catch {
        throw new Error(t("worktree.mergeStageFailed"));
      }
    } else {
      await gitStageFiles([path]);
    }
  }

  async function toggleSemanticSplit() {
    if (splitMode) {
      setPendingGroup(null);
      setSplitMode(false);
      return;
    }
    setBusy(true);
    try {
      const rep = await gitSemanticSplit(locale);
      if (rep.workspaceId !== props.workspaceId) throw new Error(t("git.splitChanged"));
      setSplit(rep);
      setSplitMode(true);
    } catch (err) {
      props.onNotify(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function stageSemanticGroup(grp: SemanticCommitGroupDto, replace?: boolean) {
    if (!split || busy || split.partial.length || split.blocked) return;
    if (split.staged.length && replace === undefined) {
      setPendingGroup(grp);
      return;
    }
    setPendingGroup(null);
    await runAction(async () => {
      try {
        await gitStageGroup(split, grp.files, Boolean(replace));
      } catch (err) {
        setSplitMode(false);
        throw new Error(t(String(err) === "stage_preview_changed" ? "git.splitChanged"
          : String(err) === "stage_cleanup_failed" ? "git.splitCleanup" : "git.splitFailed"));
      }
      setCommitMsg(current => current.trim() ? current : grp.suggestedTitle);
      setMsgWarn(false);
      setSplitMode(false);
      props.onNotify(t("git.splitStagedToast", { count: grp.files.length }));
    });
  }

  async function handleGenerateCommitMessage() {
    if (genBusy || busy || totalChanged === 0) return;
    setGenBusy(true);
    setCandidate("");
    setError("");
    try {
      const id = generation.current;
      const res = await gitGenerateCommitMessage(locale);
      if (!panelOpen.current || id !== generation.current) return;
      if (!msgInputRef.current || msgInputRef.current.value || commitMsg) {
        setCandidate(res.message);
      } else {
        setCommitMsg(res.message);
        setDraftScope(scope);
      }
      setMsgWarn(false);
      const sec = (res.elapsedMs / 1000).toFixed(1);
      const detailParts = [res.model, res.effort].filter(Boolean).join(" · ");
      const providerLabel = detailParts
        ? `${res.provider === "api" ? "API" : res.provider} (${detailParts})`
        : res.provider;
      props.onNotify(t("git.autoGenDone", { provider: providerLabel, sec }));
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setError(msg);
      props.onNotify(msg);
    } finally {
      setGenBusy(false);
    }
  }

  async function handleToggleAmend(checked: boolean) {
    setAmendLast(checked);
    if (checked && !commitMsg.trim()) {
      try {
        const lastMsg = await gitLastCommitMessage();
        if (lastMsg) {
          setCommitMsg(lastMsg);
          setMsgWarn(false);
        }
      } catch {
        // ignore if no commits yet
      }
    }
  }

  async function handleCommit(stageAllFirst: boolean) {
    if (busy) return;
    if (!commitMsg.trim()) {
      setMsgWarn(true);
      msgInputRef.current?.focus();
      props.onNotify(t("git.needMessage"));
      return;
    }
    if (audit && audit.highCount > 0 && !confirmHigh) return;
    await runAction(async () => {
      if (stageAllFirst && !amendLast) await gitStageFiles([]);
      const res = await gitCommitStaged(commitMsg, amendLast);
      const saved = reviews.get(key);
      if (saved?.message === commitMsg) reviews.save(key, { ...saved, message: "", scope: "" });
      if (currentKey.current !== key) return;
      generation.current++;
      setCandidate("");
      setDraftScope("");
      setCommitMsg("");
      setMsgWarn(false);
      setAmendLast(false);
      setConfirmHigh(false);
      props.onNotify(t("git.commitDone", { hash: res.shortHash }));
    });
  }

  const stagedCount = status?.staged.length ?? 0;
  const unstagedCount = status?.unstaged.length ?? 0;
  const totalChanged = new Set([
    ...(status?.staged.map((f) => f.relativePath) ?? []),
    ...(status?.unstaged.map((f) => f.relativePath) ?? []),
  ]).size;
  const highBlocked = Boolean(audit && audit.highCount > 0 && !confirmHigh);

  const impactButton = (path: string, status: string, comparison: string) =>
    props.workspaceId && isGraphSourceFile(path) ? (
      <FileImpactButton compact target={{ workspaceId: props.workspaceId, path, status, baseline: comparison }} />
    ) : null;

  const renderFileRow = (f: GitFileStatusDto, isStaged: boolean) => {
    const { name, dir } = splitFilePath(f.relativePath);
    const df = diffMap.get(f.relativePath) ?? null;
    const isNew = f.status === "U" || f.status === "A" || f.status === "?";
    return (
      <div
        key={`${isStaged ? "st" : "un"}:${f.relativePath}`}
        className={props.selectedPath === f.relativePath ? "ae-git-row ae-current-hit" : "ae-git-row"}
        onClick={() => f.conflicted ? props.onOpenFile(f.relativePath) : props.onOpenFileDiff(f.relativePath, df, f.status)}
        title={f.relativePath}
      >
        <span className={`ae-st-pill ${statusPillClass(f)}`}>{f.conflicted ? "!" : f.status}</span>
        <span className="ae-git-fname">{name}</span>
        {dir && <span className="ae-git-fdir">{dir}</span>}
        <span className="ae-git-stats mono">
          {df ? (
            <>
              {df.addedLines > 0 && <span style={{ color: "var(--green)" }}>+{df.addedLines}</span>}
              {df.removedLines > 0 && <span style={{ color: "var(--rose)" }}>-{df.removedLines}</span>}
            </>
          ) : isNew ? (
            <span style={{ color: "var(--green)" }}>{t("git.newUntrackedFile")}</span>
          ) : null}
        </span>
        <span className="ae-git-row-acts">
          {impactButton(f.relativePath, f.status, t(isStaged ? "fileImpact.staged" : "fileImpact.working"))}
          {isStaged ? (
            <button
              type="button"
              className="ae-mini-act"
              title={t("git.unstageFileTip")}
              disabled={busy || Boolean(merge)}
              onClick={(e) => {
                e.stopPropagation();
                runOptimisticStage({ kind: "unstage", path: f.relativePath }, async () => {
                  await gitUnstageFiles([f.relativePath]);
                });
              }}
            >−</button>
          ) : (
            <>
              <button
                type="button"
                className="ae-mini-act"
                title={t("git.discardFileTip")}
                disabled={busy || Boolean(merge)}
                onClick={(e) => {
                  e.stopPropagation();
                  if (props.draftPaths.includes(f.relativePath)) return props.onNotify(t("draft.saveFirst"));
                  if (window.confirm(t("git.discardConfirm", { path: f.relativePath }))) {
                    void runAction(async () => { await gitDiscardFiles([f.relativePath]); });
                  }
                }}
              >↺</button>
              <button
                type="button"
                className="ae-mini-act"
                title={t("git.stageFileTip")}
                disabled={busy || (Boolean(merge) && (f.status === "U" || !props.canChangeMerge()))}
                onClick={(e) => {
                  e.stopPropagation();
                  runOptimisticStage({ kind: "stage", path: f.relativePath }, () => stageFile(f.relativePath));
                }}
              >+</button>
            </>
          )}
        </span>
      </div>
    );
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", flex: 1, minHeight: 0, minWidth: 0 }}>
      <div className="ae-panel-head" style={{ gap: 6, flexWrap: "wrap", height: "auto", minHeight: 42, padding: "5px 10px" }}>
        <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0 }}>
          {props.showBackToGraph && (
            <button className="ae-btn" style={{ padding: "2px 7px", fontSize: 11 }} onClick={props.onBackToGraph} title={t("editor.backToGraphTip")}>
              {t("editor.backToGraph")}
            </button>
          )}
          <div className="ae-seg" style={{ padding: 2 }}>
            <button className={`ae-hud-chip ${tab === "changes" ? "active" : ""}`} style={{ padding: "2px 8px", fontSize: 11 }} onClick={() => setTab("changes")}>
              {t("git.tabChanges")} {totalChanged > 0 ? `(${totalChanged})` : ""}
            </button>
            {status?.isGitRepo && (
              <button className={`ae-hud-chip ${tab === "branches" ? "active" : ""}`} style={{ padding: "2px 8px", fontSize: 11 }} onClick={() => setTab("branches")}>
                {t("git.tabBranches")} {stashCount > 0 ? `(${stashCount})` : ""}
              </button>
            )}
            <button className={`ae-hud-chip ${tab === "checkpoints" ? "active" : ""}`} style={{ padding: "2px 8px", fontSize: 11 }} onClick={() => setTab("checkpoints")}>
              {t("cp.tabTitle")} {checkpoints.length > 0 ? `(${checkpoints.length})` : ""}
            </button>
            <button className={`ae-hud-chip ${tab === "history" ? "active" : ""}`} style={{ padding: "2px 8px", fontSize: 11 }} onClick={() => setTab("history")}>
              {t("git.tabHistory")}
            </button>
          </div>
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: 4, flexShrink: 0 }}>
          {status?.isGitRepo && (
            <>
              <button type="button" className="ae-btn" style={{ padding: "2px 7px", fontSize: 11 }} disabled={busy || Boolean(merge)} onClick={() => void runAction(async () => { await gitPullRepo(); props.onNotify(t("git.pullDone")); })}>
                {t("git.pullBtn")}
              </button>
              <button type="button" className="ae-btn" style={{ padding: "2px 7px", fontSize: 11 }} disabled={busy || Boolean(merge)} onClick={() => void runAction(async () => { await gitPushRepo(); props.onNotify(t("git.pushDone")); })}>
                {t("git.pushBtn")}
              </button>
            </>
          )}
          <button type="button" className="ae-icon-btn" onClick={() => void refreshAll()} title={t("common.refresh")} aria-label={t("common.refresh")}>↻</button>
          {isDesktop && (
            <div className="ae-term-more" ref={moreRef}>
              <button
                type="button"
                className={`ae-icon-btn${moreOpen || showBaseline || showInterval || splitMode || showTestEvidence ? " active" : ""}`}
                title={t("git.moreTools")}
                aria-label={t("git.moreTools")}
                aria-expanded={moreOpen}
                onClick={(e) => {
                  e.stopPropagation();
                  setMoreOpen((v) => !v);
                  setSendDiffOpen(false);
                }}
              >
                <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
                  <circle cx="5" cy="12" r="1.5" /><circle cx="12" cy="12" r="1.5" /><circle cx="19" cy="12" r="1.5" />
                </svg>
              </button>
              {moreOpen && (
                <div className="ae-popover right ae-term-tools" role="group" aria-label={t("git.moreTools")} onClick={(e) => e.stopPropagation()}>
                  {status?.isGitRepo && !merge && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => {
                        setMoreOpen(false);
                        void runAction(async () => {
                          await gitFetchRepo();
                          props.onNotify(t("git.fetchDone"));
                        });
                      }}
                    >
                      {t("git.fetchBtn")}
                    </button>
                  )}
                  {!merge && (
                    <button
                      type="button"
                      disabled={busy}
                      title={t("cp.quickSaveTip")}
                      onClick={() => {
                        setMoreOpen(false);
                        void runAction(async () => {
                          const cp = await checkpointCreate(props.workspaceId ?? "").catch(() => { throw new Error(t("cp.createFailed")); });
                          props.onNotify(t(cp.fileCount ? "cp.createdToast" : "cp.zero", { label: cp.label, count: cp.fileCount }));
                        });
                      }}
                    >
                      {t("cp.quickSave")}
                    </button>
                  )}
                  {!merge && (unsentBrief || (totalChanged > 0 && (props.liveTerminals?.length ?? 0) > 0)) && props.onSendToTerminal && (
                    <>
                      <button
                        type="button"
                        disabled={busy}
                        title={t("linked.sendDiffTip")}
                        onClick={() => {
                          const terms = props.liveTerminals ?? [];
                          if (terms.length === 1 && !unsentBrief) {
                            setMoreOpen(false);
                            void sendDiff(terms[0]);
                          } else {
                            setSendDiffOpen((v) => !v);
                          }
                        }}
                      >
                        {t(unsentBrief ? "linked.retryBrief" : "linked.sendDiffBtn")}
                        {(props.liveTerminals?.length ?? 0) > 1 && <span aria-hidden="true">▾</span>}
                      </button>
                      {sendDiffOpen && (
                        <div style={{ display: "grid", gap: 2, padding: "2px 4px 4px", borderBottom: "1px solid var(--line)" }}>
                          {(props.liveTerminals ?? []).map((term) => (
                            <button
                              key={term.sessionId}
                              type="button"
                              title={term.cwd}
                              style={{ fontSize: 11, paddingLeft: 12 }}
                              onClick={() => { setMoreOpen(false); void sendDiff(term); }}
                            >
                              <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{term.title}</span>
                              <span className="mono" style={{ fontSize: 10, color: term.isCurrentWorkspace ? "var(--ink-2)" : "var(--accent)" }}>{term.dirLabel}</span>
                            </button>
                          ))}
                          {unsentBrief && (
                            <button type="button" style={{ fontSize: 11, paddingLeft: 12 }} onClick={() => { setUnsentBrief(""); setSendDiffOpen(false); }}>
                              {t("linked.discardBrief")}
                            </button>
                          )}
                        </div>
                      )}
                    </>
                  )}
                  {!merge && totalChanged > 0 && (
                    <button type="button" disabled={busy} onClick={() => { setMoreOpen(false); setTab("changes"); void toggleSemanticSplit(); }}>
                      {t("git.splitBtn")}{splitMode && <span aria-hidden="true">✓</span>}
                    </button>
                  )}
                  <button type="button" onClick={() => {
                    setMoreOpen(false);
                    setTab("changes");
                    if (showBaseline || baseline !== "head") {
                      setShowBaseline(false);
                      setBaseline("head");
                    } else {
                      setShowBaseline(true);
                    }
                  }}>
                    {t("git.compareBaseline")}{(showBaseline || baseline !== "head") && <span aria-hidden="true">✓</span>}
                  </button>
                  {status?.isGitRepo && props.workspaceId && (
                    <>
                      <button type="button" onClick={() => { setMoreOpen(false); setTab("changes"); setShowInterval((v) => !v); }}>
                        {t("interval.title")}{showInterval && <span aria-hidden="true">✓</span>}
                      </button>
                      <button type="button" onClick={() => { setMoreOpen(false); setTab("changes"); setShowTestEvidence((v) => !v); }}>
                        {t("git.testEvidenceMenu")}{showTestEvidence && <span aria-hidden="true">✓</span>}
                      </button>
                    </>
                  )}
                </div>
              )}
            </div>
          )}
          <button type="button" className="ae-icon-btn" onClick={props.onClose} title={`${t("common.close")} (Esc)`} aria-label={t("common.close")}>✕</button>
        </div>
      </div>

      {merge && (
        <div className="ae-worktree-merge-controls" aria-busy={busy}>
          <p role="status">{t(merge.conflicts ? "worktree.mergeConflicts"
            : merge.canFinish ? "worktree.mergePrepared" : "worktree.mergeStageFirst", { count: merge.conflicts })}</p>
          <button type="button" className="ae-btn primary" disabled={busy || !merge.canFinish || highBlocked}
            onClick={() => void changeMerge("finish")}>{t("worktree.mergeFinish")}</button>
          <button type="button" className="ae-btn" disabled={busy}
            onClick={() => void changeMerge("abort")}>{t("worktree.mergeAbort")}</button>
        </div>
      )}
      {!isDesktop ? (
        <div className="ae-empty-hint">{t("git.desktopOnly")}</div>
      ) : tab === "branches" ? (
        <BranchStashTab
          hasDrafts={props.draftPaths.length > 0}
          workspaceId={props.workspaceId}
          refreshKey={props.workspaceVersion}
          disabled={busy || Boolean(merge)}
          hasLocalChanges={totalChanged > 0}
          onStashCountChange={setStashCount}
          onMutated={async () => {
            await refreshAll();
            props.onGitMutated();
          }}
          onNotify={props.onNotify}
        />
      ) : tab === "checkpoints" ? (
        <CheckpointPanel
          workspaceId={props.workspaceId ?? ""}
          draftPaths={props.draftPaths}
          checkpoints={checkpoints}
          busy={busy}
          onCompareCheckpoint={(cp) => {
            const key = `cp:${cp.checkpointId}`;
            setBaseline(key);
            setTab("changes");
          }}
          onDeletedCheckpoint={(deletedId) => {
            if (deletedId === null && baseline.startsWith("cp:")) {
              setBaseline("head");
              setBaselineDiff(null);
            } else if (deletedId && baseline === `cp:${deletedId}`) {
              setBaseline("head");
              setBaselineDiff(null);
            }
          }}
          onRefresh={refreshAll}
          onWorkspaceRestored={props.onGitMutated}
          onNotify={props.onNotify}
        />
      ) : tab === "history" ? (
        <div className="ae-scroll" style={{ flex: 1 }}>
          <CommitTimeline
            workspaceVersion={props.workspaceVersion}
            highlightHash={props.highlightCommit}
            hasDrafts={props.draftPaths.length > 0}
            disabled={busy || Boolean(merge)}
            onOpenFile={(rel) => props.onOpenFile(rel)}
            onMutated={async () => {
              await refreshAll();
              props.onGitMutated();
            }}
            onNotify={props.onNotify}
          />
        </div>
      ) : (
        <div ref={reviewList} className="ae-scroll" style={{ flex: 1, padding: "10px 14px", display: "flex", flexDirection: "column", gap: 10 }}>
          {showInterval && status?.isGitRepo && props.workspaceId && <IntervalReview
            key={props.workspaceId} workspaceId={props.workspaceId} workspaceLabel={props.workspaceLabel}
          />}
          {error && <div className="ae-error-inline" style={{ margin: 0, flexShrink: 0 }}>{error}</div>}
          {(showBaseline || baseline !== "head") && (
            <div style={{ flexShrink: 0, display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
              <span style={{ fontSize: 11, color: "var(--ink-2)" }}>{t("cp.baselineLabel")}</span>
              <select
                className="ae-input"
                style={{ fontSize: 11.5, padding: "3px 8px", height: 28, flex: 1, minWidth: 160 }}
                value={baseline}
                onChange={(e) => setBaseline(e.target.value)}
              >
                <option value="head">{t("cp.baselineHead")}</option>
                {status?.isGitRepo && (
                  <option value="main">{t("cp.baselineMain", { branch: mainBranchName })}</option>
                )}
                {checkpoints.filter(cp => cp.fileCount > 0).map((cp) => (
                  <option key={cp.checkpointId} value={`cp:${cp.checkpointId}`}>
                    {t("cp.baselineCp", { label: cp.label })}
                  </option>
                ))}
              </select>
              <button type="button" className="ae-icon-btn" title={t("common.close")} onClick={() => { setShowBaseline(false); setBaseline("head"); }}>✕</button>
            </div>
          )}

          {baseline !== "head" ? (
            baselineDiff && baselineDiff.files.length > 0 ? (
              <div className="ae-git-section">
                <div className="ae-git-sec-head">
                  <span>{t("git.changesSection")} ({baselineDiff.files.length})</span>
                </div>
                {baselineDiff.files.map((df) => {
                  const { name, dir } = splitFilePath(df.relativePath);
                  const cls = df.status === "D" ? "ae-st-D" : df.status === "A" ? "ae-st-A" : "ae-st-M";
                  return (
                    <div
                      key={`base:${df.relativePath}`}
                      className={props.selectedPath === df.relativePath ? "ae-git-row ae-current-hit" : "ae-git-row"}
                      onClick={() => props.onOpenFileDiff(df.relativePath, df, df.status)}
                      title={df.relativePath}
                    >
                      <span className={`ae-st-pill ${cls}`}>{df.status}</span>
                      <span className="ae-git-fname">{name}</span>
                      {dir && <span className="ae-git-fdir">{dir}</span>}
                      <span className="ae-git-stats mono">
                        {df.addedLines > 0 && <span style={{ color: "var(--green)" }}>+{df.addedLines}</span>}
                        {df.removedLines > 0 && <span style={{ color: "var(--rose)" }}>-{df.removedLines}</span>}
                      </span>
                      {impactButton(df.relativePath, df.status, baseline === "main"
                        ? t("cp.baselineMain", { branch: mainBranchName })
                        : t("cp.baselineCp", { label: checkpoints.find(cp => "cp:" + cp.checkpointId === baseline)?.label ?? baseline }))}
                    </div>
                  );
                })}
              </div>
            ) : (
              <div className="ae-empty-hint">{t("cp.noBaselineChanges")}</div>
            )
          ) : status && !status.isGitRepo ? (
            <div className="ae-empty-hint">{t("git.notRepo")}</div>
          ) : (
            <>
              {!merge && <div className={`ae-git-commit${msgWarn ? " warn" : ""}`}>
                <textarea
                  ref={msgInputRef}
                  rows={totalChanged === 0 && !commitMsg ? 1 : 2}
                  className="ae-input"
                  style={{ resize: "vertical", minHeight: totalChanged === 0 && !commitMsg ? 32 : 44, fontFamily: "var(--font-sans)", fontSize: 12 }}
                  value={commitMsg}
                  disabled={busy}
                  onChange={(e) => { setCommitMsg(e.target.value); setDraftScope(scope); if (msgWarn) setMsgWarn(false); }}
                  onKeyDown={(e) => {
                    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
                      e.preventDefault();
                      void handleCommit(stagedCount === 0);
                    }
                  }}
                  placeholder={t("git.commitPlaceholder")}
                />
                {showTestEvidence && status?.isGitRepo && props.workspaceId && <TestEvidenceRow
                  key={JSON.stringify([key, scope, props.workspaceVersion])}
                  workspaceId={props.workspaceId} dirty={!!props.draftPaths?.length}
                />}
                {amendLast && (status?.ahead ?? 0) === 0 && Boolean(status?.branch) && (
                  <small style={{ color: "var(--amber)" }}>{t("git.amendPushedWarn")}</small>
                )}
                {commitMsg && draftScope && draftScope !== scope && <small style={{ color: "var(--amber)" }}>{t("git.draftChanged")}</small>}
                {candidate && <div>
                  <pre style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere", maxHeight: 120, overflow: "auto" }}>{candidate}</pre>
                  <button type="button" disabled={busy} onClick={() => { setCommitMsg(candidate); setDraftScope(scope); setCandidate(""); }}>{t("git.useSuggestion")}</button>
                  <button type="button" onClick={() => setCandidate("")}>{t("common.cancel")}</button>
                </div>}
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
                    {stagedCount > 0 && (unstagedCount > 0 || (audit?.highCount ?? 0) > 0) ? (
                      <details className="ae-commit-scope">
                        <summary>{t("git.commitScope", { count: stagedCount })}</summary>
                        {status?.staged.map(file => <div key={file.relativePath}><code>{file.relativePath}</code></div>)}
                      </details>
                    ) : (
                      <span className="mono" style={{ fontSize: 11, color: "var(--ink-2)" }}>
                        {totalChanged === 0 ? t("git.noChanges") : t("git.stagedRatio", { staged: stagedCount, total: totalChanged })}
                      </span>
                    )}
                    {status?.headCommit && (
                      <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 11, color: amendLast ? "var(--blue)" : "var(--ink-2)", cursor: "pointer", userSelect: "none" }}>
                        <input
                          type="checkbox"
                          checked={amendLast}
                          disabled={busy}
                          onChange={(e) => void handleToggleAmend(e.target.checked)}
                        />
                        <span>{t("git.amendLabel")}</span>
                      </label>
                    )}
                  </div>
                  {msgWarn && <span style={{ color: "var(--amber)" }}>{t("git.needMessage")}</span>}
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                    {totalChanged > 0 && (
                      <button
                        className="ae-btn"
                        title={t("git.autoGenMsgTip")}
                        disabled={busy || genBusy}
                        onClick={() => void handleGenerateCommitMessage()}
                      >
                        ✦ {genBusy ? t("git.autoGenBusy") : t("git.autoGenMsg")}
                      </button>
                    )}
                    {amendLast ? (
                      <button
                        className="ae-btn primary"
                        disabled={busy || highBlocked}
                        onClick={() => void handleCommit(false)}
                      >
                        {busy ? t("git.committing") : t("git.amendCommitBtn")}
                      </button>
                    ) : (
                      <>
                        {stagedCount === 0 && unstagedCount > 0 && (
                          <button
                            className="ae-btn primary"
                            disabled={busy || highBlocked}
                            onClick={() => void handleCommit(true)}
                          >
                            {busy ? t("git.committing") : t("git.stageAllCommitBtn", { count: unstagedCount })}
                          </button>
                        )}
                        {stagedCount > 0 && (
                          <button
                            className="ae-btn primary"
                            disabled={busy || highBlocked}
                            onClick={() => void handleCommit(false)}
                          >
                            {busy ? t("git.committing") : t("git.commitStagedBtn", { count: stagedCount })}
                          </button>
                        )}
                      </>
                    )}
                  </div>
                </div>
              </div>}

              {audit && audit.findings.length > 0 && (
                <div className={`ae-audit-box ${audit.highCount > 0 ? "high" : "warn"}`} style={{ flexShrink: 0 }}>
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", fontSize: 11.5, fontWeight: 600 }}>
                    <span>{t("git.auditTitle", { count: audit.findings.length, ms: audit.elapsedMs })}</span>
                  </div>
                  <div style={{ display: "flex", flexDirection: "column", gap: 4, marginTop: 6 }}>
                    {audit.findings.slice(0, 12).map((f, idx) => (
                      <div
                        key={`${f.relativePath}:${f.line}:${idx}`}
                        onClick={() => props.onOpenFile(f.relativePath, f.line)}
                        style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 11, cursor: "pointer", padding: "3px 6px", borderRadius: 6, background: "rgba(255,255,255,0.72)" }}
                      >
                        <span className={`ae-pill mono ${f.severity === "HIGH" ? "warn" : f.severity === "WARN" ? "amber" : ""}`} style={{ fontSize: 9.5 }}>{f.severity}</span>
                        <span style={{ fontWeight: 550 }}>{t(`git.audit.${f.category}` as MessageKey)}</span>
                        <code style={{ fontSize: 10.5 }}>{f.relativePath}:L{f.line}</code>
                        <span className="mono" style={{ color: "var(--ink-2)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", flex: 1 }}>{f.snippet}</span>
                      </div>
                    ))}
                    {audit.highCount > 0 && (
                      <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: 11.5, marginTop: 4, cursor: "pointer" }}>
                        <input type="checkbox" checked={confirmHigh} onChange={(e) => setConfirmHigh(e.target.checked)} />
                        <span>{t("git.auditConfirmHigh")}</span>
                      </label>
                    )}
                  </div>
                </div>
              )}

              {(props.reviewNotes?.length ?? 0) > 0 && (
                <div style={{ flexShrink: 0, border: "1px solid rgba(37,99,235,0.28)", borderRadius: 9, padding: "8px 10px", background: "var(--blue-soft)", display: "flex", flexDirection: "column", gap: 6 }}>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6, flexWrap: "wrap" }}>
                    <strong style={{ fontSize: 11.5, color: "var(--blue)" }}>
                      {t("review.notesTitle", { count: props.reviewNotes!.length })}
                    </strong>
                    {props.reviewNoteActions}
                  </div>
                  {props.reviewNotes!.map((note) => (
                    <div key={note.id} style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 11, background: "rgba(255,255,255,0.78)", padding: "3px 7px", borderRadius: 6 }}>
                      <button type="button" className="ae-hud-chip" title={note.relativePath}
                        onClick={() => props.onOpenReviewNote(note)}>
                        {splitFilePath(note.relativePath).name}:{note.startLine === note.endLine ? `L${note.startLine}` : `L${note.startLine}-L${note.endLine}`}
                        {note.issue && <strong className="ae-review-recheck"> · {t("review.recheck")}</strong>}
                      </button>
                      <span style={{ flex: 1, color: "var(--ink-0)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{note.comment}</span>
                      <button className="ae-icon-btn" style={{ width: 18, height: 18 }} onClick={() => props.onRemoveReviewNote?.(note.id)}>✕</button>
                    </div>
                  ))}
                </div>
              )}

              {splitMode && !merge && totalChanged > 0 && (
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexShrink: 0 }}>
                  <span style={{ fontSize: 11, fontWeight: 600, color: "var(--ink-1)" }}>{t("git.splitBtn")}</span>
                  <button
                    type="button"
                    className="ae-btn"
                    style={{ padding: "2px 8px", fontSize: 11, flexShrink: 0 }}
                    disabled={busy}
                    onClick={() => setSplitMode(false)}
                  >
                    {t("git.splitCloseBtn")}
                  </button>
                </div>
              )}

              {splitMode && split && !merge ? (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  {(split.blocked || split.partial.length > 0) && (
                    <div className="ae-review-warning" role="status">
                      {split.partial.length ? t("git.splitPartial", { count: split.partial.length }) : t("git.splitBlocked")}
                      {split.partial.map(p => <div key={p}><code>{p}</code></div>)}
                    </div>
                  )}
                  {split.groups.map((grp) => (
                    <div key={grp.groupId} className="ae-git-section">
                      <div className="ae-git-sec-head" style={{ gap: 6, flexWrap: "wrap" }}>
                        <div style={{ display: "flex", alignItems: "center", gap: 5, minWidth: 0, flex: 1 }}>
                          <span className={`ae-pill mono ${grp.reason === "call_chain" ? "accent" : ""}`} style={{ fontSize: 9.5 }}>
                            {t(`git.splitReason.${grp.reason}` as MessageKey)}
                          </span>
                          <span style={{ fontWeight: 600, color: "var(--ink-0)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                            {grp.suggestedTitle}
                          </span>
                        </div>
                        <button className="ae-btn primary" style={{ padding: "2px 8px", fontSize: 10.5 }} disabled={busy || split.blocked || split.partial.length > 0} onClick={() => void stageSemanticGroup(grp)}>
                          {t(split.staged.length ? "git.splitReview" : "git.splitStageGroup")}
                        </button>
                      </div>
                      {pendingGroup === grp && (
                        <div className="ae-review-warning">
                          {t("git.splitScope", { count: grp.files.length, staged: split.staged.length,
                            removed: split.staged.filter(p => !grp.files.includes(p)).length })}
                          {split.staged.filter(p => !grp.files.includes(p)).map(p => <div key={p}><code>− {p}</code></div>)}
                          <div className="ae-draft-actions">
                            <button className="ae-btn" onClick={() => setPendingGroup(null)}>{t("common.cancel")}</button>
                            <button className="ae-btn danger" disabled={busy} onClick={() => void stageSemanticGroup(grp, true)}>{t("git.splitReplace")}</button>
                            <button className="ae-btn primary" disabled={busy} onClick={() => void stageSemanticGroup(grp, false)}>{t("git.splitKeep")}</button>
                          </div>
                        </div>
                      )}
                      {grp.endpointHints.length > 0 && (
                        <div style={{ padding: "4px 10px", display: "flex", gap: 4, flexWrap: "wrap", borderBottom: "1px solid var(--line)" }}>
                          {grp.endpointHints.map((ep) => (
                            <span key={ep} className="ae-pill mono" style={{ fontSize: 9.5 }}>{ep}</span>
                          ))}
                        </div>
                      )}
                      {grp.files.map((rel) => {
                        const { name, dir } = splitFilePath(rel);
                        const df = diffMap.get(rel) ?? null;
                        return (
                          <div key={rel} className="ae-git-row" onClick={() => props.onOpenFileDiff(rel, df, df?.status ?? "M")} title={rel}>
                            {impactButton(rel, df?.status ?? "M", t("cp.baselineHead"))}
                            <span className="ae-git-fname">{name}</span>
                            {dir && <span className="ae-git-fdir">{dir}</span>}
                            {df && (
                              <span className="ae-git-stats mono">
                                {df.addedLines > 0 && <span style={{ color: "var(--green)" }}>+{df.addedLines}</span>}
                                {df.removedLines > 0 && <span style={{ color: "var(--rose)" }}>-{df.removedLines}</span>}
                              </span>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  ))}
                </div>
              ) : (
                <>
                  {stagedCount > 0 && (
                    <div className="ae-git-section">
                      <div className="ae-git-sec-head">
                        <button type="button" className="ae-git-sec-toggle" aria-expanded={!stagedCollapsed} onClick={() => setStagedCollapsed((v) => !v)}>
                          <span className={`ae-git-sec-chev${stagedCollapsed ? "" : " open"}`} aria-hidden="true">▸</span>
                          <span>{t("git.stagedSection")} ({stagedCount})</span>
                        </button>
                        <button type="button" className="ae-icon-btn" title={t("git.unstageAllTip")} disabled={busy || Boolean(merge)} onClick={() => runOptimisticStage({ kind: "unstageAll" }, async () => { await gitUnstageFiles([]); })}>−</button>
                      </div>
                      {!stagedCollapsed && status?.staged.map((f) => renderFileRow(f, true))}
                    </div>
                  )}

                  {unstagedCount > 0 && (
                    <div className="ae-git-section">
                      <div className="ae-git-sec-head">
                        <button type="button" className="ae-git-sec-toggle" aria-expanded={!unstagedCollapsed} onClick={() => setUnstagedCollapsed((v) => !v)}>
                          <span className={`ae-git-sec-chev${unstagedCollapsed ? "" : " open"}`} aria-hidden="true">▸</span>
                          <span>{t("git.changesSection")} ({unstagedCount})</span>
                        </button>
                        <button type="button" className="ae-icon-btn" title={t("git.stageAllTip")} disabled={busy || Boolean(merge)} onClick={() => runOptimisticStage({ kind: "stageAll" }, async () => { await gitStageFiles([]); })}>+</button>
                      </div>
                      {!unstagedCollapsed && status?.unstaged.map((f) => renderFileRow(f, false))}
                    </div>
                  )}
                </>
              )}
            </>
          )}
        </div>
      )}
    </div>
  );
}
