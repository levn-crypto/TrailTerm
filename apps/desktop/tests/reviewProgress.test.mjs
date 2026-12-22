import test from "node:test";
import assert from "node:assert/strict";
import { endProgress, readProgress, reviewQueue, toggleReviewed, watchProgress } from "../src/features/git/reviewProgress.ts";

test("review marks stay within one workspace and manual baseline", () => {
  let n = 0;
  const stop = watchProgress(() => n++);
  toggleReviewed("a", 10, "index.ts", "v1");
  assert.equal(readProgress("b", 10).size, 0);
  assert.equal(readProgress("a", 11).size, 0);
  assert.equal(readProgress("a").size, 0);
  const first = readProgress("a", 10);
  assert.equal(first.get("index.ts"), "v1");
  toggleReviewed("a", 10, "index.ts", "v1");
  assert.equal(readProgress("a", 10).size, 0);
  assert.equal(first.size, 1);
  toggleReviewed("a", 11, "index.ts", "v2");
  endProgress("a", 10);
  assert.equal(readProgress("a", 11).size, 1);
  endProgress("a", 11);
  stop();
  assert.equal(readProgress("a", 11).size, 0);
  assert.equal(n, 4);
});

test("previously edited files go first and later edits resurface", () => {
  const changes = [
    { path: "a", prior: false, version: "v1" },
    { path: "b", prior: true, version: "v2" },
    { path: "c", prior: false, version: "deleted" },
    { path: "d", prior: true },
  ];
  const marked = new Map([["a", "v1"], ["b", "v1"], ["c", "empty"], ["d", "v1"]]);
  const q = reviewQueue(changes, [], marked);
  assert.equal(q.reviewed, 1);
  assert.equal(q.recheck, 3);
  assert.deepEqual(q.rows.filter(r => !r.seen).map(r => r.change.path), ["b", "d", "c"]);
  assert.equal(changes[0].path, "a");
});

test("unavailable and no-longer-listed files are not counted as reviewed", () => {
  const q = reviewQueue([], ["large"], new Map([["large", "v1"], ["reverted", "v1"]]));
  assert.deepEqual(q.absent, ["reverted"]);
  assert.equal(q.reviewed, 0);
});
