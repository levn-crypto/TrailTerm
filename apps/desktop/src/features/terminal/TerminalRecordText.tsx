import { type ReactNode } from "react";
import { findFileLinksInLine } from "./terminalLinks";

type OpenFile = (path: string, line: number, col?: number) => void;

function linkedText(text: string, onOpenFile: OpenFile): ReactNode {
  if (!text.includes(".")) return text;
  const nodes: ReactNode[] = [];
  let offset = 0;
  for (const link of findFileLinksInLine(text)) {
    nodes.push(text.slice(offset, link.startIndex));
    nodes.push(
      <button type="button" className="ae-term-record-file" key={link.startIndex}
        title={link.rawPath + ":" + link.line + (link.col ? ":" + link.col : "")}
        onClick={event => {
          if (event.isTrusted && !window.getSelection()?.toString()) onOpenFile(link.rawPath, link.line, link.col);
        }}>
        {text.slice(link.startIndex, link.endIndex)}
      </button>,
    );
    offset = link.endIndex;
  }
  if (!offset) return text;
  nodes.push(text.slice(offset));
  return nodes;
}

const fenceLine = /^ {0,3}(`{3,}|~{3,})\s*([\w+-]*)[^\S\n]*$/;
const headingLine = /^ {0,3}#{1,6}\s+(.+)$/;
const listLine = /^ {0,3}(?:(\d+)[.)]|[-+*])\s+(.+)$/;

function formatted(text: string, onOpenFile: OpenFile): ReactNode[] {
  const nodes: ReactNode[] = [];
  const pattern = /(`+)([^`\n]+)\1|\*\*([^*\n]+)\*\*|__([^_\n]+)__/g;
  let offset = 0;
  for (const match of text.matchAll(pattern)) {
    const index = match.index;
    nodes.push(linkedText(text.slice(offset, index), onOpenFile));
    nodes.push(match[1]
      ? <code key={index}>{linkedText(match[2], onOpenFile)}</code>
      : <strong key={index}>{linkedText(match[3] ?? match[4], onOpenFile)}</strong>);
    offset = index + match[0].length;
  }
  nodes.push(linkedText(text.slice(offset), onOpenFile));
  return nodes;
}

/** Session logs are untrusted text. Build display elements without interpreting embedded HTML. */
export function TerminalRecordText({ text, onOpenFile }: { text: string; onOpenFile: OpenFile }) {
  const inline = (value: string) => formatted(value, onOpenFile);
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  const blocks: ReactNode[] = [];
  let row = 0;
  while (row < lines.length) {
    const start = row;
    const line = lines[row++];
    if (!line.trim()) continue;
    const fence = fenceLine.exec(line);
    if (fence) {
      const body: string[] = [];
      while (row < lines.length) {
        const current = lines[row++];
        const close = fenceLine.exec(current);
        if (close && !close[2] && close[1][0] === fence[1][0] && close[1].length >= fence[1].length) break;
        body.push(current);
      }
      blocks.push(
        <div className="ae-term-record-code" key={start}>
          {fence[2] && <div className="ae-term-record-language">{fence[2]}</div>}
          <pre><code>{body.map((value, i) => (
            <span key={i}>{i > 0 && "\n"}{linkedText(value, onOpenFile)}</span>
          ))}</code></pre>
        </div>,
      );
      continue;
    }
    const heading = headingLine.exec(line);
    if (heading) {
      blocks.push(<h4 key={start}>{inline(heading[1])}</h4>);
      continue;
    }
    const listItem = listLine.exec(line);
    if (listItem) {
      const ordered = !!listItem[1];
      const items = [<li key={start}>{inline(listItem[2])}</li>];
      while (row < lines.length) {
        const next = listLine.exec(lines[row]);
        if (!next || !!next[1] !== ordered) break;
        items.push(<li key={row++}>{inline(next[2])}</li>);
      }
      blocks.push(ordered
        ? <ol key={start} start={Number(listItem[1])}>{items}</ol>
        : <ul key={start}>{items}</ul>);
      continue;
    }
    const paragraph = [line];
    while (row < lines.length && lines[row].trim() && !fenceLine.test(lines[row])
      && !headingLine.test(lines[row]) && !listLine.test(lines[row])) {
      paragraph.push(lines[row++]);
    }
    blocks.push(<p key={start}>{inline(paragraph.join("\n"))}</p>);
  }
  return <div className="ae-term-record-text">{blocks}</div>;
}
