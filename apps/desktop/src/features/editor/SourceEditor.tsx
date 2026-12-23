import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { Compartment, EditorState, RangeSetBuilder } from "@codemirror/state";
import { Decoration, EditorView, keymap, lineNumbers } from "@codemirror/view";
import { python } from "@codemirror/lang-python";
import { defaultHighlightStyle, ensureSyntaxTree, LRLanguage, syntaxHighlighting } from "@codemirror/language";
import { parser as javaParser } from "@lezer/java";
import { parser as scriptParser } from "@lezer/javascript";
import { findSymbolDefinition, type GitDiffFileDto, type SymbolSummaryDto } from "../../bridge/commands";
import {
  extractDiffHighlights,
  GitDiffToolbar,
  SideBySideDiffViewer,
} from "./GitDiffStrip";
import { noteAnchor, type NoteAnchor, type ReviewNote } from "./reviewNotes";
import {
  gitBlameLine,
  parseConflictBlocksLocal,
  type BlameLineDto,
  type ConflictBlockLocal,
} from "../../bridge/searchGit";
import { useI18n } from "../../i18n";
import { replaceSourceText, sourceTextField, toEditorOffset, toSourceOffset } from "./sourceText";
import { isGraphSourceFile, sourceLanguage, type SourceLanguage } from "./sourceLanguage";
import type { FunctionHistoryTarget } from "../git/FunctionHistoryDialog";
import type { EditorPosition } from "./editorDrafts";

export interface SourceEditorProps {
  path: string;
  text: string;
  dirty: boolean;
  dirtyPaths?: string[];
  positionSlot?: () => { value?: EditorPosition };
  capturePosition?: { current: (() => EditorPosition) | null };
  restorePosition?: EditorPosition;
  conflict?: boolean;
  onCompare?: () => void;
  readOnly?: boolean;
  preview?: { content?: ReactNode; actions?: ReactNode };
  readOnlyReason?: string | null;
  onSwitchToSource?: () => void;
  baseHash: string;
  revision: number;
  newline: string;
  recentFiles?: string[];
  canGoBack?: boolean;
  canGoForward?: boolean;
  selectedUtf16?: { start: number; end: number; line: number; col: number } | null;
  saveStatus: string;
  saving: boolean;
  onChangeText: (next: string) => void;
  onSave: () => void;
  onSwitchRecent?: (rel: string) => void;
  onNavigateBack?: () => void;
  onNavigateForward?: () => void;
  onJumpToSymbol?: (sym: SymbolSummaryDto) => void;
  onFocusFileGraph?: (rel: string) => void;
  onEndpointAtSource?: (offset: number) => void;
  onInjectSelection?: (refText: string) => void;
  overGraph?: boolean;
  pinned?: boolean;
  canPin?: boolean;
  onTogglePin?: () => void;
  onOpenCommitHistory?: (commitHash: string) => void;
  onOpenFunctionHistory?: (target: FunctionHistoryTarget) => void;
  gitDiff?: GitDiffFileDto | null;
  gitStatus?: string | null;
  defaultDiffView?: boolean;
  reviewNotes?: ReviewNote[];
  onAddReviewNote?: (relativePath: string, anchor: NoteAnchor, comment: string) => void;
  onRebindReviewNote?: (id: string, anchor: NoteAnchor) => void;
  onRemoveReviewNote?: (id: string) => void;
  reviewNoteActions?: ReactNode;
  onBackToGit?: () => void;
  onClose?: () => void;
  onNotify?: (msg: string) => void;
}

function utf16OffsetToByteOffset(text: string, utf16Offset: number): number {
  const clamped = Math.max(0, Math.min(utf16Offset, text.length));
  return new TextEncoder().encode(text.slice(0, clamped)).length;
}

function formatLineRange(startLine: number, endLine: number): string {
  const s = Math.min(startLine, endLine);
  const e = Math.max(startLine, endLine);
  return s === e ? `L${s}` : `L${s}-L${e}`;
}

const scriptLanguage = LRLanguage.define({ name: "javascript", parser: scriptParser });
const sourceExtensions = {
  python: python(),
  javascript: scriptLanguage,
  jsx: scriptLanguage.configure({ dialect: "jsx" }, "jsx"),
  typescript: scriptLanguage.configure({ dialect: "ts" }, "typescript"),
  tsx: scriptLanguage.configure({ dialect: "jsx ts" }, "tsx"),
  java: LRLanguage.define({ name: "java", parser: javaParser }),
} satisfies Record<SourceLanguage, unknown>;

const scriptFunctionNodes = new Set(["FunctionDeclaration", "FunctionExpression", "ArrowFunction", "MethodDeclaration"]);
const javaFunctionNodes = new Set(["MethodDeclaration", "ConstructorDeclaration", "CompactConstructorDeclaration"]);

