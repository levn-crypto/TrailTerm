import { Annotation, StateField } from "@codemirror/state";

export const replaceSourceText = Annotation.define<string>();

// CodeMirror uses one code unit per line break. Disk offsets count both units of CRLF.
export function toSourceOffset(source: string, editorOffset: number): number {
  let offset = editorOffset;
  for (const { index } of source.matchAll(/\r\n/g)) {
    if (index >= offset) break;
    offset += 1;
  }
  return offset;
}

export function toEditorOffset(source: string, sourceOffset: number): number {
  let offset = sourceOffset;
  for (const { index } of source.matchAll(/\r\n/g)) {
    if (index >= sourceOffset) break;
    offset -= 1;
  }
  return offset;
}

export const sourceTextField = StateField.define<string>({
  create: (state) => state.doc.toString(),
  update(source, transaction) {
    const replacement = transaction.annotation(replaceSourceText);
    if (replacement !== undefined) return replacement;
    if (!transaction.docChanged) return source;
    if (!source.includes("\r")) return transaction.newDoc.toString();

    const parts: string[] = [];
    let cursor = 0;
    const preferredBreak = source.match(/\r\n?|\n/)?.[0] ?? "\n";
    transaction.changes.iterChanges((from, to, _newFrom, _newTo, inserted) => {
      const start = toSourceOffset(source, from);
      const end = toSourceOffset(source, to);
      const existingBreaks = source.slice(start, end).match(/\r\n?|\n/g) ?? [];
      const followingBreak = /\r\n?|\n/g;
      followingBreak.lastIndex = end;
      const fallbackBreak = followingBreak.exec(source)?.[0] ?? preferredBreak;
      let line = 0;
      parts.push(source.slice(cursor, start), inserted.toString().replace(/\n/g, () => existingBreaks[line++] ?? fallbackBreak));
      cursor = end;
    });
    parts.push(source.slice(cursor));
    return parts.join("");
  },
});
