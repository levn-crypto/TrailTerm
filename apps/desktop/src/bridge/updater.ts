import { invoke } from "@tauri-apps/api/core";

export interface UpdateCheckDto {
  available: boolean;
  currentVersion: string;
  version: string | null;
  body: string | null;
  date: string | null;
}

export interface UpdateProgressDto {
  stage: "downloading" | "installing";
  downloaded?: number;
  total?: number | null;
}

const AUTO_CHECK_KEY = "ae:auto-check-updates";

export function loadAutoCheckUpdates(storage?: Pick<Storage, "getItem"> | null): boolean {
  try {
    const store = storage === undefined ? globalThis.localStorage : storage;
    if (!store) return true;
    const raw = store.getItem(AUTO_CHECK_KEY);
    if (raw === null) return true;
    return raw !== "0" && raw !== "false";
  } catch {
    return true;
  }
}

export function saveAutoCheckUpdates(
  enabled: boolean,
  storage?: Pick<Storage, "setItem"> | null,
): void {
  try {
    const store = storage === undefined ? globalThis.localStorage : storage;
    store?.setItem(AUTO_CHECK_KEY, enabled ? "1" : "0");
  } catch {
    // Ignore storage quota or sandbox errors.
  }
}

export function formatUpdateBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(kb >= 100 ? 0 : 1)} KB`;
  const mb = kb / 1024;
  return `${mb.toFixed(1)} MB`;
}

export async function checkAppUpdate(): Promise<UpdateCheckDto> {
  return invoke<UpdateCheckDto>("check_app_update_cmd");
}

export async function installAppUpdate(): Promise<void> {
  return invoke<void>("install_app_update_cmd");
}
