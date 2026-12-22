export const MAX_SPLIT_PANES = 6;
export const MIN_SPLIT_RATIO = 0.15;
export const MAX_SPLIT_RATIO = 0.85;

export type SplitDirection = "h" | "v";
export type SplitPreset = "single" | "cols2" | "rows2" | "left1right2" | "cols3" | "grid2x2";

export type SplitNode =
  | { kind: "leaf"; sessionId: string }
  | { kind: "split"; id: string; dir: SplitDirection; ratio: number; a: SplitNode; b: SplitNode };

// Keep the split tree even while collapsed, so reopening restores all panes and ratios.
export type TerminalLayout = {
  root: SplitNode;
  active: string;
  collapsed: boolean;
};

export interface PaneRect {
  left: number;
  top: number;
  width: number;
  height: number;
  gapLeft: boolean;
  gapTop: boolean;
  gapRight: boolean;
  gapBottom: boolean;
}

export interface SplitDivider {
  splitId: string;
  dir: SplitDirection;
  x: number;
  y: number;
  len: number;
  containerStart: number;
  containerSize: number;
}

let nextSplitSeq = 1;
function makeSplitId(): string {
  return `sp-${nextSplitSeq++}`;
}

function clampRatio(r: number): number {
  if (!Number.isFinite(r)) return 0.5;
  return Math.max(MIN_SPLIT_RATIO, Math.min(MAX_SPLIT_RATIO, r));
}

function leaf(sessionId: string): SplitNode {
  return { kind: "leaf", sessionId };
}

function single(id: string): TerminalLayout {
  return { root: leaf(id), active: id, collapsed: false };
}

export function listLeafIds(node: SplitNode): string[] {
  if (node.kind === "leaf") return [node.sessionId];
  return [...listLeafIds(node.a), ...listLeafIds(node.b)];
}

export function replacePaneIdInSplit(
  layout: TerminalLayout | null,
  oldId: string,
  newId: string,
): TerminalLayout | null {
  if (!layout || oldId === newId) return layout;
  const nextRoot = replaceLeaf(layout.root, oldId, newId);
  const nextActive = layout.active === oldId ? newId : layout.active;
  if (nextRoot === layout.root && nextActive === layout.active) return layout;
  return { ...layout, root: nextRoot, active: nextActive };
}

export function visiblePaneIds(layout: TerminalLayout | null): string[] {
  if (!layout) return [];
  if (layout.collapsed) return [layout.active];
  return listLeafIds(layout.root);
}

export function hasSavedSplit(layout: TerminalLayout | null): boolean {
  return Boolean(layout && layout.root.kind === "split");
}

function pruneTree(node: SplitNode, allowed: ReadonlySet<string>): SplitNode | null {
  if (node.kind === "leaf") {
    return allowed.has(node.sessionId) ? node : null;
  }
  const a = pruneTree(node.a, allowed);
  const b = pruneTree(node.b, allowed);
  if (a && b) return a === node.a && b === node.b ? node : { ...node, a, b };
  return a ?? b;
}

function replaceLeaf(node: SplitNode, targetId: string, nextId: string): SplitNode {
  if (node.kind === "leaf") {
    return node.sessionId === targetId ? leaf(nextId) : node;
  }
  const a = replaceLeaf(node.a, targetId, nextId);
  const b = replaceLeaf(node.b, targetId, nextId);
  return a === node.a && b === node.b ? node : { ...node, a, b };
}

function removeLeaf(node: SplitNode, targetId: string): SplitNode | null {
  if (node.kind === "leaf") {
    return node.sessionId === targetId ? null : node;
  }
  const a = removeLeaf(node.a, targetId);
  const b = removeLeaf(node.b, targetId);
  if (a && b) return a === node.a && b === node.b ? node : { ...node, a, b };
  return a ?? b;
}

