import { invoke } from "@tauri-apps/api/core";
import { isTauriHost } from "./commands";

export interface SearchHitDto {
  line: number;
  col: number;
  byteStart: number;
  byteEnd: number;
  matchText: string;
  lineText: string;
}

export interface FileSearchHitsDto {
  relativePath: string;
  fileHash: string;
  hits: SearchHitDto[];
}

export interface SearchResultDto {
  query: string;
  totalFiles: number;
  totalMatches: number;
  truncated: boolean;
  skippedLargeFiles: number;
  elapsedMs: number;
  files: FileSearchHitsDto[];
}

export interface ReplaceReportDto {
  replacedFiles: string[];
  totalReplacements: number;
  skippedConflicts: { relativePath: string; reason: string }[];
  failed: { relativePath: string; reason: string }[];
}

export interface GitFileStatusDto {
  relativePath: string;
  status: string;
  conflicted: boolean;
}

export interface GitStatusSummaryDto {
  isGitRepo: boolean;
  branch: string;
  headCommit: string | null;
  ahead: number;
  behind: number;
  staged: GitFileStatusDto[];
  unstaged: GitFileStatusDto[];
}

export interface CommitFileStatDto {
  relativePath: string;
  added: number;
  removed: number;
  binary: boolean;
}

export interface CommitEntryDto {
  hash: string;
  shortHash: string;
  parents: string[];
  author: string;
  timestamp: number;
  refs: string[];
  subject: string;
  files: CommitFileStatDto[];
}

export interface AuditFindingDto {
  relativePath: string;
  line: number;
  category:
    | "SECRET"
    | "DEBUG_LEFTOVER"
    | "AI_SKIP_TEST"
    | "AI_DROPPED_ASSERT"
    | "AI_SWALLOWED_EXC"
    | "AI_SUPPRESS_CHECK";
  severity: "HIGH" | "WARN" | "INFO";
  snippet: string;
}

export interface PreCommitAuditDto {
  elapsedMs: number;
  highCount: number;
  warnCount: number;
  infoCount: number;
  findings: AuditFindingDto[];
}

export interface BlameLineDto {
  uncommitted: boolean;
  commitHash: string;
  shortHash: string;
  author: string;
  authorTime: number;
  summary: string;
}

export interface ConflictBlockLocal {
  blockId: number;
  startLine: number;
  endLine: number;
  oursLabel: string;
  theirsLabel: string;
  oursText: string;
  theirsText: string;
  from: number;
  to: number;
}

export interface QuickOpenItemDto {
  kind: "endpoint" | "file" | "symbol";
  id: string;
  title: string;
  subtitle: string;
  relativePath: string;
  byteStart: number | null;
  byteEnd: number | null;
  score: number;
  framework: string | null;
  httpMethod: string | null;
  endpointId: string | null;
  rawPath: string | null;
  symbolKind: string | null;
}

export interface QuickOpenResultDto {
  query: string;
  elapsedMs: number;
  totalCandidates: number;
  items: QuickOpenItemDto[];
}

export type CliProviderChoice = string;
export type CliEffortChoice = "low" | "medium" | "high" | "xhigh" | "max" | "default";

export interface RegisteredAgentDto {
  id: string;
  name: string;
  shortName: string;
  installed: boolean;
  supportsPrompt: boolean;
  supportsMcp: boolean;
}

export interface AiCommitConfigDto {
  mode: "api" | "cli";
  migrationError?: string | null;
  apiBaseUrl: string;
  model: string;
  cliPreference: CliProviderChoice;
  cliModel: string;
  cliEffort: CliEffortChoice;
  hasApiKey: boolean;
  apiKeyHint: string;
}

export interface CliModelEntryDto {
  id: string;
  label: string;
  efforts: string[];
  defaultEffort: string | null;
}

export interface CliModelsReportDto {
  provider: string;
  installed: boolean;
  source: string;
  defaultModel: string | null;
  models: CliModelEntryDto[];
}

export interface GeneratedCommitMsgDto {
  message: string;
  provider: string;
  model: string | null;
  effort?: string | null;
  elapsedMs: number;
}

