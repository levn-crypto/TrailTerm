import test from "node:test";
import assert from "node:assert/strict";
import {
  adjacentTerminalId,
  applySplitPreset,
  buildTerminalTabLabels,
  findLiveWorkspaceSession,
  MAX_SPLIT_PANES,
  projectSplitLayout,
  removePaneFromSplit,
  replacePaneIdInSplit,
  selectTerminal,
  splitPane,
  toggleCollapseSplit,
  updateSplitRatio,
  visibleLayout,
  visiblePaneIds,
} from "../src/features/terminal/terminalLayout.ts";

const ids = ["a", "b", "c", "d", "e", "f", "g"];

test("free horizontal and vertical splits compose arbitrarily up to MAX_SPLIT_PANES", () => {
  let layout = selectTerminal(null, "a");
  layout = splitPane(layout, "a", "b", "h");
  layout = splitPane(layout, "b", "c", "v");
  assert.deepEqual(visiblePaneIds(layout), ["a", "b", "c"]);
  assert.equal(layout.active, "c");

  const { panes, dividers } = projectSplitLayout(layout);
  assert.equal(panes.size, 3);
  assert.equal(dividers.length, 2);
  assert.equal(panes.get("a").width, 0.5);
  assert.equal(panes.get("a").height, 1);
  assert.equal(panes.get("b").left, 0.5);
  assert.equal(panes.get("b").height, 0.5);
  assert.equal(panes.get("c").top, 0.5);

  // Split up to cap (6 panes) and verify 7th split is ignored safely
  layout = splitPane(layout, "a", "d", "v");
  layout = splitPane(layout, "c", "e", "h");
  layout = splitPane(layout, "d", "f", "h");
  assert.equal(visiblePaneIds(layout).length, MAX_SPLIT_PANES);
  const capped = splitPane(layout, "f", "g", "h");
  assert.equal(visiblePaneIds(capped).length, MAX_SPLIT_PANES);
});

test("selecting a visible pane focuses it; selecting a hidden tab replaces only the active pane", () => {
  let layout = applySplitPreset(selectTerminal(null, "a"), "cols2", ["a", "b", "c"]);
  assert.deepEqual(visiblePaneIds(layout), ["a", "b"]);
  layout = selectTerminal(layout, "b");
  assert.equal(layout.active, "b");
  assert.deepEqual(visiblePaneIds(layout), ["a", "b"]);

  layout = selectTerminal(layout, "c");
  assert.deepEqual(visiblePaneIds(layout), ["a", "c"]);
  assert.equal(layout.active, "c");
});

test("collapse and reopen preserve full split tree and ratios", () => {
  let layout = applySplitPreset(selectTerminal(null, "a"), "grid2x2", ["a", "b", "c", "d"]);
  const { dividers } = projectSplitLayout(layout);
  layout = updateSplitRatio(layout, dividers[0].splitId, 0.35);

  const collapsed = toggleCollapseSplit(layout);
  assert.equal(collapsed.collapsed, true);
  assert.deepEqual(visiblePaneIds(collapsed), ["a"]);

  const reopened = toggleCollapseSplit(collapsed);
  assert.equal(reopened.collapsed, false);
  assert.deepEqual(visiblePaneIds(reopened), ["a", "b", "c", "d"]);
  const after = projectSplitLayout(reopened);
  assert.ok(Math.abs(after.panes.get("a").height - 0.35) < 1e-6);
});

test("detaching a pane promotes its sibling and keeps remaining layout intact", () => {
  const layout = applySplitPreset(selectTerminal(null, "a"), "left1right2", ["a", "b", "c"]);
  const detached = removePaneFromSplit(layout, "b");
  assert.deepEqual(visiblePaneIds(detached), ["a", "c"]);
  const { panes } = projectSplitLayout(detached);
  assert.equal(panes.get("c").height, 1);
});

test("closing a visible pane prunes it cleanly while closing a background tab keeps the split", () => {
  const layout = applySplitPreset(selectTerminal(null, "a"), "cols2", ["a", "b", "c"]);
  assert.equal(visibleLayout(layout, ["a", "b"]), layout);
  const pruned = visibleLayout(layout, ["b", "c"]);
  assert.deepEqual(visiblePaneIds(pruned), ["b"]);
  assert.equal(pruned.active, "b");
  assert.equal(visibleLayout(layout, []), null);
});

