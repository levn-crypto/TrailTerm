import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";
import { deliverPluginText } from "../src/features/terminal/pluginDelivery.ts";

const plugin = path => readFileSync(new URL("../../../plugins/" + path, import.meta.url), "utf8");
const client = plugin("shared/terminal-delivery.js");
const html = plugin("trailterm-db/src/ui.html");

test("all three embedded plugin scripts parse with the shared delivery bridge", () => {
  for (const name of ["ssh", "jumpserver"]) {
    new vm.Script(client + "\n" + plugin("trailterm-" + name + "/src/app.js"));
  }
  const script = html.match(/<script>([\s\S]*?)<\/script>/)[1];
  new vm.Script(script.replace("/* TERMINAL_DELIVERY */", () => client));
});

test("host refuses bad inserts and only confirms completed PTY writes", async () => {
  const writes = [];
  const insert = async text => { writes.push(text); return "delivered"; };
  assert.equal(await deliverPluginText("foo", false, insert), "denied");
  assert.equal(await deliverPluginText("  ", true, insert), "empty");
  assert.equal(await deliverPluginText("a".repeat(4097), true, insert), "too_large");
  assert.deepEqual(writes, []);
  assert.equal(await deliverPluginText("foo", true, async () => "target_closed"), "target_closed");
  assert.equal(await deliverPluginText("foo", true, async () => { throw Error(); }), "failed");
  assert.equal(await deliverPluginText("foo", true, insert), "delivered");
  assert.deepEqual(writes, ["foo"]);
});

test("plugin ignores wrong and stale receipts, times out without resending", () => {
  let receive, expire, seq = 0;
  const sent = [], notices = [];
  const parent = { postMessage: msg => sent.push(msg) };
  const create = vm.runInNewContext(client + "\ncreateTerminalDelivery", {
    parent, window: { addEventListener: (_, fn) => { receive = fn; } },
    setTimeout: fn => { expire = fn; }, clearTimeout() {},
    crypto: { randomUUID: () => String(++seq) },
  });
  const send = create("key", ["trusted"], (msg, error) => notices.push(error), zh => zh);
  send("one");
  const receipt = { source: parent, origin: "trusted", data: {
    type: "trailterm:terminal.inject.result", bridgeToken: "key", requestId: sent[0].requestId, status: "delivered",
  } };
  receive({ ...receipt, origin: "other" });
  receive({ ...receipt, source: {} });
  receive({ ...receipt, data: { ...receipt.data, bridgeToken: "wrong" } });
  assert.deepEqual(notices, []);
  expire();
  assert.equal(sent.length, 1);
  send("two");
  receive(receipt);
  assert.deepEqual(notices, [true]);
  receive({ ...receipt, data: { ...receipt.data, requestId: sent[1].requestId } });
  assert.deepEqual(notices, [true, false]);
});

test("DB keeps full DDL and final constraint across old and new limits", async () => {
  const source = html.slice(html.indexOf("async function sendSchemaToTerminal"), html.indexOf("function renderGrid"));
  for (const length of [3899, 3900, 3901, 4096, 4097, 12000]) {
    const ddl = "DEFAULT '中  文' 😀".padEnd(length - 10, "x") + " UNIQUE(k)";
    assert.equal(ddl.length, length);
    const state = { selectedTable: { ddl }, sqlTab: "data" };
    const sent = [], warnings = [];
    await vm.runInNewContext(source + "\nsendSchemaToTerminal()", {
      state, activeConn: () => ({ id: "test" }), engineKind: () => "sql",
      sendTerminal: value => sent.push(value), render() {},
      trDelivery: zh => zh, showToast: text => warnings.push(text),
    });
    assert.deepEqual(sent, length > 4096 ? [] : [ddl]);
    assert.equal(state.selectedTable.ddl, ddl);
    if (length > 4096) {
      assert.equal(state.sqlTab, "ddl");
      assert.match(warnings[0], /复制/);
    }
  }
});