export async function loadAiCommitConfig(): Promise<AiCommitConfigDto> {
  if (!isTauriHost()) {
    return {
      mode: "cli",
      apiBaseUrl: "",
      model: "",
      cliPreference: "auto",
      cliModel: "",
      cliEffort: "low",
      hasApiKey: false,
      apiKeyHint: "",
    };
  }
  return invoke<AiCommitConfigDto>("load_ai_commit_config");
}

export async function saveAiCommitConfig(input: {
  mode: AiCommitConfigDto["mode"];
  apiBaseUrl: string;
  apiKey?: string;
  clearApiKey?: boolean;
  model: string;
  cliPreference: CliProviderChoice;
  cliModel?: string;
  cliEffort?: CliEffortChoice;
}): Promise<AiCommitConfigDto> {
  return invoke<AiCommitConfigDto>("save_ai_commit_config", { input });
}

export async function listCliModels(provider: string): Promise<CliModelsReportDto> {
  if (!isTauriHost()) {
    return { provider, installed: false, source: "browser", defaultModel: null, models: [] };
  }
  return invoke<CliModelsReportDto>("list_cli_models_cmd", { provider });
}

export async function listRegisteredAgents(): Promise<RegisteredAgentDto[]> {
  if (!isTauriHost()) return [];
  return invoke<RegisteredAgentDto[]>("list_registered_agents_cmd");
}

export async function gitGenerateCommitMessage(locale: string): Promise<GeneratedCommitMsgDto> {
  return invoke<GeneratedCommitMsgDto>("git_generate_commit_message_cmd", { locale });
}

export interface SemanticCommitGroupDto {
  groupId: string;
  suggestedTitle: string;
  endpointHints: string[];
  files: string[];
  reason: "call_chain" | "module" | "misc";
}

export interface SemanticSplitReportDto {
  workspaceId: string;
  revision: string;
  staged: string[];
  partial: string[];
  blocked: boolean;
  totalFiles: number;
  groupCount: number;
  groups: SemanticCommitGroupDto[];
}

export async function gitSemanticSplit(locale: string): Promise<SemanticSplitReportDto> {
  return invoke<SemanticSplitReportDto>("git_semantic_split_cmd", { locale });
}

export function gitStageGroup(report: SemanticSplitReportDto, paths: string[], replace: boolean) {
  return invoke<void>("git_stage_group_cmd", {
    workspaceId: report.workspaceId, revision: report.revision, paths, replace,
  });
}

export async function quickOpenQuery(query: string, limit = 30): Promise<QuickOpenResultDto> {
  if (!isTauriHost()) {
    return { query, elapsedMs: 0, totalCandidates: 0, items: [] };
  }
  return invoke<QuickOpenResultDto>("quick_open_query_cmd", { query, limit });
}

export async function searchWorkspaceText(expectedWorkspaceId: string, input: {
  query: string;
  caseSensitive?: boolean;
  wholeWord?: boolean;
  useRegex?: boolean;
  pathPrefix?: string;
  maxMatches?: number;
  onlyPaths?: string[];
}): Promise<SearchResultDto> {
  if (!isTauriHost()) {
    return { query: input.query, totalFiles: 0, totalMatches: 0, truncated: false, skippedLargeFiles: 0, elapsedMs: 0, files: [] };
  }
  return invoke<SearchResultDto>("search_workspace_text", { input, expectedWorkspaceId });
}

export async function applyWorkspaceReplace(expectedWorkspaceId: string, items: {
  relativePath: string;
  expectedFileHash: string;
  replacements: { byteStart: number; byteEnd: number; expectedSlice: string; newText: string }[];
}[]): Promise<ReplaceReportDto> {
  return invoke<ReplaceReportDto>("apply_workspace_replace_cmd", { items, expectedWorkspaceId });
}

export async function getGitStatusSummary(): Promise<GitStatusSummaryDto> {
  if (!isTauriHost()) {
    return { isGitRepo: false, branch: "", headCommit: null, ahead: 0, behind: 0, staged: [], unstaged: [] };
  }
  return invoke<GitStatusSummaryDto>("git_status_summary");
}

