import { useCallback, useEffect, useState } from "react";
import {
  appendEnvEntry,
  inspectEnvFileMasked,
  listEnvFiles,
  readEnvFileRaw,
  revealEnvEntryOnce,
  updateEnvEntry,
  writeEnvFileRaw,
  type EnvFileSummaryDto,
  type MaskedEnvEntryDto,
  type MaskedEnvFileDto,
} from "../bridge/envView";
import { useI18n } from "../i18n";
import { ModalDialog } from "./ModalDialog";

function parseErr(error: unknown): string {
  const raw = error instanceof Error ? error.message : String(error);
  try {
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed === "object" && parsed !== null && "message" in parsed && typeof parsed.message === "string") {
      return parsed.message;
    }
  } catch {
    // Plain error string
  }
  return raw;
}

interface ActiveReveal {
  line: number;
  key: string;
  value: string;
  expiresAt: number;
  remainingSec: number;
}

interface EditingEntry {
  line: number;
  key: string;
  value: string;
}

export function EnvMaskedDialog(props: {
  workspaceId: string;
  onClose: () => void;
  onNotify: (msg: string) => void;
}) {
  const { t } = useI18n();
  const [files, setFiles] = useState<EnvFileSummaryDto[]>([]);
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [masked, setMasked] = useState<MaskedEnvFileDto | null>(null);
  const [mode, setMode] = useState<"kv" | "raw">("kv");
  const [rawContent, setRawContent] = useState("");
  const [rawOriginal, setRawOriginal] = useState("");
  const [rawLoading, setRawLoading] = useState(false);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [revealed, setRevealed] = useState<ActiveReveal | null>(null);
  const [editing, setEditing] = useState<EditingEntry | null>(null);
  const [adding, setAdding] = useState(false);
  const [newKey, setNewKey] = useState("");
  const [newVal, setNewVal] = useState("");

  const rawDirty = mode === "raw" && rawContent !== rawOriginal;

  const wipeSensitiveState = useCallback(() => {
    setRevealed(null);
    setEditing(null);
  }, []);

  const loadRaw = useCallback(async (relPath: string) => {
    setRawLoading(true);
    setError("");
    try {
      const res = await readEnvFileRaw(props.workspaceId, relPath);
      setRawContent(res.content);
      setRawOriginal(res.content);
    } catch (err) {
      setError(`${t("env.loadFailed")} ${parseErr(err)}`);
    } finally {
      setRawLoading(false);
    }
  }, [props.workspaceId, t]);

  const loadFile = useCallback(async (relPath: string, nextMode?: "kv" | "raw") => {
    wipeSensitiveState();
    setAdding(false);
    setSelectedPath(relPath);
    setError("");
    try {
      const detail = await inspectEnvFileMasked(props.workspaceId, relPath);
      setMasked(detail);
      if ((nextMode ?? mode) === "raw") {
        await loadRaw(relPath);
      }
    } catch (err) {
      setMasked(null);
      setError(`${t("env.loadFailed")} ${parseErr(err)}`);
    }
  }, [loadRaw, mode, props.workspaceId, t, wipeSensitiveState]);

  const loadList = useCallback(async () => {
    setLoading(true);
    wipeSensitiveState();
    setError("");
    try {
      const list = await listEnvFiles(props.workspaceId);
      setFiles(list);
      if (list.length > 0) {
        const nextPath = list.some((f) => f.relativePath === selectedPath) && selectedPath
          ? selectedPath
          : list[0].relativePath;
        await loadFile(nextPath);
      } else {
        setSelectedPath(null);
        setMasked(null);
        setRawContent("");
        setRawOriginal("");
      }
    } catch (err) {
      setError(`${t("env.loadFailed")} ${parseErr(err)}`);
    } finally {
      setLoading(false);
    }
  }, [loadFile, props.workspaceId, selectedPath, t, wipeSensitiveState]);

  useEffect(() => {
    void loadList();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.workspaceId]);

  useEffect(() => {
    const onVis = () => {
      if (document.hidden) setRevealed(null);
    };
    document.addEventListener("visibilitychange", onVis);
    return () => document.removeEventListener("visibilitychange", onVis);
  }, []);

  useEffect(() => {
    if (!revealed) return;
    const timer = window.setInterval(() => {
      const leftMs = revealed.expiresAt - Date.now();
      if (leftMs <= 0) setRevealed(null);
      else setRevealed((cur) => (cur ? { ...cur, remainingSec: Math.ceil(leftMs / 1000) } : null));
    }, 250);
    return () => window.clearInterval(timer);
  }, [revealed]);

  function syncEntryCount(path: string, entryCount: number) {
    setFiles((prev) => prev.map((f) => (f.relativePath === path ? { ...f, entryCount } : f)));
  }

  async function switchMode(next: "kv" | "raw") {
    if (next === mode) return;
    setMode(next);
    setError("");
    wipeSensitiveState();
    setAdding(false);
    if (selectedPath) {
      if (next === "raw") await loadRaw(selectedPath);
      else await loadFile(selectedPath, "kv");
    }
  }

  async function handleReveal(entry: MaskedEnvEntryDto) {
    if (!selectedPath) return;
    if (revealed?.line === entry.line && revealed.key === entry.key) {
      setRevealed(null);
      return;
    }
    setError("");
    try {
      const res = await revealEnvEntryOnce(props.workspaceId, selectedPath, entry.line, entry.key, true);
      setRevealed({
        line: res.line,
        key: res.key,
        value: res.value,
        expiresAt: Date.now() + res.ttlMs,
        remainingSec: Math.ceil(res.ttlMs / 1000),
      });
    } catch (err) {
      setError(`${t("env.revealFailed")} ${parseErr(err)}`);
    }
  }

  async function startEdit(entry: MaskedEnvEntryDto) {
    if (!selectedPath) return;
    setError("");
    setRevealed(null);
    if (entry.isEmpty) {
      setEditing({ line: entry.line, key: entry.key, value: "" });
      return;
    }
    try {
      const res = await revealEnvEntryOnce(props.workspaceId, selectedPath, entry.line, entry.key, true);
      setEditing({ line: res.line, key: res.key, value: res.value });
    } catch (err) {
      setError(`${t("env.revealFailed")} ${parseErr(err)}`);
    }
  }

  async function saveEdit() {
    if (!selectedPath || !editing || saving) return;
    setSaving(true);
    setError("");
    try {
      const next = await updateEnvEntry(props.workspaceId, selectedPath, editing.line, editing.key, editing.value);
      setMasked(next);
      syncEntryCount(selectedPath, next.entryCount);
      setEditing(null);
      props.onNotify(t("env.savedToast", { path: selectedPath }));
    } catch (err) {
      setError(`${t("env.saveFailed")} ${parseErr(err)}`);
    } finally {
      setSaving(false);
    }
  }

  async function saveAdd() {
    if (!selectedPath || !newKey.trim() || saving) return;
    setSaving(true);
    setError("");
    try {
      const next = await appendEnvEntry(props.workspaceId, selectedPath, newKey.trim(), newVal);
      setMasked(next);
      syncEntryCount(selectedPath, next.entryCount);
      setNewKey("");
      setNewVal("");
      setAdding(false);
      props.onNotify(t("env.savedToast", { path: selectedPath }));
    } catch (err) {
      setError(`${t("env.saveFailed")} ${parseErr(err)}`);
    } finally {
      setSaving(false);
    }
  }

  async function saveRaw() {
    if (!selectedPath || saving || !rawDirty) return;
    setSaving(true);
    setError("");
    try {
      const next = await writeEnvFileRaw(props.workspaceId, selectedPath, rawContent);
      setMasked(next);
      syncEntryCount(selectedPath, next.entryCount);
      setRawOriginal(rawContent);
      props.onNotify(t("env.savedToast", { path: selectedPath }));
    } catch (err) {
      setError(`${t("env.saveFailed")} ${parseErr(err)}`);
    } finally {
      setSaving(false);
    }
  }

  async function copyKey(key: string) {
    try {
      await navigator.clipboard.writeText(key);
      props.onNotify(t("env.copiedKey", { key }));
    } catch {
      // ignore clipboard denial
    }
  }

  return (
    <ModalDialog title={t("env.title")} onClose={props.onClose} className="ae-env-dialog">
      <div className="ae-dialog-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
        {loading ? (
          <div className="ae-empty-hint">{t("env.loading")}</div>
        ) : files.length === 0 ? (
          <div className="ae-empty-hint">{t("env.emptyFiles")}</div>
        ) : (
          <>
            <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <select
                className="ae-input mono"
                style={{ flex: 1, minWidth: 180, height: 30, fontSize: 12 }}
                value={selectedPath ?? ""}
                onChange={(e) => void loadFile(e.target.value)}
              >
                {files.map((f) => (
                  <option key={f.relativePath} value={f.relativePath}>
                    {f.relativePath} ({f.entryCount})
                  </option>
                ))}
              </select>

              <div className="ae-seg compact">
                <button
                  type="button"
                  className={`ae-seg-btn ${mode === "kv" ? "active" : ""}`}
                  onClick={() => void switchMode("kv")}
                >
                  {t("env.modeKv")}
                </button>
                <button
                  type="button"
                  className={`ae-seg-btn ${mode === "raw" ? "active" : ""}`}
                  onClick={() => void switchMode("raw")}
                >
                  {t("env.modeRaw")}
                </button>
              </div>

              {mode === "kv" ? (
                <button
                  type="button"
                  className="ae-btn primary"
                  style={{ height: 30 }}
                  onClick={() => { setAdding((v) => !v); setEditing(null); }}
                >
                  {t("env.addBtn")}
                </button>
              ) : (
                <button
                  type="button"
                  className="ae-btn primary"
                  style={{ height: 30 }}
                  disabled={!rawDirty || saving}
                  onClick={() => void saveRaw()}
                >
                  {saving ? t("env.saving") : t("env.saveBtn")}
                </button>
              )}

              <button
                type="button"
                className="ae-icon-btn"
                title={t("common.refresh")}
                aria-label={t("common.refresh")}
                disabled={loading || rawLoading}
                onClick={() => void loadList()}
              >
                ↻
              </button>
            </div>

            {error && (
              <div role="alert" style={{ fontSize: 11.5, color: "var(--red)", padding: "6px 9px", borderRadius: 7, background: "rgba(220,38,38,0.06)" }}>
                {error}
              </div>
            )}

            {mode === "kv" ? (
              <>
                {adding && (
                  <div style={{ display: "flex", alignItems: "center", gap: 6, padding: "7px 9px", borderRadius: 8, background: "var(--paper)", border: "1px solid var(--line)" }}>
                    <input
                      autoFocus
                      className="ae-input mono"
                      style={{ width: 170, height: 28, fontSize: 11.5 }}
                      placeholder={t("env.keyPlaceholder")}
                      value={newKey}
                      onChange={(e) => setNewKey(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") void saveAdd();
                        if (e.key === "Escape") setAdding(false);
                      }}
                    />
                    <span className="mono" style={{ color: "var(--ink-2)" }}>=</span>
                    <input
                      className="ae-input mono"
                      style={{ flex: 1, height: 28, fontSize: 11.5 }}
                      placeholder={t("env.valPlaceholder")}
                      value={newVal}
                      onChange={(e) => setNewVal(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") void saveAdd();
                        if (e.key === "Escape") setAdding(false);
                      }}
                    />
                    <button type="button" className="ae-btn primary" style={{ height: 28 }} disabled={!newKey.trim() || saving} onClick={() => void saveAdd()}>
                      {t("env.saveBtn")}
                    </button>
                    <button type="button" className="ae-btn" style={{ height: 28 }} onClick={() => setAdding(false)}>
                      {t("common.cancel")}
                    </button>
                  </div>
                )}

                {masked && masked.entries.length > 0 ? (
                  <div className="ae-scroll" style={{ maxHeight: 380, border: "1px solid var(--line)", borderRadius: 8, background: "var(--surface)" }}>
                    {masked.entries.map((entry) => {
                      const isRev = revealed?.line === entry.line && revealed.key === entry.key;
                      const isEd = editing?.line === entry.line && editing.key === entry.key;
                      return (
                        <div
                          key={`${entry.line}:${entry.key}`}
                          style={{
                            display: "flex",
                            alignItems: "center",
                            gap: 10,
                            padding: "6px 10px",
                            borderBottom: "1px solid var(--line)",
                            fontSize: 12,
                          }}
                        >
                          <button
                            type="button"
                            className="mono"
                            title={t("env.copyKey")}
                            onClick={() => void copyKey(entry.key)}
                            style={{
                              width: 175,
                              flexShrink: 0,
                              textAlign: "left",
                              background: "none",
                              border: "none",
                              padding: 0,
                              fontWeight: 500,
                              color: "var(--ink-0)",
                              cursor: "pointer",
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                          >
                            {entry.key}
                          </button>

                          <div style={{ flex: 1, minWidth: 0 }}>
                            {isEd ? (
                              <input
                                autoFocus
                                className="ae-input mono"
                                style={{ width: "100%", height: 26, fontSize: 11.5 }}
                                value={editing.value}
                                onChange={(e) => setEditing({ ...editing, value: e.target.value })}
                                onKeyDown={(e) => {
                                  if (e.key === "Enter") void saveEdit();
                                  if (e.key === "Escape") setEditing(null);
                                }}
                              />
                            ) : isRev ? (
                              <span className="mono" style={{ color: "var(--ink-0)", wordBreak: "break-all", fontSize: 11.5 }}>
                                {revealed.value}
                              </span>
                            ) : (
                              <span className="mono" style={{ color: "var(--ink-2)", fontSize: 11.5 }}>
                                {entry.isEmpty ? "—" : entry.maskedValue}
                              </span>
                            )}
                          </div>

                          <div style={{ display: "flex", alignItems: "center", gap: 4, flexShrink: 0 }}>
                            {isEd ? (
                              <>
                                <button type="button" className="ae-btn primary" style={{ height: 24, padding: "0 8px", fontSize: 11 }} disabled={saving} onClick={() => void saveEdit()}>
                                  {t("env.saveBtn")}
                                </button>
                                <button type="button" className="ae-btn" style={{ height: 24, padding: "0 8px", fontSize: 11 }} onClick={() => setEditing(null)}>
                                  {t("common.cancel")}
                                </button>
                              </>
                            ) : (
                              <>
                                {!entry.isEmpty && (
                                  <button type="button" className="ae-btn" style={{ height: 24, padding: "0 8px", fontSize: 11 }} onClick={() => void handleReveal(entry)}>
                                    {isRev ? t("env.hideNow", { sec: revealed.remainingSec }) : t("env.revealBtn")}
                                  </button>
                                )}
                                <button type="button" className="ae-btn" style={{ height: 24, padding: "0 8px", fontSize: 11 }} onClick={() => void startEdit(entry)}>
                                  {t("env.editBtn")}
                                </button>
                              </>
                            )}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                ) : (
                  <div className="ae-empty-hint">{t("env.emptyEntries")}</div>
                )}
              </>
            ) : (
              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <textarea
                  className="ae-input mono ae-scroll"
                  style={{ width: "100%", minHeight: 340, fontSize: 12, lineHeight: 1.55, padding: 10, resize: "vertical" }}
                  spellCheck={false}
                  disabled={rawLoading}
                  value={rawContent}
                  onChange={(e) => setRawContent(e.target.value)}
                  onKeyDown={(e) => {
                    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
                      e.preventDefault();
                      void saveRaw();
                    }
                  }}
                />
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", fontSize: 11, color: "var(--ink-2)" }}>
                  <span>{t("env.rawHint")}</span>
                  {rawDirty && <span style={{ color: "var(--amber)", fontWeight: 500 }}>{t("env.unsaved")}</span>}
                </div>
              </div>
            )}
          </>
        )}
      </div>
    </ModalDialog>
  );
}
