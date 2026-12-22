import test from "node:test";
import assert from "node:assert/strict";
import {
  noteAnchor, checkAnchor, checkReviewNotes, chooseReviewTerminal,
  formatReviewNotesForTerminal, updateWorkspaceReviewNotes, workspaceReviewNotes,
} from "../src/features/editor/reviewNotes.ts";

const source = "start\r\nalpha()\r\nbeta()\r\nend\r\n";
const note = { ...noteAnchor(source, 2, 3), id: "n", relativePath: "a.py", comment: "handle errors" };

test("workspace switches preserve notes on the same path without mixing them", () => {
  const first = updateWorkspaceReviewNotes(new Map(), "api", () => [note]);
  assert.equal(workspaceReviewNotes(first, "web").length, 0);
  const second = updateWorkspaceReviewNotes(first, "web", () => [{ ...note, comment: "web only" }]);
  assert.equal(workspaceReviewNotes(second, "api")[0].comment, "handle errors");
  assert.equal(workspaceReviewNotes(second, "web")[0].comment, "web only");
  const cleared = updateWorkspaceReviewNotes(second, "web", () => []);
  assert.equal(cleared.has("web"), false);
  assert.equal(workspaceReviewNotes(cleared, "api"), workspaceReviewNotes(first, "api"));
  assert.equal(updateWorkspaceReviewNotes(cleared, "web", () => []), cleared);
});

test("a linked terminal must be chosen explicitly and a closed choice never falls back", () => {
  const web = { sessionId: "web", isActive: true, local: false };
  const api = { sessionId: "api", isActive: false, local: true };
  const otherApi = { sessionId: "api-2", isActive: false, local: true };
  const choose = (terminals, selectedId) => chooseReviewTerminal(terminals, selectedId, term => term.local);
  assert.equal(choose([web], undefined), undefined);
  assert.equal(choose([web, api], undefined), api);
  assert.equal(choose([web, api, otherApi], undefined), undefined);
  assert.equal(choose([web, api], "web"), web);
  assert.equal(choose([api], "web"), undefined);
});

test("anchors use complete lines, tolerate CRLF and do not guess among duplicates", () => {
  assert.equal(checkAnchor(note, source.replaceAll("\r", "")), undefined);
  assert.equal(checkAnchor(note, source + "more"), undefined);
  assert.deepEqual(checkAnchor(note, "new\n" + source), { reason: "changed", suggestedLine: 3 });
  assert.deepEqual(checkAnchor(note, "new\n" + source + source), { reason: "changed" });
  assert.deepEqual(checkAnchor(note, "new\nXalpha()\nbeta()"), { reason: "changed" });
  assert.deepEqual(checkAnchor(note, null), { reason: "missing" });
  assert.deepEqual(checkAnchor(note, "start\nalpha()\nchanged\nend"), { reason: "changed" });
  assert.deepEqual(checkAnchor(note, source.replace("start", "other")), { reason: "changed", suggestedLine: 2 });
});

test("the visible diff right side is captured before subsequent changes", () => {
  const anchor = noteAnchor(source, 2, 3, { hunks: [{ lines: [
    { newLine: null, text: "removed" }, { newLine: 2, text: "previous()\r" },
  ] }] });
  assert.equal(anchor.excerpt, "previous()\nbeta()");
  assert.equal(checkAnchor(anchor, source).reason, "changed");
});

test("one read per path, order preserved, any unsafe location blocks the entire batch", async () => {
  const notes = [note, { ...note, relativePath: "gone.py", id: "b" }, { ...note, id: "c" }];
  let reads = 0;
  const checked = await checkReviewNotes(notes, async path => {
    reads++;
    if (path === "gone.py") throw Error("denied");
    return source;
  }, () => undefined);
  assert.equal(reads, 2);
  assert.deepEqual(checked.map(n => n.id), ["n", "b", "c"]);
  assert.equal(checked[1].issue.reason, "missing");
  assert.equal(formatReviewNotesForTerminal(checked, "en"), "");
});

test("unsaved edits require saving, explicit rebind restores the new range without sending code", async () => {
  const moved = "new\n" + source;
  const rebound = { ...note, ...noteAnchor(moved, 3, 4) };
  const draft = await checkReviewNotes([rebound], async () => source, () => moved);
  assert.equal(draft[0].issue.reason, "draft");
  const saved = await checkReviewNotes([rebound], async () => moved, () => undefined);
  const prompt = formatReviewNotesForTerminal(saved, "zh-CN", "D:\\repo");
  assert.match(prompt, /@D:\/repo\/a.py:L3-L4/);
  assert.ok(!prompt.includes("alpha") && !prompt.includes("beta"));
});
