import assert from "node:assert/strict";
import test from "node:test";
import {
  formatUpdateBytes,
  loadAutoCheckUpdates,
  saveAutoCheckUpdates,
} from "../src/bridge/updater.ts";

test("formatUpdateBytes formats bytes, KB, and MB clearly", () => {
  assert.equal(formatUpdateBytes(0), "0 B");
  assert.equal(formatUpdateBytes(-10), "0 B");
  assert.equal(formatUpdateBytes(512), "512 B");
  assert.equal(formatUpdateBytes(2048), "2.0 KB");
  assert.equal(formatUpdateBytes(150 * 1024), "150 KB");
  assert.equal(formatUpdateBytes(6.5 * 1024 * 1024), "6.5 MB");
});

test("auto-check updates preference defaults true and persists toggles", () => {
  const map = new Map();
  const mockStorage = {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, v),
  };
  assert.equal(loadAutoCheckUpdates(mockStorage), true);
  saveAutoCheckUpdates(false, mockStorage);
  assert.equal(loadAutoCheckUpdates(mockStorage), false);
  saveAutoCheckUpdates(true, mockStorage);
  assert.equal(loadAutoCheckUpdates(mockStorage), true);
  assert.equal(loadAutoCheckUpdates(null), true);
});
