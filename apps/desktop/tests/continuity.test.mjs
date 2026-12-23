import { containsPath, previewInPath, removedNavigation, sourceSelection, dropUnavailable, visitSource, withPosition } from "../src/app/continuity.ts";
import test from "node:test";
import assert from "node:assert/strict";
import { appendPoint, reviewKey, SessionMemory, renamedPath, renamedRecent, renamedNavigation, renamedExpansion } from "../src/app/continuity.ts";

test("unavailable neighbors cannot trap navigation or move the active document", () => {
  const current = { path: "main" };
  const nav = { stack: [{ path: "one" }, { path: "", origin: { page: "terminal", sessionId: "dead" } },
    current, { path: "main", workspacePath: "gone" }], index: 2 };
  const back = dropUnavailable(nav, 1);
  assert.equal(back.stack[back.index], current);
  assert.deepEqual(dropUnavailable(back, 2), { stack: [{ path: "one" }, current], index: 1 });
});

test("repeated graph source clicks keep a single return point and the latest camera", () => {
  const first = visitSource([], -1, { path: "file" }, { page: "graph", nodeId: "a" });
  const origin = { page: "graph", nodeId: "b", camera: { ratio: 1.5 } };
  const again = visitSource(first.stack, first.index, { path: "file" }, origin);
  assert.equal(again.stack.length, 2);
  assert.equal(again.stack[0].origin, origin);
});

test("same relative path in linked workspaces stays distinct across navigation and rename", () => {
  const local = { path: "src/order.ts", line: 4 };
  const linked = { ...local, workspacePath: "D:/linked" };
  const nav = visitSource([local], 0, linked, { page: "graph", nodeId: "order", filter: "cycles" });
  assert.equal(nav.index, 2);
  assert.equal(nav.stack[1].origin.nodeId, "order");
  const moved = renamedNavigation(nav, { oldPath: "src", newPath: "lib" });
  assert.equal(moved.stack[0].path, "lib/order.ts");
  assert.equal(moved.stack[2], linked);
  assert.equal(appendPoint([local], 0, linked).index, 1);
});

test("returning to a page and opening another result replaces its forward branch", () => {
  const first = visitSource([], -1, { path: "a" }, { page: "git" });
  const second = visitSource(first.stack, 0, { path: "b" }, { page: "git" });
  assert.equal(second.index, 1);
  assert.equal(second.stack[0].path, "b");
  assert.equal(second.stack[1].path, "b");
  assert.equal(first.stack[0].path, "a");
});

test("selection belongs to a visit even when F12 targets the same file", () => {
  const stack = [{ path: "a", line: 1 }, { path: "a", line: 10 }];
  const position = { anchor: 11, head: 19, top: 80, left: 10 };
  const saved = withPosition(stack, 0, position);
  assert.deepEqual(saved[0].position, position);
  assert.equal(saved[1].position, undefined);
  assert.equal(stack[0].position, undefined);
});

test("terminal and search origins stay bounded with their source targets", () => {
  let nav = { stack: [], index: -1 };
  for (let i = 0; i < 30; i++) {
    nav = visitSource(nav.stack, nav.index, { path: "api.ts" }, { page: "terminal", sessionId: String(i) });
  }
  assert.equal(nav.stack.length, 50);
  assert.equal(nav.stack[48].origin.sessionId, "29");
  const next = visitSource(nav.stack, 48, { path: "api.ts" }, { page: "search", location: { top: 430 } });
  assert.equal(next.stack[next.index - 1].origin.location.top, 430);
});

test("file rename preserves MRU order, deduplicates destinations and respects path boundaries", () => {
  const change = { oldPath: "app.ts", newPath: "App.ts" };
  assert.deepEqual(renamedRecent(["other", "app.ts", "App.ts"], change), ["other", "App.ts"]);
  assert.equal(renamedPath("app.tsx", change), "app.tsx");
  assert.equal(renamedPath("dir/app.ts", change), "dir/app.ts");
});

test("directory move updates both sides of history without losing selections or search origin", () => {
  const change = { oldPath: "src/api", newPath: "lib/http/api" };
  const nav = { index: 1, stack: [
    { path: "src/api/a.ts", line: 18, search: true },
    { path: "src/api2/b.ts" },
    { path: "src/api/sub/c.ts", startByte: 10, endByte: 20 },
  ] };
  assert.deepEqual(renamedNavigation(nav, change), { index: 1, stack: [
    { path: "lib/http/api/a.ts", line: 18, search: true },
    { path: "src/api2/b.ts" },
    { path: "lib/http/api/sub/c.ts", startByte: 10, endByte: 20 },
  ] });
  assert.deepEqual(renamedExpansion(new Set(["src/api", "src/api/sub", "src/api2"]), change),
    new Set(["lib", "lib/http", "lib/http/api", "lib/http/api/sub", "src/api2"]));
});

