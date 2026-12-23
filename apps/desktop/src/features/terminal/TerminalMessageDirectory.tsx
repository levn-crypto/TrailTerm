import { lazy, Suspense, useEffect, useId, useMemo, useRef, useState } from "react";
import { useI18n } from "../../i18n";
import type { TerminalResumeChoice } from "../../bridge/terminalTimeline";
import type { TimelineEntry, TimelineReview } from "./useTerminalTimeline";

const TerminalRecordText = lazy(async () => ({
  default: (await import("./TerminalRecordText")).TerminalRecordText,
}));
const IntervalReview = lazy(async () => ({
  default: (await import("../git/IntervalReview")).IntervalReview,
}));

interface Props {
  reviewWorkspaceId?: string;
  reviewRoot: string;
  onOpenFile: (path: string, line: number, col?: number) => void;
  onSwitchReviewWorkspace?: () => void;
  onReviewClose: () => void;
  visible: boolean;
  entries: TimelineEntry[];
  review: TimelineReview | null;
  onJump: (entry: TimelineEntry) => void;
  onReturnLive: () => void;
  resumeChoices: TerminalResumeChoice[] | null;
  resumeError: boolean;
  bindingResume: boolean;
  onBindResume: (sessionId: string) => void;
}

const MAX_DOTS = 22;

