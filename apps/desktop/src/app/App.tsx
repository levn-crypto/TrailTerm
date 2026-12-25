import { lazy, Suspense, useEffect, useEffectEvent, useMemo, useReducer, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { listen } from "@tauri-apps/api/event";
import {
  checkAppUpdate,
  installAppUpdate,
  loadAutoCheckUpdates,
  saveAutoCheckUpdates,
  type UpdateCheckDto,
  type UpdateProgressDto,
} from "../bridge/updater";
import {
  deleteWorkspacePath,
  getActiveWorkspace,
  reviewNoteSource,
  getAppInfo,
  getFileNeighborhood,
  getNodeNeighborhood,
  getRuntimeMode,
  getSnapshotGraph,
  getWorkspaceGitDiff,
  listWorkspaceFiles,
  loadUiState,
  openDocument,
  openLocalWorkspace,
  openSnapshotDocument,
  resolveByteRange,
  saveDocument,
  saveUiState,
  subscribeGitChanged,
  subscribeWorkspaceUpdated,
  type ActiveWorkspaceDto,
  type DocumentDto,
  type GitDiffFileDto,
  type SymbolSummaryDto,
  type Utf16RangeDto,
} from "../bridge/commands";
import { ErrorBoundary } from "./ErrorBoundary";
const TerminalFilePreview = lazy(() => import("../features/terminal/TerminalFilePreview"));
const McpHealthPopover = lazy(async () => ({
  default: (await import("./McpHealthPopover")).McpHealthPopover,
}));
const SettingsPopover = lazy(async () => ({
  default: (await import("./SettingsPopover")).SettingsPopover,
}));
import { useI18n } from "../i18n";
import { resolveFileLink, type FileLink, type TerminalFileLink } from "../bridge/pty";
import {
  applySplitterDrag,
  computeEffectiveWidths,
  defaultPanelWidths,
  loadPanelWidths,
  savePanelWidths,
  type EffectivePanelWidths,
  type PanelWidthPrefs,
  type SplitterHandle,
} from "./panelLayout";
import { WorkspaceSwitcher } from "./WorkspaceSwitcher";
const WorktreeDialog = lazy(async () => ({
  default: (await import("./WorktreeDialog")).WorktreeDialog,
}));
const ArchSummaryDialog = lazy(async () => ({
  default: (await import("./ArchSummaryDialog")).ArchSummaryDialog,
}));
const EnvMaskedDialog = lazy(async () => ({
  default: (await import("./EnvMaskedDialog")).EnvMaskedDialog,
}));
const PluginManagerModal = lazy(async () => ({
  default: (await import("./PluginManagerModal")).PluginManagerModal,
}));
import type { WorktreeMergeResult } from "../bridge/worktrees";
const FileTree = lazy(async () => ({
  default: (await import("../features/explorer/FileTree")).FileTree,
}));
import { TerminalStage, type LiveTerminalTarget } from "../features/terminal/TerminalStage";
import {
  listLinkedWorkspaces,
  normDirKey,
  type LinkedWorkspacesOverviewDto,
} from "../bridge/linkedWorkspaces";
import { getGitStatusSummary, type QuickOpenItemDto } from "../bridge/searchGit";
import {
  getEndpointChain,
  getGraphAnalytics,
  getImpactRadius,
  getLinkedEndpointChain,
  getLinkedImpactRadius,
  listLinkedEndpoints,
  listWorkspaceEndpoints,
  openLinkedDocument,
  traceErrorStack,
  type EndpointChainDto,
  type EndpointSummaryDto,
  type GraphAnalyticsDto,
  type ImpactRadiusDto,
  type StackTraceDto,
} from "../bridge/graphS24";
import type { GraphFilterKind } from "../features/graph/StarMapHudBars";
import { stackIssue } from "../features/graph/traceSelection";
const StarMapHudBars = lazy(async () => ({
  default: (await import("../features/graph/StarMapHudBars")).StarMapHudBars,
}));
const ModelEndpointLinks = lazy(async () => ({
  default: (await import("../features/graph/ModelEndpointLinks")).ModelEndpointLinks,
}));
import type { FunctionHistoryTarget } from "../features/git/FunctionHistoryDialog";
const FunctionHistoryDialog = lazy(async () => ({
  default: (await import("../features/git/FunctionHistoryDialog")).FunctionHistoryDialog,
}));
import { buildRealMinimalSubgraph, type GraphNodeItem, type SubgraphPayload } from "../features/graph/syntheticGraph";
import {
  checkReviewNotes, chooseReviewTerminal, formatReviewNotesForTerminal, updateWorkspaceReviewNotes,
  workspaceReviewNotes, type NoteAnchor, type ReviewNote,
} from "../features/editor/reviewNotes";
const ReviewNoteActions = lazy(async () => ({
  default: (await import("../features/editor/ReviewNoteActions")).ReviewNoteActions,
}));
import { isGraphSourceFile, sourceLanguage } from "../features/editor/sourceLanguage";
import { documentKey, EditorDrafts, keyOf, MAX_DRAFTS, type Draft } from "../features/editor/editorDrafts";
import type { DraftDialogState } from "../features/editor/DraftDialog";
const DraftDialog = lazy(async () => ({
  default: (await import("../features/editor/DraftDialog")).DraftDialog,
}));

type DrawerKind = "files" | "search" | null;
type GraphMode = "project" | "file" | "api" | "diff";
import { containsPath, previewInPath, removedNavigation, appendPoint, sourceSelection, dropUnavailable, visitSource, withPosition, renamedNavigation, renamedPath, renamedRecent, type NavPoint, type NavOrigin, type SearchLocation, type PathRename } from "./continuity";
import { formatDroppedTerminalPaths, resolveDropTarget, type DropTarget, type TerminalDropZone } from "./fileDrop";
import { FileImpactContext } from "../features/git/FileImpactContext";
const FileImpactDialog = lazy(async () => ({
  default: (await import("../features/git/FileImpactDialog")).FileImpactDialog,
}));
import type { ImpactTarget } from "../features/git/fileImpact";
import type { SourceLookup } from "../features/graph/SourceEndpointDialog";
const SourceEndpointDialog = lazy(async () => ({
  default: (await import("../features/graph/SourceEndpointDialog")).SourceEndpointDialog,
}));
import type Sigma from "sigma";
import { hitKey } from "../features/search/replacePreview";

type FileLocation = Pick<TerminalFileLink, "line" | "col">;

const GraphView = lazy(async () => ({ default: (await import("../features/graph/GraphView")).GraphView }));
const SourceEditor = lazy(async () => ({ default: (await import("../features/editor/SourceEditor")).SourceEditor }));
const GitReviewPanel = lazy(async () => ({ default: (await import("../features/git/GitReviewPanel")).GitReviewPanel }));
const GlobalSearchDrawer = lazy(async () => ({ default: (await import("../features/search/GlobalSearchDrawer")).GlobalSearchDrawer }));
const TestsPanel = lazy(async () => ({ default: (await import("../features/tests/TestsPanel")).TestsPanel }));
const ContextPanel = lazy(async () => ({ default: (await import("./ContextPanel")).ContextPanel }));
const QuickOpenModal = lazy(async () => ({ default: (await import("./QuickOpenModal")).QuickOpenModal }));

function timeNow(): string {
  const d = new Date();
  return d.toTimeString().slice(0, 8);
}

export function App() {
  const { t, locale } = useI18n();
  const runtimeMode = getRuntimeMode();
  const [mcpHealth, setMcpHealth] = useState<boolean | null>(null);
  const [workspace, setWorkspace] = useState<ActiveWorkspaceDto | null>(null);
  const [wsPickerOpen, setWsPickerOpen] = useState(false);
  const [mcpOpen, setMcpOpen] = useState(false);
  const [worktreesOpen, setWorktreesOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [appVersion, setAppVersion] = useState("");
  const [autoCheckUpdates, setAutoCheckUpdates] = useState(() => loadAutoCheckUpdates());
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckDto | null>(null);
  const [updateChecked, setUpdateChecked] = useState(false);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [updateProgress, setUpdateProgress] = useState<UpdateProgressDto | null>(null);
  const [updateError, setUpdateError] = useState("");
  const [quickOpenVisible, setQuickOpenVisible] = useState(false);
  const [toolsModal, setToolsModal] = useState<"tests" | "context" | null>(null);

  const [drawer, setDrawer] = useState<DrawerKind>(null);
  const [searchReplaceInit, setSearchReplaceInit] = useState(false);
  const [gitOpen, setGitOpen] = useState(false);
  const [gitInitialTab, setGitInitialTab] = useState<"changes" | "history">("changes");
  const [gitHighlightHash, setGitHighlightHash] = useState<string | null>(null);
  const [gitMeta, setGitMeta] = useState<{ isGitRepo: boolean; branch: string; ahead: number; behind: number }>({
    isGitRepo: false,
    branch: "",
    ahead: 0,
    behind: 0,
  });
  const [graphOpen, setGraphOpen] = useState(false);
  const graphOpenRef = useRef(graphOpen);
  graphOpenRef.current = graphOpen;
  const [graphFull, setGraphFull] = useState(false);
  const [graphMode, setGraphMode] = useState<GraphMode>("project");
  const graphModeRef = useRef(graphMode);
  graphModeRef.current = graphMode;
  const [dropState, setDropState] = useState<{ target: DropTarget; hasTerminal: boolean } | null>(null);
  const previewPillRef = useRef<HTMLDivElement>(null);
  const [peek, setPeek] = useState<"document" | { link: FileLink; bytes: ArrayBuffer; ticket: number } | null>(null);
  const peekOpen = peek !== null;
  const filePreview = peek === "document" ? null : peek;
  const [peekPinned, setPeekPinned] = useState(false);
  const [recentFiles, setRecentFiles] = useState<string[]>([]);

  const [files, setFiles] = useState<string[]>([]);
  const [gitModMap, setGitModMap] = useState<Record<string, string>>({});
  const [gitDiffMap, setGitDiffMap] = useState<Record<string, GitDiffFileDto>>({});
  const [peekFromGit, setPeekFromGit] = useState(false);
  const [notesByWorkspace, setNotesByWorkspace] = useState<ReadonlyMap<string, ReviewNote[]>>(() => new Map());
  const notes = workspaceReviewNotes(notesByWorkspace, workspace?.workspaceId);
  const [checkedNotes, setCheckedNotes] = useState<{ source: ReviewNote[]; result: ReviewNote[] }>();
  const reviewNotes = checkedNotes?.source === notes ? checkedNotes.result : notes;
  const checkingNotes = useRef(0);
  const sendingNotes = useRef(false);
  const [notesSending, setNotesSending] = useState(false);
  const [noteTerminalId, setNoteTerminalId] = useState<string>();
  const [subgraph, setSubgraph] = useState<SubgraphPayload | null>(null);
  const [traceResult, setTraceResult] = useState<StackTraceDto | null>(null);
  const [functionHistory, setFunctionHistory] = useState<FunctionHistoryTarget | null>(null);
  const [sourceLookup, setSourceLookup] = useState<SourceLookup | null>(null);
  const [impactTarget, setImpactTarget] = useState<ImpactTarget | null>(null);
  const [archSummaryOpen, setArchSummaryOpen] = useState(false);
  const [envViewerOpen, setEnvViewerOpen] = useState(false);
  const [pluginsOpen, setPluginsOpen] = useState(false);
  const [linkedOverview, setLinkedOverview] = useState<LinkedWorkspacesOverviewDto>({ activePath: "", activeLabel: "", items: [] });
  const [liveTerminals, setLiveTerminals] = useState<LiveTerminalTarget[]>([]);
  const [crossRepoGraph, setCrossRepoGraph] = useState(false);
  const displayedGraph = traceResult ? traceResult.subgraph : subgraph;
  const [graphLoading, setGraphLoading] = useState(false);
  const [graphError, setGraphError] = useState("");
  const [selectedNode, setSelectedNode] = useState<GraphNodeItem | null>(null);
  const [contextTarget, setContextTarget] = useState<{ snapshot: string; node: string } | null>(null);
  const [analytics, setAnalytics] = useState<GraphAnalyticsDto | null>(null);
  const [graphFilter, setGraphFilter] = useState<GraphFilterKind>(null);
  const [endpoints, setEndpoints] = useState<EndpointSummaryDto[]>([]);
  const [activeChain, setActiveChain] = useState<EndpointChainDto | null>(null);
  const activeApiEndpoint = useRef<EndpointSummaryDto | null>(null);
  const [impactData, setImpactData] = useState<ImpactRadiusDto | null>(null);

  const [draftVersion, redrawDrafts] = useReducer((n: number) => n + 1, 0);
  const [drafts] = useState(() => new EditorDrafts(redrawDrafts));
  const [draftDialog, setDraftDialog] = useState<DraftDialogState | null>(null);
  const [draftError, setDraftError] = useState("");
  const [doc, setDoc] = useState<(DocumentDto & { terminalSource?: TerminalFileLink }) | null>(null);
  const draft = doc && !doc.readOnly ? drafts.get(keyOf(doc)) : undefined;
  const bufferText = draft?.text ?? doc?.text ?? "";
  const dirty = !!draft;
  const draftLimit = !dirty && !doc?.readOnly && drafts.size >= MAX_DRAFTS;
  const localDrafts = drafts.all.filter((item) => item.base.workspaceId === workspace?.workspaceId);
  const [saving, setSaving] = useState(false);
  const [saveStatus, setSaveStatus] = useState("");
  const [selUtf16, setSelUtf16] = useState<{ start: number; end: number; line: number; col: number } | null>(null);
  const [forceFallback, setForceFallback] = useState(false);
  const [watcherVersion, setWatcherVersion] = useState(0);

  const [{ stack: navStack, index: navIdx }, setNavigation] = useState<{ stack: NavPoint[]; index: number }>({ stack: [], index: -1 });
  const capturePosition = useRef<(() => NonNullable<NavPoint["position"]>) | null>(null);
  const captureSearch = useRef<(() => SearchLocation) | null>(null);
  const focusSessionRef = useRef<((id: string) => boolean) | null>(null);
  const cameraRef = useRef<Sigma | null>(null);
  const [restorePosition, setRestorePosition] = useState<NavPoint["position"]>();
  const [searchReturn, setSearchReturn] = useState<{ id: number; location: SearchLocation }>();
  useEffect(() => {
    if (drawer !== "search") setSearchReturn(undefined);
  }, [drawer]);
  const [terminalDraft, setTerminalDraft] = useState("");
  const [recentLogs, setRecentLogs] = useState<{ time: string; tag: string; text: string }[]>([]);
  const [toast, setToast] = useState<string | null>(null);

  const stageRef = useRef<HTMLDivElement | null>(null);
  const [stageWidth, setStageWidth] = useState<number>(() => (typeof window !== "undefined" ? window.innerWidth : 1280));
  const [panelWidths, setPanelWidths] = useState<PanelWidthPrefs>(() => loadPanelWidths());
  const [draggingHandle, setDraggingHandle] = useState<SplitterHandle | null>(null);
  const dragStateRef = useRef<{
    handle: SplitterHandle;
    startX: number;
    snap: EffectivePanelWidths;
    basePrefs: PanelWidthPrefs;
  } | null>(null);

  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const update = () => {
      const w = Math.floor(el.getBoundingClientRect().width);
      if (w > 0) setStageWidth(w);
    };
    update();
    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", update);
      return () => window.removeEventListener("resize", update);
    }
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => {
    savePanelWidths(panelWidths);
  }, [panelWidths]);

  const toastTimer = useRef<number | null>(null);
  const savePending = useRef(false);
  const documentRequest = useRef(0);
  const pendingLocalOpen = useRef<{ ticket: number; path: string } | null>(null);
  const graphRequest = useRef(0);
  const uiStateHydrated = useRef(false);
  const currentDoc = useRef(doc);
  currentDoc.current = doc;
  const activeWorkspace = useRef(workspace);
  activeWorkspace.current = workspace;
  const diskRequest = useRef(0);
  const fileListRequest = useRef(0);
  const closing = useRef(false);
  const ptyInjectorRef = useRef<((text: string, targetSessionId?: string) => Promise<boolean>) | null>(null);
  const pendingTracePrompt = useRef<{ prompt: string; sessionId?: string } | null>(null);
  const traceTicket = useRef(0);

  function notify(msg: string) {
    setToast(msg);
    if (toastTimer.current) window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), 2600);
  }

  function pushLog(tag: string, text: string) {
    setRecentLogs((prev) => [...prev.slice(-18), { time: timeNow(), tag, text }]);
  }

  async function refreshGitStatus() {
    if (runtimeMode !== "tauri-core") return;
    try {
      const [st, df] = await Promise.all([
        getGitStatusSummary(),
        getWorkspaceGitDiff().catch(() => null),
      ]);
      const map: Record<string, string> = {};
      for (const f of st.staged) map[f.relativePath] = f.status || "M";
      for (const f of st.unstaged) map[f.relativePath] = f.status || "M";
      setGitModMap(map);
      const dmap: Record<string, GitDiffFileDto> = {};
      for (const f of df?.files ?? []) dmap[f.relativePath] = f;
      setGitDiffMap(dmap);
      setGitMeta({
        isGitRepo: st.isGitRepo,
        branch: st.branch || (st.headCommit ? st.headCommit.slice(0, 7) : ""),
        ahead: st.ahead,
        behind: st.behind,
      });
    } catch {
      setGitModMap({});
      setGitDiffMap({});
      setGitMeta({ isGitRepo: false, branch: "", ahead: 0, behind: 0 });
    }
  }

  async function refreshWorkspaceFiles() {
    const source = activeWorkspace.current?.workspaceId;
    const request = ++fileListRequest.current;
    const list = await listWorkspaceFiles();
    if (source && source !== activeWorkspace.current?.workspaceId) return [];
    if (request !== fileListRequest.current) return list;
    setFiles(list);
    void refreshGitStatus();
    return list;
  }

  async function refreshGraphAnalytics() {
    if (runtimeMode !== "tauri-core") return;
    const [an, eps] = await Promise.all([
      getGraphAnalytics(),
      listWorkspaceEndpoints().catch(() => []),
    ]);
    setAnalytics(an);
    setEndpoints(eps);
  }

  function showSourceChain(endpoint: EndpointSummaryDto, all: EndpointSummaryDto[]) {
    if (!sourceLookup || sourceLookup.workspaceId !== activeWorkspace.current?.workspaceId) return;
    setSourceLookup(null);
    const file = currentDoc.current;
    if (!file || file.relativePath !== sourceLookup.path || file.workspaceId !== sourceLookup.workspaceId ||
        file.baseHash !== sourceLookup.baseHash || drafts.get(keyOf(file))) {
      notify(t("sourceApi.changed"));
      return;
    }
    const position = capturePosition.current?.();
    setNavigation(prev => {
      const here = prev.stack[prev.index];
      const start = here && !here.origin && !here.workspacePath && here.path === sourceLookup.path
        ? prev : appendPoint(prev.stack, prev.index, { path: sourceLookup.path });
      return appendPoint(withPosition(start.stack, start.index, position), start.index, {
        path: "", origin: { page: "graph", filter: null },
      });
    });
    ++documentRequest.current;
    setPeek(null);
    setGitOpen(false);
    setGraphOpen(true);
    setGraphMode("api");
    setGraphFilter(null);
    setSubgraph(null);
    setEndpoints([endpoint, ...all.filter(ep => ep !== endpoint)]);
    const linked = Boolean(endpoint.workspacePath);
    if (linked) setCrossRepoGraph(true);
    void openEndpointChain(endpoint, linked, true);
  }

  async function openEndpointChain(endpoint?: EndpointSummaryDto | string, forceCrossRepo?: boolean, fromSource = false) {
    const useCross = (forceCrossRepo ?? crossRepoGraph) && linkedOverview.items.length > 0;
    setTraceResult(null);
    setSelectedNode(null);
    setContextTarget(null);
    setActiveChain(null);
    if (typeof endpoint === "object") activeApiEndpoint.current = endpoint;
    const ticket = ++graphRequest.current;
    setGraphLoading(true);
    setGraphError("");
    try {
      let query = typeof endpoint === "string" ? endpoint : endpoint?.endpointId;
      let ownerPath = typeof endpoint === "object" ? endpoint.workspacePath : undefined;
      if (!query) {
        const available = useCross
          ? await listLinkedEndpoints(workspace?.workspaceId)
          : await listWorkspaceEndpoints();
        if (ticket !== graphRequest.current) return;
        setEndpoints(available);
        const previous = activeApiEndpoint.current;
        const sameRoute = previous ? available.filter((ep) =>
          ep.httpMethod === previous.httpMethod && ep.rawPath === previous.rawPath &&
          ep.relativePath === previous.relativePath && ep.handlerName === previous.handlerName,
        ) : [];
        const selected = available.find((ep) => ep.endpointId === previous?.endpointId)
          ?? (sameRoute.length === 1 ? sameRoute[0] : available[0]);
        if (!selected) {
          activeApiEndpoint.current = null;
          return;
        }
        query = selected.endpointId;
        ownerPath = selected.workspacePath;
      }
      const chain = useCross
        ? await getLinkedEndpointChain(query, { workspaceId: workspace?.workspaceId, ownerWorkspacePath: ownerPath, maxDepth: 6 })
        : await getEndpointChain(query, 6);
      if (ticket !== graphRequest.current) return;
      activeApiEndpoint.current = chain.endpoint;
      setActiveChain(chain);
      setSubgraph(chain.subgraph);
      if (fromSource) {
        const focus = chain.subgraph.nodes.find(node => node.id === chain.subgraph.focusNodeId);
        setSelectedNode(focus ?? null);
      }
    } catch (err) {
      if (ticket === graphRequest.current) setGraphError(err instanceof Error ? err.message : String(err));
    } finally {
      if (ticket === graphRequest.current) setGraphLoading(false);
    }
  }

  async function openAiDiffImpact(forceCrossRepo?: boolean) {
    const ticket = ++graphRequest.current;
    setImpactData(null);
    setSubgraph(null);
    const useCross = (forceCrossRepo ?? crossRepoGraph) && linkedOverview.items.length > 0;
    const changed = Object.keys(gitModMap);
    if (changed.length === 0) {
      setGraphLoading(false);
      setGraphError("");
      notify(t("graph.noChangedImpact"));
      return;
    }
    setGraphLoading(true);
    setGraphError("");
    try {
      const imp = useCross
        ? await getLinkedImpactRadius(changed, { workspaceId: workspace?.workspaceId })
        : await getImpactRadius(changed);
      if (ticket !== graphRequest.current) return;
      setImpactData(imp);
      setSubgraph(imp.subgraph);
    } catch (err) {
      if (ticket === graphRequest.current) setGraphError(err instanceof Error ? err.message : String(err));
    } finally {
      if (ticket === graphRequest.current) setGraphLoading(false);
    }
  }

  function formatGraphError(err: unknown): string {
    const raw = err instanceof Error ? err.message : String(err);
    try {
      const parsed: unknown = JSON.parse(raw);
      if (typeof parsed === "object" && parsed !== null) {
        const code = "code" in parsed && typeof parsed.code === "string" ? parsed.code : "";
        const msg = "message" in parsed && typeof parsed.message === "string" ? parsed.message : "";
        if (code === "INDEXING_IN_PROGRESS" || (code === "SNAPSHOT_EXPIRED" && msg.includes("No published snapshot head"))) {
          return t("graph.indexingBg");
        }
        if (msg) return msg;
      }
    } catch {
      // plain text error
    }
    if (raw.includes("INDEXING_IN_PROGRESS") || raw.includes("No published snapshot head")) {
      return t("graph.indexingBg");
    }
    return raw;
  }

  async function loadGraphOverview() {
    const ticket = ++graphRequest.current;
    setGraphLoading(true);
    setGraphError("");
    try {
      const g = runtimeMode === "tauri-core" ? await getSnapshotGraph() : buildRealMinimalSubgraph();
      if (ticket !== graphRequest.current) return;
      setSubgraph(g);
      void refreshGraphAnalytics();
    } catch (err) {
      if (ticket === graphRequest.current) setGraphError(formatGraphError(err));
    } finally {
      if (ticket === graphRequest.current) setGraphLoading(false);
    }
  }

  async function hydrateWorkspace(
    restoredId: string,
    deferGraph: boolean,
    resumePath?: string,
    resumeLocation?: FileLocation,
    preserveLayout = false,
  ) {
    const ticket = documentRequest.current;
    uiStateHydrated.current = false;
    setTraceResult(null);
    setFunctionHistory(null);
    pendingTracePrompt.current = null;
    await refreshWorkspaceFiles();
    const saved = await loadUiState();
    if (ticket !== documentRequest.current) {
      if (activeWorkspace.current?.workspaceId === restoredId) uiStateHydrated.current = true;
      return;
    }
    setRecentFiles(saved.recentFiles.slice(0, 3));
    if (preserveLayout) {
      if (resumePath) {
        void openFileInPeek(resumePath, undefined, false, undefined, resumeLocation);
      } else {
        setPeek(null);
      }
      if (graphOpenRef.current) {
        if (graphModeRef.current === "api") void openEndpointChain();
        else void loadGraphOverview();
      }
      uiStateHydrated.current = true;
      return;
    }
    setDrawer(saved.activeDrawer === "files" || saved.activeDrawer === "search" ? saved.activeDrawer : null);
    setGitOpen(false);
    const shouldOpenGraph = deferGraph ? false : saved.graphOpen;
    setGraphOpen(shouldOpenGraph);
    setGraphMode(saved.graphMode || "project");
    if (resumePath) {
      void openFileInPeek(resumePath, undefined, false, undefined, resumeLocation);
    } else if (saved.peekOpen && saved.activeFile) {
      void openFileInPeek(saved.activeFile, undefined, true);
    } else {
      setPeek(null);
    }
    if (shouldOpenGraph) {
      if (saved.graphMode === "api") void openEndpointChain();
      else void loadGraphOverview();
    }
    uiStateHydrated.current = true;
  }

  useEffect(() => {
    void (async () => {
      const [info, ws] = await Promise.all([getAppInfo(), getActiveWorkspace()]);
      if (info.version) setAppVersion(info.version);
      setWorkspace(ws);
      await hydrateWorkspace(ws.workspaceId, Boolean(info.deferStartupGraph));
    })();
  }, []);

  async function runUpdateCheck(silent = false) {
    if (runtimeMode !== "tauri-core" || checkingUpdate) return;
    setCheckingUpdate(true);
    if (!silent) setUpdateError("");
    try {
      const res = await checkAppUpdate();
      setUpdateInfo(res);
      setAppVersion(res.currentVersion);
      setUpdateChecked(true);
    } catch (err) {
      if (!silent) setUpdateError(err instanceof Error ? err.message : String(err));
    } finally {
      setCheckingUpdate(false);
    }
  }

  async function runUpdateInstall() {
    if (runtimeMode !== "tauri-core" || installingUpdate) return;
    setInstallingUpdate(true);
    setUpdateError("");
    setUpdateProgress({ stage: "downloading", downloaded: 0, total: null });
    try {
      await installAppUpdate();
    } catch (err) {
      setUpdateError(err instanceof Error ? err.message : String(err));
      setInstallingUpdate(false);
      setUpdateProgress(null);
    }
  }

  function handleToggleAutoCheckUpdates(enabled: boolean) {
    setAutoCheckUpdates(enabled);
    saveAutoCheckUpdates(enabled);
  }

  useEffect(() => {
    if (runtimeMode !== "tauri-core") return;
    let active = true;
    let unlisten: (() => void) | null = null;
    void listen<UpdateProgressDto>("app-update-progress", (ev) => {
      if (active) setUpdateProgress(ev.payload);
    }).then((fn) => {
      if (active) unlisten = fn;
      else fn();
    }).catch(() => {});
    return () => {
      active = false;
      unlisten?.();
    };
  }, [runtimeMode]);

  useEffect(() => {
    if (runtimeMode !== "tauri-core" || !autoCheckUpdates) return;
    const timer = window.setTimeout(() => {
      void runUpdateCheck(true);
    }, 5000);
    return () => window.clearTimeout(timer);
  }, [runtimeMode, autoCheckUpdates]);

  useEffect(() => {
    if (!uiStateHydrated.current || !workspace) return;
    const t = window.setTimeout(() => {
      void saveUiState({
        activeDrawer: drawer,
        graphOpen,
        graphMode,
        recentFiles: recentFiles.slice(0, 3),
        activeFile: doc?.workspaceId === workspace.workspaceId ? doc.relativePath : null,
        peekOpen: peekOpen && doc?.workspaceId === workspace.workspaceId,
      });
    }, 300);
    return () => window.clearTimeout(t);
  }, [drawer, graphOpen, graphMode, recentFiles, doc?.relativePath, peekOpen, workspace]);

  useEffect(() => {
    if (runtimeMode !== "tauri-core") return;
    let active = true;
    let unlisten: (() => void) | null = null;
    let unlistenGit: (() => void) | null = null;
    void subscribeWorkspaceUpdated((ev) => {
      if (!active || ev.workspaceId !== workspace?.workspaceId) return;
      setWatcherVersion((v) => v + 1);
      void refreshWorkspaceFiles();
      if (graphOpen) {
        setGraphError("");
        setSubgraph(ev.graph);
        void refreshGraphAnalytics();
        if (graphMode === "api") void openEndpointChain();
      }
      pushLog("Watcher", `增量刷新 ${ev.paths.join(", ")} (${ev.elapsedMs}ms)`);
      const file = currentDoc.current;
      if (file && ev.paths.includes(file.relativePath)) void refreshOpenDocument();
    }).then((fn) => {
      if (active) unlisten = fn;
      else fn();
    });
    void subscribeGitChanged((ev) => {
      if (!active || ev.workspaceId !== workspace?.workspaceId) return;
      setWatcherVersion((v) => v + 1);
      void refreshGitStatus();
    }).then((fn) => {
      if (active) unlistenGit = fn;
      else fn();
    });
    return () => {
      active = false;
      if (unlisten) unlisten();
      if (unlistenGit) unlistenGit();
    };
  }, [runtimeMode, graphOpen, graphMode, workspace?.workspaceId]);

  // A watcher refresh is never a navigation request. In particular, don't
  // re-open hidden editors or move the user away from a Git review.
  async function onPathRenamed(change: PathRename) {
    const owner = workspace?.workspaceId;
    if (!owner) return;
    drafts.movePositions(owner, path => renamedPath(path, change));
    if (owner !== activeWorkspace.current?.workspaceId) return;
    const pending = pendingLocalOpen.current;
    if (pending?.ticket === documentRequest.current && renamedPath(pending.path, change) !== pending.path) {
      ++documentRequest.current;
    }
    setRecentFiles(prev => renamedRecent(prev, change));
    setNavigation(prev => renamedNavigation(prev, change));
    void refreshWorkspaceFiles();
    const file = currentDoc.current;
    const path = file && renamedPath(file.relativePath, change);
    if (!file || file.workspaceId !== owner || file.terminalSource || !path || path === file.relativePath) {
      notify(t("files.toastRenamed", { path: change.newPath }));
      return;
    }

    // Reopen without pushing history, changing MRU order or showing a hidden peek.
    ++diskRequest.current;
    const disk = await openDocument(path).catch(() => null);
    if (owner !== activeWorkspace.current?.workspaceId || currentDoc.current !== file) return;
    if (drafts.get(keyOf(file)) || savePending.current) {
      notify(t("files.renameDraft", { path }));
      return;
    }
    setSelUtf16(null);
    setSaveStatus("");
    if (!disk || disk.workspaceId !== owner || disk.relativePath !== path) {
      setDoc(null);
      setPeek(null);
      notify(t("files.renameReopenFailed", { path }));
      return;
    }
    setDoc(disk);
    notify(t("files.toastRenamed", { path: change.newPath }));
  }

  async function trashPath(path: string, isDir: boolean) {
    const owner = workspace?.workspaceId;
    if (!owner || owner !== activeWorkspace.current?.workspaceId) throw new Error(t("term.linkChanged"));
    if (savePending.current || drafts.all.some(({ base }) =>
      base.workspaceId === owner && containsPath(path, base.relativePath))) {
      throw new Error(t("draft.saveFirst"));
    }
    const result = await deleteWorkspacePath(owner, path, isDir);
    if (!result.movedToRecycleBin || result.relativePath !== path) throw new Error(t("files.trashFailed"));
    if (owner !== activeWorkspace.current?.workspaceId) return;

    // Only a successful recycle operation invalidates an editor. A failed
    // background read alone could also mean the file is temporarily locked.
    const removed = (candidate: string) => containsPath(path, candidate);
    const root = workspace.rootPath;
    const pending = pendingLocalOpen.current;
    if (pending?.ticket === documentRequest.current && removed(pending.path)) ++documentRequest.current;
    const file = currentDoc.current;
    const closeDocument = file?.workspaceId === owner && !file.terminalSource && removed(file.relativePath);
    if (closeDocument) {
      ++diskRequest.current;
      setDoc(null);
      setSelUtf16(null);
      setRestorePosition(undefined);
      setSaveStatus("");
      setPeekFromGit(false);
    }
    setPeek(prev => {
      if (!prev) return null;
      if (prev === "document") return closeDocument ? null : prev;
      return previewInPath(root, path, prev.link) ? null : prev;
    });
    drafts.movePositions(owner, candidate => removed(candidate) ? null : candidate);
    setFiles(prev => prev.filter(item => !removed(item)));
    setRecentFiles(prev => prev.filter(item => !removed(item)));
    setNavigation(prev => removedNavigation(prev, root, path));
    notify(t("files.toastTrashed", { path }));
    void refreshWorkspaceFiles();
  }

  async function refreshOpenDocument() {
    const file = currentDoc.current;
    if (!file || savePending.current || file.workspaceId !== activeWorkspace.current?.workspaceId) return;
    const key = keyOf(file);
    const revision = ++diskRequest.current;
    const disk = await openDocument(file.relativePath).catch(() => null);
    if (revision !== diskRequest.current || file !== currentDoc.current || savePending.current) return;
    if (disk && keyOf(disk) !== key) return;
    drafts.observe(key, disk);
    if (!drafts.get(key) && disk && disk.baseHash !== file.baseHash) {
      setDoc(disk);
      setSaveStatus("");
    }
  }

  useEffect(() => {
    const refresh = () => {
      if (drafts.size) void refreshOpenDocument();
      void refreshGitStatus();
    };
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [drafts]);

  useEffect(() => {
    const beforeUnload = (event: BeforeUnloadEvent) => {
      if (!closing.current && (drafts.size || savePending.current)) {
        event.preventDefault();
        event.returnValue = true;
      }
    };
    window.addEventListener("beforeunload", beforeUnload);
    const off = runtimeMode === "tauri-core" ? getCurrentWindow().onCloseRequested((event) => {
      if (!drafts.size && !savePending.current) return;
      event.preventDefault();
      setDraftError("");
      setDraftDialog({ kind: "exit" });
    }) : null;
    return () => {
      window.removeEventListener("beforeunload", beforeUnload);
      void off?.then((unlisten) => unlisten());
    };
  }, [runtimeMode, drafts]);

  function measureDropTarget(position: { x: number; y: number }): { target: DropTarget; hasTerminal: boolean } {
    const zones: TerminalDropZone[] = [];
    for (const el of document.querySelectorAll<HTMLElement>("[data-terminal-drop-id]")) {
      const id = el.dataset.terminalDropId;
      if (!id) continue;
      const r = el.getBoundingClientRect();
      if (r.width <= 0 || r.height <= 0) continue;
      zones.push({
        sessionId: id,
        title: el.dataset.terminalDropTitle || id,
        rect: { left: r.left, top: r.top, right: r.right, bottom: r.bottom },
      });
    }
    const modalOpen = Boolean(document.querySelector(".ae-modal-backdrop, dialog[open], .ae-quick-open-backdrop"));
    const pill = previewPillRef.current?.getBoundingClientRect();
    const pillRect = pill && pill.width > 0 && pill.height > 0
      ? { left: pill.left, top: pill.top, right: pill.right, bottom: pill.bottom }
      : null;
    return {
      target: resolveDropTarget(position, window.devicePixelRatio || 1, zones, pillRect, modalOpen),
      hasTerminal: !modalOpen && zones.length > 0,
    };
  }

  function sameDropState(
    prev: { target: DropTarget; hasTerminal: boolean } | null,
    next: { target: DropTarget; hasTerminal: boolean },
  ): boolean {
    if (!prev || prev.hasTerminal !== next.hasTerminal || prev.target.kind !== next.target.kind) return false;
    if (prev.target.kind === "preview" || next.target.kind === "preview") return true;
    return (
      prev.target.sessionId === next.target.sessionId &&
      prev.target.rect.left === next.target.rect.left &&
      prev.target.rect.top === next.target.rect.top &&
      prev.target.rect.right === next.target.rect.right &&
      prev.target.rect.bottom === next.target.rect.bottom
    );
  }

  const onFileDrop = useEffectEvent((paths: string[], target: DropTarget) => {
    if (!paths.length) return;
    if (target.kind === "terminal") {
      const formatted = formatDroppedTerminalPaths(paths);
      if (!formatted) return;
      void ptyInjectorRef.current?.(formatted, target.sessionId).then((ok) => {
        if (ok) notify(t("term.droppedFiles", { count: paths.length, target: target.title }));
      });
      return;
    }
    if (!workspace || savePending.current) {
      notify(t("files.dropBusy"));
      return;
    }
    if (paths.length > 1) notify(t("files.dropFirst"));
    void openFileLink({ source: "drop", rawPath: paths[0], line: 1 });
  });

  useEffect(() => {
    if (runtimeMode !== "tauri-core") return;
    let active = true;
    const listener = getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (!active) return;
      if (payload.type === "leave") {
        setDropState(null);
        return;
      }
      if (payload.type === "drop") {
        const { target } = measureDropTarget(payload.position);
        setDropState(null);
        onFileDrop(payload.paths, target);
        return;
      }
      const next = measureDropTarget(payload.position);
      setDropState((prev) => (sameDropState(prev, next) ? prev : next));
    });
    return () => {
      active = false;
      void listener.then(unlisten => unlisten());
    };
  }, [runtimeMode]);

  async function openFileLink(link: FileLink, switchToSource = false, replay?: number) {
    if (!workspace || savePending.current) return;
    const ticket = ++documentRequest.current;
    try {
      const terminal = "sessionId" in link ? link : undefined;
      const origin: NavOrigin | undefined = terminal ? { page: "terminal", sessionId: terminal.sessionId } : undefined;
      const target = await resolveFileLink(workspace.workspaceId, link);
      if (ticket !== documentRequest.current || savePending.current) return;
      if (!terminal) {
        setGraphFull(false);
        setQuickOpenVisible(false);
      }
      if (target instanceof ArrayBuffer) {
        // Use the file pane without creating an editable workspace document.
        // Navigation retains only the source link, never the file contents.
        const position = capturePosition.current?.();
        setNavigation(prev => {
          const stack = withPosition(prev.stack, prev.index, position);
          if (replay !== undefined) return { stack, index: replay };
          return visitSource(stack, prev.index, { path: link.rawPath, previewLink: link }, origin);
        });
        ++diskRequest.current;
        setDoc(null);
        setSelUtf16(null);
        setRestorePosition(replay === undefined ? undefined : navStack[replay]?.position);
        setGitOpen(false);
        setPeekFromGit(false);
        setPeek({ link, bytes: target, ticket });
        return;
      }
      if (switchToSource && target.linked) {
        const next = await openLocalWorkspace(target.workspacePath);
        onWorkspaceSwitched(next, target.relativePath, link);
        return;
      }
      setPeekFromGit(false);
      await openFileInPeek(target.relativePath, undefined, origin ?? false,
        target.linked ? target.workspacePath : undefined, terminal, undefined, target.linked ? terminal : undefined);
    } catch (err) {
      if (ticket !== documentRequest.current) return;
      switch (String(err)) {
        case "workspace_changed": notify(t("term.linkChanged")); break;
        case "session_missing":
        case "not_linked": notify(t("term.linkUnavailable")); break;
        case "image_unavailable": notify(t("term.imageUnavailable")); break;
        case "not_file": notify(t("files.notFile")); break;
        case "external_missing": notify(t("term.previewMissing")); break;
        case "preview_large": notify(t("term.previewLarge")); break;
        case "outside":
        case "sensitive": notify(t("term.linkBlocked")); break;
        default: notify(t("sessionId" in link ? "term.linkMissing" : "term.previewMissing"));
      }
    }
  }

  async function openFileInPeek(
    path: string,
    range?: { startByte: number; endByte: number },
    navigation: boolean | "search" | "graph" | "git" | NavOrigin | { index: number } = false,
    targetWorkspacePath?: string,
    target?: number | ReviewNote | FileLocation,
    snapshot?: { id: string; node: string },
    terminalSource?: TerminalFileLink,
  ) {
    if (savePending.current) return;
    const ticket = ++documentRequest.current;
    const note = typeof target === "object" && "startLine" in target ? target : undefined;
    const location = typeof target === "object" && "line" in target ? target : undefined;
    const targetLine = typeof target === "number" ? target : location?.line ?? note?.issue?.suggestedLine ?? note?.startLine;
    const targetCol = location?.col;
    const replay = typeof navigation === "object" && "index" in navigation ? navigation.index : undefined;
    const origin: NavOrigin | undefined = navigation === "graph" ? {
      page: "graph", topology: displayedGraph?.topologyHash, nodeId: selectedNode?.id,
      camera: cameraRef.current?.getCamera().getState(), filter: graphFilter,
    } : navigation === "git" ? { page: "git" } : navigation === "search" ?
      { page: "search", location: captureSearch.current?.() } :
      typeof navigation === "object" && "page" in navigation ? navigation : undefined;
    if (origin?.page === "search" && origin.location && range) origin.location.hit = hitKey(path, range.startByte);
    try {
      const isCrossRepo = Boolean(terminalSource) || Boolean(
        targetWorkspacePath &&
        workspace &&
        normDirKey(targetWorkspacePath) !== normDirKey(workspace.rootPath),
      );
      const key = documentKey(activeWorkspace.current?.workspaceId ?? "", path);
      let opened: DocumentDto;
      let capturedRange: Utf16RangeDto | undefined;
      let missing = false;
      if (isCrossRepo) {
        if (!workspace || !targetWorkspacePath) throw new Error(t("editor.navLinkedGone"));
        opened = await openLinkedDocument(workspace.workspaceId, targetWorkspacePath, path);
      } else {
        pendingLocalOpen.current = { ticket, path };
        const captured = snapshot ? await openSnapshotDocument(snapshot.id, snapshot.node).catch(() => null) : null;
        capturedRange = captured?.range;
        if (ticket !== documentRequest.current) return;
        const disk = captured?.document ?? await openDocument(path).catch((error) => {
          const existing = drafts.get(key);
          if (!existing) throw error;
          missing = true;
          return existing.base;
        });
        if (ticket !== documentRequest.current || disk.workspaceId !== activeWorkspace.current?.workspaceId) return;
        drafts.observe(keyOf(disk), missing ? null : disk);
        opened = drafts.get(keyOf(disk))?.base ?? disk;
      }
      if (ticket !== documentRequest.current) return;
      ++diskRequest.current;
      setDoc(terminalSource ? { ...opened, terminalSource } : opened);
      setSaveStatus("");
      setGitOpen(false);
      setPeek("document");
      if (!isCrossRepo) {
        setRecentFiles((prev) => [opened.relativePath, ...prev.filter((p) => p !== opened.relativePath)].slice(0, 3));
      }
      const restored = replay === undefined ? undefined : navStack[replay]?.position;
      setRestorePosition(restored);
      setPeekFromGit(origin?.page === "git" || (replay !== undefined && navStack[replay - 1]?.origin?.page === "git"));
      if (navigation !== true || navIdx < 0) {
        const position = capturePosition.current?.();
        setNavigation(prev => {
          const stack = withPosition(prev.stack, prev.index, position);
          if (replay !== undefined) return { stack, index: replay };
          return visitSource(stack, prev.index, {
            path: opened.relativePath, startByte: range?.startByte, endByte: range?.endByte,
            line: targetLine, col: targetCol, search: navigation === "search",
            workspacePath: isCrossRepo ? targetWorkspacePath : undefined, terminalSource,
          }, origin);
        });
      }
      setSelUtf16(null);
      if (restored) return;
      if (targetLine !== undefined) {
        const text = drafts.get(keyOf(opened))?.text ?? opened.text;
        const span = note ? note.endLine - note.startLine + 1 : 1;
        setSelUtf16(sourceSelection(text, targetLine, span, targetCol));
      } else if (range) {
        const mapped = capturedRange ?? await resolveByteRange(opened.text, range.startByte, range.endByte);
        if (ticket === documentRequest.current) {
          setSelUtf16({ start: mapped.startUtf16, end: mapped.endUtf16, line: mapped.line, col: mapped.colUtf16 });
        }
      }
    } catch (err) {
      if (ticket === documentRequest.current) {
        notify(terminalSource ? t("term.linkUnavailable") : err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (pendingLocalOpen.current?.ticket === ticket) pendingLocalOpen.current = null;
    }
  }

  async function navigateStep(delta: -1 | 1) {
    if (savePending.current) return;
    if (functionHistory) return;
    const nextIdx = navIdx + delta;
    if (nextIdx < 0 || nextIdx >= navStack.length) return;
    const pt = navStack[nextIdx];
    if (pt.previewLink) {
      await openFileLink(pt.previewLink, false, nextIdx);
      return;
    }
    const origin = pt.origin;
    if (origin) {
      if (origin.page === "terminal" && !focusSessionRef.current?.(origin.sessionId)) {
        setNavigation(prev => dropUnavailable(prev, nextIdx));
        notify(t("editor.navSessionGone"));
        return;
      }
      ++documentRequest.current;
      const position = capturePosition.current?.();
      setNavigation(prev => ({ stack: withPosition(prev.stack, prev.index, position), index: nextIdx }));
      setPeek(null);
      setGitOpen(origin.page === "git");
      setGraphFull(false);
      if (origin.page === "search") {
        setSearchReplaceInit(false);
        const location = origin.location;
        if (location) setSearchReturn(prev => ({ id: (prev?.id ?? 0) + 1, location }));
        setDrawer("search");
      } else if (origin.page === "graph") {
        setGraphOpen(true);
        const node = displayedGraph?.nodes.find(n => n.id === origin.nodeId);
        setSelectedNode(node ?? null);
        setGraphFilter(origin.filter);
        if ((origin.topology && origin.topology !== displayedGraph?.topologyHash) || (origin.nodeId && !node)) {
          notify(t("editor.navGraphChanged"));
        } else if (origin.camera) cameraRef.current?.getCamera().setState(origin.camera);
      }
      return;
    }
    if (pt.workspacePath && !linkedOverview.items.some(item => item.available && normDirKey(item.path) === normDirKey(pt.workspacePath!))) {
      setNavigation(prev => dropUnavailable(prev, nextIdx));
      notify(t("editor.navLinkedGone"));
      return;
    }
    const range = pt.startByte !== undefined && pt.endByte !== undefined ? { startByte: pt.startByte, endByte: pt.endByte } : undefined;
    const location = pt.line === undefined ? undefined : { line: pt.line, col: pt.col };
    await openFileInPeek(pt.path, range, { index: nextIdx }, pt.workspacePath, location, undefined, pt.terminalSource);
  }

  async function saveDraft(item: Draft, reviewedDisk?: DocumentDto): Promise<boolean> {
    const file = reviewedDisk ?? item.base;
    const key = keyOf(file);
    if (savePending.current || file.readOnly || file.workspaceId !== activeWorkspace.current?.workspaceId ||
        drafts.get(key) !== item || (item.conflict && !reviewedDisk)) return false;
    savePending.current = true;
    setDraftError("");
    ++documentRequest.current;
    ++diskRequest.current;
    setSaving(true);
    try {
      const saved = await saveDocument({
        relativePath: file.relativePath,
        expectedHash: file.baseHash,
        documentRevision: file.documentRevision,
        text: item.text,
      }, file.workspaceId);
      const updated = { ...file, baseHash: saved.newHash, fileVersionId: saved.fileVersionId,
        documentRevision: saved.documentRevision, newline: saved.newline, text: item.text };
      drafts.saved(updated);
      if (activeWorkspace.current?.workspaceId !== file.workspaceId) return false;
      if (currentDoc.current && keyOf(currentDoc.current) === key) {
        setDoc(updated);
        setSaveStatus(t(saved.refresh?.state === "published" ? "editor.savedSnapshot" : "editor.savedRev", { rev: saved.documentRevision }));
      }
      if (saved.refresh?.state === "published") {
        setSubgraph(saved.refresh.graph);
        if (graphOpen && graphMode === "api") void openEndpointChain();
        pushLog("Save", `${file.relativePath} rev ${saved.documentRevision}`);
      }
      setWatcherVersion((v) => v + 1);
      void refreshGitStatus();
      return !drafts.get(key);
    } catch {
      const disk = await openDocument(file.relativePath).catch(() => null);
      if (activeWorkspace.current?.workspaceId === file.workspaceId) {
        drafts.observe(key, disk);
        if (disk && !drafts.get(key) && currentDoc.current && keyOf(currentDoc.current) === key) setDoc(disk);
      }
      const msg = drafts.get(key)?.conflict ? t("draft.external") : t("draft.saveFailed", { path: file.relativePath });
      setDraftError(msg);
      if (currentDoc.current && keyOf(currentDoc.current) === key) setSaveStatus(msg);
      notify(msg);
      return false;
    } finally {
      savePending.current = false;
      setSaving(false);
    }
  }

  async function compareDraft(item: Draft) {
    const key = keyOf(item.base);
    setDraftError("");
    if (item.base.workspaceId !== activeWorkspace.current?.workspaceId) {
      setDraftDialog({ kind: "compare", disk: null, reviewed: item });
      return;
    }
    const disk = await openDocument(item.base.relativePath).catch(() => null);
    if (item.base.workspaceId !== activeWorkspace.current?.workspaceId || drafts.get(key) !== item ||
        (disk && keyOf(disk) !== key)) return;
    drafts.observe(key, disk);
    const reviewed = drafts.get(key);
    if (!reviewed) {
      if (disk && currentDoc.current && keyOf(currentDoc.current) === key) setDoc(disk);
      setDraftDialog(null);
      return;
    }
    setDraftDialog({ kind: "compare", disk, reviewed });
  }

  function handleSave() {
    if (draft?.conflict) void compareDraft(draft);
    else if (draft) void saveDraft(draft);
  }

  async function finishExit() {
    if (savePending.current) return;
    closing.current = true;
    try {
      await getCurrentWindow().destroy();
    } catch {
      closing.current = false;
      setDraftDialog(null);
      notify(t("draft.closeFailed"));
    }
  }

  async function saveWorkspaceDrafts() {
    for (const item of localDrafts) {
      if (!await saveDraft(item)) {
        const latest = drafts.get(keyOf(item.base));
        if (latest?.conflict) await compareDraft(latest);
        return;
      }
    }
    if (drafts.size === 0) {
      if (draftDialog?.kind === "exit") await finishExit();
      else setDraftDialog(null);
    }
  }

  async function resumeDraft(item: Draft) {
    if (savePending.current) return;
    setDraftDialog(null);
    setPeekFromGit(false);
    if (item.workspace.workspaceId === activeWorkspace.current?.workspaceId) {
      await openFileInPeek(item.base.relativePath);
      return;
    }
    try {
      const next = await openLocalWorkspace(item.workspace.rootPath);
      onWorkspaceSwitched(next, next.workspaceId === item.base.workspaceId ? item.base.relativePath : undefined);
    } catch (error) {
      notify(String(error));
    }
  }

  function discardDraft(item: Draft, disk: DocumentDto | null) {
    const key = keyOf(item.base);
    if (drafts.get(key) !== item || savePending.current) return;
    drafts.discard(key);
    if (doc && keyOf(doc) === key && !doc.readOnly) {
      ++documentRequest.current;
      ++diskRequest.current;
      setDoc(disk);
      setSaveStatus("");
      if (!disk) setPeek(null);
    }
    setDraftDialog(null);
  }

  async function focusFileInGraph(rel: string) {
    setGitOpen(false);
    if (!peekPinned) setPeek(null);
    setGraphOpen(true);
    setGraphMode("file");
    const ticket = ++graphRequest.current;
    setGraphLoading(true);
    setGraphError("");
    try {
      const g = await getFileNeighborhood(rel, 1);
      if (ticket !== graphRequest.current) return;
      setSubgraph(g);
      const center = g.nodes.find((n) => n.id === g.focusNodeId) ?? null;
      setSelectedNode(center);
      setContextTarget(center ? { snapshot: g.snapshotId, node: center.id } : null);
    } catch (err) {
      if (ticket !== graphRequest.current) return;
      const message = err instanceof Error ? err.message : String(err);
      let notFound = false;
      try {
        const envelope: { code?: string } | null = JSON.parse(message);
        notFound = envelope?.code === "NOT_FOUND";
      } catch {
        // Plain IPC errors keep their original diagnostic.
      }
      setGraphError(notFound ? t("graph.fileNotInSnapshot", { path: rel }) : message);
    } finally {
      if (ticket === graphRequest.current) setGraphLoading(false);
    }
  }

  async function focusSymbolInGraph(sym: SymbolSummaryDto) {
    setGitOpen(false);
    if (!peekPinned) setPeek(null);
    setGraphOpen(true);
    const ticket = ++graphRequest.current;
    setGraphLoading(true);
    setGraphError("");
    try {
      const g = await getNodeNeighborhood(sym.id, 1);
      if (ticket !== graphRequest.current) return;
      setSubgraph(g);
      const center = g.nodes.find((n) => n.id === sym.id) ?? null;
      setSelectedNode(center);
      setContextTarget(center ? { snapshot: g.snapshotId, node: center.id } : null);
    } catch (err) {
      if (ticket === graphRequest.current) setGraphError(String(err));
    } finally {
      if (ticket === graphRequest.current) setGraphLoading(false);
    }
  }

  async function openGraphNodeSource(node: GraphNodeItem) {
    const snapshot = subgraph?.source === "real" && runtimeMode === "tauri-core" &&
      node.kind !== "ApiCall" && node.kind !== "HttpEndpoint"
      ? { id: subgraph.snapshotId, node: node.id } : undefined;
    await openFileInPeek(node.file, { startByte: node.byteStart, endByte: node.byteEnd }, {
      page: "graph", topology: displayedGraph?.topologyHash, nodeId: node.id,
      filter: graphFilter, camera: cameraRef.current?.getCamera().getState(),
    },
      node.workspacePath, undefined, snapshot);
  }

  async function openFileAtLine(path: string, line: number) {
    const source = traceResult?.linkedPath ?? undefined;
    if (source && !linkedOverview.items.some(item => item.available && normDirKey(item.path) === normDirKey(source))) {
      notify(t("editor.navLinkedGone"));
      return;
    }
    const link = source && traceResult?.sourceSession
      ? { sessionId: traceResult.sourceSession, rawPath: source + "/" + path, line } : undefined;
    await openFileInPeek(path, undefined, "graph", source, line, undefined, link);
  }

  async function openFileFromGit(rel: string, diffFile: GitDiffFileDto | null, _status: string) {
    if (diffFile) {
      setGitDiffMap((prev) => ({ ...prev, [rel]: diffFile }));
    }
    setPeekFromGit(true);
    let firstLine = 1;
    const h0 = diffFile?.hunks[0];
    if (h0) {
      const addLine = h0.lines.find((l) => l.kind === "add" && l.newLine != null);
      firstLine = addLine?.newLine ?? Math.max(1, h0.newStart);
    }
    await openFileInPeek(rel, undefined, "git", undefined, firstLine);
  }

  function setReviewNotes(update: (notes: ReviewNote[]) => ReviewNote[]) {
    const id = workspace?.workspaceId;
    if (!id || activeWorkspace.current?.workspaceId !== id) return;
    ++checkingNotes.current;
    setNotesByWorkspace(previous => updateWorkspaceReviewNotes(previous, id, update));
  }

  function addReviewNote(relativePath: string, anchor: NoteAnchor, comment: string) {
    const id = `note-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
    setReviewNotes((prev) => [...prev, { id, relativePath, ...anchor, comment }]);
  }

  function removeReviewNote(id: string) {
    setReviewNotes((prev) => prev.filter((n) => n.id !== id));
  }

  const noteTarget = chooseReviewTerminal(liveTerminals, noteTerminalId,
    term => !!workspace && normDirKey(term.cwd) === normDirKey(workspace.rootPath));
  const activeNoteTarget = useRef(noteTarget);
  activeNoteTarget.current = noteTarget;

  async function verifyNotes(ticket: number) {
    const ws = workspace?.workspaceId;
    if (!ws || !notes.length) return;
    const checked = await checkReviewNotes(notes,
      path => reviewNoteSource(ws, path),
      path => drafts.get(documentKey(ws, path))?.text);
    if (checkingNotes.current !== ticket || activeWorkspace.current?.workspaceId !== ws) return;
    setCheckedNotes({ source: notes, result: checked });
    return checked;
  }

  useEffect(() => {
    if (!notes.length) {
      setCheckedNotes(undefined);
      return;
    }
    const ticket = ++checkingNotes.current;
    const timer = window.setTimeout(() => {
      if (ticket === checkingNotes.current) void verifyNotes(ticket);
    }, 350);
    return () => { window.clearTimeout(timer); ++checkingNotes.current; };
  }, [notes, workspace?.workspaceId, watcherVersion, draftVersion, doc?.baseHash]);

  async function sendReviewNotesToTerminal() {
    if (!notes.length || !workspace || !noteTarget || sendingNotes.current) return;
    sendingNotes.current = true;
    setNotesSending(true);
    try {
      const checked = await verifyNotes(++checkingNotes.current);
      if (!checked || activeNoteTarget.current?.sessionId !== noteTarget.sessionId) {
        notify(t("review.retry"));
        return;
      }
      const first = checked.find(note => note.issue);
      if (first) {
        const file = currentDoc.current;
        if (first.issue?.reason === "changed" && file && !file.terminalSource &&
            file.relativePath === first.relativePath && !drafts.get(keyOf(file))) {
          void refreshOpenDocument();
        }
        notify(t("review.blocked", { path: first.relativePath, line: first.startLine }));
        return;
      }
      const crossRepo = normDirKey(noteTarget.cwd) !== normDirKey(workspace.rootPath);
      const text = formatReviewNotesForTerminal(checked, locale, crossRepo ? workspace.rootPath : undefined);
      const ok = await injectToTerminal(text, noteTarget.sessionId);
      if (ok) notify(t("review.filled", { count: checked.length, terminal: noteTarget.title }));
      else notify(t("review.sendFailed"));
    } finally {
      sendingNotes.current = false;
      setNotesSending(false);
    }
  }

  const reviewNoteActions = reviewNotes.length > 0 && (
    <Suspense fallback={null}>
      <ReviewNoteActions
        count={reviewNotes.length}
        terminals={liveTerminals}
        targetId={noteTarget?.sessionId}
        sending={notesSending}
        onChoose={setNoteTerminalId}
        onSend={() => void sendReviewNotesToTerminal()}
        onClear={() => setReviewNotes(() => [])}
      />
    </Suspense>
  );

  async function injectToTerminal(refText: string, targetSessionId?: string) {
    let clean = refText.replace(/[\r\n]+/g, " ").trim();
    if (!clean) return false;
    if (workspace && clean.startsWith("@") && !clean.includes(" ")) {
      const targetTerm = targetSessionId
        ? liveTerminals.find((item) => item.sessionId === targetSessionId)
        : liveTerminals.find((item) => item.isActive);
      if (targetTerm && normDirKey(targetTerm.cwd) !== normDirKey(workspace.rootPath)) {
        const rel = clean.slice(1).replace(/^\/+/, "");
        const absRoot = workspace.rootPath.replace(/\\/g, "/").replace(/\/+$/, "");
        const label = linkedOverview.activeLabel || workspace.label;
        clean = `[${label}] ${absRoot}/${rel}`;
      }
    }
    const injector = ptyInjectorRef.current;
    if (injector) {
      try {
        const ok = await injector(`${clean} `, targetSessionId);
        if (ok && !targetSessionId) notify(t("term.injectedToast", { ref: clean }));
        return ok;
      } catch (err) {
        if (!targetSessionId) notify(err instanceof Error ? err.message : String(err));
        return false;
      }
    }
    if (targetSessionId) return false;
    setTerminalDraft((prev) => (prev ? `${prev} ${clean} ` : `${clean} `));
    notify(t("term.injectedDraftToast", { ref: clean }));
    return false;
  }

  useEffect(() => {
    if (runtimeMode !== "tauri-core" || !workspace || workspace.isFixture) {
      setLinkedOverview({ activePath: "", activeLabel: "", items: [] });
      return;
    }
    let active = true;
    void listLinkedWorkspaces(workspace.workspaceId)
      .then((res) => { if (active) setLinkedOverview(res); })
      .catch(() => { if (active) setLinkedOverview({ activePath: workspace.rootPath, activeLabel: workspace.label, items: [] }); });
    return () => { active = false; };
  }, [runtimeMode, workspace]);

  async function traceSelection(sessionId: string, text: string) {
    const ticket = ++traceTicket.current;
    const owner = activeWorkspace.current?.workspaceId;
    const issue = stackIssue(text);
    if (issue) { notify(t(issue)); return; }
    if (!owner) { notify(t("term.linkUnavailable")); return; }
    const current = () => ticket === traceTicket.current && owner === activeWorkspace.current?.workspaceId;
    notify(t("trace.loading"));
    try {
      const result = await traceErrorStack(text, { workspaceId: owner, sessionId });
      if (!current()) return;
      ++documentRequest.current;
      setTraceResult({ ...result, sourceSession: sessionId });
      setSelectedNode(null);
      setContextTarget(null);
      setGitOpen(false);
      setPeek(null);
      setGraphOpen(true);
      notify(t("trace.summary", { parsed: result.frames.length + result.filteredExternalFrames,
        matched: result.frames.filter(frame => frame.relativePath).length }));
    } catch (error) {
      if (current()) notify(t(["not_linked", "workspace_changed", "session_missing"].includes(String(error))
        ? "term.linkUnavailable" : "trace.failed"));
    }
  }

  async function deliverTrace({ prompt, sessionId }: { prompt: string; sessionId?: string }) {
    const sent = await injectToTerminal(prompt, sessionId);
    if (sessionId) notify(t(sent ? "trace.sent" : "trace.sendFailed"));
  }

  function sendTraceToTerminal(refs: string) {
    const prompt = t("trace.terminalPrompt", { refs });
    const delivery = { prompt, sessionId: traceResult?.sourceSession };
    if (graphFull) {
      pendingTracePrompt.current = delivery;
      setGraphFull(false);
    } else {
      void deliverTrace(delivery);
    }
  }

  function toggleDrawer(kind: Exclude<DrawerKind, null>) {
    setSearchReplaceInit(false);
    setDrawer((prev) => (prev === kind ? null : kind));
  }

  function toggleGitOverlay() {
    setGitOpen((prev) => {
      const next = !prev;
      if (next) {
        setGitInitialTab("changes");
        setGitHighlightHash(null);
        setPeek(null);
      }
      return next;
    });
  }

  function toggleGraph() {
    if (graphOpen && (gitOpen || (peekOpen && !peekPinned))) {
      setGitOpen(false);
      setPeek(null);
      return;
    }
    setGraphOpen((prev) => {
      const next = !prev;
      setGraphFull(false);
      if (next && graphMode === "api") void openEndpointChain();
      else if (next && !subgraph) void loadGraphOverview();
      return next;
    });
  }

  function pureTerminal() {
    setDrawer(null);
    setPeek(null);
    setGitOpen(false);
    setGraphOpen(false);
    setGraphFull(false);
    notify(t("term.pureToast"));
  }

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // Disabling a pending dialog's buttons can move focus back to the body.
      if (document.querySelector("dialog:modal")) return;
      if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === "p") {
        e.preventDefault();
        setQuickOpenVisible((v) => !v);
        return;
      }
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === "f") {
        e.preventDefault();
        setSearchReplaceInit(false);
        setDrawer("search");
        return;
      }
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === "h") {
        e.preventDefault();
        setSearchReplaceInit(true);
        setDrawer("search");
        return;
      }
      if (e.altKey && e.key.toLowerCase() === "g") { e.preventDefault(); toggleGitOverlay(); return; }
      if (e.altKey && (e.key === "ArrowLeft" || e.key === "ArrowRight") && document.activeElement?.closest(".xterm")) return;
      if (e.altKey && e.key === "ArrowLeft") { e.preventDefault(); void navigateStep(-1); return; }
      if (e.altKey && e.key === "ArrowRight") { e.preventDefault(); void navigateStep(1); return; }
      if (e.key === "Escape") {
        const activeEl = document.activeElement as HTMLElement | null;
        if (activeEl?.closest(".xterm")) return;
        if (quickOpenVisible) { setQuickOpenVisible(false); return; }
        if (toolsModal) { setToolsModal(null); return; }
        if (settingsOpen) { setSettingsOpen(false); return; }
        if (mcpOpen) { setMcpOpen(false); return; }
        if (wsPickerOpen) { setWsPickerOpen(false); return; }
        if (gitOpen) { setGitOpen(false); return; }
        if (peekOpen) { setPeek(null); return; }
        return;
      }
      const el = document.activeElement as HTMLElement | null;
      const inEditable = Boolean(el && (["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName) || el.isContentEditable || el.closest(".cm-editor")));
      if (inEditable && !e.altKey) return;
      if (e.key === "1") { e.preventDefault(); toggleDrawer("files"); }
      else if (e.key === "2") { e.preventDefault(); toggleDrawer("search"); }
      else if (e.key === "3") { e.preventDefault(); toggleGraph(); }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  useEffect(() => {
    const onGlobalCtx = (e: MouseEvent) => {
      if (e.defaultPrevented) return;
      const target = e.target as HTMLElement | null;
      if (target && (target.closest("input, textarea, .cm-editor, [contenteditable='true']"))) return;
      e.preventDefault();
    };
    window.addEventListener("contextmenu", onGlobalCtx);
    return () => window.removeEventListener("contextmenu", onGlobalCtx);
  }, []);

  const gitChangedCount = Object.keys(gitModMap).length;
  const hasDrawer = Boolean(drawer) && !graphFull;
  const hasDocPeek = peekOpen && Boolean(filePreview || doc) && !gitOpen;
  const showPinnedPeek = hasDocPeek && peekPinned && graphOpen && !graphFull;
  const showOverlayPeek = hasDocPeek && !showPinnedPeek;
  const hasRightPane = graphOpen || showOverlayPeek || gitOpen;
  const effWidths = computeEffectiveWidths(stageWidth, hasDrawer, showPinnedPeek, hasRightPane, graphFull, panelWidths);

  function startSplitterDrag(handle: SplitterHandle, e: ReactPointerEvent<HTMLDivElement>) {
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    setDraggingHandle(handle);
    dragStateRef.current = {
      handle,
      startX: e.clientX,
      snap: effWidths,
      basePrefs: panelWidths,
    };
  }

  function moveSplitterDrag(e: ReactPointerEvent<HTMLDivElement>) {
    const ds = dragStateRef.current;
    if (!ds) return;
    const dx = e.clientX - ds.startX;
    setPanelWidths(
      applySplitterDrag(ds.handle, dx, ds.snap, ds.basePrefs, hasDrawer, showPinnedPeek, hasRightPane, stageWidth),
    );
  }

  function endSplitterDrag(e: ReactPointerEvent<HTMLDivElement>) {
    if (!dragStateRef.current) return;
    dragStateRef.current = null;
    setDraggingHandle(null);
    try { e.currentTarget.releasePointerCapture(e.pointerId); } catch { /* ignore */ }
  }

  function resetPanelWidths() {
    setPanelWidths(defaultPanelWidths(stageWidth));
    notify(t("settings.widthsResetToast"));
  }

  const peekControls = {
    capturePosition, restorePosition,
    canGoBack: navIdx > 0,
    canGoForward: navIdx >= 0 && navIdx < navStack.length - 1,
    onNavigateBack: () => void navigateStep(-1),
    onNavigateForward: () => void navigateStep(1),
    overGraph: showOverlayPeek && graphOpen,
    pinned: peekPinned,
    canPin: graphOpen && !graphFull,
    onTogglePin: () => setPeekPinned(p => !p),
    onClose: () => setPeek(null),
  };
  const sourceEditorNode = filePreview ? (
    <Suspense fallback={<div className="ae-empty-hint">{t("common.loading")}</div>}>
      <TerminalFilePreview key={filePreview.ticket} link={filePreview.link} bytes={filePreview.bytes}
        {...peekControls} />
    </Suspense>
  ) : doc ? (
    <Suspense fallback={<div className="ae-empty-hint">{t("common.loading")}</div>}>
      <SourceEditor
      key={keyOf(doc)}
      path={doc.relativePath}
      text={bufferText}
      dirty={dirty}
      dirtyPaths={localDrafts.map((item) => item.base.relativePath)}
      positionSlot={() => drafts.positionSlot(keyOf(doc))}
      conflict={draft?.conflict}
      onCompare={() => { if (draft) void compareDraft(draft); }}
      readOnly={Boolean(doc.readOnly || draftLimit)}
      readOnlyReason={doc.terminalSource ? t("term.linkPreview", { path: doc.relativePath })
        : draftLimit ? t("draft.limit", { count: MAX_DRAFTS }) : doc.readOnlyReason}
      onSwitchToSource={doc.terminalSource ? () => void openFileLink(doc.terminalSource!, true) : undefined}
      baseHash={doc.baseHash}
      revision={doc.documentRevision}
      newline={doc.newline}
      recentFiles={recentFiles}
      selectedUtf16={selUtf16}
      saveStatus={saveStatus}
      saving={saving}
      onOpenCommitHistory={(hash) => {
        setGitHighlightHash(hash);
        setGitInitialTab("history");
        setPeek(null);
        setGitOpen(true);
      }}
      onOpenFunctionHistory={runtimeMode === "tauri-core" && !doc.terminalSource ? setFunctionHistory : undefined}
      gitDiff={gitDiffMap[doc.relativePath] ?? null}
      gitStatus={gitModMap[doc.relativePath] ?? null}
      defaultDiffView={peekFromGit}
      reviewNotes={doc.workspaceId === workspace?.workspaceId && !doc.terminalSource ? reviewNotes : undefined}
      onAddReviewNote={doc.workspaceId !== workspace?.workspaceId || doc.terminalSource ? undefined : addReviewNote}
      onRebindReviewNote={doc.workspaceId !== workspace?.workspaceId || doc.terminalSource ? undefined : (id, anchor) => {
        setReviewNotes(prev => prev.map(note => note.id === id && note.relativePath === doc.relativePath
          ? { ...note, ...anchor } : note));
      }}
      onRemoveReviewNote={removeReviewNote}
      reviewNoteActions={reviewNoteActions}
      onBackToGit={peekFromGit || gitModMap[doc.relativePath] || reviewNotes.length ? () => {
        if (navStack[navIdx - 1]?.origin?.page === "git") void navigateStep(-1);
        else { setPeek(null); setPeekFromGit(false); setGitOpen(true); }
      } : undefined}
      onChangeText={(next) => {
        if (workspace && !draftLimit) drafts.edit(doc, workspace, next, savePending.current);
      }}
      onSave={handleSave}
      onSwitchRecent={(rel) => void openFileInPeek(rel)}
      onJumpToSymbol={doc.terminalSource ? undefined : (sym) => void openFileInPeek(sym.file, { startByte: sym.byteStart, endByte: sym.byteEnd })}
      onFocusFileGraph={doc.terminalSource ? undefined : (rel) => { setPeek(null); void focusFileInGraph(rel); }}
      onEndpointAtSource={runtimeMode === "tauri-core" && doc.workspaceId === workspace?.workspaceId &&
        !doc.terminalSource && !doc.readOnly ? offset => setSourceLookup({
          workspaceId: doc.workspaceId, path: doc.relativePath, text: bufferText, baseHash: doc.baseHash, offset, dirty,
        }) : undefined}
      onInjectSelection={doc.terminalSource ? undefined : (refText) => injectToTerminal(refText)}
      {...peekControls}
      onNotify={notify}
    />
    </Suspense>
  ) : null;

  const activeHighlight = (() => {
    if (graphMode === "diff" && impactData && impactData.changedNodeIds.length > 0) {
      return { ids: impactData.changedNodeIds, color: "#d97706" };
    }
    if (!analytics || !graphFilter) return { ids: null as string[] | null, color: "#dc2626" };
    if (graphFilter === "orphans") return { ids: analytics.orphanNodeIds, color: "#d97706" };
    if (graphFilter === "hubs") return { ids: analytics.hubs.map((h) => h.id), color: "#2563eb" };
    return { ids: analytics.cycleNodeIds, color: "#dc2626" };
  })();

  const filterHasMatch = useMemo(() => {
    if (!graphFilter || !displayedGraph) return true;
    const ids = new Set(activeHighlight.ids);
    return displayedGraph.nodes.some(n => ids.has(n.id));
  }, [graphFilter, displayedGraph, activeHighlight.ids]);

  async function onWorktreeMerged({ targetIsActive, graph }: WorktreeMergeResult) {
    if (!targetIsActive) return;
    setWatcherVersion((value) => value + 1);
    if (graphOpen && graph) {
      setSubgraph(graph);
      if (graphMode === "api") void openEndpointChain();
    }
    const ticket = documentRequest.current;
    const path = currentDoc.current?.relativePath;
    const list = await refreshWorkspaceFiles();
    if (!peekOpen || !path || ticket !== documentRequest.current || drafts.size || savePending.current) return;
    if (list.includes(path)) {
      await openFileInPeek(path, undefined, true);
    } else {
      setDoc(null);
      setPeek(null);
      setSelUtf16(null);
    }
  }

  function onWorkspaceSwitched(next: ActiveWorkspaceDto, resumePath?: string, resumeLocation?: FileLocation) {
    ++graphRequest.current;
    ++documentRequest.current;
    ++diskRequest.current;
    activeWorkspace.current = next;
    setImpactTarget(null);
    setSourceLookup(null);
    ++traceTicket.current;
    setTraceResult(null);
    setMcpHealth(null);
    setImpactData(null);
    setFiles([]);
    activeApiEndpoint.current = null;
    setWorktreesOpen(false);
    setArchSummaryOpen(false);
    setEnvViewerOpen(false);
    setActiveChain(null);
    setEndpoints([]);
    setGraphLoading(false);
    setWorkspace(next);
    setSubgraph(null);
    setSelectedNode(null);
    setContextTarget(null);
    setDoc(null);
    setSelUtf16(null);
    setPeekFromGit(false);
    setSaveStatus("");
    setTerminalDraft("");
    setPeek(null);
    setNavigation({ stack: [], index: -1 });
    setSearchReturn(undefined);
    setRestorePosition(undefined);
    setSearchReplaceInit(false);
    ++checkingNotes.current;
    setCheckedNotes(undefined);
    setNoteTerminalId(undefined);
    void hydrateWorkspace(next.workspaceId, false, resumePath, resumeLocation, true);
  }

  const branchLabel = gitMeta.isGitRepo ? gitMeta.branch || "Git" : "Git";
  const aheadBehind = gitMeta.isGitRepo && (gitMeta.ahead > 0 || gitMeta.behind > 0)
    ? `↑${gitMeta.ahead} ↓${gitMeta.behind}` : "";
  const showWorktrees = runtimeMode === "tauri-core" && workspace && gitMeta.isGitRepo;
  const showStarMap = graphOpen && !gitOpen && !showOverlayPeek;

  return (
    <FileImpactContext.Provider value={runtimeMode === "tauri-core" ? setImpactTarget : null}>
    <div
      className={`ae-shell ${draggingHandle ? "resizing" : ""}`}
      onClick={() => {
        if (mcpOpen) setMcpOpen(false);
        if (settingsOpen) setSettingsOpen(false);
      }}
    >
      <header className="ae-topbar">
        <WorkspaceSwitcher
          saving={saving}
          workspace={workspace}
          linkedOverview={linkedOverview}
          onLinkedChanged={setLinkedOverview}
          onNotify={notify}
          open={wsPickerOpen}
          onOpenChange={setWsPickerOpen}
          onSwitched={onWorkspaceSwitched}
        />
        {drafts.size > 0 && (
          <button type="button" className="ae-draft-trigger" aria-haspopup="dialog"
            title={t("draft.manage", { count: drafts.size })} aria-label={t("draft.manage", { count: drafts.size })}
            onClick={() => { setDraftError(""); setDraftDialog({ kind: "manage" }); }}>
            <span aria-hidden="true">●</span> {drafts.size}
          </button>
        )}

        <div className="ae-top-git">
          <button
            type="button" className={`ae-top-action${gitOpen ? " active" : ""}`}
            title={`${branchLabel}${aheadBehind ? ` ${aheadBehind}` : ""} · ${t("git.pillTip")}`} aria-pressed={gitOpen}
            onClick={toggleGitOverlay}
          >
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true">
              <circle cx="6" cy="6" r="3" />
              <circle cx="18" cy="18" r="3" />
              <circle cx="18" cy="6" r="3" />
              <path d="M6 9v6a3 3 0 0 0 3 3h6M18 9v6" />
            </svg>
            <span className="mono ae-top-branch">{branchLabel}</span>
            {aheadBehind && <span className="mono ae-top-sync">{aheadBehind}</span>}
            {gitChangedCount > 0 && <span className="ae-count-pill">{gitChangedCount}</span>}
          </button>
          {showWorktrees && (
            <button type="button" className="ae-top-action" aria-haspopup="dialog" title={t("worktree.title")}
              onClick={() => setWorktreesOpen(true)}>
              {t("worktree.trigger")}
            </button>
          )}
        </div>
        {showWorktrees && worktreesOpen && (
          <Suspense fallback={null}>
            <WorktreeDialog workspaceId={workspace.workspaceId}
              canSwitch={() => !localDrafts.length && !savePending.current}
              onMerged={(result) => void onWorktreeMerged(result).catch(() => notify(t("worktree.mergeRefreshFailed")))}
              onReviewMerge={(next) => {
                onWorkspaceSwitched(next);
                setWatcherVersion((value) => value + 1);
                setGitInitialTab("changes");
                setGitHighlightHash(null);
                setGitOpen(true);
              }}
              onSwitched={onWorkspaceSwitched} onClose={() => setWorktreesOpen(false)} />
          </Suspense>
        )}

        <nav className="ae-top-views" aria-label={t("nav.workspaceViews")}>
          <button type="button" className={`ae-top-action${drawer === "files" ? " active" : ""}`}
            title={`${t("nav.files")} (1)`} aria-label={t("nav.files")} aria-keyshortcuts="1"
            aria-pressed={drawer === "files"} onClick={() => toggleDrawer("files")}>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" /></svg>
            <span>{t("nav.files")}</span>
          </button>
          <button type="button" className={`ae-top-action${drawer === "search" ? " active" : ""}`}
            title={`${t("nav.projectSearch")} (2)`} aria-label={t("nav.projectSearch")} aria-keyshortcuts="2"
            aria-pressed={drawer === "search"} onClick={() => toggleDrawer("search")}>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7"><circle cx="11" cy="11" r="7" /><path d="m20 20-3.6-3.6" /></svg>
            <span>{t("nav.search")}</span>
          </button>
          <button type="button" className={`ae-top-action${showStarMap ? " active" : ""}`}
            title={`${t("nav.graph")} (3)`} aria-label={t("nav.graph")} aria-keyshortcuts="3"
            aria-pressed={showStarMap} onClick={toggleGraph}>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7"><circle cx="12" cy="12" r="2.5" /><circle cx="5" cy="7" r="1.8" /><circle cx="19" cy="7" r="1.8" /><circle cx="6" cy="18" r="1.8" /><circle cx="18" cy="17" r="1.8" /><path d="m6.6 8 3.4 2.5M17.4 8 14 10.5M7.3 16.7 10.3 13.7M16.5 16 14 13.7" /></svg>
            <span>{t("nav.graph")}</span>
          </button>
        </nav>

        <button
          type="button" className="ae-top-action ae-top-quick"
          title={t("quickOpen.triggerTip")} aria-label={t("quickOpen.triggerTip")}
          onClick={() => setQuickOpenVisible(true)}
        >
          <span className="ae-top-quick-label">{t("quickOpen.trigger")}</span>
          <span className="ae-kbd">Ctrl+P</span>
        </button>

        <div className="ae-toolbar-spacer" />

        <div style={{ position: "relative" }}>
          <button type="button" className={`ae-top-action ae-top-mcp${mcpOpen ? " active" : ""}`}
            title={t(mcpHealth === null ? "mcp.unchecked" : mcpHealth ? "mcp.healthy" : "mcp.issue")}
            aria-label={t("nav.mcpStatus")} aria-expanded={mcpOpen}
            onClick={(e) => { e.stopPropagation(); setSettingsOpen(false); setMcpOpen((o) => !o); }}>
            <span className={`ae-live-dot ${mcpHealth === null ? "unknown" : mcpHealth ? "" : "warn"}`} aria-hidden="true" />
            <span className="ae-top-mcp-label">MCP</span>
          </button>
          {mcpOpen && (
            <Suspense fallback={null}>
              <McpHealthPopover
                key={workspace?.workspaceId}
                workspaceId={workspace?.workspaceId}
                onHealth={setMcpHealth}
                open={mcpOpen}
                onClose={() => setMcpOpen(false)}
                onOpenArchSummary={runtimeMode === "tauri-core" && workspace ? () => setArchSummaryOpen(true) : undefined}
                onNotify={notify}
              />
            </Suspense>
          )}
        </div>

        {runtimeMode === "tauri-core" && updateInfo?.available && updateInfo.version && (
          <button
            type="button"
            className="ae-hud-chip"
            style={{ color: "var(--green)", borderColor: "var(--green)" }}
            title={t("update.topbarTip", { version: updateInfo.version })}
            onClick={(e) => { e.stopPropagation(); setMcpOpen(false); setSettingsOpen(true); }}
          >
            ↑ v{updateInfo.version}
          </button>
        )}

        <div style={{ position: "relative" }}>
          <button
            className={`ae-icon-btn ${settingsOpen ? "active" : ""}`}
            style={{ width: 30, height: 30, borderRadius: 8 }}
            title={t("nav.settings")}
            onClick={(e) => { e.stopPropagation(); setMcpOpen(false); setSettingsOpen((o) => !o); }}
          >
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.75">
              <circle cx="12" cy="12" r="3" />
              <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
            </svg>
          </button>
          {settingsOpen && (
            <Suspense fallback={null}>
              <SettingsPopover
                open={settingsOpen}
                onClose={() => setSettingsOpen(false)}
                onResetPanelWidths={resetPanelWidths}
                onOpenPlugins={runtimeMode === "tauri-core" ? () => setPluginsOpen(true) : undefined}
                appVersion={appVersion}
                updateInfo={updateInfo}
                updateChecked={updateChecked}
                checkingUpdate={checkingUpdate}
                installingUpdate={installingUpdate}
                updateProgress={updateProgress}
                updateError={updateError}
                autoCheckUpdates={autoCheckUpdates}
                onToggleAutoCheckUpdates={handleToggleAutoCheckUpdates}
                onCheckUpdate={runtimeMode === "tauri-core" ? () => void runUpdateCheck(false) : undefined}
                onInstallUpdate={runtimeMode === "tauri-core" ? () => void runUpdateInstall() : undefined}
              />
            </Suspense>
          )}
        </div>
      </header>

      <div className="ae-stage" ref={stageRef}>
        <aside className={`ae-drawer ${hasDrawer ? "" : "closed"}`} style={{ width: hasDrawer ? effWidths.drawerW : 0 }}>
          {drawer === "files" && (
            <Suspense fallback={<div className="ae-empty-hint">{t("common.loading")}</div>}>
              <FileTree
                dirtyPaths={localDrafts.map((item) => item.base.relativePath)}
                files={files}
                modifiedStatus={gitModMap}
                key={workspace?.workspaceId}
                activePath={doc && doc.workspaceId === workspace?.workspaceId && !doc.terminalSource ? doc.relativePath : null}
                disabled={saving}
                onOpenFile={(rel) => { setPeekFromGit(false); void openFileInPeek(rel); }}
                onFocusFileGraph={(rel) => void focusFileInGraph(rel)}
                onInjectPath={(rel) => injectToTerminal(`@${rel}`)}
                onFilesMutated={() => { void refreshWorkspaceFiles(); void refreshOpenDocument(); }}
                onRenamed={onPathRenamed}
                onTrash={trashPath}
                onOpenEnvViewer={runtimeMode === "tauri-core" && workspace ? () => setEnvViewerOpen(true) : undefined}
                onCloseDrawer={() => setDrawer(null)}
                onNotify={notify}
              />
            </Suspense>
          )}
          {drawer === "search" && (
            <Suspense fallback={<div className="ae-empty-hint">{t("common.loading")}</div>}>
              <GlobalSearchDrawer
                rootPath={workspace?.rootPath ?? ""}
                key={JSON.stringify([workspace?.workspaceId, searchReturn?.id])}
                captureSearch={captureSearch}
                restoreLocation={searchReturn?.location}
                workspaceId={workspace?.workspaceId ?? ""}
                draftPaths={localDrafts.map((item) => item.base.relativePath)}
                files={files}
                initialReplaceOpen={searchReplaceInit}
                onOpenFileAtByte={(rel, byteStart, byteEnd) => void openFileInPeek(rel, { startByte: byteStart, endByte: byteEnd }, "search")}
                onOpenSymbol={(sym) => void openFileInPeek(sym.file, { startByte: sym.byteStart, endByte: sym.byteEnd }, "search")}
                onFocusSymbolGraph={(sym) => void focusSymbolInGraph(sym)}
                onOpenFile={(rel) => void openFileInPeek(rel, undefined, "search")}
                onWorkspaceMutated={() => {
                  void refreshOpenDocument();
                  setWatcherVersion((v) => v + 1);
                  void refreshWorkspaceFiles();
                  if (graphOpen) void loadGraphOverview();
                }}
                onClose={() => setDrawer(null)}
                onNotify={notify}
              />
            </Suspense>
          )}
        </aside>

        {hasDrawer && (
          <div
            className={`ae-splitter ${draggingHandle === "drawer" ? "dragging" : ""}`}
            role="separator"
            aria-orientation="vertical"
            title={t("split.drawerTip")}
            onPointerDown={(e) => startSplitterDrag("drawer", e)}
            onPointerMove={moveSplitterDrag}
            onPointerUp={endSplitterDrag}
            onPointerCancel={endSplitterDrag}
            onDoubleClick={resetPanelWidths}
          />
        )}

        {!graphFull && (
          <TerminalStage
            workspace={workspace}
            linkedOverview={linkedOverview}
            fileCount={files.length}
            gitChangedCount={gitChangedCount}
            terminalDraft={terminalDraft}
            recentLogs={recentLogs}
            onChangeDraft={setTerminalDraft}
            onSubmitDraft={() => {
              const txt = terminalDraft.trim();
              if (!txt) return;
              void navigator.clipboard.writeText(txt).catch(() => {});
              pushLog("Draft", txt);
              setTerminalDraft("");
              notify(t("term.placeholderSubmitted"));
            }}
            onPureTerminal={pureTerminal}
            onOpenDrawer={(k) => toggleDrawer(k)}
            onOpenGraph={toggleGraph}
            onOpenToolsModal={(k) => setToolsModal(k)}
            onOpenFileAtLine={link => void openFileLink(link)}
            onTraceSelection={(id, text) => void traceSelection(id, text)}
            onSwitchWorkspacePath={(targetPath) => {
              if (savePending.current) {
                notify(t("worktree.saveFirst"));
                return;
              }
              void openLocalWorkspace(targetPath)
                .then(onWorkspaceSwitched)
                .catch((err) => notify(err instanceof Error ? err.message : String(err)));
            }}
            onLiveTerminalsChange={setLiveTerminals}
            focusSessionRef={focusSessionRef}
            onRegisterInjector={(fn) => {
              ptyInjectorRef.current = fn;
              if (fn && pendingTracePrompt.current) {
                const prompt = pendingTracePrompt.current;
                pendingTracePrompt.current = null;
                void deliverTrace(prompt);
              }
            }}
            onNotify={notify}
          />
        )}

        {showPinnedPeek && (
          <div
            className={`ae-splitter ${draggingHandle === "peek" ? "dragging" : ""}`}
            role="separator"
            aria-orientation="vertical"
            title={t("split.peekTip")}
            onPointerDown={(e) => startSplitterDrag("peek", e)}
            onPointerMove={moveSplitterDrag}
            onPointerUp={endSplitterDrag}
            onPointerCancel={endSplitterDrag}
            onDoubleClick={resetPanelWidths}
          />
        )}

        {showPinnedPeek && (
          <section className="ae-peek" style={{ width: effWidths.peekW }}>
            {sourceEditorNode}
          </section>
        )}

        {hasRightPane && !graphFull && (
          <div
            className={`ae-splitter ${draggingHandle === "graph" ? "dragging" : ""}`}
            role="separator"
            aria-orientation="vertical"
            title={t("split.rightTip")}
            onPointerDown={(e) => startSplitterDrag("graph", e)}
            onPointerMove={moveSplitterDrag}
            onPointerUp={endSplitterDrag}
            onPointerCancel={endSplitterDrag}
            onDoubleClick={resetPanelWidths}
          />
        )}

        <section
          className={`ae-graph-pane ${hasRightPane ? "" : "closed"} ${graphFull ? "full" : ""}`}
          style={{ width: hasRightPane && !graphFull ? effWidths.graphW : undefined }}
        >
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", padding: "6px 10px", borderBottom: "1px solid var(--line)", background: "rgba(255,255,255,0.82)", gap: 6, minWidth: 0 }}>
            <div className="ae-seg" style={{ padding: 2, flexWrap: "wrap", maxWidth: "100%" }}>
              {([
                ["project", t("graph.modeProject")],
                ["file", t("graph.modeFile")],
                ["api", t("graph.modeApi")],
                ["diff", t("graph.modeDiff")],
              ] as const).map(([m, label]) => (
                <button
                  key={m}
                  className={`ae-hud-chip ${graphMode === m ? "active" : ""}`}
                  onClick={() => {
                    setTraceResult(null);
                    setSelectedNode(null);
                    ++graphRequest.current;
                    setGraphLoading(false);
                    setGraphMode(m);
                    setGraphFilter(null);
                    if (m === "project") void loadGraphOverview();
                    else if (m === "file" && doc && isGraphSourceFile(doc.relativePath)) void focusFileInGraph(doc.relativePath);
                    else if (m === "api") void openEndpointChain();
                    else if (m === "diff") {
                      void openAiDiffImpact();
                    }
                  }}
                >
                  {label}
                </button>
              ))}
            </div>
            <div style={{ display: "flex", alignItems: "center", gap: 4 }}>
              {runtimeMode === "tauri-core" && workspace && linkedOverview.items.length > 0 && (
                <button
                  type="button"
                  className={`ae-btn ${crossRepoGraph ? "primary" : ""}`}
                  style={{ padding: "2px 8px", fontSize: 11 }}
                  title={t("linked.graphToggleTip")}
                  onClick={() => {
                    const next = !crossRepoGraph;
                    setCrossRepoGraph(next);
                    if (graphMode === "api") void openEndpointChain(undefined, next);
                    else if (graphMode === "diff") void openAiDiffImpact(next);
                  }}
                >
                  🔗 {t("linked.graphToggle")}
                </button>
              )}
              {runtimeMode === "tauri-core" && workspace && (
                <button
                  type="button"
                  className="ae-btn"
                  style={{ padding: "2px 8px", fontSize: 11 }}
                  title={t("arch.triggerTip")}
                  onClick={() => setArchSummaryOpen(true)}
                >
                  {t("arch.trigger")}
                </button>
              )}
              <button className="ae-icon-btn" onClick={() => setGraphFull((f) => !f)} title={t("graph.fullscreenTip")}>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8"><path d="M15 3h6v6M9 21H3v-6M21 3l-7 7M3 21l7-7" /></svg>
              </button>
              <button className="ae-icon-btn" onClick={toggleGraph} title={t("graph.closeTip")}>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8"><path d="M18 6 6 18M6 6l12 12" /></svg>
              </button>
            </div>
          </div>

          {graphError && (
            <div style={{ padding: "6px 12px", background: "var(--rose-soft)", color: "#991b1b", fontSize: 11.5 }}>{graphError}</div>
          )}

          {graphOpen && (
            <Suspense fallback={null}>
              <StarMapHudBars
                key={workspace?.workspaceId}
                mode={graphMode}
                analytics={analytics}
                activeFilter={graphFilter}
                onToggleFilter={(f) => setGraphFilter((prev) => (prev === f ? null : f))}
                endpoints={endpoints}
                activeChain={activeChain}
                onSelectEndpoint={(ep) => void openEndpointChain(ep)}
                impact={impactData}
                impactLoading={graphLoading}
                changedCount={gitChangedCount}
                onOpenFile={(rel, range, wsPath) => void openFileInPeek(rel, range, "graph", wsPath)}
                onInjectToTerminal={(cmd) => injectToTerminal(cmd)}
                trace={runtimeMode === "tauri-core" ? {
                  result: traceResult,
                  onResult: (result) => { ++traceTicket.current; setTraceResult(result); setSelectedNode(null); },
                  onReturn: () => {
                    if (!traceResult?.sourceSession || !focusSessionRef.current?.(traceResult.sourceSession)) {
                      notify(t("editor.navSessionGone"));
                      return;
                    }
                    setGraphFull(false);
                    setGraphOpen(false);
                    setTraceResult(null);
                  },
                  onOpenLine: (path, line) => void openFileAtLine(path, line),
                  onSendToTerminal: sendTraceToTerminal,
                } : undefined}
              />
            </Suspense>
          )}

          <div style={{ flex: 1, minHeight: 0, display: "flex", flexDirection: "column" }}>
            {!graphLoading && !traceResult && graphFilter && (graphMode === "file" || graphMode === "project") &&
              !filterHasMatch &&
              <div className="ae-empty-hint">{t("graph.noHighlight")}{" "}
                <button className="ae-btn" onClick={() => setGraphFilter(null)}>{t("search.clearFilters")}</button>
              </div>}
            {graphLoading && !traceResult ? (
              <div className="ae-empty-hint" style={{ margin: "auto" }}>{t("graph.loading")}</div>
            ) : traceResult && !displayedGraph?.nodes.length ? null : displayedGraph?.nodes.length ? (
              <ErrorBoundary key={`${displayedGraph.snapshotId}:${displayedGraph.topologyHash}`} label={t("graph.canvasLabel")}>
                <Suspense fallback={<div className="ae-empty-hint">{t("graph.loadingRenderer")}</div>}>
                  <GraphView
                    cameraRef={cameraRef}
                    subgraph={displayedGraph}
                    forceFallback={forceFallback}
                    highlightNodeIds={activeHighlight.ids}
                    highlightColor={activeHighlight.color}
                    onToggleFallback={() => setForceFallback((v) => !v)}
                    onSelectNode={(n) => {
                      setSelectedNode(n);
                      if (displayedGraph.mode !== "trace") {
                        setContextTarget(n.kind === "ApiCall" || n.kind === "HttpEndpoint"
                          ? null : { snapshot: displayedGraph.snapshotId, node: n.id });
                      }
                    }}
                    onOpenSource={(n) => {
                      const frame = traceResult?.frames.find((item) => item.nodeId === n.id);
                      if (frame?.relativePath) void openFileAtLine(frame.relativePath, frame.line);
                      else void openGraphNodeSource(n);
                    }}
                    onResetOverview={() => { setTraceResult(null); setSelectedNode(null); setGraphMode("project"); void loadGraphOverview(); }}
                    autoRunBenchmark={false}
                    onRunVerificationSuite={() => {}}
                  />
                </Suspense>
              </ErrorBoundary>
            ) : (
              <div className="ae-empty-hint" style={{ margin: "auto" }}>
                <p>{t("graph.emptyGuide")}</p>
                <button className="ae-btn primary" onClick={() => {
                  setGraphMode("project"); setGraphFilter(null); void loadGraphOverview();
                }}>{t("graph.loadWorkspace")}</button>
              </div>
            )}
          </div>

          <div className="ae-drawer-foot" style={{ background: "rgba(255,255,255,0.88)" }}>
            <span className="mono" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
              {selectedNode ? `${selectedNode.label} (${selectedNode.kind})` : t("graph.footerHint")}
            </span>
            {selectedNode && displayedGraph && displayedGraph.mode !== "trace" && (
              <div style={{ display: "flex", gap: 5, flexShrink: 0 }}>
                <button className="ae-btn" style={{ padding: "2px 8px", fontSize: 11 }} onClick={() => void openGraphNodeSource(selectedNode)}>{t("graph.openSource")}</button>
                {runtimeMode === "tauri-core" && isGraphSourceFile(selectedNode.file) && (selectedNode.kind === "Function" || selectedNode.kind === "Test") &&
                  <button className="ae-btn" style={{ padding: "2px 8px", fontSize: 11 }}
                    onClick={() => setFunctionHistory({
                      relativePath: selectedNode.file,
                      startLine: 0,
                      endLine: 0,
                      ...(sourceLanguage(selectedNode.file) === "python"
                        ? { functionName: selectedNode.label }
                        : { location: { kind: "snapshot", snapshotId: displayedGraph.snapshotId, nodeId: selectedNode.id } }),
                    })}>{t("functionHistory.title")}</button>}
                <button className="ae-btn primary" style={{ padding: "2px 8px", fontSize: 11 }} onClick={() => injectToTerminal(`@${selectedNode.label}`)}>{t("graph.sendToTerminal")}</button>
              </div>
            )}
          </div>
          {runtimeMode === "tauri-core" && !graphLoading && !traceResult && selectedNode?.kind === "Class" &&
            displayedGraph?.nodes.some((node) => node.id === selectedNode.id) && (
              <Suspense fallback={null}>
                <ModelEndpointLinks key={selectedNode.id + displayedGraph.snapshotId} modelIdentity={selectedNode.id}
                  onSelect={(endpoint) => { setGraphMode("api"); setGraphFilter(null); void openEndpointChain(endpoint); }} />
              </Suspense>
            )}

          {showOverlayPeek && (
            <div className="ae-peek-overlay">
              {sourceEditorNode}
            </div>
          )}

          {(gitOpen || (hasDocPeek && navStack.slice(0, navIdx).some(point => point.origin?.page === "git"))) && (
            <div className="ae-peek-overlay" inert={!gitOpen} style={{ visibility: gitOpen ? "visible" : "hidden" }}>
              <Suspense fallback={<div className="ae-empty-hint">{t("common.loading")}</div>}>
                <GitReviewPanel
                  visible={gitOpen}
                  selectedPath={navStack[navIdx]?.origin?.page === "git" ? navStack[navIdx].path : undefined}
                  key={workspace?.workspaceId}
                  workspaceId={workspace?.workspaceId}
                  workspaceLabel={workspace?.label}
                  canChangeMerge={() => !localDrafts.length && !savePending.current}
                  draftPaths={localDrafts.map((item) => item.base.relativePath)}
                  workspaceVersion={watcherVersion}
                  initialTab={gitInitialTab}
                  highlightCommit={gitHighlightHash}
                  showBackToGraph={graphOpen}
                  onBackToGraph={() => setGitOpen(false)}
                  onClose={() => setGitOpen(false)}
                  onOpenFile={(rel, ln) => {
                    void openFileInPeek(rel, undefined, "git", undefined, ln);
                  }}
                  onOpenFileDiff={(rel, df, st) => void openFileFromGit(rel, df, st)}
                  reviewNotes={reviewNotes}
                  onOpenReviewNote={note => {
                    setPeekFromGit(false);
                    void openFileInPeek(note.relativePath, undefined, "git", undefined, note);
                  }}
                  onRemoveReviewNote={removeReviewNote}
                  reviewNoteActions={reviewNoteActions}
                  liveTerminals={liveTerminals}
                  onSendToTerminal={injectToTerminal}
                  onStatusSynced={() => void refreshGitStatus()}
                  onGitMutated={() => {
                    setWatcherVersion((v) => v + 1);
                    void refreshWorkspaceFiles();
                    if (graphOpen) void loadGraphOverview();
                    void refreshOpenDocument();
                  }}
                  onNotify={notify}
                />
              </Suspense>
            </div>
          )}
        </section>
      </div>

      {toolsModal && (
        <div className="ae-modal-backdrop" onClick={() => setToolsModal(null)}>
          <div className="ae-modal" onClick={(e) => e.stopPropagation()}>
            <div className="ae-panel-head">
              <strong>{toolsModal === "tests" ? t("tools.testsTitle") : t("tools.contextTitle")}</strong>
              <button className="ae-icon-btn" onClick={() => setToolsModal(null)} title={t("common.close")}>✕</button>
            </div>
            <div className="ae-scroll" style={{ padding: 14 }}>
              <Suspense fallback={<div className="ae-empty-hint">{t("common.loading")}</div>}>
                {toolsModal === "tests" ? (
                  <TestsPanel key={workspace?.workspaceId} files={files} workspaceId={workspace?.workspaceId}
                    workspaceVersion={watcherVersion} dirty={localDrafts.length > 0} />
                ) : contextTarget ? (
                  <ContextPanel snapshot={contextTarget.snapshot} node={contextTarget.node} />
                ) : (
                  <div className="ae-empty-hint">{t("tools.contextNeedNode")}</div>
                )}
              </Suspense>
            </div>
          </div>
        </div>
      )}

      {quickOpenVisible && (
        <Suspense fallback={null}>
          <QuickOpenModal
            key={workspace?.workspaceId}
            rootPath={workspace?.rootPath ?? ""}
            open={quickOpenVisible}
            onClose={() => setQuickOpenVisible(false)}
            onOpenInSource={(item: QuickOpenItemDto) => {
              setPeekFromGit(false);
              const span =
                item.byteStart !== null && item.byteEnd !== null
                  ? { startByte: item.byteStart, endByte: item.byteEnd }
                  : undefined;
              void openFileInPeek(item.relativePath, span);
            }}
            onFocusInGraph={(item: QuickOpenItemDto) => {
              setGitOpen(false);
              if (item.kind === "file" && !isGraphSourceFile(item.relativePath)) {
                notify(t("quickOpen.sourceOnlyFallback"));
                void openFileInPeek(item.relativePath);
                return;
              }
              if (!peekPinned) setPeek(null);
              if (item.kind === "endpoint") {
                setGraphOpen(true);
                setGraphMode("api");
                void (async () => {
                  let eps = endpoints;
                  if (eps.length === 0) {
                    try {
                      eps = await listWorkspaceEndpoints();
                      setEndpoints(eps);
                    } catch {
                      eps = [];
                    }
                  }
                  const matched = eps.find((e) => e.endpointId === item.endpointId || e.rawPath === item.rawPath);
                  if (matched) {
                    await openEndpointChain(matched);
                  } else await openEndpointChain(item.endpointId || item.rawPath || item.title);
                })();
              } else if (item.kind === "file") {
                setGraphMode("file");
                void focusFileInGraph(item.relativePath);
              } else {
                void focusSymbolInGraph({
                  id: item.id,
                  label: item.title,
                  kind: item.symbolKind || "Function",
                  file: item.relativePath,
                  byteStart: item.byteStart ?? 0,
                  byteEnd: item.byteEnd ?? 0,
                });
              }
            }}
          />
        </Suspense>
      )}

      {archSummaryOpen && workspace && (
        <Suspense fallback={null}>
          <ArchSummaryDialog
            workspaceId={workspace.workspaceId}
            onClose={() => setArchSummaryOpen(false)}
            onOpenAgentsFile={() => {
              setPeekFromGit(false);
              void openFileInPeek("AGENTS.md");
            }}
            onAgentsWritten={() => {
              setWatcherVersion((v) => v + 1);
              void refreshWorkspaceFiles();
            }}
            onNotify={notify}
          />
        </Suspense>
      )}
      {envViewerOpen && workspace && (
        <Suspense fallback={null}>
          <EnvMaskedDialog
            workspaceId={workspace.workspaceId}
            onClose={() => setEnvViewerOpen(false)}
            onNotify={notify}
          />
        </Suspense>
      )}
      {pluginsOpen && (
        <Suspense fallback={null}>
          <PluginManagerModal
            onClose={() => setPluginsOpen(false)}
            onNotify={notify}
          />
        </Suspense>
      )}
      {sourceLookup && (
        <Suspense fallback={null}>
          <SourceEndpointDialog source={sourceLookup} label={workspace?.label ?? ""}
            linked={crossRepoGraph && linkedOverview.items.length > 0} hasPeers={linkedOverview.items.length > 0}
            onClose={() => setSourceLookup(null)} onChoose={showSourceChain}
            onSearch={query => {
              setSourceLookup(null);
              setGraphFull(false);
              setSearchReplaceInit(false);
              setSearchReturn(prev => ({ id: (prev?.id ?? 0) + 1, location: {
                workspaceId: sourceLookup.workspaceId, tab: "text", query, pathPrefix: "",
                caseSensitive: false, wholeWord: false, useRegex: false, top: 0,
              } }));
              setDrawer("search");
            }} />
        </Suspense>
      )}
      {functionHistory && (
        <Suspense fallback={null}>
          <FunctionHistoryDialog target={functionHistory} onClose={() => setFunctionHistory(null)} />
        </Suspense>
      )}
      {draftDialog && (
        <Suspense fallback={null}>
          <DraftDialog state={draftDialog} drafts={drafts.all} workspaceId={workspace?.workspaceId} error={draftError}
            saving={saving} onClose={() => setDraftDialog(null)}
            onManage={() => setDraftDialog({ kind: "manage" })}
            onOpen={(item) => void resumeDraft(item)}
            onCompare={(item) => void compareDraft(item)}
            onDiscard={discardDraft}
            onOverwrite={async (item, disk) => {
              if (await saveDraft(item, disk)) setDraftDialog(null);
              else setDraftDialog({ kind: "manage" });
            }}
            onSaveAll={() => void saveWorkspaceDrafts()}
            onExit={() => void finishExit()} />
        </Suspense>
      )}
      {impactTarget && workspace?.workspaceId === impactTarget.workspaceId && (
        <Suspense fallback={null}>
          <FileImpactDialog target={impactTarget} initialLinked={crossRepoGraph} hasPeers={linkedOverview.items.length > 0}
            revision={watcherVersion} onClose={() => setImpactTarget(null)}
            onOpenSource={(node) => { setImpactTarget(null); void openGraphNodeSource(node); }} />
        </Suspense>
      )}
      {dropState && (
        <>
          {dropState.target.kind === "terminal" ? (
            <div
              className="ae-file-drop ae-file-drop-term"
              style={{
                left: dropState.target.rect.left + 4,
                top: dropState.target.rect.top + 4,
                width: Math.max(0, dropState.target.rect.right - dropState.target.rect.left - 8),
                height: Math.max(0, dropState.target.rect.bottom - dropState.target.rect.top - 8),
                right: "auto",
                bottom: "auto",
              }}
              aria-hidden="true"
            >
              <span>{t("term.dropInject", { target: dropState.target.title })}</span>
            </div>
          ) : (
            <div className="ae-file-drop" aria-hidden="true">
              <span>{t("files.dropOpen")}</span>
            </div>
          )}
          {dropState.hasTerminal && (
            <div
              ref={previewPillRef}
              className={`ae-file-drop-pill ${dropState.target.kind === "preview" ? "active" : ""}`}
              aria-hidden="true"
            >
              {t("files.dropHerePreview")}
            </div>
          )}
        </>
      )}
      {toast && <div className="ae-hud ae-toast">{toast}</div>}
    </div>
    </FileImpactContext.Provider>
  );
}
