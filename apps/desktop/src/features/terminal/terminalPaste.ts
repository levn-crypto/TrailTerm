const BRACKETED_PASTE_MARKER_RE = /\x1b\[20[01]~/g;

export const LARGE_AGENT_PASTE_CHARS = 3000;
export const LARGE_PWSH_PASTE_CHARS = 1500;

export type TerminalPastePlan =
  | { mode: "raw"; payload: string }
  | { mode: "temp_file" }
  | { mode: "native_ctrl_v" };

/**
 * Normalizes newlines for PTY input and wraps payload in DECSET 2004
 * bracketed-paste markers when enabled by the active shell or AI CLI.
 */
export function formatTerminalPaste(raw: string, bracketedPasteMode: boolean): string {
  const normalized = raw.replace(/\r?\n/g, "\r");
  if (!bracketedPasteMode) return normalized;
  return `\x1b[200~${normalized.replace(BRACKETED_PASTE_MARKER_RE, "")}\x1b[201~`;
}

/**
 * Chooses the fastest safe paste delivery path on Windows ConPTY:
 * - Force-raw (`Ctrl+Shift+V`) always writes verbatim text.
 * - Large pastes into an active Coding Agent (Codex / Claude / AGY / OpenCode / Pi)
 *   save to a session-scoped temp file and inject its path in milliseconds.
 * - Large pastes into plain PowerShell delegate to PSReadLine's native `Ctrl+V` (`\x16`).
 */
export function decideTerminalPaste(opts: {
  text: string;
  bracketedPasteMode: boolean;
  activeAgent: string | null;
  shell: string;
  forceRaw: boolean;
}): TerminalPastePlan {
  if (opts.forceRaw) {
    return { mode: "raw", payload: formatTerminalPaste(opts.text, opts.bracketedPasteMode) };
  }
  if (opts.activeAgent && opts.text.length >= LARGE_AGENT_PASTE_CHARS) {
    return { mode: "temp_file" };
  }
  const isPwsh = opts.shell === "pwsh" || opts.shell === "powershell";
  if (!opts.activeAgent && isPwsh && !opts.bracketedPasteMode && opts.text.length >= LARGE_PWSH_PASTE_CHARS) {
    return { mode: "native_ctrl_v" };
  }
  return { mode: "raw", payload: formatTerminalPaste(opts.text, opts.bracketedPasteMode) };
}
