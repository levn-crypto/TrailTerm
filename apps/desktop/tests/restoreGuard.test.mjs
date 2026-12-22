import test from "node:test";
import assert from "node:assert/strict";
import { restoreGuard } from "../src/features/git/restoreGuard.ts";

const plan = { writes: ["src/edit.ts", "deleted.ts"], overwrites: ["src/edit.ts"], trash: ["new.ts"] };

test("review separates overwrites from missing files and requires acknowledgement", () => {
  const guard = restoreGuard(plan, [], false);
  assert.deepEqual(guard.recreate, ["deleted.ts"]);
  assert.equal(guard.count, 3);
  assert.equal(guard.allowed, false);
  assert.equal(restoreGuard(plan, ["other.ts"], true).allowed, true);
  assert.equal(restoreGuard({ writes: [], overwrites: [], trash: [] }, [], true).allowed, false);
});

test("an affected draft blocks even an acknowledged restore", () => {
  for (const draft of ["SRC\\Edit.ts", "deleted.ts", "new.ts"]) {
    assert.equal(restoreGuard(plan, [draft], true).allowed, false);
  }
});
