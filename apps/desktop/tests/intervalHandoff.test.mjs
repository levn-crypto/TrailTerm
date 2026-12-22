import assert from "node:assert/strict";
import test from "node:test";
import { formatIntervalHandoff } from "../src/features/git/formatIntervalHandoff.ts";

const translate = (key, vars) => key + (vars ? " " + Object.values(vars).join(" ") : "");
const input = {
  workspace: "web",
  branch: "dev",
  head: "1234567890",
  started: Date.UTC(2026, 0, 1, 9),
  comparedAt: Date.UTC(2026, 0, 1, 10),
  rows: [],
  unknown: [],
  absent: [],
  unchangedCount: 2,
  evidence: null,
};
const row = (path, seen, changed) => ({
  change: { path, status: "M", prior: changed, diff: { text: "not for handoff" }, version: "private-fingerprint" },
  seen,
  changed,
});

test("handoff gives new reviewers a bounded file list ordered by review status", () => {
  const packet = formatIntervalHandoff({
    ...input,
    rows: [row("done.ts", true, false), row("again.ts", false, true), row("next.ts", false, false)],
    unknown: Array.from({ length: 18 }, (_, index) => "large" + index + ".ts"),
    absent: ["reverted.ts"],
  }, translate);
  assert.ok(packet.indexOf("again.ts") < packet.indexOf("next.ts"));
  assert.ok(packet.indexOf("next.ts") < packet.indexOf("done.ts"));
  assert.match(packet, /interval\.handoffOmitted 6/);
  assert.doesNotMatch(packet, /large12\.ts|not for handoff|private-fingerprint/);
  assert.match(packet, /reverted\.ts/);
  assert.match(packet, /09:00:00 UTC.*10:00:00 UTC/);
  assert.match(packet, /git\.noEvidence/);
});

test("test successes stay historical, and path text cannot insert a new heading", () => {
  const packet = formatIntervalHandoff({
    ...input,
    rows: [row("x\n## next`file.ts", false, false)],
    evidence: { matched: true, run: "SUCCEEDED", test: "PASSED", target: "pytest test_cart.py", endedAtMs: input.started },
  }, translate);
  assert.match(packet, /interval\.handoffTestHistory/);
  assert.match(packet, /pytest test_cart\.py/);
  assert.doesNotMatch(packet, /^## next/m);
  assert.match(packet, /`` x ## next`file\.ts ``/);
  const unavailable = formatIntervalHandoff({ ...input, evidence: undefined }, translate);
  assert.match(unavailable, /interval\.handoffTestUnavailable/);
});
