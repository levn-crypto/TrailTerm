import { currentPass, testEvidenceKey } from "./testFreshness";
import { useEffect, useState } from "react";
import {
  approveTestRun,
  cancelTestRun,
  executeTestRun,
  isTauriHost,
  listTestRuns,
  prepareTestRun,
  type PreparedTestRunDto,
  type TestRunRecordDto,
} from "../../bridge/commands";
import { useI18n } from "../../i18n";

export function TestsPanel({ files, workspaceId, workspaceVersion, dirty }: {
  files: string[]; workspaceId?: string; workspaceVersion: number; dirty: boolean;
}) {
  const { t, locale } = useI18n();
  const candidates = files.filter(p => /(?:^|\/)(?:test_[^/]+|[^/]+_test)\.py$/.test(p));
  const [targetTest, setTargetTest] = useState(() => candidates.length === 1 ? candidates[0] : "");
  const [pending, setPending] = useState(false);
  const [filterExpr, setFilterExpr] = useState("");
  const [prepared, setPrepared] = useState<PreparedTestRunDto | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [history, setHistory] = useState<{ key: string; runs: TestRunRecordDto[]; failed: boolean } | null>(null);
  const [runningId, setRunningId] = useState<string | null>(null);
  const [error, setError] = useState("");
  const isTauri = isTauriHost();

  const key = JSON.stringify([workspaceId, workspaceVersion, attempt]);
  const current = history?.key === key && !runningId ? history : null;
  useEffect(() => {
    if (!isTauri || !workspaceId || runningId) return;
    let active = true;
    const timer = window.setTimeout(() => {
      listTestRuns(workspaceId)
        .then(runs => { if (active) setHistory({ key, runs, failed: false }); })
        .catch(() => { if (active) setHistory({ key, runs: [], failed: true }); });
    }, 350);
    return () => { active = false; window.clearTimeout(timer); };
  }, [isTauri, workspaceId, key, runningId]);

  async function handlePrepare() {
    if (pending || !targetTest.trim()) return;
    setPending(true);
    setPrepared(null);
    setError("");
    try {
      const next = await prepareTestRun(targetTest.trim(), filterExpr || undefined, 30000);
      setPrepared(next);
    } catch (err) {
      const message = String(err);
      setError(message.includes("test_python_config") ? t("tests.pythonConfig") :
        message.includes("test_target") ? t("tests.invalid") : message);
    } finally {
      setPending(false);
    }
  }

  async function handleApprove() {
    if (!prepared || pending) return;
    setPending(true);
    setError("");
    try {
      await approveTestRun(prepared.runId, prepared.specFingerprint, prepared.inputManifestHash);
      setPrepared({ ...prepared, approved: true });
    } catch (err) {
      setError(String(err));
    } finally {
      setPending(false);
    }
  }

  async function handleExecute() {
    if (!prepared || !prepared.approved) return;
    setError("");
    setRunningId(prepared.runId);
    try {
      await executeTestRun(prepared.runId, prepared.specFingerprint);
      setPrepared(null);
    } catch (err) {
      setError(String(err));
    } finally {
      setAttempt(n => n + 1);
      setRunningId(null);
    }
  }

  async function handleCancel() {
    if (!runningId) return;
    try {
      await cancelTestRun(runningId);
    } catch (err) {
      setError(String(err));
    }
  }

  if (!isTauri) {
    return (
      <section aria-label="Controlled test runner" style={{ padding: 6 }}>
        <h3>{t("tools.testsTitle")}</h3>
        <p>{t("tests.desktopOnly")}</p>
      </section>
    );
  }

  return (
    <section aria-label="Controlled test runner" style={{ padding: 6 }}>
      <h3 style={{ marginTop: 0 }}>{t("tools.testsTitle")}</h3>
      <p style={{ fontSize: 12, color: "var(--ink-1)" }}>
        {t("tests.desc")}
      </p>
      <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center", marginBottom: 8 }}>
        <label style={{ fontSize: 12 }}>
          {t("tests.target")}{" "}
          <input className="ae-input" style={{ width: 240, display: "inline-block" }} list="pytest-targets"
            placeholder={t("tests.choose")} value={targetTest} onChange={(e) => { setTargetTest(e.target.value); setPrepared(null); setError(""); }}
            disabled={pending || runningId !== null} />
          <datalist id="pytest-targets">{candidates.map(path => <option key={path} value={path} />)}</datalist>
        </label>
        <label style={{ fontSize: 12 }}>
          {t("tests.filter")}{" "}
          <input className="ae-input" style={{ width: 120, display: "inline-block" }} value={filterExpr} onChange={(e) => { setFilterExpr(e.target.value); setPrepared(null); setError(""); }} disabled={pending || runningId !== null} placeholder={t("tests.optional")} />
        </label>
        <button className="ae-btn" disabled={pending || runningId !== null || !targetTest.trim()} onClick={() => void handlePrepare()}>
          {t("tests.prepare")}
        </button>
        <button className="ae-btn" disabled={runningId !== null} onClick={() => setAttempt(n => n + 1)}>
          {t("tests.refreshStatus")}
        </button>
      </div>

      {!candidates.length && <p style={{ fontSize: 12 }}>{t("tests.noCandidates")}</p>}
      {prepared && (
        <div style={{ border: "1px solid var(--line)", borderRadius: 8, padding: 10, marginBottom: 10, fontSize: 12, background: "var(--paper)" }}>
          <p>
            <strong>Prepared Run:</strong> <code>{prepared.runId}</code>{" "}
            <span className="ae-badge">{prepared.approved ? "APPROVED" : "NOT_RUN (Awaiting Approval)"}</span>
          </p>
          <p><strong>Notice:</strong> This command executes repository code. {prepared.isolationNote}</p>
          <p><strong>Executable:</strong> <code>{prepared.executable}</code></p>
          <p><strong>Argv:</strong> <code>{JSON.stringify(prepared.argv)}</code></p>
          <p><strong>CWD:</strong> <code>{prepared.cwd}</code></p>
          <p><strong>Manifest ({prepared.inputFileCount} files):</strong> <code>{prepared.inputManifestHash}</code></p>
          <p><strong>Spec fingerprint:</strong> <code>{prepared.specFingerprint}</code></p>
          <div style={{ display: "flex", gap: 8, marginTop: 8 }}>
            {!prepared.approved && (
              <button className="ae-btn primary" onClick={() => void handleApprove()}>
                {t("tests.approve")}
              </button>
            )}
            {prepared.approved && runningId === null && (
              <button className="ae-btn primary" onClick={() => void handleExecute()}>
                {t("tests.execute")}
              </button>
            )}
            {runningId !== null && (
              <button className="ae-btn" onClick={() => void handleCancel()}>
                {t("tests.cancel")}
              </button>
            )}
          </div>
        </div>
      )}

      {error && <p role="alert">{error}</p>}

      {!runningId && !current && <p>{t("common.loading")}</p>}
      {current?.failed && <p role="alert">{t("tests.checkFailed")}</p>}
      {current && !current.failed && !current.runs.length && <p>{t("git.noEvidence")}</p>}
      {current?.runs.map((r) => (
        <article key={r.runId} style={{ border: "1px solid var(--line)", borderRadius: 8, padding: 10, marginBottom: 8, fontSize: 12, background: "var(--surface)" }}>
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
            <strong>{r.testTarget ?? r.runId}</strong>
            {r.endedAtMs != null && <span>{new Date(r.endedAtMs).toLocaleString(locale)}</span>}
            <span className="ae-badge">Run: {r.runStatus}</span>
            <span className={`ae-badge ${currentPass(r, dirty) ? "good" : ""}`}>
              {t("tests.recorded")}: {r.testStatus}
            </span>
            <span className="ae-badge">Source: {r.resultSource}</span>
            <span>{t(testEvidenceKey(r.freshness, dirty))}</span>
            {r.exitCode !== null && <span className="ae-badge">exit {r.exitCode}</span>}
          </div>
          <p>{r.testTarget && <><code>{r.runId}</code> · </>}Reason: <code>{r.statusReason}</code> · Manifest: <code>{r.inputManifestHash.slice(0, 23)}…</code></p>
          {r.report && (
            <p>
              Total: {r.report.total} · Passed: {r.report.passed} · Failed: {r.report.failed} · Errors: {r.report.errors} · Skipped: {r.report.skipped}
            </p>
          )}
          {r.reportError && <p>Report note: <code>{r.reportError}</code></p>}
          {(r.stdout || r.stderr) && (
            <pre className="ae-pre" style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
              {[r.stdout, r.stderr].filter(Boolean).join("\n--- stderr ---\n")}
            </pre>
          )}
        </article>
      ))}
    </section>
  );
}
