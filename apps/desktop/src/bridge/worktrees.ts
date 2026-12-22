import { invoke } from "@tauri-apps/api/core";
import type { ActiveWorkspaceDto, GitDiffFileDto } from "./commands";
import type { SubgraphPayload } from "../features/graph/syntheticGraph";

export interface WorktreeComparisonTarget {
  reference: string;
  label: string;
}

export interface WorktreeOverview {
  defaultParent: string;
  defaultPrefix: string;
  comparisonTargets: WorktreeComparisonTarget[];
  items: {
    path: string;
    branch: string | null;
    primary: boolean;
    active: boolean;
    available: boolean;
  }[];
}

export function listWorktrees(workspaceId: string): Promise<WorktreeOverview> {
  return invoke("list_git_worktrees", { workspaceId });
}

export function createWorktree(workspaceId: string, branch: string, base: string, path: string): Promise<string> {
  return invoke("create_git_worktree", { workspaceId, branch, base, path });
}

export function activateWorktree(workspaceId: string, path: string): Promise<ActiveWorkspaceDto> {
  return invoke("activate_git_worktree", { workspaceId, path });
}

export interface WorktreeCleanupPreview {
  path: string;
  branch: string | null;
  baseBranch: string;
  state: "ready" | "unavailable" | "primary" | "active" | "locked" | "detached" | "sameBranch"
    | "operationInProgress" | "submodules" | "uncheckedFiles" | "dirty" | "unmerged" | "terminalActive" | "sessionActive";
  hasIgnoredFiles: boolean;
  confirmation: string | null;
}

export function previewWorktreeCleanup(workspaceId: string, path: string, baseRef: string): Promise<WorktreeCleanupPreview> {
  return invoke("preview_git_worktree_cleanup", { workspaceId, path, baseRef });
}

export function cleanupWorktree(
  workspaceId: string, path: string, baseRef: string, confirmation: string,
): Promise<{ registrationRemoved: boolean }> {
  return invoke("cleanup_git_worktree", { workspaceId, path, baseRef, confirmation });
}

export type WorktreeDiffScope = "committed" | "staged" | "unstaged";

export type WorktreeComparison = Record<WorktreeDiffScope, { relativePath: string; status: string }[]> & {
  headCommit: string;
  targetCommit: string;
  baseCommit: string;
};

export type WorktreeFileDiff =
  | { kind: "text"; file: GitDiffFileDto }
  | { kind: "noText" | "tooLarge" | "unmerged" };

export function compareWorktree(workspaceId: string, path: string, targetRef: string): Promise<WorktreeComparison> {
  return invoke("compare_git_worktree", { workspaceId, path, targetRef });
}

export function getWorktreeFileDiff(input: {
  workspaceId: string;
  path: string;
  targetRef: string;
  headCommit: string;
  targetCommit: string;
  scope: WorktreeDiffScope;
  relativePath: string;
}): Promise<WorktreeFileDiff> {
  return invoke("get_git_worktree_file_diff", { input });
}

export type WorktreeMergeState = "ready" | "sourceDetached" | "upToDate" | "diverged"
  | "targetUnavailable" | "operationInProgress" | "targetDirty" | "signatureRequired" | "customMergeDriver";

export interface WorktreeMergePreview {
  state: WorktreeMergeState;
  sourceBranch: string | null;
  sourceCommit: string;
  targetBranch: string;
  targetCommit: string;
  targetPath: string | null;
  targetIsActive: boolean;
  incomingCount: number;
  commits: { id: string; subject: string }[];
  confirmation: string | null;
}

export interface WorktreeMergeResult {
  commit: string;
  targetIsActive: boolean;
  graph: SubgraphPayload | null;
}

export function previewWorktreeMerge(workspaceId: string, path: string, targetRef: string): Promise<WorktreeMergePreview> {
  return invoke("preview_git_worktree_merge", { workspaceId, path, targetRef });
}

export function fastForwardWorktree(
  workspaceId: string, path: string, targetRef: string, confirmation: string,
): Promise<WorktreeMergeResult> {
  return invoke("fast_forward_git_worktree", { workspaceId, path, targetRef, confirmation });
}

export interface WorktreeMergeStarted {
  targetPath: string;
  conflicts: number;
}

export interface WorktreeMergeProgress {
  id: string;
  conflicts: number;
  canFinish: boolean;
}

export function startWorktreeMerge(
  workspaceId: string, path: string, targetRef: string, confirmation: string,
): Promise<WorktreeMergeStarted> {
  return invoke("start_git_worktree_merge", { workspaceId, path, targetRef, confirmation });
}

export function getWorktreeMergeProgress(workspaceId: string): Promise<WorktreeMergeProgress | null> {
  return invoke("get_worktree_merge_progress", { workspaceId });
}

export function completeWorktreeMerge(workspaceId: string, id: string, action: "finish" | "abort"): Promise<string> {
  return invoke("complete_git_worktree_merge", { workspaceId, id, action });
}

export function stageWorktreeResolution(workspaceId: string, id: string, relativePath: string): Promise<void> {
  return invoke("stage_git_worktree_resolution", { workspaceId, id, relativePath });
}
