import test from "node:test";
import assert from "node:assert/strict";
import { bindPluginTarget, resolvePluginTarget } from "../src/features/terminal/pluginTarget.ts";

const a = { sessionId: "pty-1", workspaceId: "linked", state: "running", exitCode: null };
const b = { ...a, sessionId: "pty-2" };
const target = bindPluginTarget(a, "main");

test("closing the source never redirects to another live terminal", () => {
  for (const sessions of [[b], [b, { ...a, state: "exited" }], [{ ...a, exitCode: 0 }, b]]) {
    assert.equal(resolvePluginTarget(target, sessions, "main"), undefined);
  }
});

test("another terminal taking focus does not change the linked source", () => {
  assert.equal(resolvePluginTarget(target, [b, a], "main"), a);
});

test("late results cannot cross either workspace boundary", async () => {
  let sessions = [a, b];
  const delayed = Promise.resolve().then(() => resolvePluginTarget(target, sessions, "main"));
  sessions = [b, { ...a, workspaceId: "other" }];
  assert.equal(await delayed, undefined);
  assert.equal(resolvePluginTarget(target, [a, b], "other"), undefined);
  assert.equal(resolvePluginTarget(target, [a, b], undefined), undefined);
});

test("missing or exited sources cannot create a binding", () => {
  assert.equal(bindPluginTarget(undefined, "main"), undefined);
  assert.equal(bindPluginTarget(a, undefined), undefined);
  assert.equal(bindPluginTarget({ ...a, state: "exited" }, "main"), undefined);
});
