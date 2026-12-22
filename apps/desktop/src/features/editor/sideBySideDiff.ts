import type { GitDiffFileDto } from "../../bridge/commands";

export interface InlineSeg {
  text: string;
  changed: boolean;
}

export interface AlignedDiffRow {
  rowIndex: number;
  kind: "equal" | "add" | "del" | "mod";
  hunkIndex: number | null;
  leftLine: number | null;
  leftText: string | null;
  leftSegs?: InlineSeg[];
  rightLine: number | null;
  rightText: string | null;
  rightSegs?: InlineSeg[];
}

export interface SideBySideResult {
  rows: AlignedDiffRow[];
  hunkRowIndices: number[];
}

/**
 * Compute lightweight common-prefix / common-suffix character diff for a paired modified line.
 * Highlights the exact changed span (e.g. `3` vs `expected_reused`) without heavy O(N*M) work.
 */
export function computeInlineChangeSegs(
  oldText: string,
  newText: string,
): { left: InlineSeg[]; right: InlineSeg[] } {
  if (oldText === newText) {
    return {
      left: [{ text: oldText, changed: false }],
      right: [{ text: newText, changed: false }],
    };
  }
  let prefix = 0;
  const minLen = Math.min(oldText.length, newText.length);
  while (prefix < minLen && oldText.charCodeAt(prefix) === newText.charCodeAt(prefix)) {
    prefix++;
  }
  let suffix = 0;
  while (
    suffix < minLen - prefix &&
    oldText.charCodeAt(oldText.length - 1 - suffix) ===
      newText.charCodeAt(newText.length - 1 - suffix)
  ) {
    suffix++;
  }

  const build = (str: string): InlineSeg[] => {
    const out: InlineSeg[] = [];
    const midEnd = str.length - suffix;
    if (prefix > 0) out.push({ text: str.slice(0, prefix), changed: false });
    if (midEnd > prefix) out.push({ text: str.slice(prefix, midEnd), changed: true });
    if (suffix > 0) out.push({ text: str.slice(midEnd), changed: false });
    return out.length ? out : [{ text: str, changed: false }];
  };

  return { left: build(oldText), right: build(newText) };
}

/**
 * Reconstruct complete aligned Side-by-Side rows (HEAD left vs Working Tree right)
 * using the current working file text and unified diff hunks — zero extra git calls.
 */
export function buildSideBySideRows(
  currentText: string | null,
  diffFile: GitDiffFileDto | null | undefined,
  gitStatus?: string | null,
): SideBySideResult {
  const rawLines = currentText === null ? [] : currentText.replace(/\r\n/g, "\n").split("\n");
  if (rawLines.length > 1 && rawLines[rawLines.length - 1] === "") {
    rawLines.pop();
  }
  const rows: AlignedDiffRow[] = [];
  const hunkRowIndices: number[] = [];

  const isBrandNew =
    (!diffFile || diffFile.hunks.length === 0) &&
    (gitStatus === "U" || gitStatus === "A" || gitStatus === "?");

  if (isBrandNew) {
    if (rawLines.length > 0) hunkRowIndices.push(0);
    for (let i = 0; i < rawLines.length; i++) {
      rows.push({
        rowIndex: rows.length,
        kind: "add",
        hunkIndex: 0,
        leftLine: null,
        leftText: null,
        rightLine: i + 1,
        rightText: rawLines[i],
      });
    }
    return { rows, hunkRowIndices };
  }

  if (!diffFile || diffFile.hunks.length === 0) {
    for (let i = 0; i < rawLines.length; i++) {
      rows.push({
        rowIndex: rows.length,
        kind: "equal",
        hunkIndex: null,
        leftLine: i + 1,
        leftText: rawLines[i],
        rightLine: i + 1,
        rightText: rawLines[i],
      });
    }
    return { rows, hunkRowIndices };
  }

  const sortedHunks = [...diffFile.hunks].sort((a, b) => a.newStart - b.newStart);
  let curOld = 1;
  let curNew = 1;

  const pushEqualUntil = (targetNewExclusive: number) => {
    while (curNew < targetNewExclusive && curNew <= rawLines.length) {
      const text = rawLines[curNew - 1] ?? "";
      rows.push({
        rowIndex: rows.length,
        kind: "equal",
        hunkIndex: null,
        leftLine: curOld,
        leftText: text,
        rightLine: curNew,
        rightText: text,
      });
      curOld++;
      curNew++;
    }
  };

  for (let hIdx = 0; hIdx < sortedHunks.length; hIdx++) {
    const hunk = sortedHunks[hIdx];
    const hunkNewStart = hunk.newCount === 0 ? hunk.newStart + 1 : hunk.newStart;
    pushEqualUntil(Math.max(curNew, hunkNewStart));

    let recordedHunk = false;
    const markHunk = () => {
      if (!recordedHunk) {
        hunkRowIndices.push(rows.length);
        recordedHunk = true;
      }
    };

    const lines = hunk.lines;
    let i = 0;
    while (i < lines.length) {
      const l = lines[i];
      if (l.kind === "context") {
        const text = l.text.replace(/\r$/, "");
        rows.push({
          rowIndex: rows.length,
          kind: "equal",
          hunkIndex: null,
          leftLine: l.oldLine ?? curOld,
          leftText: text,
          rightLine: l.newLine ?? curNew,
          rightText: text,
        });
        curOld = (l.oldLine ?? curOld) + 1;
        curNew = (l.newLine ?? curNew) + 1;
        i++;
        continue;
      }

      const dels: { oldLine: number; text: string }[] = [];
      const adds: { newLine: number; text: string }[] = [];
      while (i < lines.length && lines[i].kind === "del") {
        const dl = lines[i];
        dels.push({ oldLine: dl.oldLine ?? curOld, text: dl.text.replace(/\r$/, "") });
        curOld = (dl.oldLine ?? curOld) + 1;
        i++;
      }
      while (i < lines.length && lines[i].kind === "add") {
        const al = lines[i];
        adds.push({ newLine: al.newLine ?? curNew, text: al.text.replace(/\r$/, "") });
        curNew = (al.newLine ?? curNew) + 1;
        i++;
      }

      markHunk();
      const pairCount = Math.min(dels.length, adds.length);
      for (let k = 0; k < pairCount; k++) {
        const segs = computeInlineChangeSegs(dels[k].text, adds[k].text);
        rows.push({
          rowIndex: rows.length,
          kind: "mod",
          hunkIndex: hIdx,
          leftLine: dels[k].oldLine,
          leftText: dels[k].text,
          leftSegs: segs.left,
          rightLine: adds[k].newLine,
          rightText: adds[k].text,
          rightSegs: segs.right,
        });
      }
      for (let k = pairCount; k < dels.length; k++) {
        rows.push({
          rowIndex: rows.length,
          kind: "del",
          hunkIndex: hIdx,
          leftLine: dels[k].oldLine,
          leftText: dels[k].text,
          rightLine: null,
          rightText: null,
        });
      }
      for (let k = pairCount; k < adds.length; k++) {
        rows.push({
          rowIndex: rows.length,
          kind: "add",
          hunkIndex: hIdx,
          leftLine: null,
          leftText: null,
          rightLine: adds[k].newLine,
          rightText: adds[k].text,
        });
      }
    }
  }

  pushEqualUntil(rawLines.length + 1);
  return { rows, hunkRowIndices };
}
