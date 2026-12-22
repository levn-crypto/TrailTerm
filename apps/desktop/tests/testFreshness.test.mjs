import test from "node:test";
import assert from "node:assert/strict";
import { currentPass, testEvidenceKey } from "../src/features/tests/testFreshness.ts";

const pass = { runStatus: "SUCCEEDED", testStatus: "PASSED", stale: false, freshness: "matched" };

test("only a successful matching run with no drafts gets a current pass", () => {
  assert.equal(currentPass(pass, false), true);
  assert.equal(currentPass(pass, true), false);
  for (const change of [{ stale: true }, { runStatus: "FAILED" }, { testStatus: "FAILED" },
    { testStatus: "UNKNOWN" }, { testStatus: "TIMED_OUT" }]) {
    assert.equal(currentPass({ ...pass, ...change }, false), false);
  }
});

test("history, failed verification and stale inputs have distinct explanations", () => {
  for (const [freshness, key] of Object.entries({
    unchecked: "git.testHistory", unverified: "git.testMismatch",
    filesChanged: "tests.filesChanged", revisionChanged: "tests.revisionChanged",
  })) {
    assert.equal(testEvidenceKey(freshness, false), key);
    assert.equal(currentPass({ ...pass, freshness }, false), false);
  }
  assert.equal(testEvidenceKey("matched", true), "git.testDrafts");
  assert.equal(testEvidenceKey("matched", false), "git.testMatched");
});
