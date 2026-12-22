import type { TestEvidence } from "../../bridge/commands";
import type { MessageKey } from "../../i18n";

export interface HandoffRow {
  change: { path: string; status: string; prior: boolean };
  seen: boolean;
  changed: boolean;
}

export interface HandoffInput {
  workspace: string;
  branch: string;
  head: string;
  started: number;
  comparedAt: number;
  rows: HandoffRow[];
  unknown: string[];
  absent: string[];
  unchangedCount: number;
  evidence: TestEvidence | null | undefined;
}

type Translate = (key: MessageKey, vars?: Record<string, string | number>) => string;
const maxItems = 12;

function inlineCode(value: string) {
  // Path names and command targets can contain Markdown and control characters.
  const clean = Array.from(value.replace(/[\u0000-\u001f\u007f]/g, " "));
  const clipped = clean.length > 180 ? clean.slice(0, 180).join("") + "…" : clean.join("");
  const width = (clipped.match(/`+/g) ?? []).reduce((max, run) => Math.max(max, run.length), 0) + 1;
  const tick = "`".repeat(width);
  return tick + " " + clipped + " " + tick;
}

function time(ms: number) {
  return new Date(ms).toISOString().replace("T", " ").replace(/\.\d{3}Z$/, " UTC");
}

export function formatIntervalHandoff(input: HandoffInput, t: Translate) {
  const { evidence, rows } = input;
  const recheck = rows.filter(row => row.changed);
  const unread = rows.filter(row => !row.changed && !row.seen);
  const reviewed = rows.filter(row => row.seen);
  const lines = [
    "# " + t("interval.handoffTitle"),
    "",
    "- " + t("interval.handoffWorkspace", { workspace: inlineCode(input.workspace), branch: inlineCode(input.branch), head: inlineCode(input.head) }),
    "- " + t("interval.handoffWindow", { start: time(input.started), end: time(input.comparedAt) }),
    "- " + t("interval.handoffScope", { changed: rows.length, unchanged: input.unchangedCount }),
    "",
  ];

  function section<T>(title: MessageKey, items: T[], format: (item: T) => string) {
    if (!items.length) return;
    lines.push("## " + t(title) + " (" + items.length + ")", "");
    lines.push(...items.slice(0, maxItems).map(item => "- " + format(item)));
    if (items.length > maxItems) lines.push("- " + t("interval.handoffOmitted", { count: items.length - maxItems }));
    lines.push("");
  }

  function describe(row: HandoffRow) {
    const { path, status, prior } = row.change;
    const code = status === "A" || status === "D" || status === "M" ? status + " " : "";
    return code + inlineCode(path) + (prior ? " · " + t("interval.prior") : "");
  }

  section("interval.recheck", recheck, describe);
  section("interval.handoffUnread", unread, describe);
  section("interval.unknown", input.unknown, inlineCode);
  section("interval.absent", input.absent, inlineCode);
  section("interval.seen", reviewed, describe);

  lines.push("## " + t("interval.handoffVerification"), "");
  if (evidence && Number.isFinite(evidence.endedAtMs) && Math.abs(evidence.endedAtMs) <= 8.64e15) {
    lines.push("- " + t("interval.handoffTestHistory", {
      time: time(evidence.endedAtMs),
      result: inlineCode(evidence.run + " / " + evidence.test),
    }) + (evidence.target ? " · " + inlineCode(evidence.target) : ""));
  } else {
    lines.push("- " + t(evidence === null ? "git.noEvidence" : "interval.handoffTestUnavailable"));
  }
  return lines.join("\n");
}
