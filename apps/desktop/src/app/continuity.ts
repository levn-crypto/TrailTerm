import type { FileLink, TerminalFileLink } from "../bridge/pty";
import type { GraphFilterKind } from "../features/graph/StarMapHudBars";
import type { SearchRequest } from "../features/search/replacePreview";

// Window-local only. Search terms and drafts must never enter persisted UI state.
export class SessionMemory<T> {
  private entries = new Map<string, T>();
  get(key: string) { return this.entries.get(key); }
  save(key: string, value: T) {
    if (!key) return;
    this.entries.delete(key);
    this.entries.set(key, value);
    if (this.entries.size > 16) this.entries.delete(this.entries.keys().next().value!);
  }
}

export function reviewKey(workspace: string | undefined, branch: string, head: string | null) {
  if (!workspace) return "";
  return JSON.stringify([workspace, branch, !branch || branch === "HEAD" || branch.startsWith("(") ? head : null]);
}

export interface PathRename { oldPath: string; newPath: string }

export function renamedPath(path: string, { oldPath, newPath }: PathRename) {
  return path === oldPath || path.startsWith(oldPath + "/")
    ? newPath + path.slice(oldPath.length) : path;
}

export function renamedRecent(paths: string[], change: PathRename) {
  return [...new Set(paths.map(path => renamedPath(path, change)))];
}

export function renamedNavigation(nav: { stack: NavPoint[]; index: number }, change: PathRename) {
  return { ...nav, stack: nav.stack.map(point => point.workspacePath || point.previewLink ? point :
    { ...point, path: renamedPath(point.path, change) }) };
}

export function containsPath(parent: string, path: string) {
  return path === parent || path.startsWith(parent + "/");
}

// Raw image previews have no editable DocumentDto. Resolve their original
// directory so a same-named file in another workspace stays open.
export function previewInPath(root: string, parent: string, link: FileLink) {
  const base = root.replace(/\\/g, "/").replace(/\/+$/, "");
  const raw = link.rawPath.replace(/\\/g, "/");
  const cwd = "sessionId" in link && link.cwdHint ? link.cwdHint.replace(/\\/g, "/") : base;
  const path = /^(?:[A-Za-z]:)?\//.test(raw) ? raw : cwd + "/" + raw;
  const parts: string[] = [];
  for (const part of path.split("/")) {
    if (part === "..") parts.pop();
    else if (part !== "." && part) parts.push(part);
  }
  const key = (value: string) => /^[a-z]:/i.test(base) ? value.toLowerCase() : value;
  return containsPath(key((base + "/" + parent).replace(/^\/+/, "")), key(parts.join("/")));
}

export function removedNavigation(nav: { stack: NavPoint[]; index: number }, root: string, parent: string) {
  const removed = nav.stack.map(point => !point.origin && !point.workspacePath &&
    (point.previewLink ? previewInPath(root, parent, point.previewLink) : containsPath(parent, point.path)));
  let index = -1;
  const stack = nav.stack.filter((point, i) => {
    if (removed[i] || (point.origin && removed[i + 1] && i !== nav.index)) return false;
    if (i <= nav.index) index++;
    return true;
  });
  return { stack, index };
}

export function renamedExpansion(paths: Set<string>, change: PathRename) {
  const expanded = new Set(Array.from(paths, path => renamedPath(path, change)));
  const parts = change.newPath.split("/");
  for (let i = 1; i < parts.length; i++) expanded.add(parts.slice(0, i).join("/"));
  return expanded;
}

export type SearchLocation = SearchRequest & { top: number; hit?: string };
export type CameraPosition = { x: number; y: number; angle: number; ratio: number };
export type NavOrigin =
  | { page: "terminal"; sessionId: string }
  | { page: "search"; location?: SearchLocation }
  | { page: "git" }
  | { page: "graph"; topology?: string; nodeId?: string; filter: GraphFilterKind; camera?: CameraPosition };

export interface NavPoint {
  path: string;
  origin?: NavOrigin;
  workspacePath?: string;
  terminalSource?: TerminalFileLink;
  previewLink?: FileLink;
  position?: { anchor: number; head: number; top: number; left: number };
  startByte?: number;
  endByte?: number;
  line?: number;
  col?: number;
  search?: boolean;
}

// Editor offsets count UTF-16 units, including the CR in a CRLF source.
export function sourceSelection(text: string, line: number, span = 1, col?: number) {
  const lines = text.split("\n");
  const index = Math.max(0, Math.min(lines.length - 1, line - 1));
  let start = 0;
  for (let i = 0; i < index; i++) start += lines[i].length + 1;
  if (col !== undefined) {
    const value = lines[index].replace(/\r$/, "");
    let offset = Math.min(value.length, Math.max(0, col - 1));
    if (offset > 0 && /[\uDC00-\uDFFF]/.test(value.charAt(offset))) offset--;
    return { start: start + offset, end: start + offset, line: index + 1, col: offset + 1 };
  }
  const selected = lines.slice(index, index + span).join("\n").replace(/\r$/, "");
  return { start, end: start + selected.length, line: index + 1, col: 1 };
}

export function dropUnavailable(nav: { stack: NavPoint[]; index: number }, target: number) {
  if (target < 0 || target >= nav.stack.length || target === nav.index) return nav;
  return {
    stack: nav.stack.filter((_, index) => index !== target),
    index: target < nav.index ? nav.index - 1 : nav.index,
  };
}

export function withPosition(stack: NavPoint[], index: number, position?: NavPoint["position"]) {
  if (!position || !stack[index] || stack[index].origin) return stack;
  const result = stack.slice();
  result[index] = { ...stack[index], position };
  return result;
}

export function appendPoint(stack: NavPoint[], index: number, point: NavPoint) {
  const last = stack[index];
  if (last && !last.origin && !point.origin && last.workspacePath === point.workspacePath &&
      !last.previewLink && !point.previewLink &&
      last.terminalSource?.sessionId === point.terminalSource?.sessionId &&
      last.path === point.path && last.startByte === point.startByte &&
      last.endByte === point.endByte && last.line === point.line && last.col === point.col && last.search === point.search) {
    return { stack, index };
  }
  const next = [...stack.slice(0, index + 1), point].slice(-50);
  return { stack: next, index: next.length - 1 };
}

export function visitSource(stack: NavPoint[], index: number, point: NavPoint, origin?: NavOrigin) {
  if (!origin) return appendPoint(stack, index, point);
  const previous = stack[index];
  if (previous && !previous.origin && stack[index - 1]?.origin?.page === origin.page &&
      previous.workspacePath === point.workspacePath && previous.path === point.path &&
      previous.startByte === point.startByte && previous.endByte === point.endByte &&
      previous.line === point.line && previous.col === point.col && origin.page !== "terminal") {
    const updated = stack.slice();
    updated[index - 1] = { ...stack[index - 1], origin };
    return { stack: updated, index };
  }
  const page = { path: origin.page === "git" ? point.path : "", origin };
  if (previous?.origin?.page === origin.page) {
    return appendPoint([...stack.slice(0, index), page], index, point);
  }
  const next = [...stack.slice(0, index + 1), page, point].slice(-50);
  return { stack: next, index: next.length - 1 };
}
