import test from "node:test";
import assert from "node:assert/strict";
import { copyOutput } from "../src/features/terminal/copyOutput.ts";

test("terminal copy preserves the exact selection without reading scrollback", async () => {
  const writes = [];
  const result = await copyOutput("  a\r\n", assert.fail, async text => writes.push(text));
  assert.deepEqual(writes, ["  a\r\n"]);
  assert.equal(result.key, "term.copiedSel");
});

test("without selection, only nonblank recent output can be copied", async () => {
  const writes = [];
  const copy = text => copyOutput("", async () => text, async value => writes.push(value));
  assert.equal((await copy(" \n")).key, "term.noRecentOutput");
  assert.deepEqual(await copy("ok"), { key: "term.copiedRecent", count: 2 });
  assert.deepEqual(writes, ["ok"]);
});

test("clipboard and terminal errors never report copy success", async () => {
  const fail = async () => { throw new Error("denied"); };
  assert.equal((await copyOutput("selected", assert.fail, fail)).key, "term.copyFailed");
  assert.equal((await copyOutput("", async () => "output", fail)).key, "term.copyFailed");
  assert.equal((await copyOutput("", fail, assert.fail)).key, "term.copyFailed");
});