test("presets build rows2, cols3, and grid2x2 geometry accurately and clamp ratios", () => {
  const cols3 = applySplitPreset(selectTerminal(null, "a"), "cols3", ["a", "b", "c"]);
  const { panes: p3, dividers: d3 } = projectSplitLayout(cols3);
  assert.ok(Math.abs(p3.get("a").width - 1 / 3) < 1e-6);
  assert.ok(Math.abs(p3.get("b").width - 1 / 3) < 1e-6);
  assert.ok(Math.abs(p3.get("c").width - 1 / 3) < 1e-6);

  const clamped = updateSplitRatio(cols3, d3[0].splitId, 0.01);
  assert.equal(projectSplitLayout(clamped).panes.get("a").width, 0.15);
});

test("keyboard tab navigation wraps around and supports Home/End", () => {
  const short = ["a", "b", "c"];
  assert.equal(adjacentTerminalId(short, "a", "ArrowRight"), "b");
  assert.equal(adjacentTerminalId(short, "c", "ArrowRight"), "a");
  assert.equal(adjacentTerminalId(short, "a", "ArrowLeft"), "c");
  assert.equal(adjacentTerminalId(short, "b", "Home"), "a");
  assert.equal(adjacentTerminalId(short, "b", "End"), "c");
  assert.equal(adjacentTerminalId(short, "b", "Enter"), null);
  assert.equal(adjacentTerminalId([], "a", "ArrowRight"), null);
});

test("terminal tabs show directory name without pwsh prefix, disambiguate duplicates, and keep custom renames", () => {
  const sessions = [
    { sessionId: "s1", workspaceId: "wsA", title: "pwsh #1", cwd: "D:\\ExampleRepo", state: "running" },
    { sessionId: "s2", workspaceId: "wsB", title: "pwsh #2", cwd: "D:\\media-gateway-demo", state: "running" },
    { sessionId: "s3", workspaceId: "wsA", title: "pwsh #3", cwd: "D:\\ExampleRepo", state: "idle" },
    { sessionId: "s4", workspaceId: "wsA", title: "backend-api", cwd: "D:\\ExampleRepo", state: "running" },
  ];
  const labels = buildTerminalTabLabels(sessions);
  assert.equal(labels.get("s1"), "ExampleRepo");
  assert.equal(labels.get("s2"), "media-gateway-demo");
  assert.equal(labels.get("s3"), "ExampleRepo #2");
  assert.equal(labels.get("s4"), "backend-api");
});

test("switching workspaces reuses an existing live session and skips exited ones", () => {
  const sessions = [
    { sessionId: "s1", workspaceId: "wsA", title: "pwsh #1", cwd: "D:\\ExampleRepo", state: "exited" },
    { sessionId: "s2", workspaceId: "wsA", title: "pwsh #2", cwd: "D:\\ExampleRepo", state: "running" },
    { sessionId: "s3", workspaceId: "wsB", title: "pwsh #3", cwd: "D:\\other-repo", state: "idle" },
  ];
  assert.equal(findLiveWorkspaceSession(sessions, "wsA", "d:/examplerepo"), "s2");
  assert.equal(findLiveWorkspaceSession(sessions, "wsB", "d:/other-repo"), "s3");
  assert.equal(findLiveWorkspaceSession(sessions, "wsC", "d:/other"), null);
  assert.equal(findLiveWorkspaceSession(sessions, "wsA", "d:/examplerepo", "s1"), "s2");
});

test("replacePaneIdInSplit swaps a reloaded plugin pane in place while preserving split ratio", () => {
  let layout = selectTerminal(null, "pty-1");
  layout = splitPane(layout, "pty-1", "plugin:db-1", "h");
  layout = updateSplitRatio(layout, layout.root.id, 0.35);
  const next = replacePaneIdInSplit(layout, "plugin:db-1", "plugin:db-2");
  assert.deepEqual(visiblePaneIds(next), ["pty-1", "plugin:db-2"]);
  assert.equal(next.active, "plugin:db-2");
  assert.equal(next.root.ratio, 0.35);
});
