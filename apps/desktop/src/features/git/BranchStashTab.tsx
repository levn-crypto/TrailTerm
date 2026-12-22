import { useCallback, useEffect, useState } from "react";
import {
  gitCheckoutRemoteBranch,
  gitDeleteBranch,
  gitListBranches,
  gitListRemoteBranches,
  gitListStashes,
  gitMergeBranch,
  gitStashApply,
  gitStashDrop,
  gitStashPush,
  gitSwitchBranch,
  type GitBranchEntryDto,
  type GitRemoteBranchDto,
  type GitStashEntryDto,
} from "../../bridge/searchGit";
import { useI18n } from "../../i18n";

function parseErr(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err);
  try {
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed === "object" && parsed !== null && "message" in parsed && typeof parsed.message === "string") {
      return parsed.message;
    }
  } catch {
    // Plain text
  }
  return raw;
}

function formatStashTime(ts: number): string {
  if (!ts) return "";
  try {
    return new Date(ts * 1000).toLocaleString();
  } catch {
    return "";
  }
}

export function BranchStashTab(props: {
  hasDrafts: boolean;
  workspaceId?: string;
  refreshKey?: number;
  disabled: boolean;
  hasLocalChanges: boolean;
  onMutated: () => Promise<void>;
  onStashCountChange?: (count: number) => void;
  onNotify: (msg: string) => void;
}) {
  const { t } = useI18n();
  const [branches, setBranches] = useState<GitBranchEntryDto[]>([]);
  const [remoteBranches, setRemoteBranches] = useState<GitRemoteBranchDto[]>([]);
  const [stashes, setStashes] = useState<GitStashEntryDto[]>([]);
  const [newBranch, setNewBranch] = useState("");
  const [showNewBranch, setShowNewBranch] = useState(false);
  const [remotesCollapsed, setRemotesCollapsed] = useState(true);
  const [stashMsg, setStashMsg] = useState("");
  const [showNewStash, setShowNewStash] = useState(false);
  const [stashesCollapsed, setStashesCollapsed] = useState(false);
  const [includeUntracked, setIncludeUntracked] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const loadData = useCallback(async () => {
    try {
      const [br, rem, st] = await Promise.all([gitListBranches(), gitListRemoteBranches(), gitListStashes()]);
      setBranches(br);
      setRemoteBranches(rem);
      setStashes(st);
      props.onStashCountChange?.(st.length);
    } catch (err) {
      setError(parseErr(err));
    }
  }, [props]);

  useEffect(() => {
    void loadData();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.workspaceId, props.refreshKey]);

  async function runOp(fn: () => Promise<void>, changesFiles = true) {
    if (busy || props.disabled) return;
    if (changesFiles && props.hasDrafts) return props.onNotify(t("draft.saveFirst"));
    setBusy(true);
    setError("");
    try {
      await fn();
      await loadData();
      await props.onMutated();
    } catch (err) {
      const msg = parseErr(err);
      if (msg.toLowerCase().includes("uncommitted changes")) {
        setError(t("git.branchDirtyHint"));
      } else {
        setError(msg);
      }
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="ae-scroll" style={{ flex: 1, padding: "10px 14px", display: "flex", flexDirection: "column", gap: 10 }}>
      {error && <div className="ae-error-inline" role="alert" style={{ margin: 0 }}>{error}</div>}

      <section className="ae-git-section">
        <div className="ae-git-sec-head">
          <span>{t("git.branchesTitle", { count: branches.length })}</span>
          <button
            type="button"
            className="ae-icon-btn"
            title={t("git.createSwitchBtn")}
            aria-label={t("git.createSwitchBtn")}
            disabled={busy || props.disabled}
            onClick={() => setShowNewBranch((v) => !v)}
          >
            {showNewBranch ? "✕" : "+"}
          </button>
        </div>

        {showNewBranch && (
          <form
            className="ae-git-inline-form"
            onSubmit={(e) => {
              e.preventDefault();
              const clean = newBranch.trim();
              if (!clean) return;
              void runOp(async () => {
                const switched = await gitSwitchBranch(clean, true, props.workspaceId);
                setNewBranch("");
                setShowNewBranch(false);
                props.onNotify(t("git.switchedToast", { branch: switched }));
              });
            }}
          >
            <input
              className="ae-input mono"
              autoFocus
              style={{ flex: 1, fontSize: 11.5 }}
              value={newBranch}
              disabled={busy || props.disabled}
              onChange={(e) => setNewBranch(e.target.value)}
              onKeyDown={(e) => { if (e.key === "Escape") setShowNewBranch(false); }}
              placeholder={t("git.newBranchPlaceholder")}
            />
            <button type="submit" className="ae-btn primary" style={{ padding: "3px 9px", fontSize: 11 }} disabled={busy || props.disabled || !newBranch.trim()}>
              {t("git.createSwitchBtn")}
            </button>
          </form>
        )}

        <div>
          {branches.map((b) => (
            <div
              key={b.name}
              className={`ae-git-row${b.current ? " active" : ""}`}
              style={{ cursor: b.current || b.checkedOutElsewhere ? "default" : "pointer" }}
              title={b.upstream ? `${b.name} → ${b.upstream} (${b.headSha})` : `${b.name} (${b.headSha})`}
              onDoubleClick={() => {
                if (b.current || b.checkedOutElsewhere || busy || props.disabled) return;
                void runOp(async () => {
                  const switched = await gitSwitchBranch(b.name, false, props.workspaceId);
                  props.onNotify(t("git.switchedToast", { branch: switched }));
                });
              }}
            >
              <span className={`ae-tl-dot${b.current ? " head" : ""}`} aria-hidden="true" />
              <span className="mono ae-git-fname" style={{ fontWeight: b.current ? 650 : 500, overflow: "hidden", textOverflow: "ellipsis" }}>
                {b.name}
              </span>
              {b.checkedOutElsewhere && <span className="ae-pill amber" style={{ fontSize: 9.5 }}>{t("git.otherWorktree")}</span>}
              <span className="ae-git-fdir">{b.upstream ? `→ ${b.upstream}` : ""}</span>
              <span className="mono" style={{ fontSize: 10.5, color: "var(--ink-2)", flexShrink: 0 }}>{b.headSha}</span>
              {!b.current && !b.checkedOutElsewhere && (
                <span className="ae-git-row-acts">
                  <button
                    type="button"
                    className="ae-btn"
                    style={{ padding: "1px 7px", fontSize: 10.5 }}
                    disabled={busy || props.disabled}
                    onClick={(e) => {
                      e.stopPropagation();
                      void runOp(async () => {
                        const switched = await gitSwitchBranch(b.name, false, props.workspaceId);
                        props.onNotify(t("git.switchedToast", { branch: switched }));
                      });
                    }}
                  >
                    {t("git.switchBtn")}
                  </button>
                  <button
                    type="button"
                    className="ae-btn"
                    style={{ padding: "1px 6px", fontSize: 10.5 }}
                    disabled={busy || props.disabled}
                    title={t("git.mergeBranchBtn")}
                    onClick={(e) => {
                      e.stopPropagation();
                      if (!window.confirm(t("git.mergeBranchConfirm", { branch: b.name }))) return;
                      void runOp(async () => {
                        await gitMergeBranch(b.name);
                        props.onNotify(t("git.mergeBranchDone", { branch: b.name }));
                      });
                    }}
                  >
                    {t("git.mergeBranchBtn")}
                  </button>
                  <button
                    type="button"
                    className="ae-mini-act"
                    style={{ color: "var(--rose)" }}
                    disabled={busy || props.disabled}
                    title={t("git.deleteBranchBtn")}
                    aria-label={t("git.deleteBranchBtn")}
                    onClick={(e) => {
                      e.stopPropagation();
                      if (!window.confirm(t("git.deleteBranchConfirm", { branch: b.name }))) return;
                      void runOp(async () => {
                        try {
                          await gitDeleteBranch(b.name, false);
                        } catch (err) {
                          const msg = parseErr(err);
                          if (msg.toLowerCase().includes("not fully merged")) {
                            if (!window.confirm(t("git.deleteBranchForceConfirm", { branch: b.name }))) return;
                            await gitDeleteBranch(b.name, true);
                          } else {
                            throw err;
                          }
                        }
                        props.onNotify(t("git.deleteBranchDone", { branch: b.name }));
                      }, false);
                    }}
                  >
                    ✕
                  </button>
                </span>
              )}
            </div>
          ))}
        </div>
      </section>

      {remoteBranches.length > 0 && (
        <section className="ae-git-section">
          <div className="ae-git-sec-head">
            <button type="button" className="ae-git-sec-toggle" aria-expanded={!remotesCollapsed} onClick={() => setRemotesCollapsed((v) => !v)}>
              <span className={`ae-git-sec-chev${remotesCollapsed ? "" : " open"}`} aria-hidden="true">▸</span>
              <span>{t("git.remoteBranchesTitle", { count: remoteBranches.length })}</span>
            </button>
          </div>
          {!remotesCollapsed && (
            <div>
              {remoteBranches.map((rb) => (
                <div key={rb.name} className="ae-git-row" style={{ cursor: "default" }} title={`${rb.name} (${rb.headSha})`}>
                  <span className="ae-tl-dot" aria-hidden="true" />
                  <span className="mono ae-git-fname" style={{ fontWeight: 450, overflow: "hidden", textOverflow: "ellipsis" }}>
                    {rb.name}
                  </span>
                  <span className="ae-git-fdir" />
                  <span className="mono" style={{ fontSize: 10.5, color: "var(--ink-2)", flexShrink: 0 }}>{rb.headSha}</span>
                  <span className="ae-git-row-acts">
                    <button
                      type="button"
                      className="ae-btn"
                      style={{ padding: "1px 7px", fontSize: 10.5 }}
                      disabled={busy || props.disabled}
                      onClick={() =>
                        void runOp(async () => {
                          const local = await gitCheckoutRemoteBranch(rb.name);
                          props.onNotify(t("git.switchedToast", { branch: local }));
                        })
                      }
                    >
                      {t("git.checkoutRemoteBtn")}
                    </button>
                    <button
                      type="button"
                      className="ae-btn"
                      style={{ padding: "1px 6px", fontSize: 10.5 }}
                      disabled={busy || props.disabled}
                      onClick={() => {
                        if (!window.confirm(t("git.mergeBranchConfirm", { branch: rb.name }))) return;
                        void runOp(async () => {
                          await gitMergeBranch(rb.name);
                          props.onNotify(t("git.mergeBranchDone", { branch: rb.name }));
                        });
                      }}
                    >
                      {t("git.mergeBranchBtn")}
                    </button>
                  </span>
                </div>
              ))}
            </div>
          )}
        </section>
      )}

      <section className="ae-git-section">
        <div className="ae-git-sec-head">
          <button type="button" className="ae-git-sec-toggle" aria-expanded={!stashesCollapsed} onClick={() => setStashesCollapsed((v) => !v)}>
            <span className={`ae-git-sec-chev${stashesCollapsed ? "" : " open"}`} aria-hidden="true">▸</span>
            <span>{t("git.stashesTitle", { count: stashes.length })}</span>
          </button>
          <button
            type="button"
            className="ae-icon-btn"
            title={t("git.stashSaveBtn")}
            aria-label={t("git.stashSaveBtn")}
            disabled={busy || props.disabled || (!showNewStash && !props.hasLocalChanges)}
            onClick={() => { setShowNewStash((v) => !v); setStashesCollapsed(false); }}
          >
            {showNewStash ? "✕" : "+"}
          </button>
        </div>

        {showNewStash && (
          <form
            className="ae-git-inline-form"
            onSubmit={(e) => {
              e.preventDefault();
              void runOp(async () => {
                await gitStashPush(stashMsg, includeUntracked);
                setStashMsg("");
                setShowNewStash(false);
                props.onNotify(t("git.stashSavedToast"));
              });
            }}
          >
            <input
              className="ae-input"
              autoFocus
              style={{ flex: "1 1 160px", fontSize: 11.5 }}
              value={stashMsg}
              disabled={busy || props.disabled}
              onChange={(e) => setStashMsg(e.target.value)}
              onKeyDown={(e) => { if (e.key === "Escape") setShowNewStash(false); }}
              placeholder={t("git.stashMsgPlaceholder")}
            />
            <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 11, color: "var(--ink-2)", userSelect: "none" }}>
              <input type="checkbox" checked={includeUntracked} onChange={(e) => setIncludeUntracked(e.target.checked)} />
              <span>{t("git.stashIncludeUntracked")}</span>
            </label>
            <button type="submit" className="ae-btn primary" style={{ padding: "3px 9px", fontSize: 11 }} disabled={busy || props.disabled || !props.hasLocalChanges}>
              {t("git.stashSaveBtn")}
            </button>
          </form>
        )}

        {!stashesCollapsed && stashes.length > 0 && (
          <div>
            {stashes.map((s) => (
              <div key={s.stashRef} className="ae-git-row" style={{ cursor: "default" }} title={`${s.stashRef} · ${s.message} (${formatStashTime(s.timestamp)})`}>
                <span className="ae-pill mono" style={{ fontSize: 10, flexShrink: 0 }}>{s.stashRef}</span>
                <span className="ae-git-fdir" style={{ color: "var(--ink-0)", fontFamily: "var(--font-sans)", fontSize: 12 }}>{s.message}</span>
                <span className="ae-git-row-acts">
                  <button
                    type="button"
                    className="ae-btn primary"
                    style={{ padding: "1px 6px", fontSize: 10.5 }}
                    disabled={busy || props.disabled}
                    onClick={() =>
                      void runOp(async () => {
                        await gitStashApply(s.stashRef, true);
                        props.onNotify(t("git.stashPoppedToast", { ref: s.stashRef }));
                      })
                    }
                  >
                    {t("git.stashPop")}
                  </button>
                  <button
                    type="button"
                    className="ae-btn"
                    style={{ padding: "1px 6px", fontSize: 10.5 }}
                    disabled={busy || props.disabled}
                    onClick={() =>
                      void runOp(async () => {
                        await gitStashApply(s.stashRef, false);
                        props.onNotify(t("git.stashAppliedToast", { ref: s.stashRef }));
                      })
                    }
                  >
                    {t("git.stashApply")}
                  </button>
                  <button
                    type="button"
                    className="ae-mini-act"
                    style={{ color: "var(--rose)" }}
                    title={t("git.stashDrop")}
                    aria-label={t("git.stashDrop")}
                    disabled={busy || props.disabled}
                    onClick={() => {
                      if (!window.confirm(t("git.stashDropConfirm", { ref: s.stashRef }))) return;
                      void runOp(async () => {
                        await gitStashDrop(s.stashRef);
                        props.onNotify(t("git.stashDroppedToast", { ref: s.stashRef }));
                      }, false);
                    }}
                  >
                    ✕
                  </button>
                </span>
              </div>
            ))}
          </div>
        )}
      </section>
    </div>
  );
}
