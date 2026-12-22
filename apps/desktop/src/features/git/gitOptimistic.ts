import type { GitFileStatusDto, GitStatusSummaryDto } from "../../bridge/searchGit";

export type StageOp =
  | { kind: "stage"; path: string }
  | { kind: "unstage"; path: string }
  | { kind: "stageAll" }
  | { kind: "unstageAll" };

function sortByPath(list: GitFileStatusDto[]): GitFileStatusDto[] {
  return [...list].sort((a, b) => a.relativePath.localeCompare(b.relativePath));
}

function upsert(list: GitFileStatusDto[], item: GitFileStatusDto): GitFileStatusDto[] {
  const next = list.filter((f) => f.relativePath !== item.relativePath);
  next.push(item);
  return sortByPath(next);
}

/**
 * Computes an instant, conservative optimistic preview for staging/unstaging
 * before the serialized git index command reconciles with real `git status`.
 */
export function applyOptimisticStage(
  current: GitStatusSummaryDto | null,
  op: StageOp,
): GitStatusSummaryDto | null {
  if (!current || !current.isGitRepo) return current;
  if (op.kind === "stage") {
    const target = current.unstaged.find((f) => f.relativePath === op.path);
    if (!target) return current;
    const stagedItem: GitFileStatusDto = {
      ...target,
      status: target.status === "U" || target.status === "?" ? "A" : target.status,
      conflicted: false,
    };
    return {
      ...current,
      unstaged: current.unstaged.filter((f) => f.relativePath !== op.path),
      staged: upsert(current.staged, stagedItem),
    };
  }
  if (op.kind === "unstage") {
    const target = current.staged.find((f) => f.relativePath === op.path);
    if (!target) return current;
    const unstagedItem: GitFileStatusDto = {
      ...target,
      status: target.status === "A" ? "U" : target.status,
    };
    return {
      ...current,
      staged: current.staged.filter((f) => f.relativePath !== op.path),
      unstaged: upsert(current.unstaged, unstagedItem),
    };
  }
  if (op.kind === "stageAll") {
    if (current.unstaged.length === 0) return current;
    let staged = current.staged;
    for (const f of current.unstaged) {
      staged = upsert(staged, {
        ...f,
        status: f.status === "U" || f.status === "?" ? "A" : f.status,
        conflicted: false,
      });
    }
    return { ...current, staged, unstaged: [] };
  }
  if (current.staged.length === 0) return current;
  let unstaged = current.unstaged;
  for (const f of current.staged) {
    unstaged = upsert(unstaged, { ...f, status: f.status === "A" ? "U" : f.status });
  }
  return { ...current, staged: [], unstaged };
}