function functionHistoryTarget(view: EditorView, path: string, position: number): FunctionHistoryTarget | undefined {
  const { state } = view;
  const language = sourceLanguage(path);
  if (!language) return undefined;
  let node = ensureSyntaxTree(state, position, 30)?.resolveInner(position, 1);
  if (language !== "python") {
    const functionNodes = language === "java" ? javaFunctionNodes : scriptFunctionNodes;
    while (node && !functionNodes.has(node.name)) node = node.parent ?? undefined;
    if (!node) return undefined;
    const sourceText = state.field(sourceTextField);
    return {
      relativePath: path,
      startLine: state.doc.lineAt(node.from).number,
      endLine: state.doc.lineAt(Math.max(node.from, node.to - 1)).number,
      location: {
        kind: "editor",
        sourceText,
        byteOffset: utf16OffsetToByteOffset(sourceText, toSourceOffset(sourceText, position)),
      },
    };
  }
  while (node && node.name !== "FunctionDefinition") node = node.parent ?? undefined;
  if (!node) return undefined;
  const names: string[] = [];
  for (let scope: typeof node | null = node; scope; scope = scope.parent) {
    if (scope.name !== "FunctionDefinition" && scope.name !== "ClassDefinition") continue;
    const name = scope.getChild("VariableName");
    if (!name) return undefined;
    names.unshift(state.sliceDoc(name.from, name.to));
  }
  return {
    relativePath: path,
    startLine: state.doc.lineAt(node.from).number,
    endLine: state.doc.lineAt(Math.max(node.from, node.to - 1)).number,
    functionName: names.join("."),
  };
}

