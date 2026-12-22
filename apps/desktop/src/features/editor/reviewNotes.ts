import type { Locale } from "../../i18n";
import type { GitDiffFileDto } from "../../bridge/commands";

export interface NoteAnchor {
  startLine: number;
  endLine: number;
  excerpt: string;
  above?: string;
  below?: string;
}

export type NoteIssue = { reason: "changed" | "missing" | "draft"; suggestedLine?: number };

export interface ReviewNote extends NoteAnchor {
  id: string;
  relativePath: string;
  comment: string;
  issue?: NoteIssue;
}

type NoteBook = ReadonlyMap<string, ReviewNote[]>;
const emptyNotes: ReviewNote[] = [];

export function workspaceReviewNotes(book: NoteBook, workspaceId?: string): ReviewNote[] {
  return (workspaceId && book.get(workspaceId)) || emptyNotes;
}

export function updateWorkspaceReviewNotes(
  book: NoteBook,
  workspaceId: string,
  update: (notes: ReviewNote[]) => ReviewNote[],
): NoteBook {
  const previous = workspaceReviewNotes(book, workspaceId);
  const notes = update(previous);
  if (previous === notes || (!previous.length && !notes.length)) return book;
  const next = new Map(book);
  if (notes.length) next.set(workspaceId, notes);
  else next.delete(workspaceId);
  return next;
}

export function chooseReviewTerminal<T extends { sessionId: string; isActive: boolean }>(
  terminals: T[],
  selectedId: string | undefined,
  isInWorkspace: (terminal: T) => boolean,
) {
  if (selectedId !== undefined) return terminals.find(terminal => terminal.sessionId === selectedId);
  const local = terminals.filter(isInWorkspace);
  return local.find(terminal => terminal.isActive) ?? (local.length === 1 ? local[0] : undefined);
}

// Capture when the annotation input opens. The watcher may replace the document
// while the reviewer is still typing. Diff annotations refer to the right side.
export function noteAnchor(text: string, startLine: number, endLine: number, diff?: GitDiffFileDto | null): NoteAnchor {
  const lines = text.split(/\r?\n/);
  for (const h of diff?.hunks ?? []) {
    for (const line of h.lines) {
      if (line.newLine != null && line.newLine >= startLine && line.newLine <= endLine) {
        lines[line.newLine - 1] = line.text.replace(/\r$/, "");
      }
    }
  }
  return {
    startLine, endLine, excerpt: lines.slice(startLine - 1, endLine).join("\n"),
    above: lines[startLine - 2], below: lines[endLine],
  };
}

export function checkAnchor(note: NoteAnchor, text: string | null): NoteIssue | undefined {
  if (text === null) return { reason: "missing" };
  const lines = text.split(/\r?\n/);
  const current = lines.slice(note.startLine - 1, note.endLine).join("\n");
  if (note.endLine <= lines.length && current === note.excerpt &&
      lines[note.startLine - 2] === note.above && lines[note.endLine] === note.below) return;

  // A unique, complete line range is a navigation hint, never an automatic edit.
  if (note.excerpt.trim()) {
    const haystack = "\n" + lines.join("\n") + "\n";
    const needle = "\n" + note.excerpt + "\n";
    const index = haystack.indexOf(needle);
    if (index >= 0 && haystack.indexOf(needle, index + 1) < 0) {
      return { reason: "changed", suggestedLine: haystack.slice(0, index).split("\n").length };
    }
  }
  return { reason: "changed" };
}

export async function checkReviewNotes(
  notes: ReviewNote[], read: (path: string) => Promise<string | null>,
  draft: (path: string) => string | undefined,
): Promise<ReviewNote[]> {
  const checked: ReviewNote[] = [];
  const groups = new Map<string, ReviewNote[]>();
  for (const note of notes) {
    const group = groups.get(note.relativePath) ?? [];
    group.push(note);
    groups.set(note.relativePath, group);
  }
  for (const [path, group] of groups) {
    const disk = await read(path).catch(() => null);
    const buffer = draft(path);
    for (const note of group) {
      const diskIssue = checkAnchor(note, disk);
      const bufferIssue = buffer !== undefined ? checkAnchor(note, buffer) : undefined;
      const issue: NoteIssue | undefined = bufferIssue ?? (buffer !== undefined && diskIssue?.reason === "changed"
        ? { reason: "draft" } : diskIssue);
      checked.push({ ...note, issue });
    }
  }
  const byId = new Map(checked.map(note => [note.id, note]));
  return notes.map(note => byId.get(note.id)!);
}

export function formatReviewNotesForTerminal(notes: ReviewNote[], locale: Locale, root?: string): string {
  if (notes.length === 0 || notes.some(note => note.issue)) return "";
  const header =
    locale === "zh-CN"
      ? `请逐条修复以下 ${notes.length} 条本地代码审查批注：`
      : `Please fix the following ${notes.length} local code review notes:`;
  const items = notes.map((n, idx) => {
    const loc = n.startLine === n.endLine ? `L${n.startLine}` : `L${n.startLine}-L${n.endLine}`;
    const path = root ? root.replace(/\\/g, "/").replace(/\/+$/, "") + "/" + n.relativePath : n.relativePath;
    return `${idx + 1}. @${path}:${loc} — ${n.comment.trim()}`;
  });
  return `${header} ${items.join(" | ")}`;
}
