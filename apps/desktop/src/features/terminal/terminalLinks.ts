import type { IBuffer, IMarker, ITheme, Terminal } from "@xterm/xterm";

export type TerminalThemeKind = "daylight" | "dark";

const TERM_THEME_KEY = "aeditor.termTheme.v1";

export function loadTerminalThemeKind(): TerminalThemeKind {
  try {
    const v = window.localStorage.getItem(TERM_THEME_KEY);
    return v === "dark" ? "dark" : "daylight";
  } catch {
    return "daylight";
  }
}

export function saveTerminalThemeKind(kind: TerminalThemeKind): void {
  try {
    window.localStorage.setItem(TERM_THEME_KEY, kind);
    window.dispatchEvent(new CustomEvent("ae-term-theme-changed", { detail: kind }));
  } catch {
    // ignore storage errors
  }
}

/**
 * Calm Warm-Paper Daylight palette (low-saturation ink tones, paired with
 * `minimumContrastRatio: 4.5` so CLI pastel ANSI stays legible without glare).
 */
export const DAYLIGHT_XTERM_THEME: ITheme = {
  background: "#f8f7f3",
  foreground: "#232329",
  cursor: "#2563eb",
  cursorAccent: "#f8f7f3",
  selectionBackground: "rgba(37, 99, 235, 0.16)",
  selectionInactiveBackground: "rgba(37, 99, 235, 0.09)",
  black: "#2c2c34",
  red: "#a63a3a",
  green: "#246a4f",
  yellow: "#8a5a19",
  blue: "#2b528c",
  magenta: "#664785",
  cyan: "#1e6778",
  white: "#dad7ce",
  brightBlack: "#66645e",
  brightRed: "#b84444",
  brightGreen: "#2c7a5b",
  brightYellow: "#9c661c",
  brightBlue: "#3661a3",
  brightMagenta: "#775599",
  brightCyan: "#24778a",
  brightWhite: "#f2f0e9",
};

/**
 * Calm Charcoal Dark palette for long Codex / Claude Code sessions — dark CLI
 * prompt banners blend naturally with zero white-on-black checkerboard fatigue.
 */
export const DARK_XTERM_THEME: ITheme = {
  background: "#191b20",
  foreground: "#dfe2e8",
  cursor: "#60a5fa",
  cursorAccent: "#191b20",
  selectionBackground: "rgba(96, 165, 250, 0.24)",
  selectionInactiveBackground: "rgba(96, 165, 250, 0.12)",
  black: "#23262e",
  red: "#d9777f",
  green: "#7fb896",
  yellow: "#d4b072",
  blue: "#7aa2d4",
  magenta: "#b392cf",
  cyan: "#72b4be",
  white: "#cfd4de",
  brightBlack: "#7b8190",
  brightRed: "#e38c93",
  brightGreen: "#92c7a7",
  brightYellow: "#dfc18a",
  brightBlue: "#90b4e0",
  brightMagenta: "#c3a6db",
  brightCyan: "#88c3cc",
  brightWhite: "#eef0f5",
};

export function getXtermTheme(kind: TerminalThemeKind): ITheme {
  return kind === "dark" ? DARK_XTERM_THEME : DAYLIGHT_XTERM_THEME;
}

export interface ParsedFileLink {
  startIndex: number;
  endIndex: number;
  rawPath: string;
  line: number;
  col?: number;
}

const PY_TRACE_RE = /File "([^"]+)", line (\d+)/g;
// Match a single path first so "src/a.cs src/b.cs:42" stays two links.
// Spaces are unambiguous inside quotes, after a drive prefix, or before a line suffix.
const DIR = String.raw`(?:[A-Za-z]:[\\/]|\/(?!\/)|[\p{L}\p{M}\p{N}_.@+-]+[\\/])`;
const EXT = String.raw`\.[a-z0-9]{1,16}`;
const END = String.raw`(?![\p{L}\p{M}\p{N}_/\\-]|\.[\p{L}\p{N}])`;
const LOCATION = String.raw`(?::(?:line[ \t]+)?\d+(?::\d+)?|#L\d+(?:C\d+)?|\(\d+(?:,\s*\d+)?\))`;
const LOCATION_END = new RegExp(LOCATION + "$", "i");
const GENERIC_LOC_RE = new RegExp([
  String.raw`(?:(?<quote>["'\x60])(?<quoted>[^"'\x60\r\n]+?)\k<quote>`,
  String.raw`|(?<![\p{L}\p{M}\p{N}_.:@/\\])(?<path>`,
  String.raw`${DIR}[\p{L}\p{M}\p{N}_.@+\\/~-]+${EXT}${END}`,
  String.raw`|[A-Za-z]:[\\/][^:"'\x60<>|，、；。\r\n]*?${EXT}${END}`,
  String.raw`|${DIR}[^:"'\x60<>|，、；。\r\n]*?${EXT}(?=${LOCATION})`,
  String.raw`|[\p{L}\p{M}\p{N}_.+-]+${EXT}${END}))`,
  String.raw`(?<location>${LOCATION})?`,
].join(""), "giu");

