import type { AgentQuotaDto, CodingAgentKind, QuotaWindowDto } from "../../bridge/pty";

export interface CapturedQuotaBanner {
  agent: CodingAgentKind | null;
  summary: string;
  resetHint: string | null;
  isWarning: boolean;
}

export interface FormattedQuotaWindow {
  label: string;
  remainingPercent: number;
  resetText: string | null;
  isWarning: boolean;
}

export interface FormattedQuotaPill {
  agentName: string;
  text: string;
  tooltip: string;
  windows: FormattedQuotaWindow[];
  isWarning: boolean;
}

const ANSI_RE = /\x1b(?:\[[0-9;?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_])/g;
const LIMIT_PCT_RE =
  /\b(weekly|5h|5-hour|daily|session|current\s+session)?\s*(?:usage\s+)?(?:limit\s*)?[:\-]?\s*(\d{1,3}%\s*(?:left|remaining|used))(?:\s*[·•,(]\s*resets?\s+(?:at|in)?\s*([^·•)\r\n]+))?/i;
const RESET_ONLY_RE =
  /\b(?:rate[- ]limit|quota|limit reached|429)[^\r\n]{0,40}resets?\s+(?:at|in)\s+([A-Za-z0-9: ,\-]+)/i;

export function stripAnsi(raw: string): string {
  return raw.replace(ANSI_RE, "");
}

export function detectAgentHintFromPtyChunk(rawChunk: string): CodingAgentKind | null {
  const clean = stripAnsi(rawChunk);
  if (!clean.trim()) return null;
  if (/(?:← for agents|\bAntigravity\b|\bGemini 4\b|\bagy usage\b)/i.test(clean)) return "agy";
  if (/\b(?:Ask Codex|OpenAI Codex|codex resume)\b/i.test(clean)) return "codex";
  if (/\b(?:Claude Code|claude-sonnet|claude-opus|claude-haiku|\/rewind)\b/i.test(clean)) return "claude";
  if (/\bOpenCode\b/i.test(clean)) return "opencode";
  if (/\bpi-coding-agent\b/i.test(clean)) return "pi";
  return null;
}

export function captureQuotaFromPtyChunk(
  prev: CapturedQuotaBanner | undefined,
  rawChunk: string,
): CapturedQuotaBanner | undefined {
  const clean = stripAnsi(rawChunk);
  if (!clean.trim()) return prev;
  const hint = detectAgentHintFromPtyChunk(clean);

  const mPct = LIMIT_PCT_RE.exec(clean);
  if (mPct) {
    const rawScope = (mPct[1] ?? "").trim().toLowerCase();
    const scope =
      rawScope === "weekly" ? "7d" : rawScope.includes("5") || rawScope.includes("session") ? "5h" : rawScope;
    const pctText = mPct[2].trim();
    const pctNum = Number.parseInt(pctText, 10);
    const isUsed = /used/i.test(pctText);
    const remPct = Number.isNaN(pctNum) ? null : Math.max(0, Math.min(100, isUsed ? 100 - pctNum : pctNum));
    const resetHint = mPct[3]?.trim().replace(/\s*\/status.*$/i, "").trim() || null;
    const summary = remPct !== null ? `${scope ? `${scope} ` : ""}${remPct}%` : `${scope ? `${scope} ` : ""}${pctText}`;
    return {
      agent: hint ?? prev?.agent ?? null,
      summary: summary.trim(),
      resetHint,
      isWarning: remPct !== null && remPct <= 20,
    };
  }

  const mReset = RESET_ONLY_RE.exec(clean);
  if (mReset) {
    return {
      agent: hint ?? prev?.agent ?? null,
      summary: "0%",
      resetHint: mReset[1].trim(),
      isWarning: true,
    };
  }
  return prev;
}

function pad2(n: number): string {
  return String(n).padStart(2, "0");
}

export function formatResetTimeShort(resetsAtUnix: number | null, nowMs = Date.now()): string | null {
  if (!resetsAtUnix) return null;
  const nowSec = Math.floor(nowMs / 1000);
  if (resetsAtUnix <= nowSec) return null;
  const target = new Date(resetsAtUnix * 1000);
  const now = new Date(nowMs);
  const hhmm = `${pad2(target.getHours())}:${pad2(target.getMinutes())}`;
  const diffSecs = resetsAtUnix - nowSec;
  if (diffSecs < 20 * 3600 && target.getDate() === now.getDate() && target.getMonth() === now.getMonth()) {
    return hhmm;
  }
  if (diffSecs < 24 * 3600) {
    return hhmm;
  }
  return `${pad2(target.getMonth() + 1)}-${pad2(target.getDate())} ${hhmm}`;
}

export function agentDisplayName(agent: CodingAgentKind, labelOverride?: string | null): string {
  if (labelOverride && labelOverride.trim()) return labelOverride.trim();
  if (agent === "codex") return "Codex";
  if (agent === "claude") return "Claude";
  if (agent === "agy") return "AGY";
  if (agent === "opencode") return "OpenCode";
  if (agent === "pi") return "Pi";
  return agent;
}

function pickPrimaryWindow(quota: AgentQuotaDto): QuotaWindowDto | null {
  const p = quota.primary;
  const s = quota.secondary;
  if (p && s && s.remainingPercent <= 15 && s.remainingPercent < p.remainingPercent) {
    return s;
  }
  return p ?? s;
}

export function formatQuotaPill(
  agent: CodingAgentKind | null,
  official: AgentQuotaDto | null | undefined,
  captured: CapturedQuotaBanner | undefined,
  nowMs = Date.now(),
  agentLabel?: string | null,
): FormattedQuotaPill | null {
  if (!agent) return null;
  const name = agentDisplayName(agent, agentLabel);

  if (official && official.agent === agent) {
    const win = pickPrimaryWindow(official);
    if (win) {
      const resetStr = formatResetTimeShort(win.resetsAt, nowMs);
      const parts = [name, `${win.label} ${win.remainingPercent}%`];
      if (resetStr) parts.push(resetStr);
      const tipLines = [name];
      const windows: FormattedQuotaWindow[] = [];
      for (const w of [official.primary, official.secondary]) {
        if (!w) continue;
        const r = formatResetTimeShort(w.resetsAt, nowMs);
        tipLines.push(`${w.label} ${w.remainingPercent}%${r ? ` (${r})` : ""}`);
        windows.push({
          label: w.label,
          remainingPercent: w.remainingPercent,
          resetText: r,
          isWarning: w.remainingPercent <= (w.label === "7d" ? 15 : 20),
        });
      }
      const isWarning = windows.some((w) => w.isWarning);
      return {
        agentName: name,
        text: parts.join(" · "),
        tooltip: tipLines.join("\n"),
        windows,
        isWarning,
      };
    }
  }

  if (captured && (!captured.agent || captured.agent === agent)) {
    const parts = [name, captured.summary];
    if (captured.resetHint) parts.push(captured.resetHint);
    return {
      agentName: name,
      text: parts.join(" · "),
      tooltip: parts.join(" · "),
      windows: [],
      isWarning: captured.isWarning,
    };
  }

  if (agent === "claude") {
    return {
      agentName: name,
      text: `${name} · /usage`,
      tooltip: "Claude Code: /usage",
      windows: [],
      isWarning: false,
    };
  }

  return null;
}
