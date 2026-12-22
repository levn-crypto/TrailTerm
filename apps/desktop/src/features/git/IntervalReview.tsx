import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { GitDiffFileDto } from "../../bridge/commands";
import { useI18n, type MessageKey } from "../../i18n";
import { endProgress, readProgress, reviewQueue, toggleReviewed, watchProgress } from "./reviewProgress";
import { IntervalHandoff } from "./IntervalHandoff";
import { FileImpactButton } from "./FileImpactContext";

// The Git drawer may remain open behind the terminal dialog.
const baselineChanges = new EventTarget();

interface Review {
  started: number;
  comparedAt?: number;
  info: { branch: string; head: string; bytes: number; files: number; unknown: number };
  report: {
    changes: { path: string; status: string; prior: boolean; version?: string; diff: GitDiffFileDto | null }[];
    unchanged: string[];
    unknown: string[];
  } | null;
}

type ReferenceSource = "checkpoint" | "head";
interface Reference {
  head: string | null;
  createdAt?: number;
  count: number;
  report: NonNullable<Review["report"]>;
}

export function IntervalReview({ workspaceId, workspaceLabel, standalone = false, messageTime }: {
  workspaceId: string;
  workspaceLabel?: string;
  standalone?: boolean;
  messageTime?: string | null;
}) {
  const { t, locale } = useI18n();
  const [base, setBase] = useState<Review | null>();
  const [error, setError] = useState<MessageKey>();
  const [pending, setPending] = useState(false);
  const [confirmEnd, setConfirmEnd] = useState(false);
  const [reference, setReference] = useState<Reference | null>();
  const [pendingOnly, setPendingOnly] = useState(false);
  const marked = useSyncExternalStore(watchProgress, () => readProgress(workspaceId, reference ? undefined : base?.started));
  useEffect(() => setPendingOnly(false), [workspaceId, base?.started]);
  const timestamp = messageTime && /(?:Z|[+-]\d\d:\d\d)$/i.test(messageTime) ? Date.parse(messageTime) : NaN;
  const before = Number.isFinite(timestamp) ? Math.floor(timestamp / 1000) : null;
  const lock = useRef(false);
  const panel = useRef<HTMLDetailsElement>(null);

  useEffect(() => {
    if (standalone) void run("info");
    const sync = (event: Event) => {
      const change = (event as CustomEvent<{ workspaceId: string; source: object; value: Review | null }>).detail;
      if (change.workspaceId !== workspaceId || change.source === lock || (!standalone && !panel.current?.open)) return;
      if (change.value?.report) {
        // A fresh comparison in another view supersedes an older manual
        // report, but must not replace a historical reference.
        setBase(current => current?.report && current.started === change.value?.started ? change.value : current);
        return;
      }
      setConfirmEnd(false);
      setReference(undefined);
      setError(undefined);
      setBase(change.value);
    };
    baselineChanges.addEventListener("change", sync);
    return () => baselineChanges.removeEventListener("change", sync);
  }, [standalone, workspaceId]);

  async function run(action: "info" | "start" | "compare" | "end" | ReferenceSource) {
    if (lock.current) return;
    setConfirmEnd(false);
    lock.current = true;
    setPending(true);
    setReference(undefined);
    setError(undefined);
    setBase(prev => prev && { ...prev, report: null });
    try {
      if (action === "checkpoint" || action === "head") {
        setReference(await invoke<Reference | null>("review_reference_cmd", {
          workspaceId, source: action, before: action === "checkpoint" ? before : null,
        }));
        return;
      }
      const response = await invoke<Review | null>("review_interval_cmd", { workspaceId, action, started: base?.started ?? null });
      const value = response?.report ? { ...response, comparedAt: Date.now() } : response;
      if (action === "end" && base) endProgress(workspaceId, base.started);
      setBase(value);
      if (action === "start" || action === "end" || action === "compare") {
        baselineChanges.dispatchEvent(new CustomEvent("change", { detail: { workspaceId, source: lock, value } }));
      }
    } catch (e) {
      setError(action === "checkpoint" || action === "head" ? "interval.referenceFailed" :
        e === "limit" ? "interval.limit" : action === "compare" ? "interval.invalid" : "interval.failed");
    } finally {
      lock.current = false;
      setPending(false);
    }
  }

  const report = reference?.report ?? base?.report;
  const manual = !reference && !!base?.report;
  const queue = reviewQueue(report?.changes ?? [], report?.unknown ?? [], marked);
  const content = <>
    {standalone && <p>{before !== null && <strong>{new Date(timestamp).toLocaleString(locale)} · </strong>}{t("interval.timing")}</p>}
    <p>{t("interval.scope")}</p>
    {base && <p>{new Date(base.started).toLocaleString(locale)} · {base.info.branch} @ {base.info.head.slice(0, 8)}
      {" · "}{base.info.files} {t("interval.files")} · {(base.info.bytes / 1048576).toFixed(2)} MiB
      {" · "}{t("interval.unknown")} {base.info.unknown}</p>}
    {base ? <>
      <button className="ae-hud-chip" disabled={pending} onClick={() => void run("compare")}>{t("interval.compare")}</button>{" "}
      <button className="ae-hud-chip" disabled={pending} onClick={() => confirmEnd ? void run("end") : setConfirmEnd(true)}>
        {t(confirmEnd ? "interval.confirm" : "interval.end")}
      </button>
      {confirmEnd && <button className="ae-hud-chip" onClick={() => setConfirmEnd(false)}>{t("common.cancel")}</button>}
    </> : <button className="ae-hud-chip" disabled={pending} onClick={() => void run(base === undefined ? "info" : "start")}>
      {t(base === undefined ? "interval.refresh" : "interval.start")}
    </button>}
    {standalone && !base?.report && <div style={{ borderTop: "1px solid var(--line)", marginTop: 12, paddingTop: 10 }}>
      <strong>{t("interval.reference")}</strong>
      <div style={{ display: "flex", gap: 6, flexWrap: "wrap", marginTop: 6 }}>
        <button className="ae-hud-chip" disabled={pending} onClick={() => void run("checkpoint")}>
          {t(before === null ? "interval.latestCp" : "interval.beforeCp")}
        </button>
        <button className="ae-hud-chip" disabled={pending} onClick={() => void run("head")}>{t("interval.head")}</button>
      </div>
      {reference === null && <p role="status">{t(before === null ? "interval.noCp" : "interval.noPriorCp")}</p>}
      {reference && <p role="status">
        <strong>{reference.createdAt !== undefined
          ? new Date(reference.createdAt * 1000).toLocaleString(locale)
          : "HEAD"} {reference.head?.slice(0, 8)}</strong>
        {" · "}{reference.count} {t("interval.files")}<br />
        {t(reference.createdAt !== undefined ? "interval.cpScope" : "interval.headScope")}
      </p>}
    </div>}
    {pending && <span role="status"> {t("common.loading")}</span>}
    {error && <p role="alert">{t(error)}</p>}
    {report && <>
      <p><strong>{t(reference ? "interval.differences" : "interval.changed")} {report.changes.length}</strong>
        {!reference && <> · {t("interval.prior")} {report.changes.filter(c => c.prior).length}</>}
        {" · "}{t("interval.unknown")} {report.unknown.length}</p>
      {manual && base?.comparedAt !== undefined && <IntervalHandoff
        key={base.comparedAt}
        workspaceId={workspaceId}
        reviewMarks={marked}
        input={{
          workspace: workspaceLabel || workspaceId, branch: base.info.branch, head: base.info.head,
          started: base.started, comparedAt: base.comparedAt, rows: queue.rows,
          unknown: report.unknown, absent: queue.absent, unchangedCount: report.unchanged.length,
        }}
      />}
      {manual && (report.changes.length > 0 || queue.absent.length > 0) && <>
        <div className="ae-review-progress">
          <span role="status">{t("interval.progress", { done: queue.reviewed, total: report.changes.length })}
            {queue.recheck > 0 && <strong> · {t("interval.recheck")} {queue.recheck}</strong>}
          </span>
          <label><input type="checkbox" checked={pendingOnly} onChange={e => setPendingOnly(e.target.checked)} />
            {t("interval.pendingOnly")}</label>
        </div>
        <div className="ae-review-hint">{t("interval.markHint")}</div>
        {queue.absent.length > 0 && <details className="ae-review-absent">
          <summary>{t("interval.absent")} ({queue.absent.length})</summary>
          {queue.absent.map(path => <div key={path}><code>{path}</code></div>)}
        </details>}
        {pendingOnly && queue.reviewed > 0 && queue.reviewed === report.changes.length &&
          <p>{t("interval.hiddenReviewed")}</p>}
      </>}
      {queue.rows.filter(row => !(manual && pendingOnly && row.seen)).map(({ change: c, seen, changed }) => <details key={c.path}>
        <summary style={{ cursor: "pointer", paddingBlock: 4 }}>
          <code>{c.status} {c.path}</code> {c.prior && <strong>{t("interval.prior")}</strong>}
          {changed && <strong className="ae-review-recheck"> · {t("interval.recheck")}</strong>}
          {seen && <span className="ae-review-seen"> ✓ {t("interval.seen")}</span>}
        </summary>
        <FileImpactButton target={{ workspaceId, path: c.path, status: c.status, version: c.version,
          baseline: reference ? (reference.createdAt !== undefined
            ? t("cp.baselineCp", { label: new Date(reference.createdAt * 1000).toLocaleString(locale) })
            : "HEAD " + (reference.head?.slice(0, 8) ?? ""))
            : t("fileImpact.interval", { start: new Date(base!.started).toLocaleString(locale) }),
        }} />
        {c.diff ? <div className="mono" style={{ whiteSpace: "pre", maxHeight: 280, overflow: "auto", userSelect: "text" }}>
          {c.diff.hunks.map((h, i) => <div key={i}>{h.header}
            {h.lines.map((line, j) => <div key={j} style={{ background: line.kind === "add" ? "#16854018" : line.kind === "del" ? "#dc303018" : undefined }}>
              {line.kind === "add" ? "+" : line.kind === "del" ? "-" : " "}{line.text}
            </div>)}
          </div>)}
        </div> : t("interval.noDiff")}
        {manual && base && c.version && (c.diff || seen) && <div className="ae-review-mark">
          <button type="button" className="ae-hud-chip" onClick={event => {
            if (!c.version) return;
            if (!seen) {
              const row = event.currentTarget.closest("details");
              if (row) {
                row.open = false;
                (pendingOnly ? row.nextElementSibling : row)?.querySelector("summary")?.focus({ preventScroll: true });
              }
            }
            toggleReviewed(workspaceId, base.started, c.path, c.version);
          }}>
            {t(seen ? "interval.unmark" : "interval.mark")}
          </button>
        </div>}
      </details>)}
      {(["unchanged", "unknown"] as const).map(k => report[k].length > 0 && <details key={k}>
        <summary style={{ cursor: "pointer" }}>{t(k === "unknown" ? "interval.unknown" : "interval.unchanged")} ({report[k].length})</summary>
        {report[k].map(path => <div key={path}><code>{path}</code></div>)}
      </details>)}
      {standalone && !reference && <button className="ae-hud-chip" onClick={() => setBase(prev => prev && { ...prev, report: null })}>
        {t("interval.reference")}
      </button>}
    </>}
  </>;
  if (standalone) return content;
  return <details ref={panel} style={{ flexShrink: 0, fontSize: 12, overflowWrap: "anywhere" }}
    onToggle={e => { if (e.target === e.currentTarget && e.currentTarget.open) void run("info"); }}>
    <summary style={{ cursor: "pointer" }}>{t("interval.title")}</summary>
    {content}
  </details>;
}
