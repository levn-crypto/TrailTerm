import { useEffect, useMemo, useRef, useState } from "react";
import type { GitDiffFileDto } from "../../bridge/commands";
import { useI18n } from "../../i18n";
import { buildSideBySideRows, type AlignedDiffRow, type InlineSeg } from "./sideBySideDiff";

export interface DiffHighlightInfo {
  addedLines: Set<number>;
  modifiedLines: Set<number>;
  deletedAboveLines: Set<number>;
  hunkStarts: number[];
}

export function extractDiffHighlights(
  diffFile: GitDiffFileDto | null | undefined,
  gitStatus?: string | null,
  lineCount = 0,
): DiffHighlightInfo {
  const addedLines = new Set<number>();
  const modifiedLines = new Set<number>();
  const deletedAboveLines = new Set<number>();
  const hunkStarts: number[] = [];

  if (diffFile && diffFile.hunks.length > 0) {
    for (const hunk of diffFile.hunks) {
      let firstChangedInHunk: number | null = null;
      const lines = hunk.lines;
      let i = 0;
      while (i < lines.length) {
        if (lines[i].kind === "context") {
          i++;
          continue;
        }
        const dels: number[] = [];
        const adds: number[] = [];
        while (i < lines.length && lines[i].kind === "del") {
          dels.push(lines[i].oldLine ?? hunk.oldStart);
          i++;
        }
        while (i < lines.length && lines[i].kind === "add") {
          if (lines[i].newLine != null) adds.push(lines[i].newLine!);
          i++;
        }
        const pairCount = Math.min(dels.length, adds.length);
        for (let k = 0; k < pairCount; k++) {
          modifiedLines.add(adds[k]);
          if (firstChangedInHunk === null) firstChangedInHunk = adds[k];
        }
        for (let k = pairCount; k < adds.length; k++) {
          addedLines.add(adds[k]);
          if (firstChangedInHunk === null) firstChangedInHunk = adds[k];
        }
        if (dels.length > pairCount) {
          const anchor =
            adds[0] ??
            (i < lines.length && lines[i].newLine != null
              ? lines[i].newLine!
              : Math.max(1, Math.min(lineCount || hunk.newStart || 1, hunk.newStart + hunk.newCount)));
          deletedAboveLines.add(anchor);
          if (firstChangedInHunk === null) firstChangedInHunk = anchor;
        }
      }
      if (firstChangedInHunk !== null) hunkStarts.push(firstChangedInHunk);
    }
  } else if (gitStatus === "U" || gitStatus === "A" || gitStatus === "?") {
    const cap = Math.min(lineCount, 4000);
    for (let i = 1; i <= cap; i++) addedLines.add(i);
    if (lineCount > 0) hunkStarts.push(1);
  }

  return { addedLines, modifiedLines, deletedAboveLines, hunkStarts };
}

interface ToolbarProps {
  diffFile: GitDiffFileDto | null;
  gitStatus?: string | null;
  hunkCount: number;
  activeHunkIdx: number;
  viewMode: "source" | "diff";
  onChangeViewMode: (mode: "source" | "diff") => void;
  onJumpHunk: (delta: -1 | 1) => void;
  onBackToGit?: () => void;
}

export function GitDiffToolbar(props: ToolbarProps) {
  const { t } = useI18n();
  const isNew = !props.diffFile && (props.gitStatus === "U" || props.gitStatus === "A" || props.gitStatus === "?");
  const hasDiffView = Boolean((props.diffFile && props.diffFile.hunks.length > 0) || isNew);
  if (!props.diffFile && !isNew && !props.onBackToGit) return null;

  return (
    <div className="ae-diff-bar">
      <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0 }}>
        {props.onBackToGit && (
          <button className="ae-btn" style={{ padding: "2px 7px", fontSize: 11 }} onClick={props.onBackToGit}>
            {t("git.backToChanges")}
          </button>
        )}
        {props.diffFile ? (
          <span className="mono" style={{ fontSize: 11, display: "inline-flex", alignItems: "center", gap: 5 }}>
            <span style={{ color: "var(--green)", fontWeight: 600 }}>+{props.diffFile.addedLines}</span>
            <span style={{ color: "var(--rose)", fontWeight: 600 }}>-{props.diffFile.removedLines}</span>
            <span style={{ color: "var(--ink-2)" }}>· {t("git.diffHunkCount", { count: props.hunkCount })}</span>
          </span>
        ) : isNew ? (
          <span className="ae-st-pill ae-st-A">{t("git.newUntrackedFile")}</span>
        ) : null}
      </div>

      <div style={{ display: "flex", alignItems: "center", gap: 5, flexShrink: 0 }}>
        {props.hunkCount > 0 && (
          <div style={{ display: "inline-flex", alignItems: "center", gap: 2 }}>
            <button className="ae-icon-btn" style={{ width: 22, height: 22 }} title={t("git.prevHunk")} onClick={() => props.onJumpHunk(-1)}>↑</button>
            <span className="mono" style={{ fontSize: 10.5, color: "var(--ink-2)", minWidth: 32, textAlign: "center" }}>
              {props.activeHunkIdx + 1}/{props.hunkCount}
            </span>
            <button className="ae-icon-btn" style={{ width: 22, height: 22 }} title={t("git.nextHunk")} onClick={() => props.onJumpHunk(1)}>↓</button>
          </div>
        )}
        {hasDiffView && (
          <div className="ae-seg" style={{ padding: 2 }}>
            <button
              className={`ae-hud-chip ${props.viewMode === "diff" ? "active" : ""}`}
              style={{ padding: "1px 8px", fontSize: 10.5 }}
              onClick={() => props.onChangeViewMode("diff")}
            >
              {t("git.modeDiff")}
            </button>
            <button
              className={`ae-hud-chip ${props.viewMode === "source" ? "active" : ""}`}
              style={{ padding: "1px 8px", fontSize: 10.5 }}
              onClick={() => props.onChangeViewMode("source")}
            >
              {t("git.modeSource")}
            </button>
          </div>
        )}
      </div>
    </div>
  );
}

