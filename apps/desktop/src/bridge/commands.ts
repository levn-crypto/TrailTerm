import type { SubgraphPayload } from "../features/graph/syntheticGraph";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type RuntimeMode = "tauri-core" | "browser-probe";

export interface AppInfoDto {
  name: string;
  version: string;
  schemaVersion: number;
  identitySchemeVersion: number;
  capabilities: string[];
  deferStartupGraph?: boolean;
}

export interface DocumentDto {
  workspaceId: string;
  relativePath: string;
  fileVersionId: string;
  baseHash: string;
  documentRevision: number;
  newline: "lf" | "crlf" | "mixed" | "none";
  text: string;
  readOnly?: boolean;
  readOnlyReason?: string | null;
  totalBytes?: number;
}

export interface SaveResultDto {
  workspaceId: string;
  relativePath: string;
  fileVersionId: string;
  newHash: string;
  documentRevision: number;
  newline: "lf" | "crlf" | "mixed" | "none";
  bytesWritten: number;
  refresh?: { state: "published"; graph: SubgraphPayload; reusedFiles: number } | { state: "failed"; message: string };
}

export interface Utf16RangeDto {
  startUtf16: number;
  endUtf16: number;
  line: number;
  colUtf16: number;
}

export function isTauriHost(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export function getRuntimeMode(): RuntimeMode {
  return isTauriHost() ? "tauri-core" : "browser-probe";
}

const BROWSER_PROBE_DISK = new Map<string, string>([
  ["pkg/math_ops.py", "def add(a: int, b: int) -> int:\n    return a + b\n"],
  [
    "pkg/service.py",
    "from .math_ops import add as plus\n\ndef total(x: int) -> int:\n    return plus(x, 1)\n",
  ],
  [
    "tests/test_service.py",
    "from pkg.service import total\n\ndef test_total():\n    assert total(2) == 3\n",
  ],
  ["utf8_crlf_case.py", "# 中😀\r\ndef greeting():\r\n    return 1\r\n"],
]);

const BROWSER_REVISIONS = new Map<string, number>();

async function sha256PrefixedBrowser(text: string): Promise<string> {
  const bytes = new TextEncoder().encode(text);
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  const hex = Array.from(new Uint8Array(digest))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
  return `sha256:${hex}`;
}

export function browserByteRangeToUtf16(text: string, startByte: number, endByte: number): Utf16RangeDto {
  const encoder = new TextEncoder();
  const bytes = encoder.encode(text);
  if (startByte < 0 || endByte < startByte || endByte > bytes.length) {
    throw new Error(JSON.stringify({ code: "INVALID_ARGUMENT", message: "byte range out of bounds", retryable: false }));
  }
  const decoder = new TextDecoder("utf-8", { fatal: true });
  const prefix = decoder.decode(bytes.subarray(0, startByte));
  const selected = decoder.decode(bytes.subarray(startByte, endByte));
  const lines = prefix.split("\n");
  return {
    startUtf16: prefix.length,
    endUtf16: prefix.length + selected.length,
    line: lines.length,
    colUtf16: lines[lines.length - 1].length + 1,
  };
}

export async function getAppInfo(): Promise<AppInfoDto> {
  if (isTauriHost()) {
    return invoke<AppInfoDto>("get_app_info");
  }
  return {
    name: "TrailTerm (Browser Probe)",
    version: "0.1.1",
    schemaVersion: 1,
    identitySchemeVersion: 2,
    capabilities: ["browser.webgl_probe", "browser.codemirror6", "browser.layout_worker"],
  };
}

export async function listWorkspaceFiles(): Promise<string[]> {
  if (isTauriHost()) {
    return invoke<string[]>("list_workspace_files");
  }
  return Array.from(BROWSER_PROBE_DISK.keys()).sort();
}

export async function openDocument(relativePath: string): Promise<DocumentDto> {
  if (isTauriHost()) {
    return invoke<DocumentDto>("open_document", { relativePath });
  }
  const text = BROWSER_PROBE_DISK.get(relativePath);
  if (text === undefined) {
    throw new Error(JSON.stringify({ code: "NOT_FOUND", message: `missing ${relativePath}`, retryable: false }));
  }
  const baseHash = await sha256PrefixedBrowser(text);
  const rev = BROWSER_REVISIONS.get(relativePath) ?? 1;
  return {
    workspaceId: "browser-probe-workspace",
    relativePath,
    fileVersionId: `fv-${baseHash.slice(7, 15)}`,
    baseHash,
    documentRevision: rev,
    newline: text.includes("\r\n") ? "crlf" : text.includes("\n") ? "lf" : "none",
    text,
  };
}

export async function saveDocument(input: {
  relativePath: string;
  expectedHash: string;
  documentRevision: number;
  text: string;
}, expectedWorkspaceId?: string): Promise<SaveResultDto> {
  if (isTauriHost()) {
    return invoke<SaveResultDto>("save_document", { input, expectedWorkspaceId });
  }
  const cur = BROWSER_PROBE_DISK.get(input.relativePath);
  if (cur === undefined) {
    throw new Error(JSON.stringify({ code: "NOT_FOUND", message: "missing file", retryable: false }));
  }
  const curHash = await sha256PrefixedBrowser(cur);
  if (curHash !== input.expectedHash) {
    throw new Error(
      JSON.stringify({
        code: "CONFLICT",
        message: `external modification detected on '${input.relativePath}': expected ${input.expectedHash}, found ${curHash}`,
        retryable: false,
      })
    );
  }
  BROWSER_PROBE_DISK.set(input.relativePath, input.text);
  const nextRev = input.documentRevision + 1;
  BROWSER_REVISIONS.set(input.relativePath, nextRev);
  const newHash = await sha256PrefixedBrowser(input.text);
  return {
    workspaceId: "browser-probe-workspace",
    relativePath: input.relativePath,
    fileVersionId: `fv-${newHash.slice(7, 15)}`,
    newHash,
    documentRevision: nextRev,
    newline: input.text.includes("\r\n") ? "crlf" : "lf",
    bytesWritten: new TextEncoder().encode(input.text).length,
  };
}

export async function resolveByteRange(
  text: string,
  startByte: number,
  endByte: number
): Promise<Utf16RangeDto> {
  if (isTauriHost()) {
    return invoke<Utf16RangeDto>("resolve_byte_range", { text, startByte, endByte });
  }
  return browserByteRangeToUtf16(text, startByte, endByte);
}

export function browserProbeOverwriteDisk(relativePath: string, nextText: string): void {
  BROWSER_PROBE_DISK.set(relativePath, nextText);
}

export function browserProbeReadDisk(relativePath: string): string | undefined {
  return BROWSER_PROBE_DISK.get(relativePath);
}

export interface ContextPreviewDto {
  id: string;
  hash: string;
  snapshotId: string;
  revision: number;
  payload: string;
  state: string;
  receipt: string | null;
  turnStatus?: string;
}

export interface SavedSnapshotDiffDto {
  path: string;
  snapshotId: string;
  oldHash: string;
  newHash: string;
  line: number;
  removed: string[];
  added: string[];
}

function requireTauriHost(feature: string): void {
  if (!isTauriHost()) {
    throw new Error(
      JSON.stringify({
        code: "SOURCE_UNAVAILABLE",
        message: `${feature} requires the Tauri desktop host`,
        retryable: false,
      })
    );
  }
}

export async function getSnapshotGraph(): Promise<SubgraphPayload> {
  requireTauriHost("Workspace snapshot");
  return invoke<SubgraphPayload>("get_real_subgraph");
}

export async function openSnapshotDocument(
  snapshotId: string,
  identityId: string,
): Promise<{ document: DocumentDto; range: Utf16RangeDto }> {
  requireTauriHost("Snapshot document");
  return invoke("open_snapshot_document", { snapshotId, identityId });
}

export async function draftContext(snapshotId: string, identityId: string): Promise<ContextPreviewDto> {
  requireTauriHost("Context draft");
  return invoke<ContextPreviewDto>("draft_context", { snapshotId, identityId });
}

export async function reviewContext(id: string, hash: string): Promise<ContextPreviewDto> {
  requireTauriHost("Context review");
  return invoke<ContextPreviewDto>("review_context", { id, hash });
}

export async function sendContext(id: string, hash: string): Promise<ContextPreviewDto> {
  requireTauriHost("Context delivery");
  return invoke<ContextPreviewDto>("send_context", { id, hash });
}

export async function getContextStatus(id: string, hash: string): Promise<ContextPreviewDto> {
  requireTauriHost("Context status");
  return invoke<ContextPreviewDto>("context_status", { id, hash });
}

export async function getSavedSnapshotDiff(
  snapshotId: string,
  identityId: string,
): Promise<SavedSnapshotDiffDto> {
  requireTauriHost("Saved snapshot diff");
  return invoke<SavedSnapshotDiffDto>("saved_snapshot_diff", { snapshotId, identityId });
}

export interface PreparedTestRunDto {
  runId: string;
  workspaceId: string;
  workspaceEpoch: number;
  snapshotId: string | null;
  executable: string;
  argv: string[];
  cwd: string;
  timeoutMs: number;
  inputManifestHash: string;
  inputFileCount: number;
  specFingerprint: string;
  runsRepositoryCode: boolean;
  isolationNote: string;
  createdAtMs: number;
  expiresAtMs: number;
  approved: boolean;
}

export interface TestApprovalDto {
  approvalId: string;
  runId: string;
  specFingerprint: string;
  inputManifestHash: string;
  approvedAtMs: number;
  expiresAtMs: number;
  policyRevision: number;
}

export interface TestCaseDto {
  classname: string;
  name: string;
  status: string;
}

export interface TestReportDto {
  total: number;
  passed: number;
  failed: number;
  errors: number;
  skipped: number;
  cases: TestCaseDto[];
}

export interface TestRunRecordDto {
  runId: string;
  workspaceId: string;
  workspaceEpoch: number;
  snapshotId: string | null;
  approvalId: string | null;
  specFingerprint: string;
  executable: string;
  argv: string[];
  cwd: string;
  inputManifestHash: string;
  postManifestHash: string | null;
  stale: boolean;
  staleReason: string | null;
  testTarget: string | null;
  freshness: TestFreshness;
  isolationNote: string;
  startedAtMs: number;
  endedAtMs: number | null;
  elapsedMs: number | null;
  exitCode: number | null;
  cancelRequested: boolean;
  timedOut: boolean;
  runStatus: string;
  testStatus: string;
  statusReason: string;
  resultSource: string;
  report: TestReportDto | null;
  reportError: string | null;
  stdout: string;
  stderr: string;
  outputTruncated: boolean;
}

export async function prepareTestRun(
  targetTest?: string,
  filterExpr?: string,
  timeoutMs?: number,
): Promise<PreparedTestRunDto> {
  requireTauriHost("Controlled test runner");
  return invoke<PreparedTestRunDto>("prepare_test_run", { targetTest, filterExpr, timeoutMs });
}

export async function approveTestRun(
  runId: string,
  specFingerprint: string,
  inputManifestHash: string,
): Promise<TestApprovalDto> {
  requireTauriHost("Controlled test runner");
  return invoke<TestApprovalDto>("approve_test_run", { runId, specFingerprint, inputManifestHash });
}

export async function executeTestRun(runId: string, specFingerprint: string): Promise<TestRunRecordDto> {
  requireTauriHost("Controlled test runner");
  return invoke<TestRunRecordDto>("execute_test_run", { runId, specFingerprint });
}

export async function cancelTestRun(runId: string): Promise<boolean> {
  requireTauriHost("Controlled test runner");
  return invoke<boolean>("cancel_test_run", { runId });
}

export function reviewNoteSource(workspaceId: string, relativePath: string) {
  return invoke<string | null>("review_note_source_cmd", { workspaceId, relativePath });
}

export type TestFreshness = "unchecked" | "matched" | "filesChanged" | "revisionChanged" | "unverified";

export interface TestEvidence {
  freshness: TestFreshness;
  target: string | null;
  run: string;
  test: string;
  endedAtMs: number;
  matched: boolean;
}

export function workspaceTestEvidence(workspaceId: string, check: boolean) {
  return invoke<TestEvidence | null>("workspace_test_evidence", { workspaceId, check });
}

export function redactIntervalHandoff(workspaceId: string, markdown: string) {
  return invoke<string>("redact_interval_handoff_cmd", { workspaceId, markdown });
}

export async function listTestRuns(workspaceId: string): Promise<TestRunRecordDto[]> {
  requireTauriHost("Controlled test runner");
  return invoke<TestRunRecordDto[]>("list_test_runs", { workspaceId });
}


export interface WorkspaceListDto {
  activeWorkspaceId: string;
  workspaces: { workspaceId: string; label: string; rootPath: string }[];
}

export interface SessionInfoDto {
  sessionId: string;
  workspaceId: string;
  authRevision: number;
  active: boolean;
  createdAtMs: number;
  revokedAtMs: number | null;
  activeCursors: number;
}

export interface EventPageDto {
  workspaceId: string;
  events: { eventSeq: string; snapshotId: string; eventType: string; payload: unknown }[];
  subscriptionWatermark: string;
  globalWatermark: string;
  replayUntil: string;
  hasMore: boolean;
  retentionFloor: string;
}

export interface GitDiffLineDto {
  kind: "context" | "add" | "del";
  oldLine: number | null;
  newLine: number | null;
  text: string;
}

export interface GitDiffHunkDto {
  header: string;
  oldStart: number;
  oldCount: number;
  newStart: number;
  newCount: number;
  lines: GitDiffLineDto[];
}

export interface GitDiffFileDto {
  relativePath: string;
  status: string;
  addedLines: number;
  removedLines: number;
  hunks: GitDiffHunkDto[];
}

export interface GitDiffReportDto {
  workspaceId: string;
  isGitRepo: boolean;
  headCommit: string | null;
  files: GitDiffFileDto[];
}

export async function listWorkspaces(): Promise<WorkspaceListDto> {
  requireTauriHost("Workspaces");
  return invoke<WorkspaceListDto>("list_workspaces");
}

export async function switchWorkspace(workspaceId: string): Promise<{ activeWorkspaceId: string }> {
  requireTauriHost("Switch workspace");
  return invoke("switch_workspace", { workspaceId });
}

export async function createWorkspaceSession(workspaceId?: string): Promise<SessionInfoDto> {
  requireTauriHost("Create session");
  return invoke<SessionInfoDto>("create_workspace_session", { workspaceId });
}

export async function listSessions(): Promise<{ sessions: SessionInfoDto[] }> {
  requireTauriHost("List sessions");
  return invoke("list_sessions");
}

export async function revokeSession(sessionId: string): Promise<SessionInfoDto> {
  requireTauriHost("Revoke session");
  return invoke<SessionInfoDto>("revoke_session", { sessionId });
}

export async function pollWorkspaceEvents(afterSeq: string, scanLimit = 50): Promise<EventPageDto> {
  requireTauriHost("Event subscription");
  return invoke<EventPageDto>("poll_workspace_events", { afterSeq, scanLimit });
}

export async function getWorkspaceGitDiff(): Promise<GitDiffReportDto> {
  requireTauriHost("Git Diff review");
  return invoke<GitDiffReportDto>("get_workspace_git_diff");
}

export interface WatcherActivityEntryDto {
  id: number;
  timestampMs: number;
  workspaceId: string;
  paths: string[];
  kinds: string[];
  state: "published" | "unchanged" | "failed" | string;
  snapshotId: string | null;
  reusedFiles: number;
  elapsedMs: number;
  message: string;
}

export interface WorkspaceUpdatedEventDto {
  workspaceId: string;
  snapshotId: string;
  paths: string[];
  reusedFiles: number;
  elapsedMs: number;
  graph: SubgraphPayload;
}

export async function listWatcherActivity(): Promise<WatcherActivityEntryDto[]> {
  if (!isTauriHost()) return [];
  return invoke<WatcherActivityEntryDto[]>("list_watcher_activity");
}

export async function triggerWatcherScan(): Promise<WatcherActivityEntryDto | null> {
  requireTauriHost("File watcher");
  return invoke<WatcherActivityEntryDto | null>("trigger_watcher_scan");
}

export async function subscribeWorkspaceUpdated(
  onUpdate: (event: WorkspaceUpdatedEventDto) => void,
): Promise<() => void> {
  if (!isTauriHost()) return () => {};
  return listen<WorkspaceUpdatedEventDto>("ae://workspace-updated", (ev) => onUpdate(ev.payload));
}

export async function subscribeGitChanged(
  onChanged: (event: { workspaceId: string }) => void,
): Promise<() => void> {
  if (!isTauriHost()) return () => {};
  return listen<{ workspaceId: string }>("ae://git-changed", (ev) => onChanged(ev.payload));
}

export async function subscribeWatcherActivity(
  onActivity: (entry: WatcherActivityEntryDto) => void,
): Promise<() => void> {
  if (!isTauriHost()) return () => {};
  return listen<WatcherActivityEntryDto>("ae://watcher-activity", (ev) => onActivity(ev.payload));
}

export interface ActiveWorkspaceDto {
  workspaceId: string;
  label: string;
  rootPath: string;
  isFixture: boolean;
  fileCount?: number;
}

export interface SymbolSummaryDto {
  id: string;
  label: string;
  kind: string;
  file: string;
  byteStart: number;
  byteEnd: number;
}

export interface SymbolSearchResultDto {
  snapshotId: string;
  query: string;
  totalReturned: number;
  items: SymbolSummaryDto[];
}

export interface NodeRelationsDto {
  snapshotId: string;
  node: SymbolSummaryDto;
  callers: SymbolSummaryDto[];
  callees: SymbolSummaryDto[];
  imports: SymbolSummaryDto[];
  importedBy: SymbolSummaryDto[];
  tests: SymbolSummaryDto[];
  references: SymbolSummaryDto[];
  fileSymbols: SymbolSummaryDto[];
}

export async function getActiveWorkspace(): Promise<ActiveWorkspaceDto> {
  if (!isTauriHost()) {
    return {
      workspaceId: "browser-probe-workspace",
      label: "browser-probe",
      rootPath: "(browser-probe)",
      isFixture: true,
    };
  }
  return invoke<ActiveWorkspaceDto>("get_active_workspace");
}

export async function openLocalWorkspace(path: string): Promise<ActiveWorkspaceDto> {
  requireTauriHost("Switch workspace directory");
  return invoke<ActiveWorkspaceDto>("open_local_workspace", { path });
}

export async function searchWorkspaceSymbols(query: string, limit = 40): Promise<SymbolSearchResultDto> {
  requireTauriHost("Symbol search");
  return invoke<SymbolSearchResultDto>("search_workspace_symbols", { query, limit });
}

export async function getNodeNeighborhood(identityId: string, hops = 1): Promise<SubgraphPayload> {
  requireTauriHost("Neighborhood subgraph");
  return invoke<SubgraphPayload>("get_node_neighborhood", { identityId, hops });
}

export async function getFileNeighborhood(relativePath: string, hops = 1): Promise<SubgraphPayload> {
  requireTauriHost("File neighborhood");
  return invoke<SubgraphPayload>("get_file_neighborhood", { relativePath, hops });
}

export async function getNodeRelations(identityId: string): Promise<NodeRelationsDto> {
  requireTauriHost("Node relations");
  return invoke<NodeRelationsDto>("get_node_relations", { identityId });
}

export interface DirectoryEntryDto {
  name: string;
  path: string;
  isPython: boolean;
}

export interface DirectoryBrowseDto {
  currentPath: string;
  parentPath: string | null;
  roots: { label: string; path: string }[];
  entries: DirectoryEntryDto[];
}

export async function browseLocalDirectories(path?: string): Promise<DirectoryBrowseDto> {
  requireTauriHost("Browse local directories");
  return invoke<DirectoryBrowseDto>("browse_local_directories", { path: path ?? null });
}

export interface DefinitionResultDto {
  snapshotId?: string;
  status: "resolved" | "ambiguous" | "unknown";
  identifier: string;
  targets: SymbolSummaryDto[];
  reason: string;
}

export interface UiStateDto {
  activeDrawer: "files" | "search" | "git" | null;
  graphOpen: boolean;
  graphMode: "project" | "file" | "api" | "diff";
  recentFiles: string[];
  activeFile: string | null;
  peekOpen: boolean;
}

export type McpCliClientId = string;

export interface McpCliCheckDto {
  id?: McpCliClientId;
  cli: string;
  installed?: boolean;
  configExists: boolean;
  configured: boolean;
  configHint: string;
  snippet?: string;
}

export interface McpHealthReportDto {
  workspaceId: string;
  workspaceRoot: string;
  ipcReady: boolean;
  proxyBinary: string;
  proxyBundled?: boolean;
  staticToolCount: number;
  kvCachePolicy: string;
  cliChecks: McpCliCheckDto[];
  recentQueries: { tool: string; target: string; latencyMs: number }[];
  configSnippet: string;
  codexConfigSnippet: string;
  agyConfigSnippet?: string;
}

export async function findSymbolDefinition(
  relativePath: string,
  byteOffset: number,
  sourceText: string,
): Promise<DefinitionResultDto> {
  if (!isTauriHost()) {
    return { status: "unknown", identifier: "", targets: [], reason: "需要桌面宿主以查询语义图" };
  }
  return invoke<DefinitionResultDto>("find_symbol_definition", { relativePath, byteOffset, sourceText });
}

export async function createWorkspaceFile(relativePath: string): Promise<{ relativePath: string }> {
  requireTauriHost("Create file");
  return invoke("create_workspace_file", { relativePath });
}

export async function createWorkspaceDir(relativePath: string): Promise<{ relativePath: string }> {
  requireTauriHost("Create folder");
  return invoke("create_workspace_dir", { relativePath });
}

export async function renameWorkspacePath(
  oldRelativePath: string,
  newRelativePath: string,
): Promise<{ oldPath: string; newPath: string }> {
  requireTauriHost("Rename path");
  return invoke("rename_workspace_path", { oldRelativePath, newRelativePath });
}

export async function deleteWorkspacePath(
  workspaceId: string, relativePath: string, isDir: boolean,
): Promise<{ relativePath: string; movedToRecycleBin: boolean }> {
  requireTauriHost("Delete path");
  return invoke("delete_workspace_path", { workspaceId, relativePath, isDir });
}

export async function revealInFileManager(relativePath: string): Promise<void> {
  requireTauriHost("Reveal in file manager");
  return invoke("reveal_in_file_manager", { relativePath });
}

export async function loadUiState(): Promise<UiStateDto> {
  if (!isTauriHost()) {
    return { activeDrawer: null, graphOpen: true, graphMode: "project", recentFiles: [], activeFile: null, peekOpen: false };
  }
  return invoke<UiStateDto>("load_ui_state");
}

export async function saveUiState(uiState: UiStateDto): Promise<void> {
  if (!isTauriHost()) return;
  return invoke("save_ui_state", { uiState });
}

export async function loadRecentWorkspaces(): Promise<string[]> {
  if (!isTauriHost()) return [];
  try {
    return await invoke<string[]>("load_recent_workspaces");
  } catch {
    return [];
  }
}

export async function saveRecentWorkspaces(paths: string[]): Promise<string[]> {
  if (!isTauriHost()) return paths.slice(0, 8);
  try {
    return await invoke<string[]>("save_recent_workspaces", { paths });
  } catch {
    return paths.slice(0, 8);
  }
}

export async function getMcpHealthReport(): Promise<McpHealthReportDto> {
  if (!isTauriHost()) {
    return {
      workspaceId: "browser-probe",
      workspaceRoot: "(browser-probe)",
      ipcReady: false,
      proxyBinary: "ae-proxy.exe",
      staticToolCount: 12,
      kvCachePolicy: "D-11 static tools/list",
      cliChecks: [],
      recentQueries: [],
      configSnippet: "{}",
      codexConfigSnippet: "",
    };
  }
  return invoke<McpHealthReportDto>("get_mcp_health_report");
}
