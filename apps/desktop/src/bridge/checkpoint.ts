import { invoke } from "@tauri-apps/api/core";
import { isTauriHost, type GitDiffReportDto } from "./commands";

export interface CheckpointSummaryDto {
  checkpointId: string;
  label: string;
  triggerKind: "manual" | "auto_batch" | "pre_restore";
  baseGitHead: string | null;
  snapshotId: string | null;
  createdAt: number;
  fileCount: number;
  files: string[];
}

export interface RestoreIssue {
  path: string;
  reason: "unsafe" | "read" | "large" | "changed" | "backup" | "blob" | "trash" | "write" | "cleanup";
}

export interface RestorePreview {
  revision: string;
  baseHead: string | null;
  currentHead: string | null;
  writes: string[];
  overwrites: string[];
  trash: string[];
  unchanged: string[];
  outside: string[];
  skipped: RestoreIssue[];
}

export interface CheckpointRestoreReportDto {
  restoredCheckpointId: string;
  preRestoreCheckpointId: string;
  restoredFiles: string[];
  removedFiles: string[];
  failed: RestoreIssue[];
}

export async function checkpointCreate(workspaceId: string, label?: string): Promise<CheckpointSummaryDto> {
  return invoke<CheckpointSummaryDto>("checkpoint_create_cmd", { workspaceId, label: label ?? null });
}

export async function checkpointList(limit = 30): Promise<CheckpointSummaryDto[]> {
  if (!isTauriHost()) return [];
  return invoke<CheckpointSummaryDto[]>("checkpoint_list_cmd", { limit });
}

export function checkpointPreview(workspaceId: string, checkpointId: string, paths?: string[]) {
  return invoke<RestorePreview>("checkpoint_preview_cmd", { workspaceId, checkpointId, paths: paths ?? null });
}

export async function checkpointRestore(
  workspaceId: string,
  checkpointId: string,
  revision: string,
  paths?: string[],
): Promise<CheckpointRestoreReportDto> {
  return invoke<CheckpointRestoreReportDto>("checkpoint_restore_cmd", {
    workspaceId,
    revision,
    checkpointId,
    paths: paths ?? null,
  });
}

export async function checkpointDiff(checkpointId: string): Promise<GitDiffReportDto> {
  return invoke<GitDiffReportDto>("checkpoint_diff_cmd", { checkpointId });
}

export async function checkpointDelete(
  checkpointId: string,
): Promise<{ deleted: boolean; checkpointId: string }> {
  return invoke("checkpoint_delete_cmd", { checkpointId });
}

export async function checkpointClearAll(): Promise<{ deletedCount: number }> {
  return invoke("checkpoint_clear_all_cmd");
}

export async function gitDiffAgainstMain(): Promise<{
  baseBranch: string | null;
  report: GitDiffReportDto;
}> {
  if (!isTauriHost()) {
    return {
      baseBranch: null,
      report: { workspaceId: "", isGitRepo: false, headCommit: null, files: [] },
    };
  }
  return invoke("git_diff_against_main_cmd");
}