function renderSegs(text: string | null, segs: InlineSeg[] | undefined, side: "left" | "right") {
  if (text === null) return null;
  if (!segs) return text;
  const cls = side === "left" ? "ae-sbs-mark-del" : "ae-sbs-mark-add";
  return segs.map((s, idx) =>
    s.changed ? <span key={idx} className={cls}>{s.text}</span> : <span key={idx}>{s.text}</span>,
  );
}

interface SideBySideProps {
  currentText: string | null;
  diffFile: GitDiffFileDto | null;
  gitStatus?: string | null;
  activeHunkIdx: number;
  scrollTrigger: number;
  onJumpToLine?: (line: number) => void;
  leftTitle?: string;
  rightTitle?: string;
  onRequestAddNote?: (startLine: number, endLine: number) => void;
  onContextMenuLine?: (x: number, y: number, startLine: number, endLine: number) => void;
}

function getSelectedRightLineRange(fallbackLine: number): { startLine: number; endLine: number } {
  const sel = window.getSelection();
  if (!sel || sel.isCollapsed) return { startLine: fallbackLine, endLine: fallbackLine };
  const findLine = (node: Node | null): number | null => {
    let cur: Node | null = node;
    while (cur) {
      if (cur instanceof HTMLElement && cur.dataset.rightLine) {
        const n = Number.parseInt(cur.dataset.rightLine, 10);
        return Number.isNaN(n) ? null : n;
      }
      cur = cur.parentNode;
    }
    return null;
  };
  const a = findLine(sel.anchorNode);
  const b = findLine(sel.focusNode);
  if (a !== null && b !== null) {
    return { startLine: Math.min(a, b), endLine: Math.max(a, b) };
  }
  return { startLine: fallbackLine, endLine: fallbackLine };
}

type DisplayChunk =
  | { type: "row"; row: AlignedDiffRow }
  | { type: "fold"; id: string; startIdx: number; count: number; rows: AlignedDiffRow[] };

