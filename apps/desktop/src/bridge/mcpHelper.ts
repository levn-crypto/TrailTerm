import { invoke } from "@tauri-apps/api/core";
import {
  getMcpHealthReport,
  isTauriHost,
  type McpCliClientId,
  type McpHealthReportDto,
} from "./commands";

export { getMcpHealthReport, type McpCliClientId, type McpHealthReportDto };

export async function healthCheckSafe(): Promise<boolean> {
  if (!isTauriHost()) return true;
  try {
    const res = await invoke<{ ok: boolean }>("health_check");
    return Boolean(res?.ok);
  } catch {
    return false;
  }
}

export async function configureCliMcp(
  client: McpCliClientId,
  enabled: boolean,
): Promise<{ client: string; enabled: boolean; configHint: string }> {
  if (!isTauriHost()) {
    throw new Error("Desktop host required");
  }
  return invoke("configure_cli_mcp_cmd", { client, enabled });
}
