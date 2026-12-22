import test from "node:test";
import assert from "node:assert/strict";
import { stackIssue, traceSummary } from "../src/features/graph/traceSelection.ts";

test("trace selection rejects whitespace and limits UTF-8 bytes, including multi-byte input", () => {
  assert.equal(stackIssue(" \r\n "), "trace.unrecognized");
  assert.equal(stackIssue("a".repeat(128 * 1024)), null);
  assert.equal(stackIssue("栈".repeat(44000)), "trace.tooLong");
});

test("trace results separate filtered, missing and file-only frames, retaining business order", () => {
  const first = { relativePath: "app.ts", line: 4, nodeId: "handler" };
  const next = { relativePath: "lib.ts", line: 8, nodeId: "trace:lib.ts:8" };
  const result = traceSummary({ filteredExternalFrames: 2, frames: [first, { relativePath: null }, next] });
  assert.deepEqual(result, { parsed: 5, filtered: 2, missing: 1, unindexed: 1, frames: [first, next] });
});

test("plain text and filtered-only stacks are distinct empty results", () => {
  assert.equal(traceSummary({ frames: [], filteredExternalFrames: 0 }).parsed, 0);
  assert.equal(traceSummary({ frames: [], filteredExternalFrames: 3 }).parsed, 3);
});