export function TerminalMessageDirectory({
  reviewWorkspaceId, reviewRoot, onOpenFile, onSwitchReviewWorkspace, onReviewClose,
  visible, entries, review, onJump, onReturnLive, resumeChoices, resumeError, bindingResume, onBindResume,
}: Props) {
  const { t, locale } = useI18n();
  const menuId = useId();
  const menuRef = useRef<HTMLDivElement>(null);
  const timer = useRef<number | undefined>(undefined);
  const recentTrigger = useRef<HTMLButtonElement | null>(null);
  const [open, setOpen] = useState(false);
  const [inspecting, setInspecting] = useState(false);
  const dialog = useRef<HTMLDialogElement>(null);
  const [pointedAt, setPointedAt] = useState<string>();
  const [focusMenu, setFocusMenu] = useState(false);
  const formatter = useMemo(() => new Intl.DateTimeFormat(locale, {
    hour: "2-digit", minute: "2-digit", hour12: false,
  }), [locale]);
  const selectedId = review?.entry.id;
  const selected = review && (entries.find((entry) => entry.id === selectedId) ?? review.entry);
  const needsBinding = resumeChoices !== null;
  const available = visible && (needsBinding || entries.length > 0);
  useEffect(() => {
    if (!available) setInspecting(false);
    else if (inspecting) dialog.current?.showModal();
  }, [inspecting, available]);

  useEffect(() => {
    if (!visible) {
      window.clearTimeout(timer.current);
      setOpen(false);
    }
    return () => window.clearTimeout(timer.current);
  }, [visible]);

  function timeLabel(entry: TimelineEntry) {
    const time = entry.timestamp ? Date.parse(entry.timestamp) : NaN;
    return Number.isFinite(time) ? formatter.format(time) : t("term.timelineTurn", { turn: entry.turnIndex });
  }

  function arm(next: boolean, delay: number) {
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setOpen(next), delay);
  }

  useEffect(() => {
    if (!open || needsBinding) return;
    const menu = menuRef.current;
    if (!menu) return;
    const index = entries.findIndex((entry) => entry.id === (pointedAt ?? selectedId));
    const item = menu.children.item(index >= 0 ? index : entries.length - 1);
    if (item instanceof HTMLElement) {
      menu.scrollTop = Math.max(0, item.offsetTop - menu.clientHeight / 2 + item.offsetHeight / 2);
      if (focusMenu) item.focus({ preventScroll: true });
    }
  }, [open, pointedAt, focusMenu, entries.length, selectedId, needsBinding]);

  if (!available) return null;

  const reviewButton = <button type="button" className="ae-hud-chip" aria-haspopup="dialog"
    onClick={() => {
      window.clearTimeout(timer.current);
      setOpen(false);
      setFocusMenu(false);
      setInspecting(true);
    }}>{t("interval.short")}</button>;

  const perDot = Math.max(1, Math.ceil(entries.length / MAX_DOTS));
  const dots = entries.filter((_, index) => index % perDot === 0);

  return (
    <div className="ae-term-timeline">
      {inspecting && <dialog ref={dialog} className="ae-interval-dialog" aria-label={t("interval.title")}
        onKeyDown={event => event.stopPropagation()} onMouseDown={event => event.stopPropagation()}
        onClose={() => { setInspecting(false); onReviewClose(); }}>
        <div className="ae-interval-heading">
          <strong>{t("interval.title")}</strong>
          <button type="button" className="ae-icon-btn" aria-label={t("common.close")} onClick={() => dialog.current?.close()}>✕</button>
        </div>
        <code>{reviewRoot}</code>
        {reviewWorkspaceId
          ? (
            <Suspense fallback={null}>
              <IntervalReview key={JSON.stringify([reviewWorkspaceId, selected?.timestamp])} workspaceId={reviewWorkspaceId} standalone
              workspaceLabel={reviewRoot.split(/[\\/]/).filter(Boolean).at(-1)}
                messageTime={selected?.timestamp} />
            </Suspense>
          )
          : <>
            <p>{t("interval.inactive")}</p>
            {onSwitchReviewWorkspace && <button type="button" className="ae-btn" onClick={() => {
              dialog.current?.close();
              onSwitchReviewWorkspace();
            }}>{t("term.linkSwitch")}</button>}
          </>}
      </dialog>}
      {review && selected && (
        <>
          {review.mode === "record" && (
            <section key={selected.id} className="ae-term-timeline-record" aria-label={t("term.timelineRecord")}
              onMouseDown={(event) => event.stopPropagation()}>
              <div className="ae-term-timeline-record-body">
                <div className="ae-term-timeline-record-source">{t("term.timelineRecordSource")}</div>
                <div className="ae-term-timeline-record-label">{t("term.timelineUser")}</div>
                <p className="ae-term-timeline-record-prompt">{selected.prompt}</p>
                <div className="ae-term-timeline-record-label">{t("term.timelineAgent")}</div>
                <Suspense fallback={null}>
                  <TerminalRecordText onOpenFile={onOpenFile} text={selected.assistantReply ?? t("term.timelineReplyUnavailable")} />
                </Suspense>
              </div>
            </section>
          )}
          <div className="ae-term-timeline-banner" onMouseDown={(event) => event.stopPropagation()}>
            <span title={selected.prompt}>{t("term.timelineReview", { time: timeLabel(selected), prompt: selected.prompt })}</span>
            {review.mode === "record" && <small className="ae-pill accent">{t("term.timelineRecord")}</small>}
            {reviewButton}
            <button type="button" className="ae-btn" onClick={onReturnLive}>{t("term.timelineLive")}</button>
          </div>
        </>
      )}
      <div
        className="ae-term-timeline-nav"
        onPointerEnter={() => arm(true, 250)}
        onPointerLeave={() => arm(false, 220)}
        onMouseDown={(event) => event.stopPropagation()}
        onBlur={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget)) arm(false, 220);
        }}
        onKeyDown={(event) => {
          if (event.key === "Escape" && open) {
            event.stopPropagation();
            window.clearTimeout(timer.current);
            setOpen(false);
            recentTrigger.current?.focus({ preventScroll: true });
          }
        }}
      >
        <div className="ae-term-timeline-rail" aria-label={t("term.timelineTitle")}>
          {needsBinding ? (
            <button
              type="button" className="ae-term-timeline-dot active" aria-expanded={open}
              aria-controls={open ? menuId : undefined} aria-label={t("term.timelineResumeChoose")}
              onClick={(event) => {
                window.clearTimeout(timer.current);
                recentTrigger.current = event.currentTarget;
                setOpen(true);
              }}
            />
          ) : dots.map((entry, index) => {
            const active = entries.slice(index * perDot, (index + 1) * perDot).some((turn) => turn.id === selectedId);
            return (
              <button
                type="button"
                className={`ae-term-timeline-dot${active ? " active" : ""}`}
                key={entry.id}
                aria-label={`${t("term.timelineTitle")} · ${timeLabel(entry)}`}
                aria-controls={open ? menuId : undefined}
                aria-expanded={open}
                onPointerEnter={() => { setFocusMenu(false); setPointedAt(entry.id); }}
                onClick={(event) => {
                  window.clearTimeout(timer.current);
                  recentTrigger.current = event.currentTarget;
                  setPointedAt(entry.id);
                  setFocusMenu(event.detail === 0);
                  setOpen(true);
                }}
              />
            );
          })}
        </div>
        {open && (
          <div className="ae-term-timeline-flyout" id={menuId}>
            <div className="ae-interval-heading">
              <strong>{t(needsBinding ? "term.timelineResumeChoose" : "term.timelineTitle")}</strong>
              {!needsBinding && reviewButton}
            </div>
            <div className="ae-term-timeline-list" ref={menuRef}>
              {needsBinding ? (
                <>
                  <div className="ae-term-timeline-note" role={resumeError ? "alert" : "status"}>
                    {t(resumeError ? "term.timelineResumeFailed" : bindingResume ? "term.timelineResumeBinding"
                      : resumeChoices.length ? "term.timelineResumeHint" : "term.timelineResumeEmpty")}
                  </div>
                  {resumeChoices.map((choice) => (
                    <button type="button" key={choice.sessionId} className="ae-term-timeline-item"
                      title={choice.title} disabled={bindingResume} onClick={() => onBindResume(choice.sessionId)}>
                      <time>{choice.lastActiveSecs ? formatter.format(choice.lastActiveSecs * 1000) : "–"}</time>
                      <span>{choice.title}</span>
                    </button>
                  ))}
                </>
              ) : entries.map((entry) => (
                <button
                  type="button"
                  key={entry.id}
                  className={`ae-term-timeline-item${entry.id === selectedId ? " active" : ""}`}
                  title={entry.prompt}
                  aria-current={entry.id === selectedId ? "true" : undefined}
                  onClick={() => {
                    window.clearTimeout(timer.current);
                    setOpen(false);
                    setFocusMenu(false);
                    onJump(entry);
                  }}
                >
                  <time dateTime={entry.timestamp ?? undefined}>{timeLabel(entry)}</time>
                  <span>{entry.prompt}</span>
                </button>
              ))}
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
