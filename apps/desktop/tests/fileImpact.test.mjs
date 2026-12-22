import test from "node:test";
import assert from "node:assert/strict";
import { inspectFile } from "../src/features/git/fileImpact.ts";

const target = { workspaceId: "api", path: "app/order.py", status: "M", version: "v1" };
const file = { workspaceId: "api", relativePath: target.path, baseHash: "v1" };
const impact = {
  snapshotId: "snap", changedNodeIds: ["order"],
  affectedSymbols: [
    { id: "order", file: target.path, hop: 0 },
    { id: "service", file: "service.py", hop: 1 },
    { id: "route", file: "api.py", hop: 2 },
  ],
  affectedEndpoints: [{ relativePath: "api.py" }],
  crossRepoCallers: [{ workspaceLabel: "web", relativePath: "order.ts" }],
  recommendedTests: ["test_order.py"],
};

test("single-file analysis never mixes the remaining working tree into the query", async () => {
  const result = await inspectFile(target, async (paths, workspace) => {
    assert.deepEqual(paths, [target.path]);
    assert.equal(workspace, "api");
    return impact;
  }, async (snapshot, seed) => {
    assert.deepEqual([snapshot, seed], ["snap", "order"]);
    return file;
  });
  assert.equal(result.state, "ready");
  assert.equal(result.changedSince, false);
  assert.equal(result.direct[0].id, "service");
  assert.equal(result.indirect[0].id, "route");
  assert.equal(result.impact.crossRepoCallers[0].workspaceLabel, "web");
});

test("deleted files skip analysis, unmapped files skip snapshot reads", async () => {
  for (const change of [{ status: "D" }, { version: "deleted" }]) {
    const report = await inspectFile({ ...target, ...change }, assert.fail, assert.fail);
    assert.equal(report.state, "deleted");
  }
  const report = await inspectFile(target, async () => ({ changedNodeIds: [], affectedSymbols: [] }), assert.fail);
  assert.equal(report.state, "unmapped");
});

test("an index mismatch or switched workspace suppresses unrelated evidence", async () => {
  for (const verify of [
    async () => ({ ...file, workspaceId: "web" }),
    async () => ({ ...file, relativePath: "other.py" }),
    async () => { throw new Error("stale"); },
  ]) assert.deepEqual(await inspectFile(target, async () => impact, verify), { state: "stale" });
});

test("a later edit is flagged even when the current file maps without callers", async () => {
  const report = await inspectFile(target, async () => ({ ...impact, affectedSymbols: impact.affectedSymbols.slice(0, 1) }),
    async () => ({ ...file, baseHash: "v2" }));
  assert.equal(report.state, "ready");
  assert.equal(report.changedSince, true);
  assert.deepEqual(report.direct, []);
  assert.deepEqual(report.indirect, []);
});
