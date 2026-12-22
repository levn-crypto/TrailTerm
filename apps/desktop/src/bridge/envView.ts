import { invoke } from "@tauri-apps/api/core";
import { isTauriHost } from "./commands";

export interface EnvFileSummaryDto {
  relativePath: string;
  entryCount: number;
  byteSize: number;
}

export interface MaskedEnvEntryDto {
  line: number;
  key: string;
  maskedValue: string;
  valueLength: number;
  isEmpty: boolean;
  quoted: boolean;
}

export interface MaskedEnvFileDto {
  relativePath: string;
  entryCount: number;
  entries: MaskedEnvEntryDto[];
}

export interface RevealedEnvEntryDto {
  relativePath: string;
  line: number;
  key: string;
  value: string;
  ttlMs: number;
}

export async function listEnvFiles(workspaceId?: string): Promise<EnvFileSummaryDto[]> {
  if (!isTauriHost()) return [];
  return invoke<EnvFileSummaryDto[]>("list_env_files_cmd", { workspaceId: workspaceId ?? null });
}

export async function inspectEnvFileMasked(workspaceId: string, relativePath: string): Promise<MaskedEnvFileDto> {
  return invoke<MaskedEnvFileDto>("inspect_env_file_masked_cmd", { workspaceId, relativePath });
}

export async function revealEnvEntryOnce(
  workspaceId: string,
  relativePath: string,
  line: number,
  key: string,
  confirmed: boolean,
): Promise<RevealedEnvEntryDto> {
  return invoke<RevealedEnvEntryDto>("reveal_env_entry_cmd", {
    workspaceId,
    relativePath,
    line,
    key,
    confirmed,
  });
}

export async function updateEnvEntry(
  workspaceId: string,
  relativePath: string,
  line: number,
  key: string,
  value: string,
): Promise<MaskedEnvFileDto> {
  return invoke<MaskedEnvFileDto>("update_env_entry_cmd", {
    workspaceId,
    relativePath,
    line,
    key,
    value,
  });
}

export async function appendEnvEntry(
  workspaceId: string,
  relativePath: string,
  key: string,
  value: string,
): Promise<MaskedEnvFileDto> {
  return invoke<MaskedEnvFileDto>("append_env_entry_cmd", {
    workspaceId,
    relativePath,
    key,
    value,
  });
}

export async function readEnvFileRaw(
  workspaceId: string,
  relativePath: string,
): Promise<{ relativePath: string; content: string }> {
  return invoke<{ relativePath: string; content: string }>("read_env_file_raw_cmd", {
    workspaceId,
    relativePath,
  });
}

export async function writeEnvFileRaw(
  workspaceId: string,
  relativePath: string,
  content: string,
): Promise<MaskedEnvFileDto> {
  return invoke<MaskedEnvFileDto>("write_env_file_raw_cmd", {
    workspaceId,
    relativePath,
    content,
  });
}
