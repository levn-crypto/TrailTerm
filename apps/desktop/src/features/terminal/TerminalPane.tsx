import { createPortal } from "react-dom";
import { useEffect, useRef, useState, type CSSProperties } from "react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon } from "@xterm/addon-search";
import { WebLinksAddon } from "@xterm/addon-web-links";
import "@xterm/xterm/css/xterm.css";
import {
  ptyInjectText,
  ptyResize,
  ptyWrite,
  type TerminalFileLink,
  saveClipboardImageTemp,
  saveClipboardTextTemp,
} from "../../bridge/pty";
import {
  linksOnRow,
  trackDirectories,
  getXtermTheme,
  imageBlobToPngBase64,
  loadTerminalThemeKind,
  type TerminalThemeKind,
} from "./terminalLinks";
import { useI18n } from "../../i18n";
import { TerminalMessageDirectory } from "./TerminalMessageDirectory";
import { decideTerminalPaste, formatTerminalPaste } from "./terminalPaste";
import { useTerminalTimeline } from "./useTerminalTimeline";

export interface TerminalPaneHandle {
  writeOutput: (chunk: string) => void;
  focus: () => void;
  fit: () => void;
  openSearch: () => void;
  getSelection: () => string;
}

export interface TerminalPaneProps {
  reviewWorkspaceId?: string;
  onSwitchReviewWorkspace?: () => void;
  sessionId: string;
  cwd: string;
  shell?: string;
  activeAgent?: string | null;
  visible: boolean;
  active: boolean;
  splitMode: boolean;
  paneStyle?: CSSProperties;
  canSplitMore?: boolean;
  onSplitRight?: () => void;
  onSplitDown?: () => void;
  onRemoveFromSplit?: () => void;
  onClosePane?: () => void;
  contextPlugins?: { id: string; label: string }[];
  onLaunchPlugin?: (pluginId: string) => void;
  title: string;
  onActivate: () => void;
  onRegisterHandle: (sessionId: string, handle: TerminalPaneHandle | null) => void;
  onOpenFileAtLine: (link: TerminalFileLink) => void;
  onTraceSelection: (sessionId: string, selection: string) => void;
  onNotify: (msg: string) => void;
}