function splitLeafNode(
  node: SplitNode,
  targetId: string,
  newId: string,
  dir: SplitDirection,
): SplitNode {
  if (node.kind === "leaf") {
    if (node.sessionId !== targetId) return node;
    return { kind: "split", id: makeSplitId(), dir, ratio: 0.5, a: node, b: leaf(newId) };
  }
  const a = splitLeafNode(node.a, targetId, newId, dir);
  const b = splitLeafNode(node.b, targetId, newId, dir);
  return a === node.a && b === node.b ? node : { ...node, a, b };
}

function setNodeRatio(node: SplitNode, splitId: string, ratio: number): SplitNode {
  if (node.kind === "leaf") return node;
  if (node.id === splitId) return { ...node, ratio: clampRatio(ratio) };
  const a = setNodeRatio(node.a, splitId, ratio);
  const b = setNodeRatio(node.b, splitId, ratio);
  return a === node.a && b === node.b ? node : { ...node, a, b };
}

// Derive the currently visible layout without losing the split tree during a
// temporary filter or session list transition.
export function visibleLayout(layout: TerminalLayout | null, ids: string[]): TerminalLayout | null {
  if (ids.length === 0) return null;
  if (layout) {
    const allowed = new Set(ids);
    const pruned = pruneTree(layout.root, allowed);
    if (pruned) {
      const leaves = listLeafIds(pruned);
      const active = leaves.includes(layout.active) ? layout.active : leaves[0];
      const collapsed = pruned.kind === "split" ? layout.collapsed : false;
      if (pruned === layout.root && active === layout.active && collapsed === layout.collapsed) {
        return layout;
      }
      return { root: pruned, active, collapsed };
    }
  }
  const fallback = ids.at(-1);
  return fallback ? single(fallback) : null;
}

export function selectTerminal(layout: TerminalLayout | null, id: string): TerminalLayout {
  if (!layout) return single(id);
  if (layout.active === id) return layout;
  const leaves = listLeafIds(layout.root);
  if (leaves.includes(id)) {
    return { ...layout, active: id };
  }
  if (layout.collapsed || layout.root.kind === "leaf") {
    return { ...layout, root: replaceLeaf(layout.root, layout.active, id), active: id };
  }
  return {
    root: replaceLeaf(layout.root, layout.active, id),
    active: id,
    collapsed: false,
  };
}

export function splitPane(
  layout: TerminalLayout | null,
  targetId: string,
  newId: string,
  dir: SplitDirection,
): TerminalLayout {
  if (!layout) return single(newId);
  if (targetId === newId) return { ...layout, active: targetId, collapsed: false };
  const baseRoot = removeLeaf(layout.root, newId) ?? leaf(targetId);
  if (listLeafIds(baseRoot).length >= MAX_SPLIT_PANES) {
    return { ...layout, collapsed: false };
  }
  const nextRoot = listLeafIds(baseRoot).includes(targetId)
    ? splitLeafNode(baseRoot, targetId, newId, dir)
    : { kind: "split" as const, id: makeSplitId(), dir, ratio: 0.5, a: baseRoot, b: leaf(newId) };
  return { root: nextRoot, active: newId, collapsed: false };
}

export function removePaneFromSplit(layout: TerminalLayout | null, targetId: string): TerminalLayout | null {
  if (!layout) return null;
  const leaves = listLeafIds(layout.root);
  if (leaves.length <= 1 || !leaves.includes(targetId)) return layout;
  const nextRoot = removeLeaf(layout.root, targetId);
  if (!nextRoot) return null;
  const remaining = listLeafIds(nextRoot);
  const nextActive = layout.active === targetId ? remaining[0] : layout.active;
  return {
    root: nextRoot,
    active: nextActive,
    collapsed: nextRoot.kind === "split" ? layout.collapsed : false,
  };
}

export function toggleCollapseSplit(layout: TerminalLayout): TerminalLayout {
  if (layout.root.kind !== "split") return layout;
  return { ...layout, collapsed: !layout.collapsed };
}

export function updateSplitRatio(layout: TerminalLayout, splitId: string, ratio: number): TerminalLayout {
  const root = setNodeRatio(layout.root, splitId, ratio);
  return root === layout.root ? layout : { ...layout, root };
}

