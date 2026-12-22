// node --experimental-strip-types --test tests/replacePreview.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { buildPreview, hitKey, problemPaths, replaceReasonKey } from "../src/features/search/replacePreview.ts";

const request = { workspaceId: "one", tab: "text", query: "get_(order)", caseSensitive: false,
  wholeWord: false, useRegex: true, pathPrefix: "src" };
const hits = [0, 12].map((byteStart) => ({ byteStart, byteEnd: byteStart + 9, matchText: "get_order" }));
const result = { query: request.query, files: ["src/a.ts", "src/b.ts"].map((relativePath) => ({
  relativePath, fileHash: "hash", hits,
})) };

test("stale query, wrong tab, and missing workspace never produce a write plan", () => {
  for (const update of [{ query: "get_user" }, { query: "" }, { tab: "symbols" }, { workspaceId: "" }]) {
    assert.equal(buildPreview({ ...request, ...update }, result, "value", new Set(), []), null);
  }
});

test("only checked and editable preview entries reach the write request", () => {
  const preview = buildPreview(request, result, "find_$1", new Set([hitKey("src/a.ts", 0)]), ["src/b.ts"]);
  assert.deepEqual(preview.items, [{
    relativePath: "src/a.ts", expectedFileHash: "hash",
    replacements: [{ byteStart: 12, byteEnd: 21, expectedSlice: "get_order", newText: "find_order" }],
  }]);
  assert.deepEqual([...preview.changes], [["src/a.ts:12", "find_order"]]);
  assert.equal(preview.request, request);
});

test("empty replacement is a selected deletion, literal dollar signs are preserved", () => {
  for (const text of ["", "$1"]) {
    const preview = buildPreview({ ...request, useRegex: false }, result, text, new Set(), []);
    assert.equal(preview.changes.size, 4);
    assert.equal(preview.items[0].replacements[0].newText, text);
  }
});

test("recheck only includes distinct paths with conflicts or write failures", () => {
  const entry = (relativePath) => ({ relativePath });
  assert.deepEqual(problemPaths({
    replacedFiles: ["done.ts"], skippedConflicts: [entry("conflict.ts")],
    failed: [entry("blocked.ts"), entry("conflict.ts"), entry("")],
  }), ["conflict.ts", "blocked.ts"]);
  assert.equal(replaceReasonKey("atomic write failed: disk full"), "search.writeFailed");
  assert.equal(replaceReasonKey("file changed on disk since search preview"), "search.changed");
});