export function TerminalPane(props: TerminalPaneProps) {
  const { t } = useI18n();
  const hostRef = useRef<HTMLDivElement | null>(null);
  const termRef = useRef<Terminal | null>(null);
  const visibleRef = useRef(props.visible);
  visibleRef.current = props.visible;
  const flushWriteRef = useRef<(() => void) | null>(null);
  const [menu, setMenu] = useState<{ x: number; y: number; text: string } | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);

  function pasteTextToPty(txt: string, forceRaw: boolean) {
    const term = termRef.current;
    if (!term || !txt || timelineRef.current.review?.mode === "record") return;
    const plan = decideTerminalPaste({
      text: txt,
      bracketedPasteMode: term.modes.bracketedPasteMode,
      activeAgent: activeAgentRef.current,
      shell: shellRef.current,
      forceRaw,
    });
    if (plan.mode === "temp_file") {
      void saveClipboardTextTemp(txt)
        .then((quotedPath) => ptyInjectText(props.sessionId, `${quotedPath} `))
        .then(() => {
          timelineRef.current.observePaste(txt.slice(0, 256));
          notifyRef.current(tRef.current("term.pastedBigText", { count: txt.length }));
        })
        .catch(() => {
          timelineRef.current.observePaste(txt);
          void ptyWrite(props.sessionId, formatTerminalPaste(txt, term.modes.bracketedPasteMode));
        });
    } else if (plan.mode === "native_ctrl_v") {
      timelineRef.current.observePaste(txt.slice(0, 256));
      void ptyWrite(props.sessionId, "\x16");
    } else {
      timelineRef.current.observePaste(txt);
      void ptyWrite(props.sessionId, plan.payload);
    }
  }

  async function pasteFromClipboard(forceRaw: boolean) {
    if (timelineRef.current.review?.mode === "record") return;
    if (!forceRaw && navigator.clipboard?.read) {
      try {
        const clipItems = await navigator.clipboard.read();
        for (const ci of clipItems) {
          const imgType = ci.types.find((ty) => ty.startsWith("image/"));
          if (imgType) {
            const blob = await ci.getType(imgType);
            const b64 = await imageBlobToPngBase64(blob);
            const quotedPath = await saveClipboardImageTemp(b64);
            const safe = await ptyInjectText(props.sessionId, `${quotedPath} `);
            notifyRef.current(tRef.current("term.pastedImg", { path: safe }));
            return;
          }
        }
      } catch {
        // fall back to readText
      }
    }
    try {
      const txt = await navigator.clipboard.readText();
      if (txt) pasteTextToPty(txt, forceRaw);
    } catch {
      // ignore clipboard permission denial
    }
  }
  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    const outside = (e: PointerEvent) => {
      if (!menuRef.current?.contains(e.target as Node)) close();
    };
    const escape = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      close();
      termRef.current?.focus();
    };
    if (!props.visible) close();
    window.addEventListener("pointerdown", outside, true);
    window.addEventListener("keydown", escape, true);
    window.addEventListener("blur", close);
    window.addEventListener("resize", close);
    return () => {
      window.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("keydown", escape, true);
      window.removeEventListener("blur", close);
      window.removeEventListener("resize", close);
    };
  }, [menu, props.visible]);
  const timeline = useTerminalTimeline(props.sessionId, props.cwd, props.visible, termRef);
  const timelineRef = useRef(timeline);
  timelineRef.current = timeline;
  const fitRef = useRef<FitAddon | null>(null);
  const searchRef = useRef<SearchAddon | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);

  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [useRegex, setUseRegex] = useState(false);
  const [dragOver, setDragOver] = useState(false);
  const [termTheme, setTermTheme] = useState<TerminalThemeKind>(() => loadTerminalThemeKind());

  const openFileRef = useRef(props.onOpenFileAtLine);
  const notifyRef = useRef(props.onNotify);
  const activeAgentRef = useRef<string | null>(props.activeAgent ?? null);
  const shellRef = useRef<string>(props.shell ?? "");
  openFileRef.current = props.onOpenFileAtLine;
  notifyRef.current = props.onNotify;
  activeAgentRef.current = props.activeAgent ?? null;
  shellRef.current = props.shell ?? "";
  const tRef = useRef(t);
  tRef.current = t;

  function syncSize() {
    const fit = fitRef.current;
    const term = termRef.current;
    const el = hostRef.current;
    if (!fit || !term || !el) return;
    const rect = el.getBoundingClientRect();
    if (rect.width < 40 || rect.height < 40) return;
    try {
      fit.fit();
      void ptyResize(props.sessionId, term.cols, term.rows);
    } catch {
      // ignore transient resize error
    }
  }

  useEffect(() => {
    const el = hostRef.current;
    if (!el) return;

    const term = new Terminal({
      fontFamily: '"JetBrains Mono", "Cascadia Code", "SF Mono", Consolas, monospace',
      fontSize: 13,
      lineHeight: 1.42,
      cursorBlink: true,
      cursorStyle: "bar",
      scrollback: 2000,
      minimumContrastRatio: 4.5,
      theme: getXtermTheme(loadTerminalThemeKind()),
      allowProposedApi: true,
    });
    const fitAddon = new FitAddon();
    const searchAddon = new SearchAddon();
    const webLinksAddon = new WebLinksAddon();
    term.loadAddon(fitAddon);
    term.loadAddon(searchAddon);
    term.loadAddon(webLinksAddon);
    term.open(el);
    termRef.current = term;
    fitRef.current = fitAddon;
    searchRef.current = searchAddon;

    const dataDisp = term.onData((data) => {
      if (timelineRef.current.review?.mode !== "record") timelineRef.current.observeInput(data);
      void ptyWrite(props.sessionId, data);
    });
    const timelineDisp = term.onWriteParsed(() => timelineRef.current.checkTerminalPosition());

    term.attachCustomKeyEventHandler((ev) => {
      if (ev.type !== "keydown") return true;
      const mod = ev.ctrlKey || ev.metaKey;
      if (mod && !ev.shiftKey && ev.key.toLowerCase() === "f") {
        ev.preventDefault();
        setSearchOpen(true);
        window.setTimeout(() => searchInputRef.current?.focus(), 20);
        return false;
      }
      if (mod && ev.shiftKey && ev.key.toLowerCase() === "f") {
        return false; // let global drawer search shortcut handle Ctrl+Shift+F
      }
      if (mod && !ev.shiftKey && ev.key.toLowerCase() === "p") {
        return false; // let global Quick Open (Ctrl+P) modal handle it
      }
      if (ev.altKey && (ev.key === "ArrowLeft" || ev.key === "ArrowRight")) {
        return false;
      }
      if (mod && ev.key.toLowerCase() === "c") {
        if (!term.hasSelection()) return !ev.shiftKey; // Ctrl+C still interrupts the running command.
        const selection = term.getSelection();
        if (!ev.shiftKey) term.clearSelection();
        void navigator.clipboard.writeText(selection).then(() => {
          if (ev.shiftKey) notifyRef.current(tRef.current("term.copiedSel"));
        }, () => notifyRef.current(tRef.current("trace.copyFailed")));
        return false;
      }
      if (mod && ev.key.toLowerCase() === "v") {
        if (ev.shiftKey) {
          ev.preventDefault();
          void navigator.clipboard.readText().then((txt) => {
            if (!txt || timelineRef.current.review?.mode === "record") return;
            timelineRef.current.observePaste(txt);
            void ptyWrite(props.sessionId, formatTerminalPaste(txt, term.modes.bracketedPasteMode));
          }).catch(() => {});
          return false;
        }
        return false; // handled by native paste listener (supports text + PNG screenshot)
      }
      return true;
    });

    const directories = trackDirectories(term);
    const linkDisp = term.registerLinkProvider({
      provideLinks(bufferLineNumber, callback) {
        const matches = linksOnRow(term.buffer.active, bufferLineNumber - 1, term.cols);
        callback(matches.map(m => ({
          range: m.range,
          text: m.text,
          activate(event) {
            if (!event.ctrlKey && !event.metaKey) return;
            openFileRef.current({
              sessionId: props.sessionId, rawPath: m.rawPath,
              cwdHint: directories.at(m.range.start.y - 1), line: m.line,
            });
          },
        })));
      },
    });

    const onPaste = (ev: ClipboardEvent) => {
      if (timelineRef.current.review?.mode === "record") return;
      const items = ev.clipboardData?.items;
      if (items) {
        for (const item of Array.from(items)) {
          if (item.type.startsWith("image/")) {
            const blob = item.getAsFile();
            if (!blob) continue;
            ev.preventDefault();
            ev.stopPropagation();
            void imageBlobToPngBase64(blob)
              .then((b64) => saveClipboardImageTemp(b64))
              .then((quotedPath) => ptyInjectText(props.sessionId, `${quotedPath} `))
              .then((safe) => notifyRef.current(tRef.current("term.pastedImg", { path: safe })))
              .catch((err) => notifyRef.current(err instanceof Error ? err.message : String(err)));
            return;
          }
        }
      }
      const txt = ev.clipboardData?.getData("text/plain");
      if (txt) {
        ev.preventDefault();
        ev.stopPropagation();
        pasteTextToPty(txt, false);
      }
    };
    el.addEventListener("paste", onPaste, true);

    let disposed = false;
    let raf = 0;
    let writeRaf = 0;
    let writeBuf = "";
    const MAX_HIDDEN_WRITE_BUF = 262_144;
    const flushWrite = () => {
      writeRaf = 0;
      if (disposed || !writeBuf) return;
      const chunk = writeBuf;
      writeBuf = "";
      term.write(chunk);
    };
    flushWriteRef.current = flushWrite;
    const ro = new ResizeObserver(() => {
      if (!visibleRef.current) return;
      if (raf) cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => syncSize());
    });
    ro.observe(el);
    requestAnimationFrame(() => syncSize());
    void document.fonts?.ready.then(() => {
      if (!disposed) syncSize();
    });

    props.onRegisterHandle(props.sessionId, {
      writeOutput: (chunk) => {
        if (!chunk) return;
        writeBuf += chunk;
        if (!visibleRef.current) {
          // Hidden background terminal: keep bounded tail without waking RAF/xterm layout.
          if (writeBuf.length > MAX_HIDDEN_WRITE_BUF) {
            writeBuf = writeBuf.slice(-MAX_HIDDEN_WRITE_BUF);
          }
          return;
        }
        if (writeBuf.length >= 65_536) {
          if (writeRaf) cancelAnimationFrame(writeRaf);
          flushWrite();
        } else if (!writeRaf) {
          writeRaf = requestAnimationFrame(flushWrite);
        }
      },
      focus: () => {
        if (timelineRef.current.review?.mode !== "record") term.focus();
      },
      fit: () => syncSize(),
      openSearch: () => {
        setSearchOpen(true);
        window.setTimeout(() => searchInputRef.current?.focus(), 20);
      },
      getSelection: () => term.getSelection(),
    });

    return () => {
      disposed = true;
      flushWriteRef.current = null;
      props.onRegisterHandle(props.sessionId, null);
      if (raf) cancelAnimationFrame(raf);
      if (writeRaf) cancelAnimationFrame(writeRaf);
      writeBuf = "";
      ro.disconnect();
      el.removeEventListener("paste", onPaste, true);
      dataDisp.dispose();
      timelineDisp.dispose();
      linkDisp.dispose();
      directories.dispose();
      term.dispose();
      termRef.current = null;
      fitRef.current = null;
      searchRef.current = null;
    };
  }, [props.sessionId]);

  useEffect(() => {
    visibleRef.current = props.visible;
    if (!props.visible) return;
    flushWriteRef.current?.();
    const id = requestAnimationFrame(syncSize);
    return () => cancelAnimationFrame(id);
  }, [props.visible, props.splitMode]);

  useEffect(() => {
    if (!props.visible || !props.active) return;
    const id = requestAnimationFrame(() => {
      if (timelineRef.current.review?.mode === "record" || document.activeElement === searchInputRef.current) return;
      if (!hostRef.current?.contains(document.activeElement)) termRef.current?.focus();
    });
    return () => cancelAnimationFrame(id);
  }, [props.visible, props.active, props.splitMode]);

  useEffect(() => {
    const onTheme = (ev: Event) => {
      const next = ((ev as CustomEvent<TerminalThemeKind>).detail === "dark" ? "dark" : "daylight") as TerminalThemeKind;
      setTermTheme(next);
      if (termRef.current) {
        termRef.current.options.theme = getXtermTheme(next);
      }
    };
    window.addEventListener("ae-term-theme-changed", onTheme);
    return () => window.removeEventListener("ae-term-theme-changed", onTheme);
  }, []);

  function runSearch(direction: "next" | "prev") {
    const addon = searchRef.current;
    if (!addon || !searchQuery) return;
    const opts = { caseSensitive, regex: useRegex, incremental: false };
    const found = direction === "next" ? addon.findNext(searchQuery, opts) : addon.findPrevious(searchQuery, opts);
    if (!found) notifyRef.current(tRef.current("term.noMatch", { query: searchQuery }));
  }

  function handleDrop(e: React.DragEvent<HTMLDivElement>) {
    e.preventDefault();
    setDragOver(false);
    const files = Array.from(e.dataTransfer.files);
    if (files.length === 0) return;
    const names = files
      .map((f) => {
        const raw = (f as File & { path?: string }).path || f.name;
        return /\s/.test(raw) ? `'${raw.replace(/'/g, "''")}'` : raw;
      })
      .join(" ");
    if (names) {
      void ptyInjectText(props.sessionId, `${names} `).then(() => {
        notifyRef.current(tRef.current("term.droppedFiles", { count: files.length }));
        termRef.current?.focus();
      });
    }
  }

  return (
    <div
      className={`ae-term-pane theme-${termTheme} ${props.active && props.splitMode ? "split-active" : ""} ${dragOver ? "drag-over" : ""}`}
      style={props.paneStyle ?? { display: props.visible ? "flex" : "none" }}
      onMouseDown={props.onActivate}
      onContextMenuCapture={e => {
        if (!hostRef.current?.contains(e.target as Node)) return;
        e.preventDefault();
        e.stopPropagation();
        const text = termRef.current?.getSelection() ?? "";
        const pluginExtra = props.contextPlugins?.length ? props.contextPlugins.length * 30 + 10 : 0;
        const estHeight = (text.trim() ? 270 : 250) + pluginExtra;
        setMenu({
          x: Math.max(8, Math.min(e.clientX, window.innerWidth - 224)),
          y: Math.max(8, Math.min(e.clientY, window.innerHeight - estHeight)),
          text,
        });
      }}
      onFocusCapture={e => {
        if (hostRef.current?.contains(e.target) || e.target === searchInputRef.current) props.onActivate();
      }}
      onDragOver={(e) => { e.preventDefault(); setDragOver(true); }}
      onDragLeave={() => setDragOver(false)}
      onDrop={handleDrop}
    >
      {menu && createPortal(
        <div ref={menuRef} className="ae-ctx-menu" style={{ left: menu.x, top: menu.y }}>
          {menu.text.trim() && (
            <button type="button" autoFocus className="ae-ctx-item" onClick={() => {
              const sel = menu.text;
              setMenu(null);
              termRef.current?.clearSelection();
              void navigator.clipboard.writeText(sel).then(
                () => props.onNotify(t("term.copiedSel")), () => props.onNotify(t("trace.copyFailed")));
              termRef.current?.focus();
            }}>
              <span>{t("trace.copy")}</span>
              <span className="ae-ctx-kbd">Ctrl+C</span>
            </button>
          )}
          <button type="button" autoFocus={!menu.text.trim()} className="ae-ctx-item" onClick={() => {
            setMenu(null);
            void pasteFromClipboard(false).finally(() => termRef.current?.focus());
          }}>
            <span>{t("term.ctxPaste")}</span>
            <span className="ae-ctx-kbd">Ctrl+V</span>
          </button>
          {!menu.text.trim() && (
            <button type="button" className="ae-ctx-item" onClick={() => {
              setMenu(null);
              void pasteFromClipboard(true).finally(() => termRef.current?.focus());
            }}>
              <span>{t("term.ctxPasteRaw")}</span>
              <span className="ae-ctx-kbd">Ctrl+Shift+V</span>
            </button>
          )}
          {menu.text.trim() && (
            <button type="button" className="ae-ctx-item" onClick={() => {
              const sel = menu.text;
              setMenu(null);
              props.onTraceSelection(props.sessionId, sel);
            }}>
              <span>{t("trace.selection")}</span>
            </button>
          )}
          <div className="ae-ctx-sep" />
          <button type="button" className="ae-ctx-item" onClick={() => {
            setMenu(null);
            setSearchOpen(true);
            window.setTimeout(() => searchInputRef.current?.focus(), 20);
          }}>
            <span>{t("term.ctxSearch")}</span>
            <span className="ae-ctx-kbd">Ctrl+F</span>
          </button>
          <button type="button" className="ae-ctx-item" onClick={() => {
            setMenu(null);
            termRef.current?.selectAll();
            termRef.current?.focus();
          }}>
            <span>{t("term.ctxSelectAll")}</span>
          </button>
          <button type="button" className="ae-ctx-item" onClick={() => {
            setMenu(null);
            termRef.current?.clear();
            termRef.current?.focus();
          }}>
            <span>{t("term.ctxClear")}</span>
          </button>
          {(props.onSplitRight || props.onSplitDown) && props.canSplitMore && (
            <>
              <div className="ae-ctx-sep" />
              {props.onSplitRight && (
                <button type="button" className="ae-ctx-item" onClick={() => { setMenu(null); props.onSplitRight?.(); }}>
                  <span>{t("term.splitRight")}</span>
                </button>
              )}
              {props.onSplitDown && (
                <button type="button" className="ae-ctx-item" onClick={() => { setMenu(null); props.onSplitDown?.(); }}>
                  <span>{t("term.splitDown")}</span>
                </button>
              )}
            </>
          )}
          {props.contextPlugins && props.contextPlugins.length > 0 && props.onLaunchPlugin && (
            <>
              <div className="ae-ctx-sep" />
              {props.contextPlugins.map((pl) => (
                <button
                  key={pl.id}
                  type="button"
                  className="ae-ctx-item"
                  onClick={() => {
                    setMenu(null);
                    props.onLaunchPlugin?.(pl.id);
                  }}
                >
                  <span>{pl.label}</span>
                  <span className="ae-ctx-kbd">{t("plugins.ctxSplitBadge")}</span>
                </button>
              ))}
            </>
          )}
        </div>, document.body)}
      {props.splitMode && (
        <div className="ae-term-split-bar">
          <span className="mono ae-term-split-title" title={props.cwd}>{props.title}</span>
          <span className="ae-term-split-acts">
            {props.active && <span className="ae-pill accent" style={{ fontSize: 9.5, padding: "0 5px", marginRight: 2 }}>{t("term.activeTarget")}</span>}
            {props.onSplitRight && (
              <button
                type="button"
                className="ae-mini-act"
                disabled={!props.canSplitMore}
                title={t("term.splitRight")}
                aria-label={t("term.splitRight")}
                onClick={(e) => { e.stopPropagation(); props.onSplitRight?.(); }}
              >
                <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
                  <rect x="2" y="2.5" width="12" height="11" rx="1.5" /><path d="M8 2.5v11" />
                </svg>
              </button>
            )}
            {props.onSplitDown && (
              <button
                type="button"
                className="ae-mini-act"
                disabled={!props.canSplitMore}
                title={t("term.splitDown")}
                aria-label={t("term.splitDown")}
                onClick={(e) => { e.stopPropagation(); props.onSplitDown?.(); }}
              >
                <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
                  <rect x="2" y="2.5" width="12" height="11" rx="1.5" /><path d="M2 8h12" />
                </svg>
              </button>
            )}
            {props.onRemoveFromSplit && (
              <button
                type="button"
                className="ae-mini-act"
                title={t("term.detachPaneTip")}
                aria-label={t("term.detachPaneTip")}
                onClick={(e) => { e.stopPropagation(); props.onRemoveFromSplit?.(); }}
              >
                <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
                  <path d="M3.5 8h9" />
                </svg>
              </button>
            )}
            {props.onClosePane && (
              <button
                type="button"
                className="ae-mini-act"
                title={t("term.closeTabTip")}
                aria-label={t("term.closeTabTip")}
                onClick={(e) => { e.stopPropagation(); props.onClosePane?.(); }}
              >
                <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
                  <path d="M4.5 4.5l7 7M11.5 4.5l-7 7" />
                </svg>
              </button>
            )}
          </span>
        </div>
      )}

      {searchOpen && (
        <div className="ae-term-search ae-hud" onClick={(e) => e.stopPropagation()}>
          <input
            ref={searchInputRef}
            className="ae-input mono"
            style={{ width: 170, padding: "3px 7px", fontSize: 11.5 }}
            value={searchQuery}
            onChange={(e) => {
              setSearchQuery(e.target.value);
              if (e.target.value) searchRef.current?.findNext(e.target.value, { caseSensitive, regex: useRegex, incremental: true });
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") { e.preventDefault(); runSearch(e.shiftKey ? "prev" : "next"); }
              else if (e.key === "Escape") { e.preventDefault(); setSearchOpen(false); termRef.current?.focus(); }
            }}
            placeholder={t("term.searchPlaceholder")}
          />
          <button className={`ae-icon-btn ${caseSensitive ? "active" : ""}`} title={t("term.caseSensitive")} onClick={() => setCaseSensitive((v) => !v)}>Aa</button>
          <button className={`ae-icon-btn ${useRegex ? "active" : ""}`} title={t("term.regex")} onClick={() => setUseRegex((v) => !v)}>.*</button>
          <button className="ae-icon-btn" title={t("term.prevMatch")} onClick={() => runSearch("prev")}>↑</button>
          <button className="ae-icon-btn" title={t("term.nextMatch")} onClick={() => runSearch("next")}>↓</button>
          <button className="ae-icon-btn" title={`${t("common.close")} (Esc)`} onClick={() => { setSearchOpen(false); termRef.current?.focus(); }}>✕</button>
        </div>
      )}

      <div className="ae-terminal-viewport">
        <div ref={hostRef} className="ae-xterm-host" inert={timeline.review?.mode === "record"} />
        <TerminalMessageDirectory
          reviewWorkspaceId={props.reviewWorkspaceId}
          reviewRoot={props.cwd}
          onSwitchReviewWorkspace={props.onSwitchReviewWorkspace}
          onReviewClose={() => {
            if (props.active && timeline.review?.mode !== "record") termRef.current?.focus();
          }}
          visible={props.visible}
          entries={timeline.entries}
          review={timeline.review}
          onJump={timeline.jump}
          resumeChoices={timeline.resumeChoices}
          resumeError={timeline.resumeError}
          bindingResume={timeline.bindingResume}
          onBindResume={timeline.bindResume}
          onReturnLive={() => {
            props.onActivate();
            timeline.returnLive(true);
          }}
        />
      </div>
    </div>
  );
}
