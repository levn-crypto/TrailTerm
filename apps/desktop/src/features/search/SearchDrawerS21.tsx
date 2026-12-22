import { useEffect, useState } from "react";
import { searchWorkspaceSymbols, type SymbolSummaryDto } from "../../bridge/commands";
import { useI18n } from "../../i18n";

export function SearchDrawerS21(props: {
  files: string[];
  onOpenSymbol: (sym: SymbolSummaryDto) => void;
  onFocusSymbolGraph: (sym: SymbolSummaryDto) => void;
  onOpenFile: (rel: string) => void;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [symbols, setSymbols] = useState<SymbolSummaryDto[]>([]);
  const [loading, setLoading] = useState(false);

  useEffect(() => {
    const q = query.trim();
    if (!q) {
      setSymbols([]);
      return;
    }
    let alive = true;
    const timer = window.setTimeout(() => {
      setLoading(true);
      void searchWorkspaceSymbols(q, 35)
        .then((res) => {
          if (alive) setSymbols(res.items);
        })
        .catch(() => {
          if (alive) setSymbols([]);
        })
        .finally(() => {
          if (alive) setLoading(false);
        });
    }, 160);
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [query]);

  const fileMatches = query.trim()
    ? props.files.filter((f) => f.toLowerCase().includes(query.trim().toLowerCase())).slice(0, 20)
    : [];

  return (
    <div style={{ display: "flex", flexDirection: "column", flex: 1, minHeight: 0 }}>
      <div className="ae-panel-head">
        <span style={{ fontSize: 12, fontWeight: 600 }}>
          {t("search.title")} <span className="ae-kbd">Ctrl+Shift+F</span>
        </span>
        <button className="ae-icon-btn" onClick={props.onClose} title={t("common.close")}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8"><path d="M18 6 6 18M6 6l12 12" /></svg>
        </button>
      </div>
      <div style={{ padding: "8px 10px", borderBottom: "1px solid var(--line)", display: "flex", flexDirection: "column", gap: 6 }}>
        <input
          autoFocus
          className="ae-input mono"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t("search.placeholder")}
        />
        <div style={{ fontSize: 11, color: "var(--ink-2)", display: "flex", justifyContent: "space-between" }}>
          <span>{loading ? t("search.searching") : t("search.stats", { symbols: symbols.length, files: fileMatches.length })}</span>
          <span className="mono">{t("search.skipNote")}</span>
        </div>
      </div>

      <div className="ae-scroll" style={{ flex: 1, padding: "8px 10px", display: "flex", flexDirection: "column", gap: 6 }}>
        {!query.trim() ? (
          <div className="ae-empty-hint">{t("search.emptyPrompt")}</div>
        ) : symbols.length === 0 && fileMatches.length === 0 && !loading ? (
          <div className="ae-empty-hint">{t("search.noResults")}</div>
        ) : (
          <>
            {symbols.map((sym) => (
              <div
                key={sym.id}
                onClick={() => props.onOpenSymbol(sym)}
                style={{ padding: "7px 9px", borderRadius: 8, background: "var(--surface)", border: "1px solid var(--line)", cursor: "pointer", display: "flex", flexDirection: "column", gap: 3 }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                  <span className="mono" style={{ fontSize: 11.5, fontWeight: 600, color: "var(--blue)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{sym.label}</span>
                  <div style={{ display: "flex", gap: 4, flexShrink: 0 }}>
                    <span className="ae-pill" style={{ fontSize: 9.5 }}>{sym.kind}</span>
                    <button className="ae-mini-act" title={t("search.focusGraph")} onClick={(e) => { e.stopPropagation(); props.onFocusSymbolGraph(sym); }}>◎</button>
                  </div>
                </div>
                <div className="mono" style={{ fontSize: 10.5, color: "var(--ink-2)" }}>{sym.file}</div>
              </div>
            ))}
            {fileMatches.map((rel) => (
              <div
                key={rel}
                onClick={() => props.onOpenFile(rel)}
                style={{ padding: "6px 9px", borderRadius: 7, background: "var(--surface)", border: "1px solid var(--line)", cursor: "pointer", fontSize: 11.5 }}
                className="mono"
              >
                {rel}
              </div>
            ))}
          </>
        )}
      </div>
    </div>
  );
}
