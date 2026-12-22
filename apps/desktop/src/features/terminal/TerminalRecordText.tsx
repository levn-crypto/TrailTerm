import { type ReactNode } from "react";

const fenceLine = /^ {0,3}(`{3,}|~{3,})\s*([\w+-]*)[^\S\n]*$/;
const headingLine = /^ {0,3}#{1,6}\s+(.+)$/;
const listLine = /^ {0,3}(?:(\d+)[.)]|[-+*])\s+(.+)$/;

function inline(text: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  const pattern = /(`+)([^`\n]+)\1|\*\*([^*\n]+)\*\*|__([^_\n]+)__/g;
  let offset = 0;
  for (const match of text.matchAll(pattern)) {
    const index = match.index;
    nodes.push(text.slice(offset, index));
    nodes.push(match[1]
      ? <code key={index}>{match[2]}</code>
      : <strong key={index}>{match[3] ?? match[4]}</strong>);
    offset = index + match[0].length;
  }
  nodes.push(text.slice(offset));
  return nodes;
}

/** Session logs are untrusted text. Build display elements without interpreting embedded HTML. */
export function TerminalRecordText({ text }: { text: string }) {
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
          <pre><code>{body.join("\n")}</code></pre>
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
