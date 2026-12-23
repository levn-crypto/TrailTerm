import test from "node:test";
import assert from "node:assert/strict";
import { formatDroppedTerminalPaths, resolveDropTarget } from "../src/app/fileDrop.ts";

const leftPane = {
  sessionId: "pty-1",
  title: "Codex #1",
  rect: { left: 240, top: 80, right: 640, bottom: 700 },
};

const rightPane = {
  sessionId: "pty-2",
  title: "OpenCode #2",
  rect: { left: 642, top: 80, right: 1040, bottom: 700 },
};

test("resolveDropTarget maps physical coordinates with DPI scaling", () => {
  const hit1x = resolveDropTarget({ x: 300, y: 200 }, 1, [leftPane]);
  assert.equal(hit1x.kind, "terminal");
  assert.equal(hit1x.sessionId, "pty-1");

  // 450/1.5 = 300, 300/1.5 = 200 -> inside leftPane
  const hit15x = resolveDropTarget({ x: 450, y: 300 }, 1.5, [leftPane]);
  assert.equal(hit15x.kind, "terminal");
  assert.equal(hit15x.sessionId, "pty-1");

  // 100/1.5 = 66 -> outside leftPane (left sidebar)
  assert.equal(resolveDropTarget({ x: 100, y: 300 }, 1.5, [leftPane]).kind, "preview");
});

test("split terminal panes route independently by cursor position", () => {
  const left = resolveDropTarget({ x: 500, y: 300 }, 1, [leftPane, rightPane]);
  assert.equal(left.kind, "terminal");
  assert.equal(left.sessionId, "pty-1");
  assert.equal(left.title, "Codex #1");

  const right = resolveDropTarget({ x: 750, y: 300 }, 1, [leftPane, rightPane]);
  assert.equal(right.kind, "terminal");
  assert.equal(right.sessionId, "pty-2");
  assert.equal(right.title, "OpenCode #2");
});

test("top preview capsule overrides terminal pane underneath it", () => {
  const overlappingPill = { left: 400, top: 90, right: 680, bottom: 130 };
  const overPill = resolveDropTarget({ x: 500, y: 110 }, 1, [leftPane, rightPane], overlappingPill);
  assert.equal(overPill.kind, "preview");

  const belowPill = resolveDropTarget({ x: 500, y: 200 }, 1, [leftPane, rightPane], overlappingPill);
  assert.equal(belowPill.kind, "terminal");
  assert.equal(belowPill.sessionId, "pty-1");
});

test("open modal blocks terminal injection and routes to preview", () => {
  const target = resolveDropTarget({ x: 500, y: 300 }, 1, [leftPane], null, true);
  assert.equal(target.kind, "preview");
});

test("formatDroppedTerminalPaths escapes spaces, quotes, metacharacters, and strips control chars", () => {
  assert.equal(
    formatDroppedTerminalPaths(["D:\\repo\\main.rs"]),
    "D:\\repo\\main.rs ",
  );
  assert.equal(
    formatDroppedTerminalPaths(["D:\\My Docs\\it's a (test).png", "C:\\tmp\\a.txt\r\n"]),
    "'D:\\My Docs\\it''s a (test).png' C:\\tmp\\a.txt ",
  );
  assert.equal(formatDroppedTerminalPaths(["   \n\r  "]), "");
});
