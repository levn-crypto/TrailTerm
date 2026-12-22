import test from "node:test";
import assert from "node:assert/strict";
import { applyOptimisticStage } from "../src/features/git/gitOptimistic.ts";

const base = {
  isGitRepo: true,
  branch: "main",
  headCommit: "abcdef12",
  ahead: 0,
  behind: 0,
  staged: [{ relativePath: "a.ts", status: "M", conflicted: false }],
  unstaged: [
    { relativePath: "b.ts", status: "M", conflicted: false },
    { relativePath: "c.ts", status: "U", conflicted: false },
  ],
};

test("staging moves a file immediately and maps untracked U to A", () => {
  const next = applyOptimisticStage(base, { kind: "stage", path: "c.ts" });
  assert.deepEqual(next.staged.map((f) => `${f.relativePath}:${f.status}`), ["a.ts:M", "c.ts:A"]);
  assert.deepEqual(next.unstaged.map((f) => f.relativePath), ["b.ts"]);
});

test("unstaging moves a file immediately and restores A to U", () => {
  const staged = applyOptimisticStage(base, { kind: "stage", path: "c.ts" });
  const back = applyOptimisticStage(staged, { kind: "unstage", path: "c.ts" });
  assert.deepEqual(back.staged.map((f) => f.relativePath), ["a.ts"]);
  assert.deepEqual(back.unstaged.map((f) => `${f.relativePath}:${f.status}`), ["b.ts:M", "c.ts:U"]);
});

test("stageAll and unstageAll deduplicate paths present in both lists", () => {
  const both = {
    ...base,
    unstaged: [
      { relativePath: "a.ts", status: "M", conflicted: false },
      { relativePath: "b.ts", status: "U", conflicted: false },
    ],
  };
  const allStaged = applyOptimisticStage(both, { kind: "stageAll" });
  assert.equal(allStaged.unstaged.length, 0);
  assert.deepEqual(allStaged.staged.map((f) => `${f.relativePath}:${f.status}`), ["a.ts:M", "b.ts:A"]);
  const allUnstaged = applyOptimisticStage(allStaged, { kind: "unstageAll" });
  assert.equal(allUnstaged.staged.length, 0);
  assert.deepEqual(allUnstaged.unstaged.map((f) => `${f.relativePath}:${f.status}`), ["a.ts:M", "b.ts:U"]);
});
