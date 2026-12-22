import test from "node:test";
import assert from "node:assert/strict";
import { directEndpoint, endpointCandidates, sourceLocation } from "../src/features/graph/sourceEndpoint.ts";

const get = { httpMethod: "GET", normalizedPath: "/users", rawPath: "/users", resolutionStatus: "resolved",
  relativePath: "routes.ts", startByte: 0, endByte: 100, framework: "express" };
const post = { ...get, httpMethod: "POST" };
const peer = { ...get, isLinked: true, workspacePath: "D:/server" };
const site = { method: "GET", path: "/users" };
const match = (text, endpoints, sites = [], path = "routes.ts") =>
  endpointCandidates(endpoints, sites, path, sourceLocation(text, 0), text);

test("UTF-8 locations include Chinese, non-BMP characters and CRLF", () => {
  const text = "// 订单 😀\r\n  fetch('/users')\r\n";
  const point = sourceLocation(text, text.indexOf("/users"));
  assert.equal(point.startByte, Buffer.byteLength("// 订单 😀\r\n"));
  assert.equal(point.byteOffset, Buffer.byteLength("// 订单 😀\r\n  fetch('"));
  assert.equal(point.query, "/users");
});

test("exact methods beat ANY and identical routes across repos remain ambiguous", () => {
  const any = { ...get, httpMethod: "ANY" };
  const partial = { ...get, resolutionStatus: "partial" };
  assert.deepEqual(match("fetch(url)", [post, any, partial, get, peer], [site]), [get, peer]);
  assert.deepEqual(match("fetch(url)", [any, post], [site]), [any]);
  assert.deepEqual(match("fetch(url)", [post, partial], [site]), []);
});

test("dynamic requests do not select the enclosing handler", () => {
  assert.deepEqual(match("return fetch(url)", [get]), []);
  assert.equal(sourceLocation("return fetch(url)", 9).query, "fetch");
  assert.deepEqual(match("axios.post(prefix + id)", [get]), []);
});

test("local route spans and preceding Python decorators exclude peer handlers", () => {
  const code = "@app.get('/users')\n@auth\ndef users(): pass";
  const local = { ...get, relativePath: "app.py", startByte: code.indexOf("def") };
  assert.deepEqual(match(code, [local, { ...local, isLinked: true }], [], "app.py"), [local]);
  assert.deepEqual(match("return rows", [get, peer]), [get]);
  assert.deepEqual(match("return rows", [peer]), []);
});

test("Express registration finds named handler in another local file", () => {
  assert.deepEqual(match("app.post('/users', save)", [get, post, peer], [], "server.ts"), [post]);
  assert.deepEqual(match("app.post('/users' + id, save)", [post], [], "server.ts"), []);
  assert.equal(directEndpoint([post], [], "server.ts"), undefined);
});

test("only a unique resolved request or local route can open automatically", () => {
  assert.equal(directEndpoint([peer], [site], "client.ts"), peer);
  assert.equal(directEndpoint([get, peer], [site], "client.ts"), undefined);
  assert.equal(directEndpoint([get], [site, site], "client.ts"), undefined);
  assert.equal(directEndpoint([get], [], "routes.ts"), get);
  assert.equal(directEndpoint([{ ...get, resolutionStatus: "partial" }], [], "routes.ts"), undefined);
});
