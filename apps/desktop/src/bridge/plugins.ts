import { invoke } from "@tauri-apps/api/core";
import { isTauriHost } from "./commands";

export interface InstalledPluginDto {
  id: string;
  name: string;
  version: string;
  description: string;
  mount: string;
  menuLabel: Record<string, string>;
  permissions: string[];
  workspaceAccess: string;
  enabled: boolean;
  source: "official" | "registry" | "local" | string;
  trusted: boolean;
  sha256: string | null;
  installDir: string;
  runningInstances: number;
}

export interface RegistryPackageAsset {
  url: string;
  sha256: string;
  mirrorUrls?: string[];
}

export interface RegistryConfigDto {
  url: string;
  defaultUrl: string;
  isCustom: boolean;
}

export interface RegistryPluginEntry {
  id: string;
  name: string;
  version: string;
  description: string;
  permissions: string[];
  workspaceAccess: string;
  official: boolean;
  packages: Record<string, RegistryPackageAsset>;
}

export interface RegistryDocument {
  version: number;
  plugins: RegistryPluginEntry[];
}

export interface LaunchedPluginPaneDto {
  instanceId: string;
  pluginId: string;
  name: string;
  url: string;
  origin: string;
  bridgeToken: string;
  permissions: string[];
}

export const PLUGINS_CHANGED_EVENT = "ae-plugins-changed";

export function notifyPluginsChanged(reloadedPluginId?: string) {
  window.dispatchEvent(new CustomEvent(PLUGINS_CHANGED_EVENT, { detail: { reloadedPluginId } }));
}

export function resolvePluginMenuLabel(plugin: InstalledPluginDto, locale: string): string {
  const short = locale.toLowerCase().startsWith("zh") ? "zh" : "en";
  return plugin.menuLabel[short] || plugin.menuLabel[locale] || plugin.name;
}

export async function listInstalledPlugins(): Promise<InstalledPluginDto[]> {
  if (!isTauriHost()) return [];
  return invoke<InstalledPluginDto[]>("list_installed_plugins_cmd");
}

export async function setPluginEnabled(pluginId: string, enabled: boolean): Promise<InstalledPluginDto[]> {
  if (!isTauriHost()) return [];
  const next = await invoke<InstalledPluginDto[]>("set_plugin_enabled_cmd", { pluginId, enabled });
  notifyPluginsChanged();
  return next;
}

export async function pickPluginZipFile(): Promise<string | null> {
  if (!isTauriHost()) return null;
  return invoke<string | null>("pick_plugin_zip_file_cmd");
}

export async function importLocalPluginZip(zipPath: string): Promise<InstalledPluginDto> {
  const res = await invoke<InstalledPluginDto>("import_local_plugin_zip_cmd", { zipPath });
  notifyPluginsChanged(res.id);
  return res;
}

export async function uninstallPlugin(pluginId: string): Promise<InstalledPluginDto[]> {
  if (!isTauriHost()) return [];
  const next = await invoke<InstalledPluginDto[]>("uninstall_plugin_cmd", { pluginId });
  notifyPluginsChanged();
  return next;
}

export async function getPluginRegistryUrl(): Promise<RegistryConfigDto> {
  if (!isTauriHost()) return { url: "", defaultUrl: "", isCustom: false };
  return invoke<RegistryConfigDto>("get_plugin_registry_url_cmd");
}

export async function setPluginRegistryUrl(url: string | null): Promise<RegistryConfigDto> {
  return invoke<RegistryConfigDto>("set_plugin_registry_url_cmd", { url });
}

export async function fetchPluginRegistry(registryUrl?: string): Promise<RegistryDocument> {
  if (!isTauriHost()) return { version: 1, plugins: [] };
  return invoke<RegistryDocument>("fetch_plugin_registry_cmd", { registryUrl: registryUrl ?? null });
}

export async function installRegistryPlugin(
  pluginId: string,
  registryUrl?: string,
): Promise<InstalledPluginDto> {
  const res = await invoke<InstalledPluginDto>("install_registry_plugin_cmd", {
    pluginId,
    registryUrl: registryUrl ?? null,
  });
  notifyPluginsChanged(res.id);
  return res;
}

export async function launchPluginPane(
  pluginId: string,
  opts?: { theme?: string; locale?: string },
): Promise<LaunchedPluginPaneDto> {
  return invoke<LaunchedPluginPaneDto>("launch_plugin_pane_cmd", {
    pluginId,
    theme: opts?.theme ?? "light",
    locale: opts?.locale ?? "zh",
  });
}

export async function closePluginPane(instanceId: string): Promise<void> {
  if (!isTauriHost()) return;
  await invoke<void>("close_plugin_pane_cmd", { instanceId });
}

export async function openPluginsDir(): Promise<string> {
  if (!isTauriHost()) return "";
  return invoke<string>("open_plugins_dir_cmd");
}