export function SourceEditor(props: SourceEditorProps) {
  const { t } = useI18n();
  const hostRef = useRef<HTMLDivElement | null>(null);
  const viewRef = useRef<EditorView | null>(null);
  const diffCompRef = useRef(new Compartment());
  const [ambiguousTargets, setAmbiguousTargets] = useState<SymbolSummaryDto[]>([]);
  const [cursorLine, setCursorLine] = useState<number>(1);
  const [blame, setBlame] = useState<BlameLineDto | null>(null);
  const [viewMode, setViewMode] = useState<"source" | "diff">(
    props.defaultDiffView && (props.gitDiff?.hunks.length || props.gitStatus === "U" || props.gitStatus === "A")
      ? "diff"
      : "source",
  );
  const [activeHunkIdx, setActiveHunkIdx] = useState(0);
  const [scrollTrigger, setScrollTrigger] = useState(0);
  const [noteRange, setNoteRange] = useState<NoteAnchor | null>(null);
  const [selectedLines, setSelectedLines] = useState({ start: 1, end: 1 });
  const [noteDraft, setNoteDraft] = useState("");
  const [ctxMenu, setCtxMenu] = useState<{
    x: number;
    y: number;
    startLine: number;
    endLine: number;
    posUtf16?: number;
    fromDiff?: boolean;
    anchor?: NoteAnchor;
    historyTarget?: FunctionHistoryTarget;
  } | null>(null);
  const blameCacheRef = useRef(new Map<string, BlameLineDto | null>());
  const conflictBlocks = useMemo(() => parseConflictBlocksLocal(props.text), [props.text]);
  const lineCount = useMemo(() => props.text.split("\n").length, [props.text]);
  const diffHighlights = useMemo(
    () => extractDiffHighlights(props.gitDiff, props.gitStatus, lineCount),
    [props.gitDiff, props.gitStatus, lineCount],
  );

  useEffect(() => {
    const hasDiff = Boolean(
      props.gitDiff?.hunks.length || props.gitStatus === "U" || props.gitStatus === "A" || props.gitStatus === "?",
    );
    setViewMode(props.defaultDiffView && hasDiff ? "diff" : "source");
    setActiveHunkIdx(0);
    setScrollTrigger((n) => n + 1);
  }, [props.path, props.defaultDiffView, Boolean(props.gitDiff?.hunks.length)]);

  const onChangeRef = useRef(props.onChangeText);
  const onSaveRef = useRef(props.onSave);
  const onJumpRef = useRef(props.onJumpToSymbol);
  const onInjectRef = useRef(props.onInjectSelection);
  const onNotifyRef = useRef(props.onNotify);
  const noDefinitionRef = useRef(t("editor.noDefinition"));
  const pathRef = useRef(props.path);
  onChangeRef.current = props.onChangeText;
  onSaveRef.current = props.onSave;
  onJumpRef.current = props.onJumpToSymbol;
  onInjectRef.current = props.onInjectSelection;
  onNotifyRef.current = props.onNotify;
  noDefinitionRef.current = t("editor.noDefinition");
  pathRef.current = props.path;

  async function triggerGoToDef(view: EditorView, posUtf16: number) {
    const path = pathRef.current;
    if (!onJumpRef.current || !isGraphSourceFile(path)) return;
    const docText = view.state.field(sourceTextField);
    const byteOffset = utf16OffsetToByteOffset(docText, toSourceOffset(docText, posUtf16));
    try {
      const res = await findSymbolDefinition(path, byteOffset, docText);
      if (viewRef.current !== view) return;
      if (res.status === "resolved" && res.targets.length > 0) {
        setAmbiguousTargets([]);
        onJumpRef.current?.(res.targets[0]);
      } else if (res.status === "ambiguous" && res.targets.length > 1) {
        setAmbiguousTargets(res.targets);
      } else {
        setAmbiguousTargets([]);
        onNotifyRef.current?.(noDefinitionRef.current);
      }
    } catch (err) {
      if (viewRef.current === view) onNotifyRef.current?.(err instanceof Error ? err.message : String(err));
    }
  }

  function injectCurrentSelection(view: EditorView) {
    const sel = view.state.selection.main;
    const startLine = view.state.doc.lineAt(sel.from).number;
    const endLine = view.state.doc.lineAt(sel.to).number;
    const refText =
      startLine === endLine ? `@${pathRef.current}:L${startLine}` : `@${pathRef.current}:L${startLine}-L${endLine}`;
    onInjectRef.current?.(refText);
  }

  useLayoutEffect(() => {
    const el = hostRef.current;
    if (!el) return;
    const language = sourceLanguage(props.path);
    setAmbiguousTargets([]);
    const state = EditorState.create({
      doc: props.text,
      extensions: [
        lineNumbers(),
        language ? sourceExtensions[language] : [],
        syntaxHighlighting(defaultHighlightStyle),
        sourceTextField.init(() => props.text),
        diffCompRef.current.of([]),
        EditorState.readOnly.of(Boolean(props.readOnly)),
        ...(props.preview ? [EditorView.editable.of(false), EditorView.contentAttributes.of({ tabindex: "0" })] : []),
        keymap.of([
          {
            key: "Mod-s",
            run: () => {
              if (!props.readOnly) onSaveRef.current();
              return true;
            },
          },
          {
            key: "Mod-l",
            run: (view) => {
              injectCurrentSelection(view);
              return true;
            },
          },
          {
            key: "F12",
            run: (view) => {
              if (!onJumpRef.current || !isGraphSourceFile(pathRef.current)) return false;
              void triggerGoToDef(view, view.state.selection.main.head);
              return true;
            },
          },
        ]),
        EditorView.domEventHandlers({
          click: (event, view) => {
            if (onJumpRef.current && (event.ctrlKey || event.metaKey) && isGraphSourceFile(pathRef.current)) {
              const pos = view.posAtCoords({ x: event.clientX, y: event.clientY });
              if (pos !== null) {
                event.preventDefault();
                void triggerGoToDef(view, pos);
                return true;
              }
            }
            return false;
          },
          contextmenu: (event, view) => {
            if (props.onSwitchToSource || props.preview) return false;
            event.preventDefault();
            const sel = view.state.selection.main;
            const pos = view.posAtCoords({ x: event.clientX, y: event.clientY });
            let startLine: number;
            let endLine: number;
            if (sel.from !== sel.to) {
              startLine = view.state.doc.lineAt(sel.from).number;
              endLine = view.state.doc.lineAt(sel.to - 1).number;
            } else if (pos !== null) {
              startLine = view.state.doc.lineAt(pos).number;
              endLine = startLine;
            } else {
              startLine = view.state.doc.lineAt(sel.head).number;
              endLine = startLine;
            }
            setCtxMenu({
              x: Math.min(event.clientX, window.innerWidth - 230),
              y: Math.max(0, Math.min(event.clientY, window.innerHeight - 198)),
              startLine,
              endLine,
              posUtf16: pos ?? sel.head,
              fromDiff: false,
              anchor: noteAnchor(view.state.doc.toString(), startLine, endLine),
              historyTarget: functionHistoryTarget(view, pathRef.current, pos ?? sel.head),
            });
            return true;
          },
        }),
        EditorView.theme(
          {
            "&": { height: "100%", fontSize: "12.5px", backgroundColor: "#ffffff", color: "#18181b" },
            ".cm-gutters": { backgroundColor: "#faf9f6", color: "#8a8780", borderRight: "1px solid rgba(24,24,27,0.09)" },
            ".cm-content": { fontFamily: "'JetBrains Mono', 'Cascadia Code', Consolas, monospace", caretColor: "#2563eb" },
            ".cm-activeLine": { backgroundColor: "rgba(37, 99, 235, 0.045)" },
            ".cm-selectionBackground, ::selection": { backgroundColor: "rgba(37, 99, 235, 0.16) !important" },
            ".cm-git-add-line": {
              backgroundColor: "rgba(5, 150, 105, 0.08)",
              boxShadow: "inset 3px 0 0 #16a34a",
            },
            ".cm-git-mod-line": {
              backgroundColor: "rgba(37, 99, 235, 0.06)",
              boxShadow: "inset 3px 0 0 #2563eb",
            },
            ".cm-git-del-above": {
              boxShadow: "inset 3px 0 0 #dc2626",
            },
          },
          { dark: false },
        ),
        EditorView.updateListener.of((update) => {
          if (update.docChanged && !update.transactions.some((transaction) => transaction.annotation(replaceSourceText) !== undefined)) {
            onChangeRef.current(update.state.field(sourceTextField));
          }
          if (update.selectionSet || update.docChanged) {
            const sel = update.state.selection.main;
            setCursorLine(update.state.doc.lineAt(sel.head).number);
            const start = update.state.doc.lineAt(sel.from).number;
            const end = update.state.doc.lineAt(Math.max(sel.from, sel.to - 1)).number;
            setSelectedLines(last => last.start === start && last.end === end ? last : { start, end });
          }
        }),
      ],
    });
    const slot = props.positionSlot?.();
    const position = props.selectedUtf16 ? undefined : slot?.value;
    const view = new EditorView({ state, parent: el, scrollTo: position?.scroll });
    viewRef.current = view;
    if (props.capturePosition) props.capturePosition.current = () => {
      const { anchor, head } = view.state.selection.main;
      return { anchor, head, top: view.scrollDOM.scrollTop, left: view.scrollDOM.scrollLeft };
    };
    if (position) {
      const bound = (pos: number) => Math.min(pos, state.doc.length);
      view.dispatch({ selection: { anchor: bound(position.anchor), head: bound(position.head) } });
      // Restore immediately and let CodeMirror refine the viewport after measuring lines.
      view.scrollDOM.scrollTo(position.left, position.top);
    }
    return () => {
      const { anchor, head } = view.state.selection.main;
      if (slot) slot.value = { anchor, head, top: view.scrollDOM.scrollTop, left: view.scrollDOM.scrollLeft,
        scroll: view.scrollSnapshot() };
      if (props.capturePosition) props.capturePosition.current = null;
      view.destroy();
      viewRef.current = null;
    };
  }, [props.path, props.readOnly]);

  useLayoutEffect(() => {
    const view = viewRef.current;
    const pos = props.restorePosition;
    if (!view || !pos) return;
    const bound = (n: number) => Math.min(n, view.state.doc.length);
    view.dispatch({ selection: { anchor: bound(pos.anchor), head: bound(pos.head) } });
    view.scrollDOM.scrollTo(pos.left, pos.top);
  }, [props.restorePosition]);

  useEffect(() => {
    const view = viewRef.current;
    if (!view) return;
    const { state } = view;
    if (state.field(sourceTextField) !== props.text) {
      const document = state.toText(props.text);
      view.dispatch({
        changes: document.eq(state.doc) ? undefined : { from: 0, to: state.doc.length, insert: document },
        annotations: replaceSourceText.of(props.text),
      });
    }
  }, [props.text]);

  useEffect(() => {
    const view = viewRef.current;
    if (!view) return;
    const doc = view.state.doc;
    const builder = new RangeSetBuilder<Decoration>();
    const addDeco = Decoration.line({ class: "cm-git-add-line" });
    const modDeco = Decoration.line({ class: "cm-git-mod-line" });
    const delDeco = Decoration.line({ class: "cm-git-del-above" });
    const lineNums = new Set<number>([
      ...diffHighlights.addedLines,
      ...diffHighlights.modifiedLines,
      ...diffHighlights.deletedAboveLines,
    ]);
    const sorted = Array.from(lineNums).sort((a, b) => a - b);
    for (const ln of sorted) {
      if (ln < 1 || ln > doc.lines) continue;
      const lineInfo = doc.line(ln);
      const deco = diffHighlights.modifiedLines.has(ln)
        ? modDeco
        : diffHighlights.addedLines.has(ln)
          ? addDeco
          : delDeco;
      builder.add(lineInfo.from, lineInfo.from, deco);
    }
    const decoSet = builder.finish();
    view.dispatch({
      effects: diffCompRef.current.reconfigure(EditorView.decorations.of(decoSet)),
    });
  }, [diffHighlights, props.path, props.text]);

  function jumpToLine(lineNum: number, lineCount = 1) {
    const view = viewRef.current;
    if (!view) return;
    const clamped = Math.max(1, Math.min(lineNum, view.state.doc.lines));
    const lineInfo = view.state.doc.line(clamped);
    view.dispatch({
      selection: { anchor: lineInfo.from, head: view.state.doc.line(Math.min(view.state.doc.lines, clamped + lineCount - 1)).to },
      effects: EditorView.scrollIntoView(lineInfo.from, { y: "center" }),
    });
    view.focus();
  }

  function jumpHunk(delta: -1 | 1) {
    const starts = diffHighlights.hunkStarts;
    if (starts.length === 0) return;
    const nextIdx = (activeHunkIdx + delta + starts.length) % starts.length;
    setActiveHunkIdx(nextIdx);
    setScrollTrigger((n) => n + 1);
    if (viewMode === "source") {
      jumpToLine(starts[nextIdx]);
    }
  }

  useEffect(() => {
    const view = viewRef.current;
    const sel = props.selectedUtf16;
    if (!view || !sel) return;
    const docLen = view.state.doc.length;
    const source = view.state.field(sourceTextField);
    const anchor = Math.max(0, Math.min(toEditorOffset(source, sel.start), docLen));
    const head = Math.max(anchor, Math.min(toEditorOffset(source, sel.end), docLen));
    view.dispatch({
      selection: { anchor, head },
      effects: EditorView.scrollIntoView(anchor, { y: "center" }),
    });
  }, [props.selectedUtf16]);

  useEffect(() => {
    if (props.onSwitchToSource || props.preview) return;
    const cacheKey = `${props.path}:${props.baseHash}:${cursorLine}`;
    if (blameCacheRef.current.has(cacheKey)) {
      setBlame(blameCacheRef.current.get(cacheKey) ?? null);
      return;
    }
    let alive = true;
    const timer = window.setTimeout(() => {
      void gitBlameLine(props.path, cursorLine).then((res) => {
        if (!alive) return;
        blameCacheRef.current.set(cacheKey, res);
        setBlame(res);
      });
    }, 350);
    return () => { alive = false; window.clearTimeout(timer); };
  }, [props.path, props.baseHash, cursorLine]);

  useEffect(() => {
    if (!ctxMenu) return;
    const dismiss = () => setCtxMenu(null);
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setCtxMenu(null); };
    window.addEventListener("mousedown", dismiss);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", dismiss);
      window.removeEventListener("keydown", onKey);
    };
  }, [ctxMenu]);

  function resolveConflict(block: ConflictBlockLocal, mode: "ours" | "theirs" | "both") {
    const view = viewRef.current;
    if (!view || props.readOnly) return;
    const insert = mode === "ours" ? block.oursText : mode === "theirs" ? block.theirsText : `${block.oursText}${block.theirsText}`;
    view.dispatch({ changes: { from: block.from, to: block.to, insert } });
    if (conflictBlocks.length === 1) {
      props.onNotify?.(t("git.conflictResolved"));
    }
  }

  const recent = (props.recentFiles ?? []).slice(0, 3);

  return (
    <div style={{ display: "flex", flexDirection: "column", flex: 1, minHeight: 0, minWidth: 0 }}>
      <div className="ae-panel-head" style={{ gap: 6 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 4, flex: 1, minWidth: 0, overflow: "hidden" }}>
          {props.overGraph && props.onClose && (
            <button
              className="ae-btn"
              style={{ padding: "2px 7px", fontSize: 11, flexShrink: 0 }}
              onClick={props.onClose}
              title={t("editor.backToGraphTip")}
            >
              {t("editor.backToGraph")}
            </button>
          )}
          <button className="ae-icon-btn" style={{ flexShrink: 0 }} disabled={!props.canGoBack} onClick={props.onNavigateBack} title={t("editor.navBack")}>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9"><path d="m15 18-6-6 6-6" /></svg>
          </button>
          <button className="ae-icon-btn" style={{ flexShrink: 0 }} disabled={!props.canGoForward} onClick={props.onNavigateForward} title={t("editor.navForward")}>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9"><path d="m9 18 6-6-6-6" /></svg>
          </button>
          {props.readOnly && <span className="ae-pill amber mono" style={{ fontSize: 9.5, flexShrink: 0 }}>{t("editor.readOnly")}</span>}
          <span className="mono" style={{ fontSize: 12, fontWeight: 600, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", minWidth: 0 }} title={props.path}>
            {props.path.split("/").pop()}
          </span>
          {props.dirty && <i style={{ width: 6, height: 6, borderRadius: 99, background: "var(--amber)", flexShrink: 0 }} title={t("editor.unsaved")} />}
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 4, flexShrink: 0 }}>
          {!props.readOnly && (
            <button className={`ae-btn ${props.dirty ? "primary" : ""}`} style={{ padding: "3px 8px", fontSize: 11 }} onClick={props.onSave} disabled={props.saving || !props.dirty}>
              {props.saving ? t("editor.saving") : t("editor.save")}
            </button>
          )}
          {props.onFocusFileGraph && isGraphSourceFile(props.path) && !props.overGraph && (
            <button className="ae-btn" style={{ padding: "3px 7px", fontSize: 11 }} onClick={() => props.onFocusFileGraph?.(props.path)}>{t("editor.graphBtn")}</button>
          )}
          {props.onInjectSelection && (
            <button className="ae-btn" style={{ padding: "3px 7px", fontSize: 11 }} title={t("editor.injectTip")} onClick={() => viewRef.current && injectCurrentSelection(viewRef.current)}>{t("editor.injectBtn")}</button>
          )}
          {props.preview?.actions}
          {props.canPin && props.onTogglePin && (
            <button
              className={`ae-btn ${props.pinned ? "active" : ""}`}
              style={{ padding: "3px 7px", fontSize: 11 }}
              title={props.pinned ? t("editor.unpinTip") : t("editor.pinTip")}
              onClick={props.onTogglePin}
            >
              {props.pinned ? t("editor.pinned") : t("editor.pin")}
            </button>
          )}
          {props.onClose && (
            <button className="ae-icon-btn" onClick={props.onClose} title={t("editor.closeTip")}>
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8"><path d="M18 6 6 18M6 6l12 12" /></svg>
            </button>
          )}
        </div>
      </div>

      {recent.length > 1 && (
        <div className="ae-recent-bar">
          {recent.map((rel) => (
            <button key={rel} className={`ae-recent-pill ${rel === props.path ? "active" : ""}`} onClick={() => props.onSwitchRecent?.(rel)} title={rel}>
              {props.dirtyPaths?.includes(rel) && <span className="ae-draft-mark" title={t("editor.unsaved")}>● </span>}
              {rel.split("/").pop()}
            </button>
          ))}
        </div>
      )}

      {props.conflict && (
        <div className="ae-draft-warning" role="status">
          <span>{t("draft.external")}</span>
          <button className="ae-btn" type="button" onClick={props.onCompare}>{t("draft.compare")}</button>
        </div>
      )}

      {props.readOnlyReason && (
        <div style={{ padding: "6px 12px", background: "var(--amber-soft)", color: "#92400e", fontSize: 11.5, borderBottom: "1px solid var(--line)" }}>
          {props.readOnlyReason}
          {props.onSwitchToSource && (
            <button className="ae-btn" style={{ marginLeft: 8 }} onClick={props.onSwitchToSource}>
              {t("term.linkSwitch")}
            </button>
          )}
        </div>
      )}

      {ambiguousTargets.length > 1 && (
        <div style={{ padding: "6px 10px", background: "var(--paper)", borderBottom: "1px solid var(--line)", display: "flex", flexWrap: "wrap", gap: 4, alignItems: "center", fontSize: 11 }}>
          <span style={{ color: "var(--ink-2)" }}>{t("editor.selectDef")}</span>
          {ambiguousTargets.map((t) => (
            <button key={t.id} className="ae-btn mono" style={{ padding: "2px 6px", fontSize: 10.5 }} onClick={() => { setAmbiguousTargets([]); props.onJumpToSymbol?.(t); }}>
              {t.label} ({t.file})
            </button>
          ))}
          <button className="ae-icon-btn" onClick={() => setAmbiguousTargets([])}>✕</button>
        </div>
      )}

      {conflictBlocks.length > 0 && !props.readOnly && (
        <div style={{ padding: "6px 10px", background: "var(--amber-soft)", borderBottom: "1px solid var(--line)", display: "flex", flexDirection: "column", gap: 4, fontSize: 11 }}>
          <div style={{ fontWeight: 600, color: "#92400e" }}>{t("git.conflictBanner", { count: conflictBlocks.length })}</div>
          {conflictBlocks.slice(0, 3).map((b) => (
            <div key={b.blockId} style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6, flexWrap: "wrap" }}>
              <span className="mono" style={{ color: "var(--ink-1)" }}>#{b.blockId} L{b.startLine}-L{b.endLine}</span>
              <div style={{ display: "flex", gap: 4 }}>
                <button className="ae-btn" style={{ padding: "2px 7px", fontSize: 10.5 }} onClick={() => resolveConflict(b, "ours")}>{t("git.keepCurrent")}</button>
                <button className="ae-btn" style={{ padding: "2px 7px", fontSize: 10.5 }} onClick={() => resolveConflict(b, "theirs")}>{t("git.acceptIncoming")}</button>
                <button className="ae-btn" style={{ padding: "2px 7px", fontSize: 10.5 }} onClick={() => resolveConflict(b, "both")}>{t("git.keepBoth")}</button>
              </div>
            </div>
          ))}
        </div>
      )}

      <GitDiffToolbar
        diffFile={props.gitDiff ?? null}
        gitStatus={props.gitStatus}
        hunkCount={diffHighlights.hunkStarts.length}
        activeHunkIdx={Math.min(activeHunkIdx, Math.max(0, diffHighlights.hunkStarts.length - 1))}
        viewMode={viewMode}
        onChangeViewMode={setViewMode}
        onJumpHunk={jumpHunk}
        onBackToGit={props.onBackToGit}
      />

      {noteRange !== null && props.onAddReviewNote && (
        <div style={{ padding: "6px 10px", background: "var(--blue-soft)", borderBottom: "1px solid var(--line)", display: "flex", gap: 6, alignItems: "center", flexShrink: 0 }}>
          <code style={{ fontSize: 11 }}>{formatLineRange(noteRange.startLine, noteRange.endLine)}</code>
          <input
            autoFocus
            className="ae-input"
            style={{ flex: 1, fontSize: 11.5, padding: "3px 8px" }}
            value={noteDraft}
            onChange={(e) => setNoteDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.nativeEvent.isComposing && noteDraft.trim()) {
                props.onAddReviewNote?.(props.path, noteRange, noteDraft.trim());
                setNoteDraft("");
                setNoteRange(null);
              } else if (e.key === "Escape") {
                setNoteRange(null);
              }
            }}
            placeholder={t("review.addNotePlaceholder", { range: formatLineRange(noteRange.startLine, noteRange.endLine) })}
          />
          <button
            className="ae-btn primary"
            style={{ padding: "2px 8px", fontSize: 11 }}
            disabled={!noteDraft.trim()}
            onClick={() => {
              if (!noteDraft.trim()) return;
              props.onAddReviewNote?.(props.path, noteRange, noteDraft.trim());
              setNoteDraft("");
              setNoteRange(null);
            }}
          >
            {t("review.saveNote")}
          </button>
          <button className="ae-icon-btn" onClick={() => setNoteRange(null)}>✕</button>
        </div>
      )}

      {(props.reviewNotes?.length ?? 0) > 0 && (
        <div style={{ padding: "5px 10px", background: "var(--paper)", borderBottom: "1px solid var(--line)", display: "flex", flexDirection: "column", gap: 4, flexShrink: 0, maxHeight: "30%", overflowY: "auto" }}>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6, flexWrap: "wrap" }}>
            <span style={{ fontSize: 11, fontWeight: 600, color: "var(--blue)" }}>
              {t("review.notesTitle", { count: props.reviewNotes!.length })}
            </span>
            {props.reviewNoteActions}
          </div>
          {props.reviewNotes!
            .filter((n) => n.relativePath === props.path)
            .map((n) => (
              <div key={n.id} style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 11, flexWrap: "wrap", flexShrink: 0 }}>
                <button type="button" className="ae-hud-chip" onClick={() => {
                  setViewMode("source");
                  window.requestAnimationFrame(() => jumpToLine(n.issue?.suggestedLine ?? n.startLine, n.endLine - n.startLine + 1));
                }}>
                  {formatLineRange(n.startLine, n.endLine)}
                  {n.issue?.suggestedLine && n.issue.suggestedLine !== n.startLine && ` → L${n.issue.suggestedLine}?`}
                </button>
                <span title={n.comment} style={{ flex: 1, minWidth: 50, color: "var(--ink-0)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{n.comment}</span>
                <button className="ae-icon-btn" style={{ width: 18, height: 18 }} onClick={() => props.onRemoveReviewNote?.(n.id)}>✕</button>
                {n.issue && <div className="ae-note-check">
                  <strong>{t(n.issue.reason === "missing" ? "review.missing" : n.issue.reason === "draft" ? "review.draft" : "review.changed")}</strong>
                  {n.issue.reason === "changed" && viewMode === "source" && props.onRebindReviewNote &&
                    <button type="button" className="ae-hud-chip" onClick={() => {
                      const view = viewRef.current;
                      if (view) props.onRebindReviewNote?.(n.id, noteAnchor(view.state.doc.toString(), selectedLines.start, selectedLines.end));
                    }}>{t("review.rebind", { range: formatLineRange(selectedLines.start, selectedLines.end) })}</button>}
                  <details><summary>{t("review.original")}</summary><pre>{n.excerpt}</pre></details>
                </div>}
              </div>
            ))}
        </div>
      )}

      {viewMode === "diff" && (props.gitDiff?.hunks.length || props.gitStatus === "U" || props.gitStatus === "A" || props.gitStatus === "?") && (
        <SideBySideDiffViewer
          currentText={props.text}
          diffFile={props.gitDiff ?? null}
          gitStatus={props.gitStatus}
          activeHunkIdx={Math.min(activeHunkIdx, Math.max(0, diffHighlights.hunkStarts.length - 1))}
          scrollTrigger={scrollTrigger}
          onRequestAddNote={props.onAddReviewNote ? (s, e) => { setNoteRange(noteAnchor(props.text, s, e, props.gitDiff)); setNoteDraft(""); } : undefined}
          onContextMenuLine={(x, y, s, e) => {
            setCtxMenu({
              x: Math.min(x, window.innerWidth - 230),
              y: Math.min(y, window.innerHeight - 140),
              startLine: s,
              endLine: e,
              fromDiff: true,
              anchor: noteAnchor(props.text, s, e, props.gitDiff),
            });
          }}
          onJumpToLine={(ln) => {
            setViewMode("source");
            window.requestAnimationFrame(() => jumpToLine(ln));
          }}
        />
      )}

      {props.preview?.content ?? <div
        ref={hostRef}
        className="ae-cm-wrap"
        style={{ display: viewMode === "diff" && (props.gitDiff?.hunks.length || props.gitStatus === "U" || props.gitStatus === "A" || props.gitStatus === "?") ? "none" : undefined }}
      />}

      <div className="ae-drawer-foot" style={{ fontSize: 10.5, gap: 8 }}>
        <span className="mono" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", flex: 1 }}>
          {props.saveStatus || (props.preview?.content ? props.path : `${props.path} · L${cursorLine}${props.onJumpToSymbol && isGraphSourceFile(props.path) ? ` · ${t("editor.gotoDefHint")}` : ""}`)}
        </span>
        {blame && (
          <button
            className="ae-blame-chip"
            title={blame.uncommitted ? t("git.blameUncommitted") : `${blame.shortHash} · ${blame.author} · ${blame.summary}`}
            onClick={() => {
              if (!blame.uncommitted) props.onOpenCommitHistory?.(blame.shortHash);
            }}
          >
            ⎇ {blame.uncommitted ? t("git.blameUncommitted") : `${blame.author} · ${blame.summary}`}
          </button>
        )}
      </div>

      {ctxMenu &&
        createPortal(
          <div
            className="ae-ctx-menu"
            style={{ left: ctxMenu.x, top: ctxMenu.y }}
            onMouseDown={(e) => e.stopPropagation()}
          >
            {props.onAddReviewNote && (
              <button
                className="ae-ctx-item"
                onClick={() => {
                  setNoteRange(ctxMenu.anchor ?? noteAnchor(props.text, ctxMenu.startLine, ctxMenu.endLine));
                  setNoteDraft("");
                  setCtxMenu(null);
                }}
              >
                {t("review.ctxAddNote", { range: formatLineRange(ctxMenu.startLine, ctxMenu.endLine) })}
              </button>
            )}
            {props.onInjectSelection && (
              <button
                className="ae-ctx-item"
                onClick={() => {
                  const range = formatLineRange(ctxMenu.startLine, ctxMenu.endLine);
                  props.onInjectSelection?.(`@${props.path}:${range}`);
                  setCtxMenu(null);
                }}
              >
                {t("review.ctxInjectTerm", { range: formatLineRange(ctxMenu.startLine, ctxMenu.endLine) })}
              </button>
            )}
            {!ctxMenu.fromDiff && ctxMenu.posUtf16 !== undefined && props.onEndpointAtSource && isGraphSourceFile(props.path) && (
              <button className="ae-ctx-item" onClick={() => {
                props.onEndpointAtSource?.(toSourceOffset(props.text, ctxMenu.posUtf16!));
                setCtxMenu(null);
              }}>{t("sourceApi.open")}</button>
            )}
            {ctxMenu.historyTarget && props.onOpenFunctionHistory && (
              <button className="ae-ctx-item" onClick={() => {
                props.onOpenFunctionHistory?.(ctxMenu.historyTarget!);
                setCtxMenu(null);
              }}>{t("functionHistory.title")}</button>
            )}
            {ctxMenu.fromDiff ? (
              <button
                className="ae-ctx-item"
                onClick={() => {
                  const target = ctxMenu.startLine;
                  setCtxMenu(null);
                  setViewMode("source");
                  window.requestAnimationFrame(() => jumpToLine(target));
                }}
              >
                {t("review.ctxJumpEdit", { range: formatLineRange(ctxMenu.startLine, ctxMenu.endLine) })}
              </button>
            ) : (
              isGraphSourceFile(props.path) &&
              ctxMenu.posUtf16 !== undefined && (
                <button
                  className="ae-ctx-item"
                  onClick={() => {
                    const pos = ctxMenu.posUtf16!;
                    setCtxMenu(null);
                    if (viewRef.current) void triggerGoToDef(viewRef.current, pos);
                  }}
                >
                  {t("review.ctxGotoDef")}
                </button>
              )
            )}
          </div>,
          document.body,
        )}
    </div>
  );
}
