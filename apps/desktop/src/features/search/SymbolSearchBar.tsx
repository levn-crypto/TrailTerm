import { useEffect, useRef, useState } from "react";
import {
  isTauriHost,
  searchWorkspaceSymbols,
  type SymbolSummaryDto,
} from "../../bridge/commands";

function kindColor(kind: string): string {
  switch (kind) {
    case "File": return "#38bdf8";
    case "Test": return "#f59e0b";
    case "Class": return "#a78bfa";
    default: return "#34d399";
  }
}

function shortSymLabel(sym: SymbolSummaryDto): string {
  if (sym.kind === "File") return sym.label;
  const parts = sym.label.split(".");
  return parts.length <= 2 ? sym.label : parts.slice(-2).join(".");
}

export function SymbolSearchBar(props: {
  workspaceKey: string;
  onFocusSymbol: (sym: SymbolSummaryDto) => void;
  onOpenSymbolSource: (sym: SymbolSummaryDto) => void;
}) {
  const inputRef = useRef<HTMLInputElement | null>(null);
  const boxRef = useRef<HTMLDivElement | null>(null);
  const [query, setQuery] = useState("");
  const [open, setOpen] = useState(false);
  const [items, setItems] = useState<SymbolSummaryDto[]>([]);
  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState("");

  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "k") {
        ev.preventDefault();
        inputRef.current?.focus();
        setOpen(true);
      } else if (ev.key === "Escape") {
        setOpen(false);
        inputRef.current?.blur();
      }
    };
    const onClick = (ev: MouseEvent) => {
      if (boxRef.current && !boxRef.current.contains(ev.target as Node)) {
        setOpen(false);
      }
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("mousedown", onClick);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("mousedown", onClick);
    };
  }, []);

  useEffect(() => {
    if (!open || !isTauriHost()) return;
    let active = true;
    const timer = window.setTimeout(() => {
      setLoading(true);
      setErr("");
      void searchWorkspaceSymbols(query, 30)
        .then((res) => { if (active) setItems(res.items); })
        .catch((e) => { if (active) { setItems([]); setErr(String(e)); } })
        .finally(() => { if (active) setLoading(false); });
    }, query ? 120 : 0);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [query, open, props.workspaceKey]);

  return (
    <div ref={boxRef} className="ae-search-wrap">
      <input
        ref={inputRef}
        className="ae-search-input"
        value={query}
        onFocus={() => setOpen(true)}
        onChange={(e) => { setQuery(e.target.value); setOpen(true); }}
        placeholder="搜索函数、类或模块路径… (Ctrl+K)"
      />
      {open && (
        <div className="ae-search-popover">
          {loading && <div className="ae-empty-hint" style={{ padding: 10 }}>正在检索语义索引…</div>}
          {err && <div className="ae-error-inline" style={{ margin: 8 }}>{err}</div>}
          {!loading && !err && items.length === 0 && (
            <div className="ae-empty-hint" style={{ padding: 10 }}>无匹配符号</div>
          )}
          {!loading && items.map((sym) => (
            <div key={sym.id} className="ae-search-row">
              <button
                className="ae-search-main"
                title={`${sym.label}\n${sym.file}`}
                onClick={() => {
                  props.onFocusSymbol(sym);
                  setOpen(false);
                }}
              >
                <span className="ae-kind-dot" style={{ background: kindColor(sym.kind) }} />
                <span className="ae-search-label">{shortSymLabel(sym)}</span>
                <span className="ae-search-file">{sym.file}</span>
              </button>
              <button
                className="ae-rel-src"
                onClick={() => {
                  props.onOpenSymbolSource(sym);
                  setOpen(false);
                }}
              >
                源码
              </button>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