test("drafts follow branch, detached drafts follow commit", () => {
  const memory = new SessionMemory();
  memory.save(reviewKey("a", "main", "one"), "draft");
  assert.equal(memory.get(reviewKey("a", "main", "two")), "draft");
  assert.equal(memory.get(reviewKey("b", "main", "one")), undefined);
  assert.equal(memory.get(reviewKey("a", "dev", "one")), undefined);
  assert.notEqual(reviewKey("a", "(detached)", "one"), reviewKey("a", "(detached)", "two"));
});

test("discard unknown workspaces and evict least recently saved entries", () => {
  const memory = new SessionMemory();
  memory.save("", "ignored");
  assert.equal(memory.get(""), undefined);
  for (let i = 0; i <= 16; i++) memory.save(String(i), i);
  assert.equal(memory.get("0"), undefined);
  assert.equal(memory.get("1"), 1);
});

test("reopening current point retains forward history, new target forks it", () => {
  const hit = { path: "a", startByte: 18, endByte: 24, search: true };
  const stack = [hit, { path: "b", line: 5 }];
  assert.equal(appendPoint(stack, 0, { ...hit }).stack, stack);
  const next = appendPoint(stack, 0, { path: "a", line: 42 });
  assert.deepEqual(next.stack, [hit, { path: "a", line: 42 }]);
  assert.equal(next.index, 1);
  for (let i = 0; i < 60; i++) Object.assign(next, appendPoint(next.stack, next.index, { path: "a", line: i + 1 }));
  assert.equal(next.index, 49);
  assert.equal(next.stack[0].line, 11);
});

test("terminal columns and line highlights keep CRLF offsets and clamp to the line", () => {
  const text = "one\r\n中文abc\r\nend";
  assert.deepEqual(sourceSelection(text, 2), {start:5,end:10,line:2,col:1});
  assert.deepEqual(sourceSelection(text, 2, 1, 3), {start:7,end:7,line:2,col:3});
  assert.deepEqual(sourceSelection(text, 2, 1, 99), {start:10,end:10,line:2,col:6});
  assert.deepEqual(sourceSelection("😀a", 1, 1, 2), {start:0,end:0,line:1,col:1});
  assert.equal(sourceSelection(text, 1, 2).end, 10);
  const pt = {path:"a.cs",line:2,col:3};
  assert.equal(appendPoint([pt],0,{...pt,col:4}).stack.length,2);
});

test("recycling a folder prunes only its own visits, including paired origins and image previews", () => {
  const root = "D:/repo";
  const linked = { path: "src/a.ts", workspacePath: "D:/peer" };
  const neighbor = { path: "src-other/b.ts" };
  const image = { path: "./a.png", previewLink: { sessionId: "pty-1", rawPath: "./a.png", cwdHint: "D:/repo/src" } };
  const external = { path: "D:/peer/src/a.png", previewLink: { source: "drop", rawPath: "D:/peer/src/a.png" } };
  const nav = { index: 4, stack: [
    { path: "", origin: { page: "terminal", sessionId: "pty-1" } },
    { path: "src/a.ts" }, linked, image, neighbor, { path: "src/deep/c.ts" }, external,
  ] };
  assert.deepEqual(removedNavigation(nav, root, "src"), { stack: [linked, neighbor, external], index: 1 });
  assert.equal(previewInPath(root, "src", { source: "drop", rawPath: "d:\\repo\\src\\test.png" }), true);
  assert.equal(previewInPath(root, "src", { rawPath: "../test.png", sessionId: "s", cwdHint: "D:/repo/src" }), false);
});

test("recycling the current file removes all its visits and keeps similarly named paths", () => {
  const path = "resources/application-show.yml";
  assert.equal(containsPath(path, path + ".bak"), false);
  const other = { path: path + ".bak" };
  const stack = [{ path }, other, { path, line: 12 }];
  assert.deepEqual(removedNavigation({ stack, index: 2 }, "D:/repo", path), { stack: [other], index: 0 });
  assert.deepEqual(removedNavigation({ stack: [{ path }], index: 0 }, "D:/repo", path), { stack: [], index: -1 });
});