// Avoid treating domains, version strings and namespaces as bare filenames.
const BARE_FILE = /\.(?:cs|csproj|sln|xaml|fs|vb|go|rs|pyi?|tsx?|jsx?|[cm]js|vue|svelte|java|kt|kts|c|cc|cpp|h|hpp|php|rb|swift|dart|sql|sh|ps1|bat|cmd|html?|css|scss|xml|jsonc?|ya?ml|toml|ini|mdx?|txt|log|csv|lock|gradle|proto)$/i;
const URL_RE = /(?:\b[a-z][a-z0-9+.-]*:\/\/|\/\/)[^\s<>"'`，、。；）)\]]+/gi;

function pathLocation(value: string, suffix?: string) {
  const inside = LOCATION_END.exec(value)?.[0];
  const rawPath = inside ? value.slice(0, -inside.length) : value;
  if (!rawPath || rawPath.includes("://") || /^[\\/]{2}/.test(rawPath) || /[\x00-\x1f]/.test(rawPath)) return;
  const position = (suffix || inside)?.match(/\d+/g);
  if (!position && (!/\.[a-z0-9]{1,16}$/i.test(rawPath) ||
    (!/[\\/]/.test(rawPath) && !BARE_FILE.test(rawPath)))) return;
  const line = Math.max(1, Number(position?.[0] ?? 1));
  const col = position?.[1] ? Math.max(1, Number(position[1])) : undefined;
  if (!Number.isSafeInteger(line) || (col && !Number.isSafeInteger(col))) return;
  return { rawPath, line, col };
}

export function findFileLinksInLine(lineText: string): ParsedFileLink[] {
  const results: ParsedFileLink[] = [];
  const reserved: [number, number][] = [];
  const overlaps = (start: number, end: number) => reserved.some(([a, b]) => start < b && end > a);

  // A Markdown label such as [App.cs] is not the destination. Only link the visible target.
  for (const m of lineText.matchAll(/\[[^\]\r\n]*\](?=\()/g)) {
    reserved.push([m.index, m.index + m[0].length]);
  }
  for (const m of lineText.matchAll(URL_RE)) {
    const startIndex = m.index, endIndex = startIndex + m[0].length;
    if (overlaps(startIndex, endIndex)) continue;
    reserved.push([startIndex, endIndex]);
    if (!/^file:\/\/\/(?!\/)/i.test(m[0])) continue;
    try {
      const uri = new URL(m[0]);
      if (uri.host || uri.search) continue;
      const path = decodeURIComponent(uri.pathname).replace(/^\/(?=[a-z]:\/)/i, "");
      const target = pathLocation(path, /^#L\d+(?:C\d+)?$/i.test(uri.hash) ? uri.hash : undefined);
      if (target) results.push({ startIndex, endIndex, ...target });
    } catch { /* Never reinterpret fragments of a malformed URI as local paths. */ }
  }
  for (const m of lineText.matchAll(PY_TRACE_RE)) {
    const startIndex = m.index, endIndex = startIndex + m[0].length;
    if (overlaps(startIndex, endIndex)) continue;
    reserved.push([startIndex, endIndex]);
    const target = pathLocation(m[1], ":" + m[2]);
    if (target) results.push({ startIndex, endIndex, ...target });
  }
  for (const m of lineText.matchAll(GENERIC_LOC_RE)) {
    const startIndex = m.index, endIndex = startIndex + m[0].length;
    if (overlaps(startIndex, endIndex)) continue;
    const { quoted, path, location } = m.groups!;
    const target = pathLocation(quoted ?? path, location);
    if (target) results.push({ startIndex, endIndex, ...target });
  }
  return results.sort((a, b) => a.startIndex - b.startIndex);
}

// JavaScript string offsets count UTF-16 units. xterm coordinates count cells,
// including double-width characters and soft wraps across several buffer rows.
export function linksOnRow(buffer: IBuffer, row: number, cols: number) {
  let first = row;
  while (first > 0 && row - first < 16 && buffer.getLine(first)?.isWrapped) first--;
  if (buffer.getLine(first)?.isWrapped) return [];
  let text = "";
  const cells: number[] = [];
  for (let y = first; y <= first + 16; y++) {
    const line = buffer.getLine(y);
    if (!line) break;
    const wrapped = buffer.getLine(y + 1)?.isWrapped;
    for (let x = 0; x < cols; x++) {
      const cell = line.getCell(x);
      if (!cell || cell.getWidth() === 0) continue;
      if (wrapped && x === cols - 1 && !cell.getChars()) break;
      const chars = cell.getChars() || " ";
      for (let k = 0; k < chars.length; k++) cells.push(y * cols + x);
      text += chars;
    }
    if (!wrapped) break;
  }
  const pos = (n: number) => ({ x: n % cols + 1, y: Math.floor(n / cols) + 1 });
  return findFileLinksInLine(text).flatMap(m => {
    const start = pos(cells[m.startIndex]);
    const end = pos(cells[m.endIndex - 1]);
    if (row + 1 < start.y || row + 1 > end.y) return [];
    return [{ ...m, range: { start, end }, text: text.slice(m.startIndex, m.endIndex) }];
  });
}

export function shellDirectory(code: number, data: string): string | undefined {
  if (code === 7 && data.startsWith("file://")) {
    try {
      return decodeURIComponent(new URL(data).pathname).replace(/^\/(?=[a-z]:\/)/i, "");
    } catch { return undefined; }
  }
  if (code === 9 && data.startsWith("9;")) return data.slice(2).replace(/^"|"$/g, "");
  if (code === 633 && data.startsWith("P;Cwd=")) {
    return data.slice(6).replace(/\\x([0-9a-f]{2})/gi, (_, hex) => String.fromCharCode(parseInt(hex, 16)));
  }
  return undefined;
}

// Keep directory reports attached to their historical rows, never to the
// current prompt alone. The native resolver confines every hint to the PTY root.
const psDirectory = /^PS ((?:[A-Za-z]:[\\/]|\/)[^>]{0,4096})>/;

export function trackDirectories(term: Terminal, onDirectory?: (dir: string) => void) {
  let last = "";
  function report(dir?: string) {
    if (!dir || dir === last || dir.length > 4096 || /[\x00-\x1f\x7f]/.test(dir)) return;
    last = dir;
    onDirectory?.(dir);
  }
  const marks: { marker: IMarker; dir: string }[] = [];
  const handlers = [7, 9, 633].map(code => term.parser.registerOscHandler(code, data => {
    const dir = shellDirectory(code, data);
    if (dir && dir.length <= 4096 && term.buffer.active.type === "normal") {
      report(dir);
      const marker = term.registerMarker();
      if (marker) marks.push({ marker, dir });
      while (marks.length > 256 || marks[0]?.marker.isDisposed) marks.shift()?.marker.dispose();
    }
    return false;
  }));
  return {
    checkPrompt() {
      const buffer = term.buffer.active;
      if (buffer.type !== "normal") return;
      let row = buffer.baseY + buffer.cursorY;
      let line = buffer.getLine(row);
      let text = line?.translateToString(true) ?? "";
      while (line?.isWrapped && row > 0 && text.length < 4096) {
        line = buffer.getLine(--row);
        text = (line?.translateToString(false) ?? "") + text;
      }
      report(text.match(psDirectory)?.[1]);
    },
    at(row: number) {
      const buffer = term.buffer.active;
      if (buffer.type !== "normal") return undefined;
      const mark = marks.slice().reverse().find(m => !m.marker.isDisposed && m.marker.line <= row);
      for (let y = row; y >= Math.max(0, row - 120, mark?.marker.line ?? 0); y--) {
        const prompt = buffer.getLine(y)?.translateToString(true);
        const match = prompt?.match(psDirectory);
        if (match) return match[1];
      }
      return mark?.dir;
    },
    dispose() {
      handlers.forEach(h => h.dispose());
      marks.forEach(m => m.marker.dispose());
    },
  };
}

export async function imageBlobToPngBase64(blob: Blob): Promise<string> {
  if (blob.type === "image/png") {
    return blobToDataUrl(blob);
  }
  const url = URL.createObjectURL(blob);
  try {
    const img = await new Promise<HTMLImageElement>((resolve, reject) => {
      const el = new Image();
      el.onload = () => resolve(el);
      el.onerror = () => reject(new Error("无法解码剪贴板图片"));
      el.src = url;
    });
    const canvas = document.createElement("canvas");
    canvas.width = img.naturalWidth || img.width;
    canvas.height = img.naturalHeight || img.height;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("Canvas 上下文不可用");
    ctx.drawImage(img, 0, 0);
    return canvas.toDataURL("image/png");
  } finally {
    URL.revokeObjectURL(url);
  }
}

function blobToDataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result ?? ""));
    reader.onerror = () => reject(new Error("读取剪贴板图片失败"));
    reader.readAsDataURL(blob);
  });
}
