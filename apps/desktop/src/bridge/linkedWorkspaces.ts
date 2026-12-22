import { invoke } from "@tauri-apps/api/core";
import { isTauriHost } from "./commands";

export interface LinkedWorkspaceItemDto {
  path: string;
  label: string;
  isGitRepo: boolean;
  branch: string;
  changedCount: number;
  available: boolean;
}

export interface LinkedWorkspacesOverviewDto {
  activePath: string;
  activeLabel: string;
  items: LinkedWorkspaceItemDto[];
}

export function normDirKey(path: string): string {
  return path.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
}

export async function listLinkedWorkspaces(workspaceId?: string): Promise<LinkedWorkspacesOverviewDto> {
  if (!isTauriHost()) {
    return { activePath: "", activeLabel: "", items: [] };
  }
  return invoke<LinkedWorkspacesOverviewDto>("list_linked_workspaces_cmd", {
    workspaceId: workspaceId ?? null,
  });
}

export async function linkWorkspaceDir(
  workspaceId: string,
  targetPath: string,
): Promise<LinkedWorkspacesOverviewDto> {
  return invoke<LinkedWorkspacesOverviewDto>("link_workspace_dir_cmd", {
    workspaceId,
    targetPath,
  });
}

export async function unlinkWorkspaceDir(
  workspaceId: string,
  targetPath: string,
): Promise<LinkedWorkspacesOverviewDto> {
  return invoke<LinkedWorkspacesOverviewDto>("unlink_workspace_dir_cmd", {
    workspaceId,
    targetPath,
  });
}

export async function buildCrossTerminalDiffBrief(
  locale: string,
  workspaceId?: string,
): Promise<string> {
  return invoke<string>("build_cross_terminal_diff_brief_cmd", {
    workspaceId: workspaceId ?? null,
    locale,
  });
}
