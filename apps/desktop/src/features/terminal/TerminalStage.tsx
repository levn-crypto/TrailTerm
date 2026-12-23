import { lazy, Suspense, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ModalDialog } from "../../app/ModalDialog";
import {
  adjacentTerminalId,
  applySplitPreset,
  buildTerminalTabLabels,
  findLiveWorkspaceSession,
  hasSavedSplit,
  MAX_SPLIT_PANES,
  presetPaneCount,
  projectSplitLayout,
  removePaneFromSplit,
  replacePaneIdInSplit,
  selectTerminal,
  splitPane,
  toggleCollapseSplit,
  updateSplitRatio,
  visibleLayout,
  visiblePaneIds,
  type SplitDirection,
  type SplitDivider,
  type SplitPreset,
  type TerminalLayout,
} from "./terminalLayout";
import { SplitLayoutMenu } from "./SplitLayoutMenu";
import { isTauriHost, type ActiveWorkspaceDto } from "../../bridge/commands";
import { normDirKey, type LinkedWorkspacesOverviewDto } from "../../bridge/linkedWorkspaces";
import {
  getPtyAgentQuota,
  ptyClose,
  ptyCreate,
  ptyGetRecentOutput,
  ptyInjectText,
  ptyRename,
  subscribePtyData,
  subscribePtyState,
  type CodingAgentKind,
  type PtySessionDto,
  type SessionAgentQuotaDto,
  type TerminalFileLink,
} from "../../bridge/pty";
import {
  captureQuotaFromPtyChunk,
  detectAgentHintFromPtyChunk,
  formatQuotaPill,
  type CapturedQuotaBanner,
} from "./quotaMonitor";
import { TerminalPane, type TerminalPaneHandle } from "./TerminalPane";
import { PluginPane } from "./PluginPane";
import type { InsertResult } from "./pluginDelivery";
import { bindPluginTarget, resolvePluginTarget, type PluginTarget } from "./pluginTarget";
import { loadTerminalThemeKind } from "./terminalLinks";
import { TerminalStagePlaceholder } from "./TerminalStagePlaceholder";
import {
  closePluginPane,
  launchPluginPane,
  listInstalledPlugins,
  PLUGINS_CHANGED_EVENT,
  resolvePluginMenuLabel,
  type InstalledPluginDto,
  type LaunchedPluginPaneDto,
} from "../../bridge/plugins";
import { useI18n } from "../../i18n";

import { copyOutput } from "./copyOutput";
const SessionInspectorModal = lazy(async () => ({
  default: (await import("./SessionInspectorModal")).SessionInspectorModal,
}));

export interface LiveTerminalTarget {
  sessionId: string;
  title: string;
  cwd: string;
  dirLabel: string;
  isCurrentWorkspace: boolean;
  isActive: boolean;
}

export interface TerminalStageProps {
  workspace: ActiveWorkspaceDto | null;
  linkedOverview: LinkedWorkspacesOverviewDto;
  fileCount: number;
  gitChangedCount: number;
  terminalDraft: string;
  recentLogs: { time: string; tag: string; text: string }[];
  onChangeDraft: (val: string) => void;
  onSubmitDraft: () => void;
  onPureTerminal: () => void;
  onOpenDrawer: (kind: "files" | "search") => void;
  onOpenGraph: () => void;
  onOpenToolsModal: (kind: "tests" | "context") => void;
  onOpenFileAtLine: (link: TerminalFileLink) => void;
  onTraceSelection: (sessionId: string, selection: string) => void;
  focusSessionRef: { current: ((id: string) => boolean) | null };
  onSwitchWorkspacePath?: (path: string) => void;
  onLiveTerminalsChange?: (items: LiveTerminalTarget[]) => void;
  onRegisterInjector: (fn: ((text: string, targetSessionId?: string) => Promise<boolean>) | null) => void;
  onNotify: (msg: string) => void;
}

type BoundPluginPane = LaunchedPluginPaneDto & { target: PluginTarget };

function isLive(session: PtySessionDto) {
  return session.state !== "exited" && session.exitCode == null;
}

