export interface PanelWidthPrefs {
  drawerW: number;
  peekW: number;
  graphW: number;
}

export interface EffectivePanelWidths {
  drawerW: number;
  peekW: number;
  cliW: number;
  graphW: number;
}

export type SplitterHandle = "drawer" | "peek" | "graph";

const STORAGE_KEY = "ae:panel-widths-v1";
const MIN_DRAWER = 175;
const MAX_DRAWER = 460;
const MIN_PEEK = 225;
const MAX_PEEK = 720;
const MIN_GRAPH = 250;
const MAX_GRAPH = 960;
const MIN_CLI = 260;

export function defaultPanelWidths(stageWidth = 1280): PanelWidthPrefs {
  return {
    drawerW: 244,
    peekW: 370,
    graphW: Math.max(340, Math.min(540, Math.round(stageWidth * 0.44))),
  };
}

export function loadPanelWidths(): PanelWidthPrefs {
  const fallback = defaultPanelWidths(typeof window !== "undefined" ? window.innerWidth : 1280);
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return fallback;
    const parsed = JSON.parse(raw) as Partial<PanelWidthPrefs>;
    return {
      drawerW: typeof parsed.drawerW === "number" ? clamp(parsed.drawerW, MIN_DRAWER, MAX_DRAWER) : fallback.drawerW,
      peekW: typeof parsed.peekW === "number" ? clamp(parsed.peekW, MIN_PEEK, MAX_PEEK) : fallback.peekW,
      graphW: typeof parsed.graphW === "number" ? clamp(parsed.graphW, MIN_GRAPH, MAX_GRAPH) : fallback.graphW,
    };
  } catch {
    return fallback;
  }
}

export function savePanelWidths(prefs: PanelWidthPrefs): void {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(prefs));
  } catch {
    // ignore storage quota errors
  }
}

function clamp(v: number, lo: number, hi: number): number {
  return Math.max(lo, Math.min(hi, v));
}

export function computeEffectiveWidths(
  stageWidth: number,
  hasDrawer: boolean,
  hasPeek: boolean,
  hasGraph: boolean,
  graphFull: boolean,
  prefs: PanelWidthPrefs,
): EffectivePanelWidths {
  if (graphFull && hasGraph) {
    return { drawerW: 0, peekW: 0, cliW: 0, graphW: Math.max(0, stageWidth) };
  }
  const safeStage = Math.max(320, stageWidth);
  const minCli = Math.min(MIN_CLI, Math.floor(safeStage * 0.28));
  const sideBudget = Math.max(0, safeStage - minCli);

  const minD = hasDrawer ? MIN_DRAWER : 0;
  const minP = hasPeek ? MIN_PEEK : 0;
  const minG = hasGraph ? MIN_GRAPH : 0;
  const prefD = hasDrawer ? clamp(Math.round(prefs.drawerW), MIN_DRAWER, MAX_DRAWER) : 0;
  const prefP = hasPeek ? clamp(Math.round(prefs.peekW), MIN_PEEK, MAX_PEEK) : 0;
  const prefG = hasGraph ? clamp(Math.round(prefs.graphW), MIN_GRAPH, MAX_GRAPH) : 0;
  const prefSum = prefD + prefP + prefG;

  if (prefSum <= sideBudget) {
    return { drawerW: prefD, peekW: prefP, graphW: prefG, cliW: safeStage - prefSum };
  }

  const minSum = minD + minP + minG;
  if (sideBudget >= minSum && prefSum > minSum) {
    const extra = sideBudget - minSum;
    const flexSum = prefSum - minSum;
    const effD = hasDrawer ? minD + Math.floor(extra * ((prefD - minD) / flexSum)) : 0;
    const effP = hasPeek ? minP + Math.floor(extra * ((prefP - minP) / flexSum)) : 0;
    const effG = hasGraph ? Math.max(minG, sideBudget - effD - effP) : 0;
    const used = effD + effP + effG;
    return { drawerW: effD, peekW: effP, graphW: effG, cliW: Math.max(0, safeStage - used) };
  }

  // Extreme narrow window: scale minimums proportionally so nothing ever overflows.
  const denom = Math.max(1, minSum);
  const effD = hasDrawer ? Math.floor((sideBudget * minD) / denom) : 0;
  const effP = hasPeek ? Math.floor((sideBudget * minP) / denom) : 0;
  const effG = hasGraph ? Math.max(0, sideBudget - effD - effP) : 0;
  return { drawerW: effD, peekW: effP, graphW: effG, cliW: Math.max(0, safeStage - effD - effP - effG) };
}

