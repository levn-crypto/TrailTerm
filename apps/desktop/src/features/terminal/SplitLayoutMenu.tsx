import { useEffect, useId, useRef, useState } from "react";
import { MAX_SPLIT_PANES, type SplitDirection, type SplitPreset } from "./terminalLayout";
import { useI18n, type MessageKey } from "../../i18n";

const PRESETS: { id: SplitPreset; labelKey: MessageKey; svg: React.ReactNode }[] = [
  {
    id: "single",
    labelKey: "term.presetSingle",
    svg: <svg viewBox="0 0 24 18" fill="none" stroke="currentColor" strokeWidth="1.5"><rect x="2" y="2" width="20" height="14" rx="2" /></svg>,
  },
  {
    id: "cols2",
    labelKey: "term.presetCols2",
    svg: <svg viewBox="0 0 24 18" fill="none" stroke="currentColor" strokeWidth="1.5"><rect x="2" y="2" width="20" height="14" rx="2" /><path d="M12 2v14" /></svg>,
  },
  {
    id: "rows2",
    labelKey: "term.presetRows2",
    svg: <svg viewBox="0 0 24 18" fill="none" stroke="currentColor" strokeWidth="1.5"><rect x="2" y="2" width="20" height="14" rx="2" /><path d="M2 9h20" /></svg>,
  },
  {
    id: "left1right2",
    labelKey: "term.presetLeft1Right2",
    svg: <svg viewBox="0 0 24 18" fill="none" stroke="currentColor" strokeWidth="1.5"><rect x="2" y="2" width="20" height="14" rx="2" /><path d="M12 2v14M12 9h10" /></svg>,
  },
  {
    id: "cols3",
    labelKey: "term.presetCols3",
    svg: <svg viewBox="0 0 24 18" fill="none" stroke="currentColor" strokeWidth="1.5"><rect x="2" y="2" width="20" height="14" rx="2" /><path d="M8.7 2v14M15.3 2v14" /></svg>,
  },
  {
    id: "grid2x2",
    labelKey: "term.presetGrid2x2",
    svg: <svg viewBox="0 0 24 18" fill="none" stroke="currentColor" strokeWidth="1.5"><rect x="2" y="2" width="20" height="14" rx="2" /><path d="M12 2v14M2 9h20" /></svg>,
  },
];

export function SplitLayoutMenu(props: {
  paneCount: number;
  hasSavedSplit: boolean;
  collapsed: boolean;
  disabled: boolean;
  onSplitDir: (dir: SplitDirection) => void;
  onPreset: (preset: SplitPreset) => void;
  onToggleCollapse: () => void;
}) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);
  const btnRef = useRef<HTMLButtonElement>(null);
  const menuId = useId();
  const splitActive = props.paneCount > 1;
  const canSplitMore = props.paneCount < MAX_SPLIT_PANES;

  useEffect(() => {
    if (!open) return;
    const onOutside = (e: PointerEvent) => {
      if (e.target instanceof Node && !wrapRef.current?.contains(e.target)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
      btnRef.current?.focus();
    };
    window.addEventListener("pointerdown", onOutside);
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("pointerdown", onOutside);
      window.removeEventListener("keydown", onKey, true);
    };
  }, [open]);

  return (
    <div className="ae-term-more" ref={wrapRef}>
      <button
        ref={btnRef}
        type="button"
        className={`ae-icon-btn ${splitActive || open ? "active" : ""}`}
        style={{ position: "relative" }}
        title={t("term.splitTip")}
        aria-label={t("term.splitTip")}
        aria-expanded={open}
        aria-controls={open ? menuId : undefined}
        disabled={props.disabled}
        onClick={() => setOpen((v) => !v)}
      >
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true">
          <rect x="3" y="4" width="18" height="16" rx="2" /><path d="M12 4v16" />
        </svg>
        {splitActive && <span className="ae-split-badge">{props.paneCount}</span>}
      </button>

      {open && (
        <div id={menuId} className="ae-popover right ae-split-menu" role="group" aria-label={t("term.splitTip")}>
          <div className="ae-split-actions">
            <button
              type="button"
              className="ae-btn"
              style={{ justifyContent: "center", fontSize: 11, padding: "4px 6px" }}
              disabled={props.disabled || !canSplitMore}
              title={canSplitMore ? `${t("term.splitRight")} (Alt+Shift+D)` : t("term.splitLimitTip", { max: MAX_SPLIT_PANES })}
              onClick={() => { setOpen(false); props.onSplitDir("h"); }}
            >
              {t("term.splitRight")}
            </button>
            <button
              type="button"
              className="ae-btn"
              style={{ justifyContent: "center", fontSize: 11, padding: "4px 6px" }}
              disabled={props.disabled || !canSplitMore}
              title={canSplitMore ? `${t("term.splitDown")} (Alt+Shift+-)` : t("term.splitLimitTip", { max: MAX_SPLIT_PANES })}
              onClick={() => { setOpen(false); props.onSplitDir("v"); }}
            >
              {t("term.splitDown")}
            </button>
          </div>

          <div style={{ fontSize: 10.5, fontWeight: 600, color: "var(--ink-2)", padding: "0 2px" }}>
            {t("term.splitPresets")}
          </div>
          <div className="ae-split-presets">
            {PRESETS.map((p) => (
              <button
                key={p.id}
                type="button"
                className={`ae-split-preset-btn${p.id === "single" && !splitActive ? " active" : ""}`}
                disabled={props.disabled}
                onClick={() => { setOpen(false); props.onPreset(p.id); }}
              >
                {p.svg}
                <span>{t(p.labelKey)}</span>
              </button>
            ))}
          </div>

          {props.hasSavedSplit && (
            <button
              type="button"
              className="ae-btn"
              style={{ justifyContent: "center", fontSize: 11, padding: "4px 8px" }}
              onClick={() => { setOpen(false); props.onToggleCollapse(); }}
            >
              {props.collapsed ? t("term.restoreSplit") : t("term.collapseOnly")}
            </button>
          )}
        </div>
      )}
    </div>
  );
}
