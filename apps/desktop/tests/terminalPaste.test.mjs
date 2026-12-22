import test from "node:test";
import assert from "node:assert/strict";
import {
  decideTerminalPaste,
  formatTerminalPaste,
  LARGE_AGENT_PASTE_CHARS,
  LARGE_PWSH_PASTE_CHARS,
} from "../src/features/terminal/terminalPaste.ts";

test("formatTerminalPaste normalizes CRLF and wraps bracketed paste safely", () => {
  assert.equal(formatTerminalPaste("line1\r\nline2\nline3", false), "line1\rline2\rline3");
  assert.equal(
    formatTerminalPaste("hello\r\nworld", true),
    "\x1b[200~hello\rworld\x1b[201~",
  );
  // Embedded bracketed paste markers are stripped to prevent paste breakout
  assert.equal(
    formatTerminalPaste("safe\x1b[201~evil\x1b[200~tail", true),
    "\x1b[200~safeeviltail\x1b[201~",
  );
});

test("decideTerminalPaste routes large agent pastes to temp file and large pwsh pastes to native Ctrl+V", () => {
  const small = "short text";
  const bigAgent = "x".repeat(LARGE_AGENT_PASTE_CHARS);
  const bigPwsh = "y".repeat(LARGE_PWSH_PASTE_CHARS);

  assert.equal(
    decideTerminalPaste({ text: small, bracketedPasteMode: false, activeAgent: "codex", shell: "pwsh", forceRaw: false }).mode,
    "raw",
  );
  assert.equal(
    decideTerminalPaste({ text: bigAgent, bracketedPasteMode: false, activeAgent: "codex", shell: "pwsh", forceRaw: false }).mode,
    "temp_file",
  );
  assert.equal(
    decideTerminalPaste({ text: bigAgent, bracketedPasteMode: false, activeAgent: "codex", shell: "pwsh", forceRaw: true }).mode,
    "raw",
  );
  assert.equal(
    decideTerminalPaste({ text: bigPwsh, bracketedPasteMode: false, activeAgent: null, shell: "pwsh", forceRaw: false }).mode,
    "native_ctrl_v",
  );
  assert.equal(
    decideTerminalPaste({ text: bigPwsh, bracketedPasteMode: false, activeAgent: null, shell: "bash", forceRaw: false }).mode,
    "raw",
  );
});
