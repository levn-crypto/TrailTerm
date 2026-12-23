import test from "node:test";
import assert from "node:assert/strict";
import { isClaudeCrossWorkspace } from "../src/features/terminal/sessionForkHint.ts";

test("non-Claude providers are never flagged as Claude cross-workspace", () => {
  for (const provider of ["codex", "pi", "opencode", "agy", undefined]) {
    assert.equal(isClaudeCrossWorkspace(provider, "D:/other", ["D:/repo"]), false);
  }
});

test("Claude sessions inside active or linked workspaces can fork natively", () => {
  const roots = ["D:\\repo", "E:/linked"];
  assert.equal(isClaudeCrossWorkspace("claude", "D:/repo", roots), false);
  assert.equal(isClaudeCrossWorkspace("claude", "d:\\repo\\apps\\web\\", roots), false);
  assert.equal(isClaudeCrossWorkspace("claude", "\\\\?\\D:\\repo\\crates", roots), false);
  assert.equal(isClaudeCrossWorkspace("claude", "e:/linked/pkg", roots), false);
});

test("Claude sessions in unlinked or sibling directories or without cwd are flagged", () => {
  const roots = ["D:/repo", "E:/linked"];
  assert.equal(isClaudeCrossWorkspace("claude", "D:/other", roots), true);
  assert.equal(isClaudeCrossWorkspace("claude", "D:/repo-other", roots), true);
  assert.equal(isClaudeCrossWorkspace("claude", null, roots), true);
  assert.equal(isClaudeCrossWorkspace("claude", "   ", roots), true);
});
