import test from "node:test";
import assert from "node:assert/strict";
import { buildCommitGraph, classifyCommitRefs } from "../src/features/git/commitGraph.ts";

test("linear history stays on lane 0 with continuous rails", () => {
  const rows = buildCommitGraph([
    { hash: "c3", parents: ["c2"], refs: ["HEAD -> main"] },
    { hash: "c2", parents: ["c1"], refs: [] },
    { hash: "c1", parents: [], refs: [] },
  ]);

  assert.equal(rows.length, 3);
  assert.equal(rows[0].lane, 0);
  assert.equal(rows[0].isHead, true);
  assert.equal(rows[0].topLines.length, 0);
  assert.deepEqual(rows[0].bottomLines.map((s) => [s.fromCol, s.toCol]), [[0, 0]]);
  assert.deepEqual(rows[1].topLines.map((s) => [s.fromCol, s.toCol]), [[0, 0]]);
  assert.deepEqual(rows[1].bottomLines.map((s) => [s.fromCol, s.toCol]), [[0, 0]]);
  assert.deepEqual(rows[2].topLines.map((s) => [s.fromCol, s.toCol]), [[0, 0]]);
  assert.equal(rows[2].bottomLines.length, 0);
  assert.equal(rows[2].afterLanes.length, 0);
});

test("merge commit opens a side lane and rejoins parent cleanly", () => {
  const rows = buildCommitGraph([
    { hash: "m1", parents: ["a2", "b1"], refs: ["HEAD -> dev"] },
    { hash: "b1", parents: ["a1"], refs: ["origin/uat"] },
    { hash: "a2", parents: ["a1"], refs: [] },
    { hash: "a1", parents: [], refs: [] },
  ]);

  // m1 is merge on lane 0, spawns lane 1 for b1
  assert.equal(rows[0].lane, 0);
  assert.equal(rows[0].isMerge, true);
  assert.deepEqual(rows[0].bottomLines.map((s) => [s.fromCol, s.toCol]), [[0, 0], [0, 1]]);
  assert.notEqual(rows[0].bottomLines[0].color, rows[0].bottomLines[1].color);

  // b1 sits on lane 1 while lane 0 passes through
  assert.equal(rows[1].lane, 1);
  assert.deepEqual(rows[1].topLines.map((s) => [s.fromCol, s.toCol]), [[0, 0], [1, 1]]);

  // a2 sits on lane 0, sees a1 already expected on lane 1 -> converges lane 0 -> lane 1
  assert.equal(rows[2].lane, 0);
  assert.ok(rows[2].bottomLines.some((s) => s.fromCol === 0 && s.toCol === 1));

  // a1 sits on lane 1 (or single surviving lane) with root termination
  assert.equal(rows[3].afterLanes.length, 0);
});

test("two diverged branch tips use distinct lanes and colors before common base", () => {
  const rows = buildCommitGraph([
    { hash: "uat1", parents: ["base"], refs: ["origin/uat"] },
    { hash: "dev1", parents: ["base"], refs: ["HEAD -> dev"] },
    { hash: "base", parents: [], refs: [] },
  ]);

  assert.equal(rows[0].lane, 0);
  assert.equal(rows[1].lane, 1);
  assert.notEqual(rows[0].color, rows[1].color);
  // dev1 connects into lane 0 expecting base
  assert.ok(rows[1].bottomLines.some((s) => s.fromCol === 1 && s.toCol === 0));
  assert.equal(rows[2].lane, 0);
});

test("classifyCommitRefs prioritizes HEAD and branches over tags and drops origin/HEAD", () => {
  const classified = classifyCommitRefs([
    "tag: dev_v1.0.18",
    "origin/HEAD -> origin/dev",
    "origin/dev",
    "HEAD -> dev",
    "uat",
  ]);
  assert.deepEqual(
    classified.map((r) => [r.kind, r.label]),
    [
      ["head", "dev"],
      ["branch", "uat"],
      ["remote", "origin/dev"],
      ["tag", "dev_v1.0.18"],
    ],
  );
});
