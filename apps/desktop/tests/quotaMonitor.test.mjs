import test from "node:test";
import assert from "node:assert/strict";
import {
  captureQuotaFromPtyChunk,
  detectAgentHintFromPtyChunk,
  formatQuotaPill,
} from "../src/features/terminal/quotaMonitor.ts";

test("detectAgentHintFromPtyChunk recognizes codex, claude, and agy banners", () => {
  assert.equal(detectAgentHintFromPtyChunk("OpenAI Codex (v0.177.4)"), "codex");
  assert.equal(detectAgentHintFromPtyChunk("← for agents · ? for shortcuts"), "agy");
  assert.equal(detectAgentHintFromPtyChunk("Claude Code v1.2"), "claude");
  assert.equal(detectAgentHintFromPtyChunk("OpenCode v0.4"), "opencode");
  assert.equal(detectAgentHintFromPtyChunk("pi-coding-agent ready"), "pi");
  assert.equal(detectAgentHintFromPtyChunk("PS D:\\ExampleRepo>"), null);
});

test("formatQuotaPill renders concise official remaining and reset without extra labels", () => {
  const nowMs = Date.UTC(2026, 11, 15, 8, 30, 0);
  const resetUnix = Math.floor(Date.UTC(2026, 11, 15, 11, 53, 30) / 1000);
  const pill = formatQuotaPill(
    "agy",
    {
      agent: "agy",
      primary: { label: "5h", remainingPercent: 72, resetsAt: resetUnix },
      secondary: { label: "7d", remainingPercent: 65, resetsAt: resetUnix + 5 * 86400 },
      fetchedAt: Math.floor(nowMs / 1000),
    },
    undefined,
    nowMs,
  );
  assert.ok(pill);
  assert.match(pill.text, /^AGY · 5h 72% · \d{2}:\d{2}$/);
  assert.equal(pill.isWarning, false);
  assert.equal(formatQuotaPill(null, null, undefined, nowMs), null);
});

test("formatQuotaPill switches to tight weekly window and supports Claude /usage capture", () => {
  const nowMs = Date.UTC(2026, 11, 15, 8, 30, 0);
  const codex = formatQuotaPill(
    "codex",
    {
      agent: "codex",
      primary: { label: "5h", remainingPercent: 88, resetsAt: Math.floor(nowMs / 1000) + 7200 },
      secondary: { label: "7d", remainingPercent: 10, resetsAt: Math.floor(nowMs / 1000) + 3 * 86400 },
      fetchedAt: Math.floor(nowMs / 1000),
    },
    undefined,
    nowMs,
  );
  assert.ok(codex);
  assert.match(codex.text, /^Codex · 7d 10% · \d{2}-\d{2} \d{2}:\d{2}$/);
  assert.equal(codex.isWarning, true);

  const captured = captureQuotaFromPtyChunk(undefined, "5h limit: 24% used · resets at 21:15");
  const claude = formatQuotaPill("claude", null, captured, nowMs);
  assert.ok(claude);
  assert.equal(claude.text, "Claude · 5h 76% · 21:15");
});
