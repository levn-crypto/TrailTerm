import { invoke } from "@tauri-apps/api/core";
import { isTauriHost } from "./commands";

export interface CliSessionSummaryDto {
  provider: "codex" | "claude" | "agy" | string;
  sessionId: string;
  filePath: string;
  cwd: string | null;
  title: string;
  lastPrompt?: string | null;
  lastActiveSecs: number;
  turnCount: number;
  status: "ok" | "unsupported_format";
  resumeCommand: string | null;
}

export interface CliSessionTurnDto {
  turnIndex: number;
  codexTurnId?: string | null;
  messageId?: string | null;
  timestamp: string | null;
  prompt: string;
  assistantReply: string | null;
  rawLineEnd: number;
}

export interface CliSessionPreviewDto {
  summary: CliSessionSummaryDto;
  turns: CliSessionTurnDto[];
  touchedFiles: string[];
  unsupportedReason: string | null;
}

export interface HandoffPacketDto {
  kind: "workspace" | "session";
  aiAnalyzed?: boolean;
  markdown: string;
  approxTokens: number;
  truncated: boolean;
  changedFileCount: number;
}

export type ForkSessionResultDto =
  | { mode: "forked"; terminal: import("./pty").PtySessionDto }
  | { mode: "preview"; context: string }
  | { mode: "handoff_fallback" };

export async function listCliSessions(opts?: {
  provider?: string;
  includeAll?: boolean;
  limit?: number;
}): Promise<CliSessionSummaryDto[]> {
  if (!isTauriHost()) return [];
  return invoke<CliSessionSummaryDto[]>("list_cli_sessions_cmd", {
    provider: opts?.provider ?? null,
    includeAll: opts?.includeAll ?? false,
    limit: opts?.limit ?? 30,
  });
}

export async function previewCliSession(
  provider: string,
  filePath: string,
): Promise<CliSessionPreviewDto> {
  return invoke<CliSessionPreviewDto>("preview_cli_session_cmd", { provider, filePath });
}

export async function buildHandoffPacket(opts: {
  provider?: string;
  filePath?: string;
  upToTurn?: number;
  locale: string;
  workspaceAi?: boolean;
}): Promise<HandoffPacketDto> {
  return invoke<HandoffPacketDto>("build_handoff_packet_cmd", {
    provider: opts.provider ?? null,
    filePath: opts.filePath ?? null,
    upToTurn: opts.upToTurn ?? null,
    locale: opts.locale,
    workspaceAi: opts.workspaceAi ?? false,
  });
}

export async function forkCliSession(request: {
  provider: string;
  filePath: string;
  sessionId: string;
  workspaceId: string;
  upToTurn: number;
  messageId?: string | null;
  approvedContext?: string;
}): Promise<ForkSessionResultDto> {
  return invoke<ForkSessionResultDto>("fork_cli_session_cmd", { request });
}

export async function refineHandoffPacket(
  rawMarkdown: string,
  locale: string,
): Promise<{
  markdown: string;
  approxTokens: number;
  provider: string;
  model: string | null;
  effort?: string | null;
  elapsedMs: number;
}> {
  return invoke("refine_handoff_packet_cmd", { rawMarkdown, locale });
}
