import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { quickOpenQuery, type QuickOpenItemDto } from "../bridge/searchGit";
import { useI18n } from "../i18n";
import { isGraphSourceFile } from "../features/editor/sourceLanguage";

interface Props {
  rootPath: string;
  open: boolean;
  onClose: () => void;
  onOpenInSource: (item: QuickOpenItemDto) => void;
  onFocusInGraph: (item: QuickOpenItemDto) => void;
}

export function QuickOpenModal({ open, rootPath, onClose, onOpenInSource, onFocusInGraph }: Props) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [failed, setFailed] = useState(false);
  const [retry, setRetry] = useState(0);
  const [items, setItems] = useState<QuickOpenItemDto[]>([]);
  const [elapsedMs, setElapsedMs] = useState(0);
  const [loading, setLoading] = useState(false);
  const [selectedIdx, setSelectedIdx] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const reqSeqRef = useRef(0);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setSelectedIdx(0);
    const id = window.setTimeout(() => inputRef.current?.focus(), 10);
    return () => window.clearTimeout(id);
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const seq = ++reqSeqRef.current;
    setFailed(false);
    setItems([]);
    setLoading(true);
    const timer = window.setTimeout(async () => {
      try {
        const res = await quickOpenQuery(query, 30);
        if (reqSeqRef.current !== seq) return;
        setItems(res.items);
        setElapsedMs(res.elapsedMs);
        setSelectedIdx(0);
      } catch {
        if (reqSeqRef.current === seq) setFailed(true);
      } finally {
        if (reqSeqRef.current === seq) setLoading(false);
      }
    }, query ? 65 : 0);
    return () => window.clearTimeout(timer);
  }, [open, query, retry]);

  if (!open) return null;

  const triggerOpen = (item: QuickOpenItemDto, shiftGraph: boolean) => {
    onClose();
    if (shiftGraph) {
      onFocusInGraph(item);
    } else {
      onOpenInSource(item);
    }
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      onClose();
      return;
    }
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setSelectedIdx((i) => (items.length ? (i + 1) % items.length : 0));
      return;
    }
    if (e.key === "ArrowUp") {
      e.preventDefault();
      setSelectedIdx((i) => (items.length ? (i - 1 + items.length) % items.length : 0));
      return;
    }
    if (e.key === "Enter" && items[selectedIdx]) {
      e.preventDefault();
      triggerOpen(items[selectedIdx], e.shiftKey);
    }
  };

  const badgeLabel = (item: QuickOpenItemDto) => {
    if (item.kind === "endpoint") return item.httpMethod || t("quickOpen.kindEndpoint");
    if (item.kind === "file") return t("quickOpen.kindFile");
    if (item.symbolKind === "Class") return "CLS";
    if (item.symbolKind === "Function" || item.symbolKind === "Method") return "FN";
    return t("quickOpen.kindSymbol");
  };

  return createPortal(
    <div
      className="ae-qo-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={t("quickOpen.trigger")}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="ae-qo-dialog">
        <div className="ae-qo-input-row">
          <span className="ae-qo-kbd">Ctrl+P</span>
          <input
            ref={inputRef}
            className="ae-qo-input"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={onKeyDown}
            placeholder={t("quickOpen.placeholder")}
            spellCheck={false}
          />
          <span className="ae-qo-meta">
            {loading
              ? t("quickOpen.loading")
              : t("quickOpen.meta", { count: items.length, ms: elapsedMs })}
          </span>
        </div>

        <div className="ae-qo-list" role="listbox">
          {items.length === 0 && !loading ? (
            <div className="ae-qo-empty ae-search-empty">
              <span role="status">{t(failed ? "quickOpen.failed" : "quickOpen.empty")}</span>
              <code>{rootPath}</code>
              {failed ? <button className="ae-btn" onClick={() => setRetry(n => n + 1)}>{t("common.refresh")}</button>
                : query && <button className="ae-btn" onClick={() => {
                  setQuery(""); inputRef.current?.focus();
                }}>{t("search.clearQuery")}</button>}
            </div>
          ) : (
            items.map((item, idx) => (
              <div
                key={`${item.kind}:${item.id}:${idx}`}
                className={`ae-qo-item ${idx === selectedIdx ? "active" : ""}`}
                role="option"
                aria-selected={idx === selectedIdx}
                onMouseEnter={() => setSelectedIdx(idx)}
                onClick={(e) => triggerOpen(item, e.shiftKey)}
              >
                <span className={`ae-qo-badge ${item.kind}`}>{badgeLabel(item)}</span>
                <div className="ae-qo-main">
                  <div className="ae-qo-title">{item.title}</div>
                  <div className="ae-qo-sub">{item.subtitle}</div>
                </div>
                <div className="ae-qo-actions">
                  {(item.kind !== "file" || isGraphSourceFile(item.relativePath)) && (
                    <button
                      type="button"
                      className="ae-btn sm"
                      onClick={(e) => {
                        e.stopPropagation();
                        triggerOpen(item, true);
                      }}
                    >
                      {t("nav.graph")}
                    </button>
                  )}
                </div>
              </div>
            ))
          )}
        </div>

        <div className="ae-qo-foot">
          <div className="ae-qo-hints">
            <span>{t("quickOpen.hintNav")}</span>
            <span>{t("quickOpen.hintOpen")}</span>
            <span>{t("quickOpen.hintGraph")}</span>
            <span>{t("quickOpen.hintClose")}</span>
          </div>
        </div>
      </div>
    </div>,
    document.body,
  );
}
