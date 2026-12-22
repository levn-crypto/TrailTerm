import { useEffect, useMemo, useState } from "react";
import { ModalDialog } from "./ModalDialog";
import {
  fetchPluginRegistry,
  getPluginRegistryUrl,
  importLocalPluginZip,
  installRegistryPlugin,
  listInstalledPlugins,
  openPluginsDir,
  pickPluginZipFile,
  setPluginEnabled,
  setPluginRegistryUrl,
  uninstallPlugin,
  type InstalledPluginDto,
  type RegistryPluginEntry,
} from "../bridge/plugins";
import { useI18n } from "../i18n";

export interface PluginManagerModalProps {
  onClose: () => void;
  onNotify: (msg: string) => void;
}

export function PluginManagerModal(props: PluginManagerModalProps) {
  const { t } = useI18n();
  const [tab, setTab] = useState<"installed" | "market">("installed");
  const [installed, setInstalled] = useState<InstalledPluginDto[]>([]);
  const [market, setMarket] = useState<RegistryPluginEntry[]>([]);
  const [loadingInstalled, setLoadingInstalled] = useState(true);
  const [loadingMarket, setLoadingMarket] = useState(false);
  const [marketLoaded, setMarketLoaded] = useState(false);
  const [marketError, setMarketError] = useState("");
  const [busyId, setBusyId] = useState<string | null>(null);
  const [importing, setImporting] = useState(false);
  const [error, setError] = useState("");
  const [query, setQuery] = useState("");
  const [sourceOpen, setSourceOpen] = useState(false);
  const [registryInput, setRegistryInput] = useState("");
  const [defaultRegistryUrl, setDefaultRegistryUrl] = useState("");
  const [isCustomRegistry, setIsCustomRegistry] = useState(false);

  useEffect(() => {
    void getPluginRegistryUrl()
      .then((cfg) => {
        setRegistryInput(cfg.url);
        setDefaultRegistryUrl(cfg.defaultUrl);
        setIsCustomRegistry(cfg.isCustom);
      })
      .catch(() => {});
  }, []);

  async function handleSaveRegistryUrl(reset = false) {
    setError("");
    setMarketError("");
    try {
      const cfg = await setPluginRegistryUrl(reset ? null : registryInput.trim());
      setRegistryInput(cfg.url);
      setDefaultRegistryUrl(cfg.defaultUrl);
      setIsCustomRegistry(cfg.isCustom);
      setSourceOpen(false);
      await refreshMarket();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  async function refreshInstalled() {
    setLoadingInstalled(true);
    try {
      const list = await listInstalledPlugins();
      setInstalled(list);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoadingInstalled(false);
    }
  }

  async function refreshMarket() {
    setLoadingMarket(true);
    setMarketError("");
    try {
      const doc = await fetchPluginRegistry();
      setMarket(doc.plugins);
      setMarketLoaded(true);
    } catch (err) {
      setMarket([]);
      // End the automatic attempt even on failure. Retry on refresh or a source change.
      setMarketLoaded(true);
      const message = err instanceof Error ? err.message : String(err);
      setMarketError(message === "registry_unconfigured" ? t("plugins.noRegistry") : message);
    } finally {
      setLoadingMarket(false);
    }
  }

  useEffect(() => {
    void refreshInstalled();
  }, []);

  useEffect(() => {
    if (tab === "market" && !marketLoaded && !loadingMarket) {
      void refreshMarket();
    }
  }, [tab, marketLoaded, loadingMarket]);

  const installedMap = useMemo(() => {
    const m = new Map<string, InstalledPluginDto>();
    for (const p of installed) m.set(p.id, p);
    return m;
  }, [installed]);

  const permLabel = (perm: string) => {
    if (perm === "network") return t("plugins.permNetwork");
    if (perm === "terminal.inject") return t("plugins.permInject");
    if (perm === "workspace.readonly") return t("plugins.permWorkspaceRo");
    return perm;
  };

  async function handleImportZip() {
    setError("");
    setImporting(true);
    try {
      const zipPath = await pickPluginZipFile();
      if (!zipPath) return;
      const added = await importLocalPluginZip(zipPath);
      await refreshInstalled();
      props.onNotify(t("plugins.installedToast", { name: added.name }));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setImporting(false);
    }
  }

  async function handleToggle(p: InstalledPluginDto) {
    setBusyId(p.id);
    setError("");
    try {
      const next = await setPluginEnabled(p.id, !p.enabled);
      setInstalled(next);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  }

  async function handleUninstall(p: InstalledPluginDto) {
    setBusyId(p.id);
    setError("");
    try {
      const next = await uninstallPlugin(p.id);
      setInstalled(next);
      props.onNotify(t("plugins.uninstalledToast", { name: p.name }));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  }

  async function handleInstallFromMarket(entry: RegistryPluginEntry) {
    setBusyId(entry.id);
    setError("");
    try {
      const added = await installRegistryPlugin(entry.id);
      await refreshInstalled();
      props.onNotify(t("plugins.installedToast", { name: added.name }));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  }

  const q = query.trim().toLowerCase();
  const filteredInstalled = useMemo(
    () =>
      !q
        ? installed
        : installed.filter(
            (p) =>
              p.name.toLowerCase().includes(q) ||
              p.id.toLowerCase().includes(q) ||
              p.description.toLowerCase().includes(q),
          ),
    [installed, q],
  );
  const filteredMarket = useMemo(
    () =>
      !q
        ? market
        : market.filter(
            (p) =>
              p.name.toLowerCase().includes(q) ||
              p.id.toLowerCase().includes(q) ||
              p.description.toLowerCase().includes(q),
          ),
    [market, q],
  );

  return (
    <ModalDialog title={t("plugins.title")} onClose={props.onClose} className="ae-plugin-modal">
      <div className="ae-plugin-mgr">
        <div className="ae-plugin-mgr-bar">
          <div className="ae-seg compact">
            <button
              type="button"
              className={`ae-seg-btn ${tab === "installed" ? "active" : ""}`}
              onClick={() => setTab("installed")}
            >
              {t("plugins.tabInstalled")} ({installed.length})
            </button>
            <button
              type="button"
              className={`ae-seg-btn ${tab === "market" ? "active" : ""}`}
              onClick={() => setTab("market")}
            >
              {t("plugins.tabMarket")}
            </button>
          </div>
          <div className="ae-plugin-mgr-acts">
            <button
              type="button"
              className="ae-btn"
              disabled={importing}
              onClick={() => void handleImportZip()}
            >
              {importing ? t("plugins.importing") : t("plugins.importZip")}
            </button>
            <button
              type="button"
              className="ae-btn"
              onClick={() => void openPluginsDir()}
            >
              {t("plugins.openDir")}
            </button>
            {tab === "market" && (
              <>
                <button
                  type="button"
                  className={`ae-btn ${sourceOpen || isCustomRegistry ? "primary" : ""}`}
                  title={t("plugins.sourceBtnTip")}
                  onClick={() => setSourceOpen((v) => !v)}
                >
                  {t("plugins.sourceBtn")}
                </button>
                <button
                  type="button"
                  className="ae-icon-btn"
                  title={t("common.refresh")}
                  aria-label={t("common.refresh")}
                  disabled={loadingMarket}
                  onClick={() => void refreshMarket()}
                >
                  ↻
                </button>
              </>
            )}
          </div>
        </div>

        {tab === "market" && sourceOpen && (
          <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
            <input
              className="ae-input mono"
              style={{ flex: 1, fontSize: 11.5 }}
              value={registryInput}
              onChange={(e) => setRegistryInput(e.target.value)}
              placeholder={defaultRegistryUrl || "https://.../plugins-registry.json"}
            />
            <button type="button" className="ae-btn primary" onClick={() => void handleSaveRegistryUrl(false)}>
              {t("settings.aiSave")}
            </button>
            {isCustomRegistry && (
              <button type="button" className="ae-btn" onClick={() => void handleSaveRegistryUrl(true)}>
                {t("plugins.sourceReset")}
              </button>
            )}
          </div>
        )}

        {(installed.length > 3 || tab === "market") && (
          <input
            className="ae-input"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("plugins.searchPlaceholder")}
          />
        )}

        {error && <div className="ae-error-inline">{error}</div>}
        {tab === "market" && marketError && <div className="ae-error-inline">{marketError}</div>}

        <div className="ae-plugin-list">
          {tab === "installed" ? (
            loadingInstalled ? (
              <div className="ae-empty-hint">{t("common.loading")}</div>
            ) : filteredInstalled.length === 0 ? (
              <div className="ae-plugin-empty">{t("plugins.emptyInstalled")}</div>
            ) : (
              filteredInstalled.map((p) => (
                <div key={p.id} className={`ae-plugin-card ${p.enabled ? "" : "disabled"}`}>
                  <div className="ae-plugin-card-main">
                    <div className="ae-plugin-card-head">
                      <strong>{p.name}</strong>
                      <span className="mono ae-plugin-ver">v{p.version}</span>
                      <span className="ae-pill">
                        {p.source === "local" ? t("plugins.badgeLocal") : t("plugins.badgeRegistry")}
                      </span>
                    </div>
                    {p.description && <div className="ae-plugin-desc">{p.description}</div>}
                    {p.permissions.length > 0 && (
                      <div className="ae-plugin-perms">
                        {p.permissions.map((perm) => (
                          <span key={perm} className="ae-plugin-perm">{permLabel(perm)}</span>
                        ))}
                      </div>
                    )}
                  </div>
                  <div className="ae-plugin-card-acts">
                    <button
                      type="button"
                      className={`ae-btn ${p.enabled ? "" : "primary"}`}
                      disabled={busyId === p.id}
                      onClick={() => void handleToggle(p)}
                    >
                      {p.enabled ? t("plugins.disable") : t("plugins.enable")}
                    </button>
                    <button
                      type="button"
                      className="ae-btn danger"
                      disabled={busyId === p.id}
                      onClick={() => void handleUninstall(p)}
                    >
                      {t("plugins.uninstall")}
                    </button>
                  </div>
                </div>
              ))
            )
          ) : loadingMarket ? (
            <div className="ae-empty-hint">{t("common.loading")}</div>
          ) : marketError ? null : filteredMarket.length === 0 ? (
            <div className="ae-plugin-empty">{t("plugins.emptyMarket")}</div>
          ) : (
            filteredMarket.map((entry) => {
              const cur = installedMap.get(entry.id);
              const isBusy = busyId === entry.id;
              const isSameVer = cur && cur.version === entry.version;
              return (
                <div key={entry.id} className="ae-plugin-card">
                  <div className="ae-plugin-card-main">
                    <div className="ae-plugin-card-head">
                      <strong>{entry.name}</strong>
                      <span className="mono ae-plugin-ver">v{entry.version}</span>
                    </div>
                    {entry.description && <div className="ae-plugin-desc">{entry.description}</div>}
                    {entry.permissions.length > 0 && (
                      <div className="ae-plugin-perms">
                        {entry.permissions.map((perm) => (
                          <span key={perm} className="ae-plugin-perm">{permLabel(perm)}</span>
                        ))}
                      </div>
                    )}
                  </div>
                  <div className="ae-plugin-card-acts">
                    <button
                      type="button"
                      className={`ae-btn ${isSameVer ? "" : "primary"}`}
                      disabled={isBusy || Boolean(isSameVer)}
                      onClick={() => void handleInstallFromMarket(entry)}
                    >
                      {isBusy
                        ? t("plugins.installing")
                        : isSameVer
                          ? t("plugins.installed")
                          : cur
                            ? t("plugins.update")
                            : t("plugins.install")}
                    </button>
                  </div>
                </div>
              );
            })
          )}
        </div>

        <div className="ae-plugin-sec-note">{t("plugins.securityNote")}</div>
      </div>
    </ModalDialog>
  );
}