export function applySplitterDrag(
  handle: SplitterHandle,
  dx: number,
  snap: EffectivePanelWidths,
  prefs: PanelWidthPrefs,
  hasDrawer: boolean,
  hasPeek: boolean,
  hasGraph: boolean,
  stageWidth: number,
): PanelWidthPrefs {
  const safeStage = Math.max(320, stageWidth);
  const minCli = Math.min(MIN_CLI, Math.floor(safeStage * 0.28));
  let drawerW = hasDrawer ? snap.drawerW : prefs.drawerW;
  let peekW = hasPeek ? snap.peekW : prefs.peekW;
  let graphW = hasGraph ? snap.graphW : prefs.graphW;

  if (handle === "drawer" && hasDrawer) {
    if (dx >= 0) {
      const aCli = Math.max(0, snap.cliW - minCli);
      const aPeek = hasPeek ? Math.max(0, snap.peekW - MIN_PEEK) : 0;
      const aGraph = hasGraph ? Math.max(0, snap.graphW - MIN_GRAPH) : 0;
      const grow = clamp(Math.round(dx), 0, Math.max(0, Math.min(MAX_DRAWER - snap.drawerW, aCli + aPeek + aGraph)));
      const takeCli = Math.min(grow, aCli);
      const takePeek = Math.min(grow - takeCli, aPeek);
      const takeGraph = grow - takeCli - takePeek;
      drawerW = snap.drawerW + grow;
      if (hasPeek) peekW = snap.peekW - takePeek;
      if (hasGraph) graphW = snap.graphW - takeGraph;
    } else {
      const shrink = Math.min(Math.round(-dx), Math.max(0, snap.drawerW - MIN_DRAWER));
      drawerW = snap.drawerW - shrink;
    }
  } else if (handle === "peek" && hasPeek) {
    // Splitter sits on the LEFT edge of Source Peek (between Terminal and Source Peek)
    if (dx <= 0) {
      const want = Math.round(-dx);
      const aCli = Math.max(0, snap.cliW - minCli);
      const aDrawer = hasDrawer ? Math.max(0, snap.drawerW - MIN_DRAWER) : 0;
      const grow = clamp(want, 0, Math.max(0, Math.min(MAX_PEEK - snap.peekW, aCli + aDrawer)));
      const takeCli = Math.min(grow, aCli);
      const takeDrawer = grow - takeCli;
      peekW = snap.peekW + grow;
      if (hasDrawer) drawerW = snap.drawerW - takeDrawer;
    } else {
      const shrink = Math.min(Math.round(dx), Math.max(0, snap.peekW - MIN_PEEK));
      peekW = snap.peekW - shrink;
    }
  } else if (handle === "graph" && hasGraph) {
    // Splitter sits on the LEFT edge of the Right Pane (between Source Peek or Terminal and Star Map)
    if (dx <= 0) {
      const want = Math.round(-dx);
      const aPeek = hasPeek ? Math.max(0, snap.peekW - MIN_PEEK) : 0;
      const aCli = Math.max(0, snap.cliW - minCli);
      const aDrawer = hasDrawer ? Math.max(0, snap.drawerW - MIN_DRAWER) : 0;
      const grow = clamp(want, 0, Math.max(0, Math.min(MAX_GRAPH - snap.graphW, aPeek + aCli + aDrawer)));
      const takePeek = Math.min(grow, aPeek);
      const takeCli = Math.min(grow - takePeek, aCli);
      const takeDrawer = grow - takePeek - takeCli;
      graphW = snap.graphW + grow;
      if (hasPeek) peekW = snap.peekW - takePeek;
      if (hasDrawer) drawerW = snap.drawerW - takeDrawer;
    } else {
      const shrink = Math.min(Math.round(dx), Math.max(0, snap.graphW - MIN_GRAPH));
      graphW = snap.graphW - shrink;
      if (hasPeek) peekW = Math.min(MAX_PEEK, snap.peekW + shrink);
    }
  }

  return { drawerW, peekW, graphW };
}
