import type { TestFreshness } from "../../bridge/commands";

export function testEvidenceKey(freshness: TestFreshness, dirty: boolean) {
  if (freshness === "filesChanged") return "tests.filesChanged";
  if (freshness === "revisionChanged") return "tests.revisionChanged";
  if (dirty) return "git.testDrafts";
  if (freshness === "matched") return "git.testMatched";
  return freshness === "unchecked" ? "git.testHistory" : "git.testMismatch";
}

export function currentPass(run: { freshness: TestFreshness; stale: boolean; testStatus: string; runStatus: string }, dirty: boolean) {
  return !dirty && !run.stale && run.freshness === "matched" &&
    run.runStatus === "SUCCEEDED" && run.testStatus === "PASSED";
}