export async function gitStageFiles(paths: string[]): Promise<GitStatusSummaryDto> {
  return invoke<GitStatusSummaryDto>("git_stage_files", { paths });
}

export async function gitUnstageFiles(paths: string[]): Promise<GitStatusSummaryDto> {
  return invoke<GitStatusSummaryDto>("git_unstage_files", { paths });
}

export async function gitDiscardFiles(paths: string[]): Promise<GitStatusSummaryDto> {
  return invoke<GitStatusSummaryDto>("git_discard_files", { paths });
}

export async function gitCommitStaged(
  message: string,
  amend = false,
): Promise<{ shortHash: string; status: GitStatusSummaryDto }> {
  return invoke("git_commit_staged", { message, amend });
}

export async function gitLastCommitMessage(): Promise<string> {
  if (!isTauriHost()) return "";
  return invoke<string>("git_last_commit_message_cmd");
}

export async function gitFetchRepo(): Promise<string> {
  return invoke<string>("git_fetch_repo_cmd");
}

export async function gitPullRepo(): Promise<string> {
  return invoke<string>("git_pull_repo");
}

export async function gitPushRepo(): Promise<string> {
  return invoke<string>("git_push_repo");
}

export async function gitLogHistory(opts?: {
  limit?: number;
  offset?: number;
  query?: string;
  relativePath?: string;
  allBranches?: boolean;
}): Promise<CommitEntryDto[]> {
  if (!isTauriHost()) return [];
  return invoke<CommitEntryDto[]>("git_log_history_cmd", {
    relativePath: opts?.relativePath,
    limit: opts?.limit,
    offset: opts?.offset,
    query: opts?.query,
    allBranches: opts?.allBranches,
  });
}

export interface FunctionCommitDto {
  hash: string;
  shortHash: string;
  author: string;
  timestamp: number;
  subject: string;
  patch: string;
  truncated: boolean;
}

export interface FunctionHistoryDto {
  startLine: number;
  endLine: number;
  commits: FunctionCommitDto[];
}

export type FunctionHistoryLocation =
  | { kind: "editor"; sourceText: string; byteOffset: number }
  | { kind: "snapshot"; snapshotId: string; nodeId: string };

export async function gitFunctionHistory(relativePath: string, startLine: number, endLine: number, functionName?: string, location?: FunctionHistoryLocation): Promise<FunctionHistoryDto> {
  return invoke<FunctionHistoryDto>("git_function_history_cmd", { relativePath, startLine, endLine, functionName, location });
}

export async function gitCommitDetail(commitHash: string): Promise<{ commitHash: string; patch: string; truncated: boolean }> {
  return invoke("git_commit_detail_cmd", { commitHash });
}

export async function gitPreCommitAudit(stagedOnly = true): Promise<PreCommitAuditDto> {
  if (!isTauriHost()) {
    return { elapsedMs: 0, highCount: 0, warnCount: 0, infoCount: 0, findings: [] };
  }
  return invoke<PreCommitAuditDto>("git_pre_commit_audit", { stagedOnly });
}

export async function gitBlameLine(relativePath: string, line: number): Promise<BlameLineDto | null> {
  if (!isTauriHost()) return null;
  try {
    return await invoke<BlameLineDto>("git_blame_line_cmd", { relativePath, line });
  } catch {
    return null;
  }
}

