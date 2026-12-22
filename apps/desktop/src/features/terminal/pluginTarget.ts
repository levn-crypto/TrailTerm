import type { PtySessionDto } from "../../bridge/pty";

export interface PluginTarget {
  readonly sessionId: string;
  readonly sessionWorkspace: string;
  readonly hostWorkspace: string;
}

// Linked directories can have their own PTY workspace, distinct from the host.
export function bindPluginTarget(
  source: PtySessionDto | undefined, hostWorkspace: string | undefined,
): PluginTarget | undefined {
  if (!hostWorkspace || !source?.workspaceId || source.state === "exited" || source.exitCode != null) return;
  return { sessionId: source.sessionId, sessionWorkspace: source.workspaceId, hostWorkspace };
}

export function resolvePluginTarget(
  target: PluginTarget, sessions: readonly PtySessionDto[], hostWorkspace: string | undefined,
) {
  if (hostWorkspace !== target.hostWorkspace) return;
  return sessions.find(s => s.sessionId === target.sessionId &&
    s.workspaceId === target.sessionWorkspace && s.state !== "exited" && s.exitCode == null);
}
