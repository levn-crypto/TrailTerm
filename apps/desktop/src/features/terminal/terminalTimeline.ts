import type { IMarker, Terminal } from "@xterm/xterm";

const MAX_DRAFT = 4096;
const promptLeader = /^\s*(?:[│|┃]\s*)?[›❯>»]\s+/;
const resumeCommand = /^(?:(?:"[^"]*codex(?:\.exe|\.cmd)?"|(?:[^\s]*[/\\])?codex(?:\.exe|\.cmd)?)\s+resume|\/resume)(?:\s+(.*))?$/i;
const sessionUuid = /(?:^|\s)([\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12})(?=\s|$)/i;

export function normalizeSubmission(text: string): string {
  return text.replace(/[ \t\r\n]+/g, " ").replace(/^ | $/g, "");
}

export function isTerminalEnter(data: string): boolean {
  return data === "\r" || data === "\n" || data === "\r\n" || /^\x1b\[13(?:;1)?u$/.test(data);
}

export function codexResumeIntent(submission: string): { sessionId?: string; immediate: boolean } | undefined {
  const match = resumeCommand.exec(submission);
  if (!match) return undefined;
  const args = match[1] ?? "";
  const sessionId = sessionUuid.exec(args)?.[1];
  return { sessionId, immediate: !!sessionId || /(?:^|\s)--last(?:\s|$)/.test(args) };
}

export function codexResumePickerVisible(terminal: Terminal): boolean {
  const buffer = terminal.buffer.active;
  for (let row = buffer.baseY; row < buffer.baseY + terminal.rows; row++) {
    if (/^\s*[│|╭┌─═\s]*(?:Resume a (?:previous )?session|Select a session to resume)\b/i.test(buffer.getLine(row)?.translateToString(true) ?? "")) {
      return true;
    }
  }
  return false;
}

export function replayPrefix(prompt: string): string {
  return Array.from(firstPromptLine(prompt)).slice(0, 40).join("");
}

export function renderedCodexPrompts(terminal: Terminal): string[] {
  const buffer = terminal.buffer.active;
  const found = new Set<string>();
  for (let index = buffer.length - 1; index >= Math.max(0, buffer.length - 400) && found.size < 12; index--) {
    const line = buffer.getLine(index);
    if (!line || line.isWrapped) continue;
    const displayed = line.translateToString(true);
    if (!promptLeader.test(displayed)) continue;
    const prefix = replayPrefix(extendWrappedPrompt(terminal, index, displayed.replace(promptLeader, "")));
    if (Array.from(prefix).length >= 8) found.add(prefix);
  }
  return Array.from(found);
}

/** Track private, unconfirmed input in memory. Only a matching agent log creates a message. */
export class TerminalSubmissionInput {
  private draft: string[] = [];
  private cursor = 0;
  private editingKnown = true;

  private reset() {
    this.draft = [];
    this.cursor = 0;
    this.editingKnown = true;
  }

  paste(text: string) {
    const chars = Array.from(text.slice(0, MAX_DRAFT * 2)).slice(0, MAX_DRAFT);
    this.draft.splice(this.cursor, 0, ...chars);
    this.draft.length = Math.min(this.draft.length, MAX_DRAFT);
    this.cursor = Math.min(this.cursor + chars.length, this.draft.length);
  }

  input(data: string): string | undefined {
    if (isTerminalEnter(data)) {
      const text = this.editingKnown ? normalizeSubmission(this.draft.join("")) : "";
      this.reset();
      return text || undefined;
    }
    if (data.startsWith("\x1b[200~") && data.endsWith("\x1b[201~")) {
      this.paste(data.slice(6, -6));
      return undefined;
    }
    switch (data) {
      case "\x03":
      case "\x15":
        this.reset();
        break;
      case "\x08":
      case "\x7f":
        if (this.cursor > 0) this.draft.splice(--this.cursor, 1);
        break;
      case "\x1b[D":
      case "\x1bOD":
        this.cursor = Math.max(0, this.cursor - 1);
        break;
      case "\x1b[C":
      case "\x1bOC":
        this.cursor = Math.min(this.draft.length, this.cursor + 1);
        break;
      case "\x01":
      case "\x1b[H":
        this.cursor = 0;
        break;
      case "\x05":
      case "\x1b[F":
        this.cursor = this.draft.length;
        break;
      case "\x1b[3~":
        this.draft.splice(this.cursor, 1);
        break;
      case "\x1b\r":
        this.paste("\n");
        break;
      default:
        if (/[\u0000-\u001f\u007f]/.test(data)) {
          this.editingKnown = false;
        } else {
          this.paste(data);
        }
    }
    return undefined;
  }
}

function firstPromptLine(prompt: string): string {
  return normalizeSubmission(prompt.trimStart().split(/\r?\n/, 1)[0] ?? "").replace(/…$/, "");
}

export function terminalPromptAt(terminal: Terminal, line: number, prompt: string): boolean {
  return matchesPromptRow(terminal, line, firstPromptLine(prompt));
}

function matchesPromptRow(terminal: Terminal, line: number, expected: string): boolean {
  const buffer = terminal.buffer.active;
  if (buffer.type !== "normal" || line < 0 || !expected) return false;
  const leading = buffer.getLine(line);
  if (!leading || leading.isWrapped) return false;
  const text = leading.translateToString(true);
  if (!promptLeader.test(text)) return false;
  const visible = normalizeSubmission(extendWrappedPrompt(terminal, line, text.replace(promptLeader, "")));
  return visible === expected
    || expected.length >= 48 && visible.length >= 48 && visible.startsWith(expected.slice(0, 80));
}

function extendWrappedPrompt(terminal: Terminal, line: number, firstRow: string): string {
  const buffer = terminal.buffer.active;
  let displayed = firstRow;
  for (let row = line + 1; row < line + 5; row++) {
    const continuation = buffer.getLine(row);
    if (!continuation?.isWrapped) break;
    displayed += continuation.translateToString(true);
  }
  return displayed;
}

/** Only jump when the terminal still has a unique, recognizable user-message row. */
export function findTerminalPrompt(
  terminal: Terminal,
  prompt: string,
  occupied: ReadonlySet<number>,
  range?: { first: number; last: number },
): IMarker | undefined {
  const buffer = terminal.buffer.active;
  if (buffer.type !== "normal") return undefined;
  const expected = firstPromptLine(prompt);
  let found = -1;
  const first = Math.max(0, range?.first ?? 0);
  const last = Math.min(buffer.length - 1, range?.last ?? buffer.length - 1);
  for (let line = last; line >= first; line--) {
    if (occupied.has(line) || !matchesPromptRow(terminal, line, expected)) continue;
    if (found >= 0) return undefined;
    found = line;
  }
  if (found < 0) return undefined;
  return terminal.registerMarker(found - buffer.baseY - buffer.cursorY);
}