export function presetPaneCount(preset: SplitPreset): number {
  switch (preset) {
    case "single": return 1;
    case "cols2":
    case "rows2": return 2;
    case "left1right2":
    case "cols3": return 3;
    case "grid2x2": return 4;
  }
}

export function applySplitPreset(
  layout: TerminalLayout | null,
  preset: SplitPreset,
  orderedIds: readonly string[],
): TerminalLayout | null {
  if (orderedIds.length === 0) return null;
  const active = layout && orderedIds.includes(layout.active) ? layout.active : orderedIds[0];
  if (preset === "single") {
    if (layout && layout.root.kind === "split") {
      return { ...layout, active, collapsed: true };
    }
    return single(active);
  }
  const existingVisible = layout ? listLeafIds(layout.root).filter((id) => orderedIds.includes(id)) : [];
  const pool: string[] = [];
  const pushUnique = (id: string) => { if (!pool.includes(id)) pool.push(id); };
  if (existingVisible.length > 0) {
    for (const id of existingVisible) pushUnique(id);
  } else {
    pushUnique(active);
  }
  for (const id of orderedIds) pushUnique(id);

  const count = Math.min(presetPaneCount(preset), pool.length, MAX_SPLIT_PANES);
  if (count <= 1) return single(pool[0]);

  let root: SplitNode;
  if (count === 2) {
    const dir: SplitDirection = preset === "rows2" ? "v" : "h";
    root = { kind: "split", id: makeSplitId(), dir, ratio: 0.5, a: leaf(pool[0]), b: leaf(pool[1]) };
  } else if (count === 3) {
    if (preset === "left1right2") {
      root = {
        kind: "split", id: makeSplitId(), dir: "h", ratio: 0.5,
        a: leaf(pool[0]),
        b: { kind: "split", id: makeSplitId(), dir: "v", ratio: 0.5, a: leaf(pool[1]), b: leaf(pool[2]) },
      };
    } else {
      root = {
        kind: "split", id: makeSplitId(), dir: "h", ratio: 1 / 3,
        a: leaf(pool[0]),
        b: { kind: "split", id: makeSplitId(), dir: "h", ratio: 0.5, a: leaf(pool[1]), b: leaf(pool[2]) },
      };
    }
  } else {
    root = {
      kind: "split", id: makeSplitId(), dir: "v", ratio: 0.5,
      a: { kind: "split", id: makeSplitId(), dir: "h", ratio: 0.5, a: leaf(pool[0]), b: leaf(pool[1]) },
      b: { kind: "split", id: makeSplitId(), dir: "h", ratio: 0.5, a: leaf(pool[2]), b: leaf(pool[3]) },
    };
  }
  const finalLeaves = listLeafIds(root);
  return { root, active: finalLeaves.includes(active) ? active : finalLeaves[0], collapsed: false };
}

export function projectSplitLayout(layout: TerminalLayout | null): {
  panes: Map<string, PaneRect>;
  dividers: SplitDivider[];
} {
  const panes = new Map<string, PaneRect>();
  const dividers: SplitDivider[] = [];
  if (!layout) return { panes, dividers };
  if (layout.collapsed || layout.root.kind === "leaf") {
    panes.set(layout.active, {
      left: 0, top: 0, width: 1, height: 1,
      gapLeft: false, gapTop: false, gapRight: false, gapBottom: false,
    });
    return { panes, dividers };
  }

  function walk(
    node: SplitNode,
    left: number,
    top: number,
    width: number,
    height: number,
    gapLeft: boolean,
    gapTop: boolean,
    gapRight: boolean,
    gapBottom: boolean,
  ) {
    if (node.kind === "leaf") {
      panes.set(node.sessionId, { left, top, width, height, gapLeft, gapTop, gapRight, gapBottom });
      return;
    }
    const r = clampRatio(node.ratio);
    if (node.dir === "h") {
      const wA = width * r;
      const wB = width - wA;
      dividers.push({
        splitId: node.id, dir: "h", x: left + wA, y: top, len: height,
        containerStart: left, containerSize: width,
      });
      walk(node.a, left, top, wA, height, gapLeft, gapTop, true, gapBottom);
      walk(node.b, left + wA, top, wB, height, true, gapTop, gapRight, gapBottom);
    } else {
      const hA = height * r;
      const hB = height - hA;
      dividers.push({
        splitId: node.id, dir: "v", x: left, y: top + hA, len: width,
        containerStart: top, containerSize: height,
      });
      walk(node.a, left, top, width, hA, gapLeft, gapTop, gapRight, true);
      walk(node.b, left, top + hA, width, hB, gapLeft, true, gapRight, gapBottom);
    }
  }

  walk(layout.root, 0, 0, 1, 1, false, false, false, false);
  return { panes, dividers };
}

