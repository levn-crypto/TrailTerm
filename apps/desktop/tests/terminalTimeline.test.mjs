import assert from "node:assert/strict";
import test from "node:test";
import {
  codexResumeIntent,
  findTerminalPrompt,
  normalizeSubmission,
  TerminalSubmissionInput,
} from "../src/features/terminal/terminalTimeline.ts";

function fakeTerminal(lines) {
  const rows = lines.map((text) => ({
    isWrapped: false,
    translateToString: () => text,
  }));
  const buffer = {
    type: "normal",
    baseY: 0,
    cursorY: Math.max(0, rows.length - 1),
    length: rows.length,
    getLine: (index) => rows[index],
  };
  return {
    buffer: { active: buffer },
    registerMarker: (offset) => ({
      line: buffer.baseY + buffer.cursorY + offset,
      dispose() {},
    }),
  };
}

test("normalizeSubmission collapses whitespace and trims ends", () => {
  assert.equal(normalizeSubmission("  hello\t\r\n  world  "), "hello world");
});

test("TerminalSubmissionInput tracks typing, editing, paste, and enter", () => {
  const tracker = new TerminalSubmissionInput();
  assert.equal(tracker.input("op"), undefined);
  assert.equal(tracker.input("encode"), undefined);
  assert.equal(tracker.input("\r"), "opencode");

  tracker.paste("check pi timeline");
  assert.equal(tracker.input("\x7f"), undefined);
  assert.equal(tracker.input("e"), undefined);
  assert.equal(tracker.input("\n"), "check pi timeline");
});

test("codexResumeIntent detects UUID and --last launches", () => {
  const uuid = "12345678-1234-1234-1234-123456789012";
  assert.deepEqual(codexResumeIntent(`codex resume ${uuid}`), {
    sessionId: uuid,
    immediate: true,
  });
  assert.deepEqual(codexResumeIntent("codex resume --last"), {
    sessionId: undefined,
    immediate: true,
  });
  assert.equal(codexResumeIntent("opencode --session ses_abc"), undefined);
});

test("findTerminalPrompt matches standard and heavy vertical border leaders", () => {
  const term = fakeTerminal([
    "› Inspect Codex prompt",
    "┃ > Inspect OpenCode prompt",
    "  assistant output line",
  ]);
  const codexMarker = findTerminalPrompt(term, "Inspect Codex prompt", new Set());
  assert.equal(codexMarker?.line, 0);

  const ocMarker = findTerminalPrompt(term, "Inspect OpenCode prompt", new Set());
  assert.equal(ocMarker?.line, 1);

  assert.equal(
    findTerminalPrompt(term, "Inspect OpenCode prompt", new Set([1])),
    undefined,
  );
});