export function SideBySideDiffViewer(props: SideBySideProps) {
  const { t } = useI18n();
  const [expandedFolds, setExpandedFolds] = useState<Record<string, boolean>>({});
  const rowRefs = useRef<Map<number, HTMLDivElement>>(new Map());

  const sbs = useMemo(
    () => buildSideBySideRows(props.currentText, props.diffFile, props.gitStatus),
    [props.currentText, props.diffFile, props.gitStatus],
  );

  useEffect(() => {
    setExpandedFolds({});
  }, [props.diffFile?.relativePath]);

  useEffect(() => {
    const targetRowIdx = sbs.hunkRowIndices[props.activeHunkIdx];
    if (targetRowIdx === undefined) return;
    const el = rowRefs.current.get(targetRowIdx);
    if (el) el.scrollIntoView({ block: "center", behavior: "smooth" });
  }, [props.activeHunkIdx, props.scrollTrigger, sbs.hunkRowIndices]);

  const chunks = useMemo<DisplayChunk[]>(() => {
    const out: DisplayChunk[] = [];
    const rows = sbs.rows;
    const CONTEXT = 5;
    let i = 0;
    while (i < rows.length) {
      if (rows[i].kind !== "equal") {
        out.push({ type: "row", row: rows[i] });
        i++;
        continue;
      }
      const start = i;
      while (i < rows.length && rows[i].kind === "equal") i++;
      const end = i;
      const len = end - start;
      const keepStart = start === 0 ? 0 : CONTEXT;
      const keepEnd = end === rows.length ? 0 : CONTEXT;
      const foldCount = len - keepStart - keepEnd;
      if (foldCount >= 10) {
        for (let k = start; k < start + keepStart; k++) out.push({ type: "row", row: rows[k] });
        const foldId = `${start}-${end}`;
        if (expandedFolds[foldId]) {
          for (let k = start + keepStart; k < end - keepEnd; k++) out.push({ type: "row", row: rows[k] });
        } else {
          out.push({
            type: "fold",
            id: foldId,
            startIdx: start + keepStart,
            count: foldCount,
            rows: rows.slice(start + keepStart, end - keepEnd),
          });
        }
        for (let k = end - keepEnd; k < end; k++) out.push({ type: "row", row: rows[k] });
      } else {
        for (let k = start; k < end; k++) out.push({ type: "row", row: rows[k] });
      }
    }
    return out;
  }, [sbs.rows, expandedFolds]);

  return (
    <div className="ae-sbs-wrap">
      <div className="ae-sbs-head">
        <div className="ae-sbs-col-title">{props.leftTitle ?? t("git.diffLeftHead")}</div>
        <div className="ae-sbs-col-title">{props.rightTitle ?? t("git.diffRightWork")}</div>
      </div>
      <div className="ae-scroll ae-sbs-body">
        {chunks.map((chunk) => {
          if (chunk.type === "fold") {
            return (
              <button
                key={chunk.id}
                type="button"
                className="ae-sbs-fold"
                onClick={() => setExpandedFolds((prev) => ({ ...prev, [chunk.id]: true }))}
              >
                ⋯ {t("git.expandUnchanged", { count: chunk.count })} ⋯
              </button>
            );
          }
          const r = chunk.row;
          const isHunkAnchor = sbs.hunkRowIndices.includes(r.rowIndex);
          const leftCls = r.leftText === null ? "hatch" : r.kind === "del" || r.kind === "mod" ? "del" : "eq";
          const rightCls = r.rightText === null ? "hatch" : r.kind === "add" || r.kind === "mod" ? "add" : "eq";
          return (
            <div
              key={r.rowIndex}
              ref={isHunkAnchor ? (el) => { if (el) rowRefs.current.set(r.rowIndex, el); else rowRefs.current.delete(r.rowIndex); } : undefined}
              className="ae-sbs-row"
            >
              <div className={`ae-sbs-cell ${leftCls}`}>
                <span className="ae-sbs-ln mono">{r.leftLine ?? ""}</span>
                <span className="ae-sbs-sign mono">{r.leftText !== null && (r.kind === "del" || r.kind === "mod") ? "-" : ""}</span>
                <span className="ae-sbs-code mono">{renderSegs(r.leftText, r.leftSegs, "left")}</span>
              </div>
              <div
                className={`ae-sbs-cell ${props.onJumpToLine ? "right" : ""} ${rightCls}`}
                data-right-line={r.rightLine ?? undefined}
                onClick={props.onJumpToLine ? () => {
                  const sel = window.getSelection();
                  if (sel && !sel.isCollapsed) return; // allow dragging multi-line text selection!
                  if (r.rightLine != null) props.onJumpToLine?.(r.rightLine);
                } : undefined}
                onContextMenu={(e) => {
                  if (r.rightLine == null || !props.onContextMenuLine) return;
                  e.preventDefault();
                  const { startLine, endLine } = getSelectedRightLineRange(r.rightLine);
                  props.onContextMenuLine(e.clientX, e.clientY, startLine, endLine);
                }}
                title={r.rightLine != null && props.onJumpToLine ? t("git.diffClickJumpHint") : undefined}
              >
                <span className="ae-sbs-ln mono">{r.rightLine ?? ""}</span>
                {r.rightLine != null && props.onRequestAddNote ? (
                  <button
                    type="button"
                    className="ae-sbs-note-btn"
                    title={t("review.addLineTip")}
                    onClick={(e) => {
                      e.stopPropagation();
                      const { startLine, endLine } = getSelectedRightLineRange(r.rightLine!);
                      props.onRequestAddNote?.(startLine, endLine);
                    }}
                  >
                    +
                  </button>
                ) : (
                  <span className="ae-sbs-sign mono">{r.rightText !== null && (r.kind === "add" || r.kind === "mod") ? "+" : ""}</span>
                )}
                <span className="ae-sbs-code mono">{renderSegs(r.rightText, r.rightSegs, "right")}</span>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