export function adjacentTerminalId(ids: string[], currentId: string, key: string): string | null {
  if (ids.length === 0) return null;
  const idx = ids.indexOf(currentId);
  if (idx < 0) return null;
  if (key === "ArrowRight") return ids[(idx + 1) % ids.length];
  if (key === "ArrowLeft") return ids[(idx - 1 + ids.length) % ids.length];
  if (key === "Home") return ids[0];
  if (key === "End") return ids[ids.length - 1];
  return null;
}

const DEFAULT_SHELL_TITLE_RE = /^(?:pwsh|powershell|cmd|bash|zsh|sh|fish|terminal)\s*#\d+$/i;

export function normTerminalDirKey(rawPath: string): string {
  return rawPath.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
}

export function dirBaseName(rawPath: string): string {
  const trimmed = rawPath.replace(/[\\/]+$/, "");
  if (!trimmed) return "";
  const parts = trimmed.split(/[\\/]/).filter(Boolean);
  return parts.at(-1) ?? trimmed;
}

export function isDefaultShellTitle(title: string): boolean {
  return DEFAULT_SHELL_TITLE_RE.test(title.trim());
}

export interface TerminalTabSummary {
  sessionId: string;
  workspaceId: string;
  title: string;
  cwd: string;
  state: string;
}

export function buildTerminalTabLabels(
  sessions: readonly TerminalTabSummary[],
  dirLabelMap?: ReadonlyMap<string, string>,
): Map<string, string> {
  const baseById = new Map<string, { label: string; isAuto: boolean }>();
  const autoCount = new Map<string, number>();

  for (const s of sessions) {
    const isAuto = !s.title.trim() || isDefaultShellTitle(s.title);
    const key = normTerminalDirKey(s.cwd);
    const dirName = (key && dirLabelMap?.get(key)) || dirBaseName(s.cwd);
    const label = isAuto ? (dirName || s.title) : s.title.trim();
    baseById.set(s.sessionId, { label, isAuto });
    if (isAuto) autoCount.set(label, (autoCount.get(label) ?? 0) + 1);
  }

  const seenAuto = new Map<string, number>();
  const out = new Map<string, string>();
  for (const s of sessions) {
    const entry = baseById.get(s.sessionId)!;
    if (!entry.isAuto || (autoCount.get(entry.label) ?? 0) <= 1) {
      out.set(s.sessionId, entry.label);
      continue;
    }
    const idx = (seenAuto.get(entry.label) ?? 0) + 1;
    seenAuto.set(entry.label, idx);
    out.set(s.sessionId, idx === 1 ? entry.label : `${entry.label} #${idx}`);
  }
  return out;
}

export function findLiveWorkspaceSession(
  sessions: readonly TerminalTabSummary[],
  workspaceId: string,
  activeRootKey: string,
  preferredSessionId?: string | null,
): string | null {
  const matches = sessions.filter(
    (s) =>
      s.state !== "exited" &&
      s.state !== "failed" &&
      (s.workspaceId === workspaceId || (Boolean(activeRootKey) && normTerminalDirKey(s.cwd) === activeRootKey)),
  );
  if (matches.length === 0) return null;
  if (preferredSessionId && matches.some((s) => s.sessionId === preferredSessionId)) {
    return preferredSessionId;
  }
  return matches[0].sessionId;
}
