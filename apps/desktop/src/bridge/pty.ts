import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { isTauriHost } from "./commands";

export type PtyStatusKind = "idle" | "running" | "needs_attention" | "quiet" | "failed" | "exited";

export interface PtySessionDto {
  sessionId: string;
  workspaceId: string;
  title: string;
  shell: string;
  cwd: string;
  state: PtyStatusKind;
  exitCode: number | null;
}

export interface PtyDataEvent {
  sessionId: string;
  data: string;
}

export interface PtyStateEvent {
  sessionId: string;
  state: PtyStatusKind;
  exitCode: number | null;
  elapsedMs: number;
}

export async function ptyCreate(opts?: {
  workspaceId?: string;
  relCwd?: string;
  cols?: number;
  rows?: number;
  targetRootPath?: string;
}): Promise<PtySessionDto> {
  if (!isTauriHost()) {
    throw new Error("原生 PTY 终端仅在桌面宿主可用");
  }
  return invoke<PtySessionDto>("pty_create", {
    workspaceId: opts?.workspaceId,
    relCwd: opts?.relCwd,
    cols: opts?.cols,
    rows: opts?.rows,
    targetRootPath: opts?.targetRootPath,
  });
}

export async function ptyWrite(sessionId: string, data: string): Promise<void> {
  if (!isTauriHost()) return;
  await invoke("pty_write", { sessionId, data });
}

export async function ptyInjectText(sessionId: string, text: string): Promise<string> {
  if (!isTauriHost()) return text;
  return invoke<string>("pty_inject_text", { sessionId, text });
}

export async function ptyResize(sessionId: string, cols: number, rows: number): Promise<void> {
  if (!isTauriHost()) return;
  await invoke("pty_resize", { sessionId, cols, rows });
}

export async function ptyRename(sessionId: string, title: string): Promise<void> {
  if (!isTauriHost()) return;
  await invoke("pty_rename", { sessionId, title });
}

export async function ptyClose(sessionId: string): Promise<void> {
  if (!isTauriHost()) return;
  await invoke("pty_close", { sessionId });
}

export async function ptyList(): Promise<PtySessionDto[]> {
  if (!isTauriHost()) return [];
  return invoke<PtySessionDto[]>("pty_list");
}

export async function ptyGetRecentOutput(sessionId: string): Promise<string> {
  if (!isTauriHost()) return "";
  return invoke<string>("pty_get_recent_output", { sessionId });
}

export interface TerminalFileLink {
  sessionId: string;
  rawPath: string;
  cwdHint?: string;
  line: number;
  col?: number;
}

export type FileLink = TerminalFileLink | { source: "drop"; rawPath: string; line: 1; col?: never };

export function resolveFileLink(workspaceId: string, link: FileLink) {
  const terminal = "sessionId" in link ? link : undefined;
  return invoke<ArrayBuffer | { workspacePath: string; relativePath: string; linked: boolean }>(
    "resolve_file_link",
    { workspaceId, sessionId: terminal?.sessionId ?? null, rawPath: link.rawPath, cwdHint: terminal?.cwdHint ?? null },
  );
}

export async function saveClipboardImageTemp(sessionId: string, pngBase64: string): Promise<string> {
  if (!isTauriHost()) {
    throw new Error("剪贴板截图保存仅在桌面宿主可用");
  }
  return invoke<string>("save_clipboard_image_temp", { sessionId, pngBase64 });
}

export async function saveClipboardTextTemp(text: string): Promise<string> {
  if (!isTauriHost()) {
    throw new Error("临时文本保存仅在桌面宿主可用");
  }
  return invoke<string>("save_clipboard_text_temp", { text });
}

export async function subscribePtyData(handler: (ev: PtyDataEvent) => void): Promise<() => void> {
  if (!isTauriHost()) return () => {};
  return listen<PtyDataEvent>("ae://pty-data", (event) => handler(event.payload));
}

export async function subscribePtyState(handler: (ev: PtyStateEvent) => void): Promise<() => void> {
  if (!isTauriHost()) return () => {};
  return listen<PtyStateEvent>("ae://pty-state", (event) => handler(event.payload));
}

export type CodingAgentKind = string;

export interface QuotaWindowDto {
  label: string;
  remainingPercent: number;
  resetsAt: number | null;
}

export interface AgentQuotaDto {
  agent: CodingAgentKind;
  primary: QuotaWindowDto | null;
  secondary: QuotaWindowDto | null;
  fetchedAt: number;
}

export interface SessionAgentQuotaDto {
  sessionId: string;
  agent: CodingAgentKind | null;
  agentLabel?: string | null;
  quota: AgentQuotaDto | null;
}

export async function getPtyAgentQuota(
  sessionId: string,
  opts?: { hintAgent?: CodingAgentKind | null; force?: boolean },
): Promise<SessionAgentQuotaDto> {
  if (!isTauriHost()) {
    return { sessionId, agent: null, quota: null };
  }
  return invoke<SessionAgentQuotaDto>("get_pty_agent_quota_cmd", {
    sessionId,
    hintAgent: opts?.hintAgent ?? null,
    force: opts?.force ?? false,
  });
}
