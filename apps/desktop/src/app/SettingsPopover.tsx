import { useEffect, useMemo, useState } from "react";
import {
  listCliModels,
  listRegisteredAgents,
  loadAiCommitConfig,
  saveAiCommitConfig,
  type AiCommitConfigDto,
  type CliEffortChoice,
  type CliModelsReportDto,
  type CliProviderChoice,
  type RegisteredAgentDto,
} from "../bridge/searchGit";
import {
  formatUpdateBytes,
  type UpdateCheckDto,
  type UpdateProgressDto,
} from "../bridge/updater";
import { useI18n } from "../i18n";
import {
  loadTerminalThemeKind,
  saveTerminalThemeKind,
  type TerminalThemeKind,
} from "../features/terminal/terminalLinks";

export function SettingsPopover(props: {
  open: boolean;
  onClose: () => void;
  onResetPanelWidths?: () => void;
  onOpenPlugins?: () => void;
  appVersion?: string;
  updateInfo?: UpdateCheckDto | null;
  updateChecked?: boolean;
  checkingUpdate?: boolean;
  installingUpdate?: boolean;
  updateProgress?: UpdateProgressDto | null;
  updateError?: string;
  autoCheckUpdates?: boolean;
  onToggleAutoCheckUpdates?: (enabled: boolean) => void;
  onCheckUpdate?: () => void;
  onInstallUpdate?: () => void;
  aiOnly?: boolean;
}) {
  const { locale, setLocale, t } = useI18n();
  const [aiCfg, setAiCfg] = useState<AiCommitConfigDto>({
    mode: "cli",
    apiBaseUrl: "",
    model: "",
    cliPreference: "auto",
    cliModel: "",
    cliEffort: "low",
    hasApiKey: false,
    apiKeyHint: "",
  });
  const aiMode = aiCfg.mode;
  const [saving, setSaving] = useState(false);
  const [apiKeyInput, setApiKeyInput] = useState("");
  const [configState, setConfigState] = useState<"loading" | "ready" | "failed">("loading");
  const [saveFailed, setSaveFailed] = useState(false);
  const [savedNotice, setSavedNotice] = useState(false);
  const [cliReport, setCliReport] = useState<CliModelsReportDto | null>(null);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [agents, setAgents] = useState<RegisteredAgentDto[]>([]);
  const [termTheme, setTermTheme] = useState<TerminalThemeKind>(() => loadTerminalThemeKind());

  useEffect(() => {
    if (!props.open) return;
    setSavedNotice(false);
    setSaveFailed(false);
    setApiKeyInput("");
    let active = true;
    setConfigState("loading");
    void Promise.all([loadAiCommitConfig(), listRegisteredAgents().catch(() => [] as RegisteredAgentDto[])]).then(([config, reg]) => {
      if (!active) return;
      setAiCfg(config);
      setAgents(reg);
      setConfigState("ready");
    }).catch(() => { if (active) setConfigState("failed"); });
    return () => { active = false; };
  }, [props.open]);

  async function refreshCliModels(provider: CliProviderChoice) {
    if (provider === "auto") {
      setCliReport(null);
      return;
    }
    setModelsLoading(true);
    try {
      const rep = await listCliModels(provider);
      setCliReport(rep);
    } catch {
      setCliReport(null);
    } finally {
      setModelsLoading(false);
    }
  }

  useEffect(() => {
    if (!props.open || configState !== "ready" || aiMode !== "cli") return;
    void refreshCliModels(aiCfg.cliPreference);
  }, [props.open, configState, aiMode, aiCfg.cliPreference]);

  const activeEfforts = useMemo<string[]>(() => {
    if (cliReport && aiCfg.cliModel) {
      const found = cliReport.models.find((m) => m.id === aiCfg.cliModel);
      if (found && found.efforts.length > 0) return found.efforts;
    }
    if (cliReport && cliReport.models.length > 0) {
      const set = new Set<string>();
      for (const m of cliReport.models) for (const e of m.efforts) set.add(e);
      if (set.size > 0) return Array.from(set);
    }
    return ["low", "medium", "high"];
  }, [cliReport, aiCfg.cliModel]);

  if (!props.open) return null;

  function setAiMode(mode: AiCommitConfigDto["mode"]) {
    setAiCfg((prev) => ({ ...prev, mode }));
    setSavedNotice(false);
    setSaveFailed(false);
  }

  async function handleSaveAi(clearKey = false) {
    if (saving) return;
    setSaving(true);
    setSavedNotice(false);
    setSaveFailed(false);
    try {
      const next = await saveAiCommitConfig({
        mode: aiMode,
        apiBaseUrl: aiCfg.apiBaseUrl,
        apiKey: aiMode === "api" && !clearKey ? apiKeyInput.trim() || undefined : undefined,
        clearApiKey: clearKey,
        model: aiCfg.model,
        cliPreference: aiCfg.cliPreference,
        cliModel: aiCfg.cliPreference === "auto" ? "" : aiCfg.cliModel,
        cliEffort: aiCfg.cliEffort,
      });
      setAiCfg((prev) => clearKey
        ? { ...prev, hasApiKey: next.hasApiKey, apiKeyHint: next.apiKeyHint, migrationError: next.migrationError }
        : next);
      setApiKeyInput("");
      if (!clearKey) {
        setSavedNotice(true);
        window.setTimeout(() => setSavedNotice(false), 1800);
      }
    } catch {
      setSaveFailed(true);
    } finally {
      setSaving(false);
    }
  }

  const effortLabel = (e: string) => {
    if (e === "low") return t("settings.aiEffortLow");
    if (e === "medium") return t("settings.aiEffortMedium");
    if (e === "high") return t("settings.aiEffortHigh");
    return e;
  };

  const modelsTip = modelsLoading
    ? t("settings.cliModelsLoading")
    : cliReport?.installed
      ? t("settings.cliModelsFound", { count: cliReport.models.length, source: cliReport.source })
      : t("common.refresh");

  return (
    <div
      className={props.aiOnly ? "ae-dialog-body" : "ae-popover right ae-settings-pop"}
      onClick={(e) => e.stopPropagation()}
    >
      {!props.aiOnly && (
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: 10 }}>
          <strong style={{ fontSize: 13 }}>{t("settings.title")}</strong>
          <button type="button" className="ae-icon-btn" onClick={props.onClose} title={t("common.close")} aria-label={t("common.close")}>✕</button>
        </div>
      )}

      <div style={{ display: "flex", flexDirection: "column", gap: 10, fontSize: 12 }}>
        {!props.aiOnly && (
          <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            <div className="ae-settings-row">
              <span className="ae-settings-label">{t("settings.language")}</span>
              <div className="ae-seg compact">
                <button type="button" className={`ae-seg-btn ${locale === "zh-CN" ? "active" : ""}`} onClick={() => setLocale("zh-CN")}>
                  {t("settings.zhLabel")}
                </button>
                <button type="button" className={`ae-seg-btn ${locale === "en-US" ? "active" : ""}`} onClick={() => setLocale("en-US")}>
                  {t("settings.enLabel")}
                </button>
              </div>
            </div>

            <div className="ae-settings-row">
              <span className="ae-settings-label">{t("settings.termTheme")}</span>
              <div className="ae-seg compact">
                <button
                  type="button"
                  className={`ae-seg-btn ${termTheme === "daylight" ? "active" : ""}`}
                  onClick={() => { setTermTheme("daylight"); saveTerminalThemeKind("daylight"); }}
                >
                  {t("settings.termThemeDaylight")}
                </button>
                <button
                  type="button"
                  className={`ae-seg-btn ${termTheme === "dark" ? "active" : ""}`}
                  onClick={() => { setTermTheme("dark"); saveTerminalThemeKind("dark"); }}
                >
                  {t("settings.termThemeDark")}
                </button>
              </div>
            </div>
          </div>
        )}

        {configState !== "ready" ? (
          <p role="status" style={{ margin: 0, color: "var(--ink-2)" }}>
            {t(configState === "loading" ? "common.loading" : "settings.aiLoadFailed")}
          </p>
        ) : (
          <div className={props.aiOnly ? undefined : "ae-settings-sec"} style={props.aiOnly ? { display: "flex", flexDirection: "column", gap: 8 } : undefined}>
            <div className="ae-settings-row">
              <span style={{ fontWeight: 600, color: "var(--ink-0)" }}>{t("settings.aiCommitTitle")}</span>
              <div className="ae-seg compact">
                <button type="button" disabled={saving} aria-pressed={aiMode === "cli"} className={`ae-seg-btn ${aiMode === "cli" ? "active" : ""}`} onClick={() => setAiMode("cli")}>
                  {t("settings.aiModeCli")}
                </button>
                <button type="button" disabled={saving} aria-pressed={aiMode === "api"} className={`ae-seg-btn ${aiMode === "api" ? "active" : ""}`} onClick={() => setAiMode("api")}>
                  {t("settings.aiModeApi")}
                </button>
              </div>
            </div>

            {aiCfg.migrationError && (
              <div role="alert" style={{ fontSize: 11, color: "var(--rose)" }}>
                {t("settings.aiMigrationFailed")}
              </div>
            )}
            {aiMode === "cli" ? (
              <div style={{ display: "flex", flexDirection: "column", gap: 7 }}>
                <div style={{ fontSize: 10.5, color: "var(--ink-2)" }}>{t("settings.aiCliHint")}</div>
                <div className="ae-settings-row">
                  <span className="ae-settings-sub">{t("settings.aiCliTool")}</span>
                  <select
                    className="ae-input"
                    style={{ fontSize: 11.5, padding: "3px 8px", height: 28, flex: 1, minWidth: 0 }}
                    value={aiCfg.cliPreference}
                    onChange={(e) => {
                      const nextPref = e.target.value as CliProviderChoice;
                      setAiCfg((prev) => ({ ...prev, cliPreference: nextPref, cliModel: "" }));
                    }}
                  >
                    <option value="auto">Auto</option>
                    {(() => {
                      const promptable = agents.filter((a) => a.supportsPrompt);
                      const installed = promptable.filter((a) => a.installed || a.id === aiCfg.cliPreference);
                      const list = installed.length > 0 ? installed : promptable;
                      if (list.length === 0) {
                        return (
                          <>
                            <option value="codex">Codex CLI</option>
                            <option value="claude">Claude Code</option>
                            <option value="agy">AGY / Gemini</option>
                            <option value="opencode">OpenCode</option>
                            <option value="pi">Pi</option>
                          </>
                        );
                      }
                      return list.map((a) => (
                        <option key={a.id} value={a.id}>
                          {a.name}
                        </option>
                      ));
                    })()}
                  </select>
                </div>

                {aiCfg.cliPreference === "auto" ? (
                  <div style={{ fontSize: 10.5, color: "var(--ink-2)", lineHeight: 1.4 }}>{t("settings.cliAutoHint")}</div>
                ) : (
                  <>
                    <div className="ae-settings-row">
                      <span className="ae-settings-sub">{t("settings.aiCliModel")}</span>
                      <div style={{ display: "flex", alignItems: "center", gap: 4, flex: 1, minWidth: 0 }}>
                        <select
                          className="ae-input"
                          style={{ fontSize: 11.5, padding: "3px 8px", height: 28, flex: 1, minWidth: 0 }}
                          value={aiCfg.cliModel}
                          disabled={modelsLoading}
                          onChange={(e) => setAiCfg((prev) => ({ ...prev, cliModel: e.target.value }))}
                        >
                          <option value="">
                            {t("settings.cliModelDefault", {
                              def: cliReport?.defaultModel ? ` (${cliReport.defaultModel})` : "",
                            })}
                          </option>
                          {cliReport?.models.map((m) => (
                            <option key={m.id} value={m.id}>
                              {m.label !== m.id ? `${m.label} (${m.id})` : m.id}
                            </option>
                          ))}
                        </select>
                        <button
                          type="button"
                          className="ae-icon-btn"
                          style={{ width: 26, height: 26, flexShrink: 0 }}
                          title={modelsTip}
                          aria-label={t("common.refresh")}
                          disabled={modelsLoading}
                          onClick={() => void refreshCliModels(aiCfg.cliPreference)}
                        >
                          ↻
                        </button>
                      </div>
                    </div>
                    {cliReport && !cliReport.installed && (
                      <div style={{ fontSize: 10.5, color: "var(--amber)" }}>
                        {t("settings.cliNotInstalled", { provider: cliReport.provider })}
                      </div>
                    )}
                  </>
                )}

                <div className="ae-settings-row">
                  <span className="ae-settings-sub">{t("settings.aiCliEffort")}</span>
                  <select
                    className="ae-input"
                    style={{ fontSize: 11.5, padding: "3px 8px", height: 28, flex: 1, minWidth: 0 }}
                    value={aiCfg.cliEffort}
                    onChange={(e) => setAiCfg((prev) => ({ ...prev, cliEffort: e.target.value as CliEffortChoice }))}
                  >
                    {activeEfforts.map((ef) => (
                      <option key={ef} value={ef}>{effortLabel(ef)}</option>
                    ))}
                    <option value="default">{t("settings.aiEffortDefault")}</option>
                  </select>
                </div>
              </div>
            ) : (
              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <input className="ae-input" style={{ fontSize: 11.5 }} value={aiCfg.apiBaseUrl} onChange={(e) => setAiCfg((prev) => ({ ...prev, apiBaseUrl: e.target.value }))} placeholder={t("settings.aiBaseUrl")} />
                <input className="ae-input" style={{ fontSize: 11.5 }} value={aiCfg.model} onChange={(e) => setAiCfg((prev) => ({ ...prev, model: e.target.value }))} placeholder={t("settings.aiModel")} />
                <div style={{ display: "flex", gap: 5, alignItems: "center" }}>
                  <input
                    type="password"
                    className="ae-input"
                    style={{ flex: 1, fontSize: 11.5 }}
                    value={apiKeyInput}
                    onChange={(e) => setApiKeyInput(e.target.value)}
                    placeholder={aiCfg.hasApiKey ? t("settings.aiKeySaved", { hint: aiCfg.apiKeyHint }) : t("settings.aiApiKey")}
                  />
                  {aiCfg.hasApiKey && (
                    <button type="button" disabled={saving} className="ae-btn" style={{ padding: "3px 7px", fontSize: 10.5 }} onClick={() => void handleSaveAi(true)}>
                      {t("settings.aiClearKey")}
                    </button>
                  )}
                </div>
                <div style={{ fontSize: 10.5, color: "var(--ink-2)" }}>{t("settings.aiCommitHint")}</div>
              </div>
            )}

            <div style={{ display: "flex", justifyContent: "flex-end", alignItems: "center", gap: 8, paddingTop: 2 }}>
              {saveFailed && <span role="alert" style={{ fontSize: 11, color: "var(--rose)" }}>{t("settings.aiSaveFailed")}</span>}
              {savedNotice && <span role="status" style={{ fontSize: 11, color: "var(--green)" }}>{t("settings.aiSaved")}</span>}
              <button type="button" className="ae-btn primary" style={{ padding: "4px 12px", fontSize: 11.5 }}
                disabled={saving || (aiMode === "api" && (!aiCfg.apiBaseUrl.trim() || !aiCfg.model.trim()))}
                onClick={() => void handleSaveAi(false)}>
                {t("settings.aiSave")}
              </button>
            </div>
          </div>
        )}

        {!props.aiOnly && props.onOpenPlugins && (
          <div className="ae-settings-row" style={{ borderTop: "1px solid var(--line)", paddingTop: 10 }}>
            <span className="ae-settings-label">{t("settings.pluginsLabel")}</span>
            <button type="button" className="ae-btn" style={{ padding: "3px 9px", fontSize: 11 }} onClick={() => { props.onClose(); props.onOpenPlugins?.(); }}>
              {t("settings.pluginsBtn")}
            </button>
          </div>
        )}

        {!props.aiOnly && props.onCheckUpdate && (
          <div style={{ borderTop: "1px solid var(--line)", paddingTop: 10, display: "flex", flexDirection: "column", gap: 6 }}>
            <div className="ae-settings-row">
              <span className="ae-settings-label">{t("update.section")}</span>
              {props.appVersion && (
                <span className="mono" style={{ fontSize: 10.5, color: "var(--ink-2)" }}>
                  {t("update.currentVersion", { version: props.appVersion })}
                </span>
              )}
            </div>
            <label style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 11.5, color: "var(--ink-1)", cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={props.autoCheckUpdates ?? true}
                onChange={(e) => props.onToggleAutoCheckUpdates?.(e.target.checked)}
              />
              <span>{t("update.autoCheck")}</span>
            </label>
            <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
              <button
                type="button"
                className="ae-btn"
                style={{ padding: "3px 9px", fontSize: 11 }}
                disabled={props.checkingUpdate || props.installingUpdate}
                onClick={() => props.onCheckUpdate?.()}
              >
                {props.checkingUpdate ? t("update.checking") : t("update.checkBtn")}
              </button>
              {props.updateInfo?.available && props.updateInfo.version && props.onInstallUpdate && (
                <button
                  type="button"
                  className="ae-btn primary"
                  style={{ padding: "3px 10px", fontSize: 11 }}
                  disabled={props.installingUpdate}
                  onClick={() => props.onInstallUpdate?.()}
                >
                  {t("update.installRestart")}
                </button>
              )}
            </div>
            {props.installingUpdate && (
              <div role="status" style={{ fontSize: 11, color: "var(--blue)" }}>
                {props.updateProgress?.stage === "installing"
                  ? t("update.installing")
                  : t("update.downloading", {
                    progress: props.updateProgress?.total
                      ? `${formatUpdateBytes(props.updateProgress.downloaded ?? 0)} / ${formatUpdateBytes(props.updateProgress.total)}`
                      : formatUpdateBytes(props.updateProgress?.downloaded ?? 0),
                  })}
              </div>
            )}
            {!props.installingUpdate && props.updateInfo?.available && props.updateInfo.version && (
              <div role="status" style={{ fontSize: 11, color: "var(--green)" }}>
                {t("update.available", { version: props.updateInfo.version })}
              </div>
            )}
            {!props.installingUpdate && !props.updateInfo?.available && props.updateChecked && !props.updateError && (
              <div role="status" style={{ fontSize: 11, color: "var(--ink-2)" }}>
                {t("update.upToDate")}
              </div>
            )}
            {props.updateError && (
              <div role="alert" style={{ fontSize: 11, color: "var(--rose)" }}>
                {t("update.failed", { error: props.updateError })}
              </div>
            )}
          </div>
        )}

        {props.onResetPanelWidths && (
          <div className="ae-settings-row" style={{ borderTop: "1px solid var(--line)", paddingTop: 10 }}>
            <span className="ae-settings-label">{t("settings.layout")}</span>
            <button type="button" className="ae-btn" style={{ padding: "3px 9px", fontSize: 11 }} onClick={() => { props.onResetPanelWidths?.(); props.onClose(); }}>
              {t("settings.resetWidths")}
            </button>
          </div>
        )}
      </div>
    </div>
  );
}
