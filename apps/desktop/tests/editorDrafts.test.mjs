// node --experimental-strip-types --test tests/editorDrafts.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { EditorDrafts, documentKey, keyOf } from "../src/features/editor/editorDrafts.ts";

test("position migration retains the final unmount snapshot and isolates same-name linked files", () => {
  const book = new EditorDrafts(() => {});
  const old = documentKey("one", "src/x");
  const linked = documentKey("two", "src/x");
  const next = documentKey("one", "lib/x");
  const live = book.positionSlot(old);
  const pos = { anchor: 15, head: 20, top: 100, left: 3 };
  book.remember(linked, pos);
  book.movePositions("one", path => path.replace("src/", "lib/"));
  live.value = { ...pos, top: 300 };
  assert.equal(book.position(old), undefined);
  assert.deepEqual(book.positionSlot(next).value, { ...pos, top: 300 });
  assert.deepEqual(book.position(linked), pos);
});

const workspace = { workspaceId: "one", rootPath: "D:/one", label: "one" };
const file = { workspaceId: "one", relativePath: "app.py", baseHash: "a", text: "值 = 1\r\n" };
const key = keyOf(file);
const book = () => new EditorDrafts(() => {});

test("same name in another workspace and a linked peek do not share edits", () => {
  const drafts = book();
  const other = { ...file, workspaceId: "two" };
  drafts.edit(file, workspace, "one");
  drafts.edit(other, workspace, "forbidden");
  drafts.edit({ ...file, readOnly: true }, workspace, "read-only");
  assert.equal(drafts.size, 1);
  drafts.edit(other, { ...workspace, workspaceId: "two" }, "two");
  assert.equal(drafts.get(key).text, "one");
  assert.equal(drafts.get(documentKey("two", "app.py")).text, "two");
});

test("visiting another file and reverting a CRLF document do not create phantom edits", () => {
  const drafts = book();
  drafts.edit(file, workspace, "changed");
  drafts.observe(key, { ...file, relativePath: "b.py", baseHash: "b" });
  assert.equal(drafts.get(key).text, "changed");
  assert.equal(drafts.get(key).conflict, false);
  drafts.edit(file, workspace, file.text);
  assert.equal(drafts.size, 0);
});

test("external edits and missing or oversized files preserve both draft and original base", () => {
  const drafts = book();
  drafts.edit(file, workspace, "mine");
  for (const disk of [null, { ...file, readOnly: true }, { ...file, text: "agent", baseHash: "b" }]) {
    drafts.observe(key, disk);
    assert.equal(drafts.get(key).conflict, true);
    assert.equal(drafts.get(key).text, "mine");
    assert.equal(drafts.get(key).base.baseHash, "a");
  }
  drafts.observe(key, file);
  assert.equal(drafts.get(key).conflict, false);
  drafts.observe(key, { ...file, text: "mine", baseHash: "c" });
  assert.equal(drafts.size, 0);
});

test("save acknowledges only submitted text, including typing back to the original while saving", () => {
  for (const typed of ["after", file.text]) {
    const drafts = book();
    drafts.edit(file, workspace, "submitted");
    drafts.edit(file, workspace, typed, true);
    drafts.saved({ ...file, text: "submitted", baseHash: "new" });
    assert.equal(drafts.get(key).text, typed);
    assert.equal(drafts.get(key).base.baseHash, "new");
    drafts.saved({ ...file, text: typed, baseHash: "last" });
    assert.equal(drafts.size, 0);
  }
});

test("navigation cache evicts old clean positions but keeps draft selections", () => {
  const drafts = book();
  const pos = { anchor: 6, head: 2, top: 135, left: 80 };
  drafts.edit(file, workspace, "mine");
  drafts.remember(key, pos);
  for (let i = 0; i < 70; i++) drafts.remember(String(i), pos);
  assert.deepEqual(drafts.position(key), pos);
  assert.equal(drafts.position("0"), undefined);
  assert.equal(drafts.position("69"), pos);
});