export function parseConflictBlocksLocal(text: string): ConflictBlockLocal[] {
  if (!text.includes("<<<<<<<")) return [];
  const blocks: ConflictBlockLocal[] = [];
  const lines = text.split("\n");
  let pos = 0;
  let mode: "none" | "ours" | "base" | "theirs" = "none";
  let startLine = 0;
  let from = 0;
  let oursLabel = "";
  let oursLines: string[] = [];
  let theirsLines: string[] = [];

  for (let i = 0; i < lines.length; i++) {
    const raw = lines[i];
    const lineLen = raw.length + (i < lines.length - 1 ? 1 : 0);
    const trimmed = raw.replace(/\r$/, "");
    if (mode === "none") {
      if (trimmed.startsWith("<<<<<<<")) {
        mode = "ours";
        startLine = i + 1;
        from = pos;
        oursLabel = trimmed.slice(7).trim();
        oursLines = [];
        theirsLines = [];
      }
    } else if (mode === "ours") {
      if (trimmed.startsWith("|||||||")) mode = "base";
      else if (trimmed === "=======") mode = "theirs";
      else oursLines.push(raw);
    } else if (mode === "base") {
      if (trimmed === "=======") mode = "theirs";
    } else if (mode === "theirs") {
      if (trimmed.startsWith(">>>>>>>")) {
        const hasTrailNl = i < lines.length - 1;
        const joinBlock = (arr: string[]) => (arr.length ? arr.join("\n") + (hasTrailNl ? "\n" : "") : "");
        blocks.push({
          blockId: blocks.length + 1,
          startLine,
          endLine: i + 1,
          oursLabel,
          theirsLabel: trimmed.slice(7).trim(),
          oursText: joinBlock(oursLines),
          theirsText: joinBlock(theirsLines),
          from,
          to: pos + lineLen,
        });
        mode = "none";
      } else {
        theirsLines.push(raw);
      }
    }
    pos += lineLen;
  }
  return blocks;
}

export interface GitBranchEntryDto {
  name: string;
  current: boolean;
  upstream: string | null;
  headSha: string;
  checkedOutElsewhere: boolean;
}

export interface GitStashEntryDto {
  stashRef: string;
  commitSha: string;
  timestamp: number;
  message: string;
}

export async function gitListBranches(): Promise<GitBranchEntryDto[]> {
  if (!isTauriHost()) return [];
  return invoke<GitBranchEntryDto[]>("git_list_branches_cmd");
}

export async function gitSwitchBranch(
  branch: string,
  createNew = false,
  workspaceId?: string,
): Promise<string> {
  return invoke<string>("git_switch_branch_cmd", {
    workspaceId: workspaceId ?? null,
    branch,
    createNew,
  });
}

export async function gitListStashes(): Promise<GitStashEntryDto[]> {
  if (!isTauriHost()) return [];
  return invoke<GitStashEntryDto[]>("git_list_stashes_cmd");
}

export async function gitStashPush(message?: string, includeUntracked = true): Promise<void> {
  return invoke("git_stash_push_cmd", {
    message: message?.trim() || null,
    includeUntracked,
  });
}

export async function gitStashApply(stashRef: string, pop: boolean): Promise<void> {
  return invoke("git_stash_apply_cmd", { stashRef, pop });
}

export async function gitStashDrop(stashRef: string): Promise<void> {
  return invoke("git_stash_drop_cmd", { stashRef });
}

export interface GitRemoteBranchDto {
  name: string;
  headSha: string;
}

export async function gitListRemoteBranches(): Promise<GitRemoteBranchDto[]> {
  if (!isTauriHost()) return [];
  return invoke<GitRemoteBranchDto[]>("git_list_remote_branches_cmd");
}

export async function gitCheckoutRemoteBranch(remoteBranch: string): Promise<string> {
  return invoke<string>("git_checkout_remote_branch_cmd", { remoteBranch });
}

export async function gitMergeBranch(branch: string): Promise<string> {
  return invoke<string>("git_merge_branch_cmd", { branch });
}

export async function gitDeleteBranch(branch: string, force = false): Promise<void> {
  return invoke("git_delete_branch_cmd", { branch, force });
}

export async function gitCherryPick(commitHash: string): Promise<string> {
  return invoke<string>("git_cherry_pick_cmd", { commitHash });
}

export async function gitRevertCommit(commitHash: string): Promise<string> {
  return invoke<string>("git_revert_commit_cmd", { commitHash });
}

export async function gitResetToCommit(commitHash: string, mode: "soft" | "mixed"): Promise<void> {
  return invoke("git_reset_to_commit_cmd", { commitHash, mode });
}

export async function gitCreateBranchAt(branch: string, commitHash: string): Promise<string> {
  return invoke<string>("git_create_branch_at_cmd", { branch, commitHash });
}

export async function gitCreateTag(tag: string, commitHash: string, pushRemote = false): Promise<string> {
  return invoke<string>("git_create_tag_cmd", { tag, commitHash, pushRemote });
}