export function TerminalStage(props: TerminalStageProps) {
  const { locale, t } = useI18n();
  const isDesktop = isTauriHost();
  const workspaceId = props.workspace?.workspaceId;
  const activeRootKey = props.workspace ? normDirKey(props.workspace.rootPath) : "";
  const clusterDirMap = useMemo(() => {
    const map = new Map<string, string>();
    if (props.workspace) {
      map.set(normDirKey(props.workspace.rootPath), props.linkedOverview.activeLabel || props.workspace.label);
    }
    for (const item of props.linkedOverview.items) {
      map.set(normDirKey(item.path), item.label);
    }
    return map;
  }, [props.workspace, props.linkedOverview]);
  const [allSessions, setSessions] = useState<PtySessionDto[]>([]);
  const sessions = allSessions;
  // Shell output is display-only. Never rebind workspace operations to a prompt.
  const [displayDirs, setDisplayDirs] = useState(new Map<string, string>());
  useEffect(() => {
    const ids = new Set(sessions.map(s => s.sessionId));
    setDisplayDirs(prev => [...prev.keys()].every(id => ids.has(id))
      ? prev : new Map([...prev].filter(([id]) => ids.has(id))));
  }, [sessions]);
  const tabLabels = useMemo(
    () => buildTerminalTabLabels(sessions.map(s => ({
      ...s, cwd: displayDirs.get(s.sessionId) ?? s.cwd,
    })), clusterDirMap),
    [sessions, clusterDirMap, displayDirs],
  );
  const [dirMenuPosition, setDirMenuPosition] = useState<{
    left: number;
    top: number;
    width: number;
    maxHeight: number;
  } | null>(null);
  const dirButtonRef = useRef<HTMLButtonElement>(null);
  const dirMenuId = useId();
  const [installedPlugins, setInstalledPlugins] = useState<InstalledPluginDto[]>([]);
  const [pluginPanes, setPluginPanes] = useState<BoundPluginPane[]>([]);
  const [selection, setSelection] = useState<TerminalLayout | null>(null);
  const ids = useMemo(() => sessions.map(s => s.sessionId), [sessions]);
  const allPaneIds = useMemo(
    () => [...ids, ...pluginPanes.map((p) => `plugin:${p.instanceId}`)],
    [ids, pluginPanes],
  );
  const layout = visibleLayout(selection, allPaneIds);
  const activeId = layout?.active ?? null;
  const visibleIds = useMemo(() => visiblePaneIds(layout), [layout]);
  const visibleSet = useMemo(() => new Set(visibleIds), [visibleIds]);
  const projected = useMemo(() => projectSplitLayout(layout), [layout]);
  const bodyRef = useRef<HTMLDivElement>(null);
  const [draggingSplitId, setDraggingSplitId] = useState<string | null>(null);
  const viewRef = useRef({ layout, sessions, ids, allPaneIds });
  viewRef.current = { layout, sessions, ids, allPaneIds };
  const [editingId, setEditingId] = useState<string | null>(null);
  const [confirmCloseId, setConfirmCloseId] = useState<string | null>(null);
  const [editingTitle, setEditingTitle] = useState("");
  const renameHandledRef = useRef(false);
  const [creating, setCreating] = useState(false);
  const [notifyEnabled, setNotifyEnabled] = useState(true);
  const [sessionModalOpen, setSessionModalOpen] = useState(false);
  const [toolsOpen, setToolsOpen] = useState(false);
  const toolsRef = useRef<HTMLDivElement>(null);
  const toolsButtonRef = useRef<HTMLButtonElement>(null);
  const toolsId = useId();
  const [officialQuotaBySession, setOfficialQuotaBySession] = useState<Record<string, SessionAgentQuotaDto>>({});
  const [capturedQuotaBySession, setCapturedQuotaBySession] = useState<Record<string, CapturedQuotaBanner>>({});
  const [agentHintBySession, setAgentHintBySession] = useState<Record<string, CodingAgentKind>>({});
  const agentHintBySessionRef = useRef<Record<string, CodingAgentKind>>({});
  const quotaRefreshTimerRef = useRef<number | null>(null);
  const [refreshingQuota, setRefreshingQuota] = useState(false);
  const [error, setError] = useState("");

  const handlesRef = useRef(new Map<string, TerminalPaneHandle>());
  const tabRefs = useRef(new Map<string, HTMLDivElement>());
  const tabStripRef = useRef<HTMLDivElement>(null);
  const pendingBufRef = useRef(new Map<string, string[]>());
  const activeIdRef = useRef<string | null>(null);
  activeIdRef.current = activeId;
  const lastTerminalIdRef = useRef<string | null>(null);
  const workspaceIdRef = useRef(workspaceId);
  workspaceIdRef.current = workspaceId;
  const lastWorkspaceRef = useRef<string | null>(null);
  const lastSessionByWsRef = useRef(new Map<string, string>());
  useEffect(() => {
    if (!activeId || activeId.startsWith("plugin:")) return;
    lastTerminalIdRef.current = activeId;
    const cur = viewRef.current.sessions.find((s) => s.sessionId === activeId);
    if (!cur) return;
    if (cur.workspaceId) lastSessionByWsRef.current.set(cur.workspaceId, activeId);
    const dirKey = normDirKey(cur.cwd);
    if (dirKey) lastSessionByWsRef.current.set(dirKey, activeId);
  }, [activeId]);

  const pluginPanesRef = useRef<BoundPluginPane[]>([]);
  pluginPanesRef.current = pluginPanes;
  const localeRef = useRef(locale);
  localeRef.current = locale;

  useEffect(() => {
    if (!isDesktop) return;
    let alive = true;
    const refreshPlugins = (ev?: Event) => {
      const reloadedId = (ev as CustomEvent<{ reloadedPluginId?: string }> | undefined)?.detail?.reloadedPluginId;
      void listInstalledPlugins()
        .then((list) => {
          if (!alive) return;
          setInstalledPlugins(list);
          const enabledIds = new Set(list.filter((p) => p.enabled).map((p) => p.id));
          setPluginPanes((prev) => {
            const kept = prev.filter((p) => enabledIds.has(p.pluginId));
            if (kept.length !== prev.length) {
              const removedKeys = prev
                .filter((p) => !enabledIds.has(p.pluginId))
                .map((p) => `plugin:${p.instanceId}`);
              setSelection((cur) => removedKeys.reduce((acc, k) => removePaneFromSplit(acc, k), cur));
            }
            return kept;
          });
          if (reloadedId && enabledIds.has(reloadedId)) {
            const stale = pluginPanesRef.current.filter((p) => p.pluginId === reloadedId);
            for (const oldPane of stale) {
              void launchPluginPane(reloadedId, {
                theme: loadTerminalThemeKind() === "dark" ? "dark" : "light",
                locale: localeRef.current.toLowerCase().startsWith("zh") ? "zh" : "en",
              })
                .then((fresh) => {
                  if (!alive) return;
                  const oldKey = `plugin:${oldPane.instanceId}`;
                  const newKey = `plugin:${fresh.instanceId}`;
                  setPluginPanes((prev) =>
                    prev.map((p) => (p.instanceId === oldPane.instanceId ? { ...fresh, target: p.target } : p)),
                  );
                  setSelection((cur) => replacePaneIdInSplit(cur, oldKey, newKey));
                })
                .catch(() => {
                  if (!alive) return;
                  const oldKey = `plugin:${oldPane.instanceId}`;
                  setPluginPanes((prev) => prev.filter((p) => p.instanceId !== oldPane.instanceId));
                  setSelection((cur) => removePaneFromSplit(cur, oldKey));
                });
            }
          }
        })
        .catch(() => {});
    };
    refreshPlugins();
    window.addEventListener(PLUGINS_CHANGED_EVENT, refreshPlugins);
    return () => {
      alive = false;
      window.removeEventListener(PLUGINS_CHANGED_EVENT, refreshPlugins);
    };
  }, [isDesktop]);
  const notifyEnabledRef = useRef(notifyEnabled);
  notifyEnabledRef.current = notifyEnabled;
  const notifyRef = useRef(props.onNotify);
  notifyRef.current = props.onNotify;
  const tRef = useRef(t);
  tRef.current = t;

  useLayoutEffect(() => {
    const strip = tabStripRef.current;
    const active = strip?.querySelector<HTMLElement>(".ae-cli-tab.active");
    if (!strip || !active) return;
    const reveal = () => {
      const viewport = strip.getBoundingClientRect();
      const tab = active.getBoundingClientRect();
      if (tab.width > viewport.width || tab.left < viewport.left) strip.scrollLeft += tab.left - viewport.left;
      else if (tab.right > viewport.right) strip.scrollLeft += tab.right - viewport.right;
    };
    reveal();
    const observer = new ResizeObserver(reveal);
    observer.observe(strip);
    observer.observe(active);
    return () => observer.disconnect();
  }, [activeId, workspaceId]);

  const registerHandle = useCallback((sessionId: string, handle: TerminalPaneHandle | null) => {
    if (handle) {
      handlesRef.current.set(sessionId, handle);
      const queued = pendingBufRef.current.get(sessionId);
      if (queued && queued.length > 0) {
        for (const chunk of queued) handle.writeOutput(chunk);
        pendingBufRef.current.delete(sessionId);
      }
    } else {
      handlesRef.current.delete(sessionId);
    }
  }, []);

  const spawnSession = useCallback(async (focusNew = true, targetRootPath?: string): Promise<PtySessionDto | null> => {
    if (!isDesktop || !workspaceId) return null;
    setCreating(true);
    setError("");
    setDirMenuPosition(null);
    try {
      const created = await ptyCreate({ workspaceId, cols: 100, rows: 28, targetRootPath });
      setSessions((prev) => [...prev, created]);
      if (focusNew && workspaceIdRef.current === workspaceId) {
        setSelection(selectTerminal(viewRef.current.layout, created.sessionId));
      }
      return created;
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (workspaceIdRef.current === workspaceId) {
        setError(msg);
        notifyRef.current(msg);
      }
      return null;
    } finally {
      setCreating(false);
    }
  }, [isDesktop, workspaceId]);

  const refreshActiveQuota = useCallback(async (sessionId: string, force = false) => {
    if (!isDesktop) return;
    if (force) setRefreshingQuota(true);
    try {
      const hint = agentHintBySessionRef.current[sessionId] ?? null;
      const res = await getPtyAgentQuota(sessionId, { hintAgent: hint, force });
      setOfficialQuotaBySession((prev) => ({ ...prev, [sessionId]: res }));
      if (!res.agent) {
        delete agentHintBySessionRef.current[sessionId];
        setAgentHintBySession((prev) => {
          if (!(sessionId in prev)) return prev;
          const next = { ...prev };
          delete next[sessionId];
          return next;
        });
        setCapturedQuotaBySession((prev) => {
          if (!(sessionId in prev)) return prev;
          const next = { ...prev };
          delete next[sessionId];
          return next;
        });
      }
    } catch {
      // keep previous state on transient query failure
    } finally {
      if (force) setRefreshingQuota(false);
    }
  }, [isDesktop]);

  const refreshActiveQuotaRef = useRef(refreshActiveQuota);
  refreshActiveQuotaRef.current = refreshActiveQuota;

  useEffect(() => {
    if (!isDesktop || !activeId || activeId.startsWith("plugin:")) return;
    void refreshActiveQuota(activeId, false);
    const id = window.setInterval(() => {
      if (!document.hidden && activeIdRef.current && !activeIdRef.current.startsWith("plugin:")) {
        void refreshActiveQuotaRef.current(activeIdRef.current, false);
      }
    }, 15_000);
    return () => window.clearInterval(id);
  }, [isDesktop, activeId, refreshActiveQuota]);

  const activeOfficialQuota = activeId ? officialQuotaBySession[activeId] : undefined;
  useEffect(() => {
    if (!isDesktop || !activeId || activeOfficialQuota?.agent !== "agy" || activeOfficialQuota.quota) return;
    const id = window.setInterval(() => {
      if (!document.hidden && activeIdRef.current === activeId) {
        void refreshActiveQuotaRef.current(activeId, false);
      }
    }, 3_000);
    return () => window.clearInterval(id);
  }, [isDesktop, activeId, activeOfficialQuota?.agent, activeOfficialQuota?.quota]);

  useEffect(() => {
    if (!isDesktop) return;
    let mounted = true;
    let unData: (() => void) | null = null;
    let unState: (() => void) | null = null;

    void subscribePtyData((ev) => {
      if (!mounted) return;
      const sample = ev.data.length > 4096 ? ev.data.slice(-1024) : ev.data;
      if (
        !agentHintBySessionRef.current[ev.sessionId] ||
        /(?:Antigravity|Gemini 4|Codex|Claude|OpenCode|pi-coding-agent|agy usage|← for agents|\/rewind)/i.test(sample)
      ) {
        const hint = detectAgentHintFromPtyChunk(sample);
        if (hint && agentHintBySessionRef.current[ev.sessionId] !== hint) {
          agentHintBySessionRef.current[ev.sessionId] = hint;
          setAgentHintBySession((prev) => (prev[ev.sessionId] === hint ? prev : { ...prev, [ev.sessionId]: hint }));
          if (ev.sessionId === activeIdRef.current) {
            if (quotaRefreshTimerRef.current !== null) window.clearTimeout(quotaRefreshTimerRef.current);
            quotaRefreshTimerRef.current = window.setTimeout(() => {
              if (activeIdRef.current) void refreshActiveQuotaRef.current(activeIdRef.current, false);
            }, 1200);
          }
        }
      }
      if (sample.includes("%") || /(?:rate[- ]limit|quota|limit reached|429|resets?)/i.test(sample)) {
        setCapturedQuotaBySession((prev) => {
          const cur = prev[ev.sessionId];
          const next = captureQuotaFromPtyChunk(cur, sample);
          if (next === cur || !next) return prev;
          return { ...prev, [ev.sessionId]: next };
        });
      }
      const h = handlesRef.current.get(ev.sessionId);
      if (h) {
        h.writeOutput(ev.data);
      } else {
        const q = pendingBufRef.current.get(ev.sessionId) ?? [];
        q.push(ev.data);
        if (q.length > 200) q.shift();
        pendingBufRef.current.set(ev.sessionId, q);
      }
    }).then((fn) => {
      if (mounted) unData = fn;
      else fn();
    });

    void subscribePtyState((ev) => {
      if (!mounted) return;
      setSessions((prev) =>
        prev.map((s) =>
          s.sessionId === ev.sessionId ? { ...s, state: ev.state, exitCode: ev.exitCode } : s,
        ),
      );
      if (
        ev.sessionId === activeIdRef.current &&
        (ev.state === "idle" || ev.state === "quiet" || ev.state === "exited")
      ) {
        if (quotaRefreshTimerRef.current !== null) window.clearTimeout(quotaRefreshTimerRef.current);
        quotaRefreshTimerRef.current = window.setTimeout(() => {
          if (activeIdRef.current) void refreshActiveQuotaRef.current(activeIdRef.current, false);
        }, 1800);
      }
      if (
        notifyEnabledRef.current &&
        document.hidden &&
        (ev.state === "failed" || ev.state === "needs_attention")
      ) {
        const session = viewRef.current.sessions.find(s => s.sessionId === ev.sessionId);
        if (!session) return;
        const id = `${session.cwd.split(/[\\/]/).filter(Boolean).pop()} · ${session.title}`;
        const msg =
          ev.state === "needs_attention"
            ? tRef.current("term.bgAttention", { id })
            : tRef.current("term.bgFailed", { id, code: ev.exitCode ?? "?" });
        if ("Notification" in window && Notification.permission === "granted") {
          try {
            const notice = new Notification(tRef.current("term.bgTitle"), { body: msg });
            notice.onclick = () => {
              const view = viewRef.current;
              if (!view.ids.includes(ev.sessionId)) return;
              window.focus();
              setSelection(selectTerminal(view.layout, ev.sessionId));
              notice.close();
            };
          } catch {
            // ignore OS notification denial
          }
        }
        notifyRef.current(msg);
      }
    }).then((fn) => {
      if (mounted) unState = fn;
      else fn();
    });

    return () => {
      mounted = false;
      if (quotaRefreshTimerRef.current !== null) window.clearTimeout(quotaRefreshTimerRef.current);
      if (unData) unData();
      if (unState) unState();
    };
  }, [isDesktop]);

  useEffect(() => {
    if (!isDesktop || !workspaceId || lastWorkspaceRef.current === workspaceId) return;
    lastWorkspaceRef.current = workspaceId;
    setError("");
    const preferred = lastSessionByWsRef.current.get(workspaceId) ?? lastSessionByWsRef.current.get(activeRootKey);
    const existingId = findLiveWorkspaceSession(viewRef.current.sessions, workspaceId, activeRootKey, preferred);
    if (existingId) {
      setSelection(selectTerminal(viewRef.current.layout, existingId));
      requestAnimationFrame(() => {
        if (activeIdRef.current === existingId) handlesRef.current.get(existingId)?.focus();
      });
    } else {
      void spawnSession(true);
    }
  }, [isDesktop, workspaceId, activeRootKey, spawnSession]);

  useEffect(() => {
    if (!isDesktop) {
      props.onRegisterInjector(null);
      return;
    }
    props.onRegisterInjector(async (text: string, targetSessionId?: string) => {
      let targetId = targetSessionId ?? (activeIdRef.current?.startsWith("plugin:") ? lastTerminalIdRef.current : activeIdRef.current);
      if (!targetId) {
        const liveFallback = viewRef.current.sessions.find(isLive)?.sessionId;
        if (liveFallback) {
          targetId = liveFallback;
        } else {
          const created = await spawnSession(true);
          if (!created) return false;
          targetId = created.sessionId;
        }
      }
      const current = viewRef.current;
      if (targetSessionId && !current.sessions.some(s => s.sessionId === targetId && isLive(s))) {
        return false;
      }
      if (!await ptyInjectText(targetId, text)) return false;
      // A delayed write must not steal focus back after the user moves on.
      if (workspaceIdRef.current === workspaceId && current.layout?.active === activeIdRef.current) {
        if (targetSessionId && viewRef.current.ids.includes(targetSessionId)) {
          setSelection(selectTerminal(viewRef.current.layout, targetSessionId));
        }
        if (activeIdRef.current === targetId) handlesRef.current.get(targetId)?.focus();
      }
      return true;
    });
    return () => props.onRegisterInjector(null);
  }, [isDesktop, props.onRegisterInjector, spawnSession]);

  useLayoutEffect(() => {
    props.focusSessionRef.current = id => {
      if (!sessions.some(s => s.sessionId === id && isLive(s))) return false;
      setSelection(selectTerminal(layout, id));
      requestAnimationFrame(() => {
        if (activeIdRef.current === id) handlesRef.current.get(id)?.focus();
      });
      return true;
    };
    return () => { props.focusSessionRef.current = null; };
  }, [props.focusSessionRef, sessions, layout]);

  useEffect(() => {
    if (!props.onLiveTerminalsChange) return;
    const targets: LiveTerminalTarget[] = sessions
      .filter(isLive)
      .map((s) => {
        const key = normDirKey(s.cwd);
        const dirLabel = clusterDirMap.get(key) ?? s.cwd.split(/[\\/]/).filter(Boolean).pop() ?? s.cwd;
        return {
          sessionId: s.sessionId,
          title: tabLabels.get(s.sessionId) ?? s.title,
          cwd: s.cwd,
          dirLabel,
          isCurrentWorkspace: key === activeRootKey,
          isActive: s.sessionId === activeId,
        };
      });
    props.onLiveTerminalsChange(targets);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessions, tabLabels, clusterDirMap, activeRootKey, activeId]);

  useEffect(() => {
    if (!dirMenuPosition) return;
    const close = () => setDirMenuPosition(null);
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      close();
      dirButtonRef.current?.focus();
    };
    window.addEventListener("click", close);
    window.addEventListener("resize", close);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("click", close);
      window.removeEventListener("resize", close);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [dirMenuPosition]);

  useEffect(() => {
    if (!toolsOpen) return;
    const onOutside = (event: PointerEvent) => {
      if (event.target instanceof Node && !toolsRef.current?.contains(event.target)) setToolsOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      setToolsOpen(false);
      toolsButtonRef.current?.focus();
    };
    window.addEventListener("pointerdown", onOutside);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("pointerdown", onOutside);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [toolsOpen]);

  function runMoreTool(action: () => void) {
    setToolsOpen(false);
    toolsButtonRef.current?.focus();
    action();
  }

  function toggleNotifications() {
    const next = !notifyEnabled;
    setNotifyEnabled(next);
    if (next && "Notification" in window && Notification.permission === "default") {
      void Notification.requestPermission().catch(() => {});
    }
    props.onNotify(next ? t("term.notifyOnToast") : t("term.notifyOffToast"));
  }

  async function handleCloseTab(id: string) {
    try {
      await ptyClose(id);
    } catch {
      props.onNotify(t("term.closeFailed"));
      return;
    }
    pendingBufRef.current.delete(id);
    delete agentHintBySessionRef.current[id];
    setAgentHintBySession((prev) => {
      if (!(id in prev)) return prev;
      const next = { ...prev };
      delete next[id];
      return next;
    });
    setOfficialQuotaBySession((prev) => {
      if (!(id in prev)) return prev;
      const next = { ...prev };
      delete next[id];
      return next;
    });
    setCapturedQuotaBySession((prev) => {
      if (!(id in prev)) return prev;
      const next = { ...prev };
      delete next[id];
      return next;
    });
    setSessions(prev => prev.filter(s => s.sessionId !== id));
    const remaining = viewRef.current.allPaneIds.filter(sid => sid !== id);
    setSelection(prev => visibleLayout(prev, remaining));
  }

  const handleSplitPane = useCallback(async (targetId: string, dir: SplitDirection) => {
    const curLayout = viewRef.current.layout;
    if (!curLayout || creating) return;
    const curVisible = visiblePaneIds(curLayout);
    if (curVisible.length >= MAX_SPLIT_PANES) {
      props.onNotify(t("term.splitLimitTip", { max: MAX_SPLIT_PANES }));
      return;
    }
    const created = await spawnSession(false);
    if (!created) return;
    const nextIds = [...viewRef.current.allPaneIds, created.sessionId];
    setSelection((prev) => splitPane(visibleLayout(prev, nextIds), targetId, created.sessionId, dir));
    requestAnimationFrame(() => handlesRef.current.get(created.sessionId)?.focus());
  }, [creating, props, spawnSession, t]);

  const contextPlugins = useMemo(
    () =>
      installedPlugins
        .filter((p) => p.enabled && p.mount === "terminal_context_menu")
        .map((p) => ({ id: p.id, label: resolvePluginMenuLabel(p, locale) })),
    [installedPlugins, locale],
  );

  const handleLaunchPlugin = useCallback(
    async (sourceSessionId: string, pluginId: string) => {
      const curLayout = viewRef.current.layout;
      if (!curLayout) return;
      if (visiblePaneIds(curLayout).length >= MAX_SPLIT_PANES) {
        props.onNotify(t("term.splitLimitTip", { max: MAX_SPLIT_PANES }));
        return;
      }
      const target = bindPluginTarget(
        viewRef.current.sessions.find(s => s.sessionId === sourceSessionId), workspaceIdRef.current,
      );
      if (!target) return props.onNotify(t("plugins.targetGone"));
      try {
        const launched = await launchPluginPane(pluginId, {
          theme: loadTerminalThemeKind() === "dark" ? "dark" : "light",
          locale: locale.toLowerCase().startsWith("zh") ? "zh" : "en",
        });
        const paneId = `plugin:${launched.instanceId}`;
        if (!resolvePluginTarget(target, viewRef.current.sessions, workspaceIdRef.current)) {
          void closePluginPane(launched.instanceId).catch(() => {});
          return props.onNotify(t("plugins.targetGone"));
        }
        setPluginPanes((prev) => [...prev, { ...launched, target }]);
        const nextIds = [...viewRef.current.allPaneIds, paneId];
        setSelection((prev) => splitPane(visibleLayout(prev, nextIds), sourceSessionId, paneId, "h"));
      } catch (err) {
        props.onNotify(err instanceof Error ? err.message : String(err));
      }
    },
    [locale, props, t],
  );

  const handleClosePluginPane = useCallback((instanceId: string) => {
    const paneId = `plugin:${instanceId}`;
    void closePluginPane(instanceId).catch(() => {});
    setPluginPanes((prev) => prev.filter((p) => p.instanceId !== instanceId));
    setSelection((prev) => removePaneFromSplit(prev, paneId));
  }, []);

  const injectIntoTerminalFromPlugin = useCallback(async (pane: BoundPluginPane, text: string): Promise<InsertResult> => {
    const live = resolvePluginTarget(pane.target, viewRef.current.sessions, workspaceIdRef.current);
    if (!live || !pluginPanesRef.current.includes(pane)) {
      return "target_closed";
    }
    return (await ptyInjectText(live.sessionId, text)) ? "delivered" : "failed";
  }, []);

  async function handleApplyPreset(preset: SplitPreset) {
    if (creating) return;
    if (preset === "single") {
      setSelection((prev) => applySplitPreset(prev, "single", viewRef.current.ids));
      return;
    }
    const need = presetPaneCount(preset);
    const missing = Math.max(0, need - viewRef.current.ids.length);
    const spawnedIds: string[] = [];
    for (let i = 0; i < missing; i++) {
      const created = await spawnSession(false);
      if (created) spawnedIds.push(created.sessionId);
    }
    const orderedIds = [...viewRef.current.ids, ...spawnedIds.filter((id) => !viewRef.current.ids.includes(id))];
    setSelection((prev) => applySplitPreset(visibleLayout(prev, orderedIds), preset, orderedIds));
  }

  function startDividerDrag(e: React.PointerEvent<HTMLDivElement>, divider: SplitDivider) {
    const body = bodyRef.current;
    if (!body) return;
    e.preventDefault();
    e.stopPropagation();
    setDraggingSplitId(divider.splitId);
    const rect = body.getBoundingClientRect();
    const move = (ev: PointerEvent) => {
      const norm = divider.dir === "h"
        ? (ev.clientX - rect.left) / Math.max(1, rect.width)
        : (ev.clientY - rect.top) / Math.max(1, rect.height);
      const nextRatio = (norm - divider.containerStart) / Math.max(0.01, divider.containerSize);
      setSelection((prev) => (prev ? updateSplitRatio(prev, divider.splitId, nextRatio) : prev));
    };
    const stop = () => {
      setDraggingSplitId(null);
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", stop);
      window.removeEventListener("pointercancel", stop);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", stop);
    window.addEventListener("pointercancel", stop);
  }

  const selectedOutput = toolsOpen && activeId ? handlesRef.current.get(activeId)?.getSelection() ?? "" : "";
  async function handleCopyOutput() {
    if (!activeId) return;
    const result = await copyOutput(selectedOutput, () => ptyGetRecentOutput(activeId), text => navigator.clipboard.writeText(text));
    props.onNotify(result.key === "term.copiedRecent" ? t(result.key, { count: result.count }) : t(result.key));
  }

  async function commitRename(id: string) {
    const next = editingTitle.trim();
    setEditingId(null);
    if (!next) return;
    try {
      await ptyRename(id, next);
      setSessions((prev) => prev.map((s) => (s.sessionId === id ? { ...s, title: next } : s)));
    } catch {
      // ignore invalid title
    }
  }

  if (!isDesktop) {
    return <TerminalStagePlaceholder {...props} />;
  }

  const splitActive = visibleIds.length > 1;
  const canSplitMore = visibleIds.length < MAX_SPLIT_PANES;
  const closeCandidate = splitActive && confirmCloseId && visibleSet.has(confirmCloseId)
    ? sessions.find(s => s.sessionId === confirmCloseId) : undefined;
  const activeSession = sessions.find((s) => s.sessionId === activeId) ?? null;
  const activeSessionKey = activeSession ? normDirKey(activeSession.cwd) : "";
  const activeSessionDirLabel = activeSession
    ? (clusterDirMap.get(activeSessionKey) ?? activeSession.cwd.split(/[\\/]/).filter(Boolean).pop() ?? activeSession.cwd)
    : "";
  const showSwitchToTermWs = Boolean(
    activeSession &&
    props.onSwitchWorkspacePath &&
    activeRootKey &&
    activeSessionKey !== activeRootKey &&
    clusterDirMap.has(activeSessionKey),
  );
  const spawnDirOptions = props.workspace && props.linkedOverview.items.length > 0
    ? [
        { path: props.workspace.rootPath, label: props.linkedOverview.activeLabel || props.workspace.label, isCurrent: true },
        ...props.linkedOverview.items.filter((i) => i.available).map((i) => ({ path: i.path, label: i.label, isCurrent: false })),
      ]
    : [];

  return (
    <main
      className="ae-cli-stage"
      onKeyDown={(e) => {
        if (!e.altKey || !e.shiftKey || !activeId) return;
        const k = e.key.toLowerCase();
        if (k === "d") {
          e.preventDefault();
          void handleSplitPane(activeId, "h");
        } else if (e.key === "-" || e.key === "_") {
          e.preventDefault();
          void handleSplitPane(activeId, "v");
        }
      }}
    >
      <div className="ae-cli-head">
        <div className="ae-term-tabs" ref={tabStripRef} role="tablist" aria-label={t("term.tabsLabel")}>
          {sessions.map((s) => {
            const isPrimary = s.sessionId === activeId;
            const isSplit = splitActive && !isPrimary && visibleSet.has(s.sessionId);
            const tabLabel = tabLabels.get(s.sessionId) ?? s.title;
            const requestClose = () => {
              if (splitActive && (isPrimary || isSplit) && isLive(s)) setConfirmCloseId(s.sessionId);
              else void handleCloseTab(s.sessionId);
            };
            return (
              <div
                key={s.sessionId}
                ref={(el) => {
                  if (el) tabRefs.current.set(s.sessionId, el);
                  else tabRefs.current.delete(s.sessionId);
                }}
                role="tab"
                aria-selected={isPrimary}
                tabIndex={isPrimary || (!activeId && s.sessionId === ids[0]) ? 0 : -1}
                className={`ae-cli-tab ${isPrimary ? "active" : ""} ${isSplit ? "split-peer" : ""}`}
                title={`${tabLabel} · ${displayDirs.get(s.sessionId) ?? s.cwd} (${t(`term.state.${s.state}`)})`}
                onClick={() => {
                  setSelection(selectTerminal(layout, s.sessionId));
                  handlesRef.current.get(s.sessionId)?.focus();
                }}
                onKeyDown={(e) => {
                  if (editingId === s.sessionId || e.target !== e.currentTarget) return;
                  const nextId = adjacentTerminalId(ids, s.sessionId, e.key);
                  if (nextId) {
                    e.preventDefault();
                    setSelection(selectTerminal(layout, nextId));
                    tabRefs.current.get(nextId)?.focus();
                    return;
                  }
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    setSelection(selectTerminal(layout, s.sessionId));
                    handlesRef.current.get(s.sessionId)?.focus();
                  } else if (e.key === "F2") {
                    e.preventDefault();
                    renameHandledRef.current = false;
                    setEditingId(s.sessionId);
                    setEditingTitle(tabLabel);
                  } else if (e.key === "Delete") {
                    e.preventDefault();
                    requestClose();
                  }
                }}
              >
                <i className={`ae-term-dot ${s.state}`} aria-hidden="true" />
                {editingId === s.sessionId ? (
                  <input
                    className="ae-term-rename"
                    aria-label={t("term.renameTabLabel")}
                    autoFocus
                    value={editingTitle}
                    onClick={(e) => e.stopPropagation()}
                    onChange={(e) => setEditingTitle(e.target.value)}
                    onBlur={() => {
                      if (!renameHandledRef.current) void commitRename(s.sessionId);
                    }}
                    onKeyDown={(e) => {
                      e.stopPropagation();
                      if (e.key === "Enter") {
                        renameHandledRef.current = true;
                        void commitRename(s.sessionId);
                        tabRefs.current.get(s.sessionId)?.focus();
                      } else if (e.key === "Escape") {
                        renameHandledRef.current = true;
                        setEditingId(null);
                        tabRefs.current.get(s.sessionId)?.focus();
                      }
                    }}
                  />
                ) : (
                  <span
                    className="ae-term-title"
                    onDoubleClick={(e) => {
                      e.stopPropagation();
                      renameHandledRef.current = false;
                      setEditingId(s.sessionId);
                      setEditingTitle(tabLabel);
                    }}
                  >
                    {tabLabel}
                  </span>
                )}
                <button
                  type="button"
                  className="ae-term-close"
                  tabIndex={isPrimary ? 0 : -1}
                  title={t("term.closeTabTip")}
                  aria-label={`${t("term.closeTabTip")} · ${tabLabel}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    requestClose();
                  }}
                >
                  ✕
                </button>
              </div>
            );
          })}
        </div>
        <div className="ae-term-create">
          <button
            type="button"
            className="ae-icon-btn"
            disabled={creating}
            title={t("term.newTabTip")}
            aria-label={t("term.newTabTip")}
            onClick={() => void spawnSession(true)}
          >
            +
          </button>
          {spawnDirOptions.length > 0 && (
            <>
              <button
                ref={dirButtonRef}
                type="button"
                className={`ae-icon-btn ${dirMenuPosition ? "active" : ""}`}
                style={{ width: 18, fontSize: 10 }}
                disabled={creating}
                title={t("linked.newTermDirTip")}
                aria-label={t("linked.newTermDirTip")}
                aria-expanded={dirMenuPosition !== null}
                aria-controls={dirMenuPosition ? dirMenuId : undefined}
                onClick={(e) => {
                  e.stopPropagation();
                  const anchor = e.currentTarget.getBoundingClientRect();
                  const margin = 8;
                  const width = Math.min(220, window.innerWidth - 2 * margin);
                  const top = anchor.bottom + 6;
                  setDirMenuPosition((current) => current ? null : {
                    left: Math.max(margin, Math.min(anchor.left, window.innerWidth - width - margin)),
                    top,
                    width,
                    maxHeight: window.innerHeight - top - margin,
                  });
                }}
              >
                ▾
              </button>
              {dirMenuPosition && createPortal(
                <div
                  id={dirMenuId}
                  className="ae-popover"
                  style={{ position: "fixed", ...dirMenuPosition, overflowY: "auto", padding: 6 }}
                  onClick={(e) => e.stopPropagation()}
                >
                  <div style={{ fontSize: 10.5, fontWeight: 600, color: "var(--ink-2)", padding: "2px 6px 5px" }}>
                    {t("linked.newTermMenuTitle")}
                  </div>
                  <div style={{ display: "grid", gap: 3 }}>
                    {spawnDirOptions.map((opt) => (
                      <button
                        key={opt.path}
                        type="button"
                        className="ae-btn"
                        style={{ justifyContent: "space-between", display: "flex", width: "100%", textAlign: "left", padding: "4px 7px", fontSize: 11.5 }}
                        title={opt.path}
                        autoFocus={opt.isCurrent}
                        onClick={() => void spawnSession(true, opt.path)}
                      >
                        <span className="mono" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{opt.label}</span>
                        {opt.isCurrent && <span style={{ fontSize: 10, color: "var(--accent)" }}>●</span>}
                      </button>
                    ))}
                  </div>
                </div>,
                document.body,
              )}
            </>
          )}
        </div>

        <div className="ae-term-toolbar">
          {showSwitchToTermWs && activeSession && (
            <button
              type="button"
              className="ae-btn ae-term-workspace-switch"
              title={`${t("linked.switchWsToTermTip")} · ${activeSession.cwd}`}
              onClick={() => props.onSwitchWorkspacePath?.(activeSession.cwd)}
            >
              {t("linked.switchWsToTerm", { label: activeSessionDirLabel })}
            </button>
          )}
          <SplitLayoutMenu
            paneCount={visibleIds.length}
            hasSavedSplit={hasSavedSplit(layout)}
            collapsed={Boolean(layout?.collapsed)}
            disabled={creating || !activeId}
            onSplitDir={(dir) => { if (activeId) void handleSplitPane(activeId, dir); }}
            onPreset={(preset) => void handleApplyPreset(preset)}
            onToggleCollapse={() => {
              if (layout) setSelection(toggleCollapseSplit(layout));
            }}
          />
          <button
            type="button"
            className="ae-icon-btn"
            title={t("term.searchTip")}
            aria-label={t("term.searchTip")}
            onClick={() => activeId && handlesRef.current.get(activeId)?.openSearch()}
          >
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true"><circle cx="11" cy="11" r="7" /><path d="m20 20-3.6-3.6" /></svg>
          </button>
          <button
            type="button"
            className="ae-term-handoff"
            title={t("sess.toolbarTip")}
            onClick={() => setSessionModalOpen(true)}
          >
            {t("sess.toolbarBtn")}
          </button>
          <div className="ae-term-more" ref={toolsRef} onBlur={(event) => {
            if (!event.currentTarget.contains(event.relatedTarget)) setToolsOpen(false);
          }}>
            <button type="button" ref={toolsButtonRef}
              className={`ae-icon-btn${toolsOpen ? " active" : ""}`}
              title={t("term.moreTools")} aria-label={t("term.moreTools")}
              aria-expanded={toolsOpen} aria-controls={toolsOpen ? toolsId : undefined}
              onClick={() => setToolsOpen((open) => !open)}>
              <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
                <circle cx="5" cy="12" r="1.5" /><circle cx="12" cy="12" r="1.5" /><circle cx="19" cy="12" r="1.5" />
              </svg>
            </button>
            {toolsOpen && (
              <div id={toolsId} className="ae-popover right ae-term-tools" role="group" aria-label={t("term.moreTools")}>
                <button type="button" disabled={!activeId}
                  onClick={() => runMoreTool(() => void handleCopyOutput())}>{t(selectedOutput ? "trace.copy" : "term.copyRecent")}</button>
                <button type="button" aria-pressed={notifyEnabled}
                  title={notifyEnabled ? t("term.notifyOnTip") : t("term.notifyOffTip")}
                  onClick={() => runMoreTool(toggleNotifications)}>
                  {t("term.notifications")}{notifyEnabled && <span aria-hidden="true">✓</span>}
                </button>
                <button type="button" onClick={() => runMoreTool(() => props.onOpenToolsModal("tests"))}>{t("term.testsBtn")}</button>
                <button type="button" onClick={() => runMoreTool(() => props.onOpenToolsModal("context"))}>{t("term.contextBtn")}</button>
                <button type="button" title={t("term.pureTip")} onClick={() => runMoreTool(props.onPureTerminal)}>{t("term.pureBtn")}</button>
              </div>
            )}
          </div>
        </div>
      </div>

      {error && <div className="ae-error-inline" style={{ margin: "6px 10px" }}>{error}</div>}

      <div ref={bodyRef} className={`ae-term-body ${splitActive ? "split" : ""} ${draggingSplitId ? "dragging-split" : ""}`}>
        {sessions.length === 0 && (
          <div className="ae-empty-hint" style={{ margin: "auto" }}>
            <div style={{ marginBottom: 10 }}>{t("term.emptyState")}</div>
            <button className="ae-btn primary" disabled={creating} onClick={() => void spawnSession(true)}>
              {creating ? t("term.starting") : t("term.newTerminalBtn")}
            </button>
          </div>
        )}
        {allSessions.map((s) => {
          const rect = projected.panes.get(s.sessionId);
          const visible = Boolean(rect);
          const paneStyle: React.CSSProperties = !rect
            ? { display: "none" }
            : splitActive
              ? {
                  display: "flex",
                  position: "absolute",
                  left: rect.gapLeft ? `calc(${rect.left * 100}% + 1px)` : `${rect.left * 100}%`,
                  top: rect.gapTop ? `calc(${rect.top * 100}% + 1px)` : `${rect.top * 100}%`,
                  width: rect.gapLeft ? `calc(${rect.width * 100}% - 1px)` : `${rect.width * 100}%`,
                  height: rect.gapTop ? `calc(${rect.height * 100}% - 1px)` : `${rect.height * 100}%`,
                }
              : { display: "flex", width: "100%", height: "100%" };
          return (
            <TerminalPane
              key={s.sessionId}
              sessionId={s.sessionId}
              cwd={s.cwd}
              displayCwd={displayDirs.get(s.sessionId) ?? s.cwd}
              onDirectory={dir => setDisplayDirs(prev => prev.get(s.sessionId) === dir
                ? prev : new Map(prev).set(s.sessionId, dir))}
              shell={s.shell}
              activeAgent={officialQuotaBySession[s.sessionId]?.agent ?? agentHintBySession[s.sessionId] ?? null}
              live={isLive(s)}
              reviewWorkspaceId={activeRootKey && normDirKey(s.cwd) === activeRootKey ? workspaceId : undefined}
              onSwitchReviewWorkspace={props.onSwitchWorkspacePath && clusterDirMap.has(normDirKey(s.cwd))
                ? () => props.onSwitchWorkspacePath?.(s.cwd) : undefined}
              visible={visible}
              active={s.sessionId === activeId}
              splitMode={splitActive}
              paneStyle={paneStyle}
              canSplitMore={canSplitMore && !creating}
              onSplitRight={() => void handleSplitPane(s.sessionId, "h")}
              onSplitDown={() => void handleSplitPane(s.sessionId, "v")}
              onRemoveFromSplit={() => setSelection((prev) => removePaneFromSplit(prev, s.sessionId))}
              onClosePane={() => {
                if (splitActive && isLive(s)) setConfirmCloseId(s.sessionId);
                else void handleCloseTab(s.sessionId);
              }}
              contextPlugins={contextPlugins}
              onLaunchPlugin={(pluginId) => void handleLaunchPlugin(s.sessionId, pluginId)}
              title={tabLabels.get(s.sessionId) ?? s.title}
              onActivate={() => {
                if (visible && s.sessionId !== activeId) setSelection(selectTerminal(layout, s.sessionId));
              }}
              onRegisterHandle={registerHandle}
              onOpenFileAtLine={props.onOpenFileAtLine}
              onTraceSelection={props.onTraceSelection}
              onNotify={props.onNotify}
            />
          );
        })}
        {pluginPanes.map((pane) => {
          const paneId = `plugin:${pane.instanceId}`;
          const rect = projected.panes.get(paneId);
          const visible = Boolean(rect);
          const paneStyle: React.CSSProperties = !rect
            ? { display: "none" }
            : splitActive
              ? {
                  display: "flex",
                  position: "absolute",
                  left: rect.gapLeft ? `calc(${rect.left * 100}% + 1px)` : `${rect.left * 100}%`,
                  top: rect.gapTop ? `calc(${rect.top * 100}% + 1px)` : `${rect.top * 100}%`,
                  width: rect.gapLeft ? `calc(${rect.width * 100}% - 1px)` : `${rect.width * 100}%`,
                  height: rect.gapTop ? `calc(${rect.height * 100}% - 1px)` : `${rect.height * 100}%`,
                }
              : { display: "flex", width: "100%", height: "100%" };
          return (
            <PluginPane
              key={pane.instanceId}
              targetLabel={resolvePluginTarget(pane.target, sessions, workspaceId)
                ? `${tabLabels.get(pane.target.sessionId) ?? ""} (${pane.target.sessionId})`
                : t("plugins.targetUnavailable")}
              pane={pane}
              visible={visible}
              active={paneId === activeId}
              draggingSplit={Boolean(draggingSplitId)}
              paneStyle={paneStyle}
              onActivate={() => {
                if (visible && paneId !== activeId) setSelection(selectTerminal(layout, paneId));
              }}
              onClose={() => handleClosePluginPane(pane.instanceId)}
              onInjectTerminal={text => injectIntoTerminalFromPlugin(pane, text)}
              onNotify={props.onNotify}
            />
          );
        })}
        {splitActive && projected.dividers.map((d) => (
          <div
            key={d.splitId}
            role="separator"
            aria-orientation={d.dir === "h" ? "vertical" : "horizontal"}
            title={t("term.dividerTip")}
            className={`ae-term-divider ${d.dir}${draggingSplitId === d.splitId ? " dragging" : ""}`}
            style={
              d.dir === "h"
                ? { left: `${d.x * 100}%`, top: `${d.y * 100}%`, height: `${d.len * 100}%` }
                : { left: `${d.x * 100}%`, top: `${d.y * 100}%`, width: `${d.len * 100}%` }
            }
            onPointerDown={(e) => startDividerDrag(e, d)}
            onDoubleClick={(e) => {
              e.stopPropagation();
              setSelection((prev) => (prev ? updateSplitRatio(prev, d.splitId, 0.5) : prev));
            }}
          />
        ))}
      </div>

      <div className="ae-drawer-foot" style={{ fontSize: 10.5, background: "var(--paper)", gap: 8 }}>
        <span className="mono" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", flex: 1 }}>
          {t("term.footerHint", { ws: props.workspace?.label ?? "workspace", count: props.fileCount })}
        </span>
        {activeId && (() => {
          const official = officialQuotaBySession[activeId];
          const captured = capturedQuotaBySession[activeId];
          const pill = formatQuotaPill(
            official?.agent ?? null,
            official?.quota,
            captured,
            Date.now(),
            official?.agentLabel,
          );
          if (!pill) return null;
          return (
            <div className="ae-quota-wrap">
              <button
                className={`ae-pill mono ${pill.isWarning ? "amber" : ""}`}
                style={{ fontSize: 10, cursor: refreshingQuota ? "wait" : "pointer", border: "1px solid var(--line)" }}
                aria-label={pill.tooltip}
                disabled={refreshingQuota}
                onClick={() => void refreshActiveQuota(activeId, true)}
              >
                {pill.text}
              </button>
              {pill.windows.length > 0 && (
                <div className="ae-quota-pop" role="tooltip">
                  <div className="ae-quota-head">{pill.agentName}</div>
                  {pill.windows.map((w) => (
                    <div key={w.label} className="ae-quota-row">
                      <div className="ae-quota-meta mono">
                        <span className={`ae-quota-val ${w.isWarning ? "warn" : ""}`}>
                          {w.label} {w.remainingPercent}%
                        </span>
                        {w.resetText && <span className="ae-quota-reset">{w.resetText}</span>}
                      </div>
                      <div className="ae-quota-bar">
                        <div
                          className={`ae-quota-fill ${w.isWarning ? "warn" : ""}`}
                          style={{ width: `${w.remainingPercent}%` }}
                        />
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </div>
          );
        })()}
        <span className="mono" style={{ flexShrink: 0, color: "var(--ink-2)" }}>
          {t("term.footerRight", { count: sessions.length })}
        </span>
      </div>

      {closeCandidate && layout && splitActive && (
        <ModalDialog title={t("term.closeSplitTitle")} onClose={() => setConfirmCloseId(null)}>
          <div className="ae-dialog-body">
            <p>{t("term.closeSplitMessage", { title: tabLabels.get(closeCandidate.sessionId) ?? closeCandidate.title })}</p>
            <div className="ae-draft-actions">
              <button type="button" className="ae-btn" onClick={() => setConfirmCloseId(null)}>{t("common.cancel")}</button>
              <button type="button" className="ae-btn danger" onClick={() => {
                setConfirmCloseId(null);
                void handleCloseTab(closeCandidate.sessionId);
              }}>{t("term.endSession")}</button>
              <button type="button" className="ae-btn primary" onClick={() => {
                setConfirmCloseId(null);
                setSelection((prev) => removePaneFromSplit(prev, closeCandidate.sessionId));
              }}>{t("term.collapseOnly")}</button>
            </div>
          </div>
        </ModalDialog>
      )}

      {sessionModalOpen && (
        <Suspense fallback={null}>
          <SessionInspectorModal
            workspaceId={workspaceId}
            allowedRoots={[
              ...(props.workspace ? [props.workspace.rootPath] : []),
              ...props.linkedOverview.items.filter((item) => item.available).map((item) => item.path),
            ]}
            onForkStarted={created => {
              setSessions(prev => prev.some(s => s.sessionId === created.sessionId) ? prev : [...prev, created]);
              if (workspaceIdRef.current === created.workspaceId) {
                setSelection(selectTerminal(viewRef.current.layout, created.sessionId));
              }
            }}
            open={sessionModalOpen}
            onClose={() => setSessionModalOpen(false)}
            destination={activeSession && isLive(activeSession) ? `${activeSession.title} · ${activeSession.cwd}` : undefined}
            onInjectTerminal={async (txt) => {
              if (!activeId || activeIdRef.current !== activeId || !viewRef.current.sessions.some(s => s.sessionId === activeId && isLive(s))) return false;
              if (!await ptyInjectText(activeId, txt)) return false;
              if (activeIdRef.current === activeId) handlesRef.current.get(activeId)?.focus();
              return true;
            }}
            onNotify={props.onNotify}
          />
        </Suspense>
      )}
    </main>
  );
}
