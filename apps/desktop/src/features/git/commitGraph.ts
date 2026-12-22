export interface CommitGraphInput {
  hash: string;
  parents: string[];
  refs: string[];
}

export interface GraphSegment {
  fromCol: number;
  toCol: number;
  color: string;
}

export interface GraphLaneRef {
  col: number;
  color: string;
}

export interface CommitGraphRow {
  lane: number;
  color: string;
  isHead: boolean;
  isMerge: boolean;
  topLines: GraphSegment[];
  bottomLines: GraphSegment[];
  afterLanes: GraphLaneRef[];
  rowCols: number;
}

export interface ClassifiedRef {
  kind: "head" | "branch" | "remote" | "tag";
  label: string;
  raw: string;
}

export const GRAPH_PALETTE = [
  "#2563eb", // blue
  "#ea580c", // orange
  "#d97706", // amber
  "#7c3aed", // violet
  "#0d9488", // teal
  "#db2777", // pink
  "#16a34a", // green
  "#0284c7", // sky
] as const;

interface ActiveLane {
  expectedHash: string;
  color: string;
}

function allocateLane(lanes: (ActiveLane | null)[]): number {
  const free = lanes.indexOf(null);
  if (free >= 0) return free;
  lanes.push(null);
  return lanes.length - 1;
}

function trimTrailingNulls(lanes: (ActiveLane | null)[]): void {
  while (lanes.length > 0 && lanes[lanes.length - 1] === null) {
    lanes.pop();
  }
}

export function buildCommitGraph(commits: readonly CommitGraphInput[]): CommitGraphRow[] {
  const lanes: (ActiveLane | null)[] = [];
  let nextColor = 0;
  const pickColor = () => GRAPH_PALETTE[nextColor++ % GRAPH_PALETTE.length];

  return commits.map((c) => {
    const matching: number[] = [];
    for (let k = 0; k < lanes.length; k++) {
      if (lanes[k]?.expectedHash === c.hash) matching.push(k);
    }

    const topLines: GraphSegment[] = [];
    let lane: number;
    let color: string;

    if (matching.length > 0) {
      lane = matching[0];
      color = lanes[lane]!.color;
      for (let k = 0; k < lanes.length; k++) {
        const active = lanes[k];
        if (!active) continue;
        if (k === lane) {
          topLines.push({ fromCol: lane, toCol: lane, color });
        } else if (matching.includes(k)) {
          topLines.push({ fromCol: k, toCol: lane, color: active.color });
          lanes[k] = null;
        } else {
          topLines.push({ fromCol: k, toCol: k, color: active.color });
        }
      }
    } else {
      for (let k = 0; k < lanes.length; k++) {
        const active = lanes[k];
        if (active) topLines.push({ fromCol: k, toCol: k, color: active.color });
      }
      lane = allocateLane(lanes);
      color = pickColor();
    }

    const bottomLines: GraphSegment[] = [];
    for (let k = 0; k < lanes.length; k++) {
      const active = lanes[k];
      if (active && k !== lane) {
        bottomLines.push({ fromCol: k, toCol: k, color: active.color });
      }
    }

    const parents = c.parents ?? [];
    if (parents.length === 0) {
      lanes[lane] = null;
    } else {
      const p0 = parents[0];
      const existingP0 = lanes.findIndex((l, idx) => idx !== lane && l?.expectedHash === p0);
      if (existingP0 >= 0) {
        bottomLines.push({ fromCol: lane, toCol: existingP0, color });
        lanes[lane] = null;
      } else {
        lanes[lane] = { expectedHash: p0, color };
        bottomLines.push({ fromCol: lane, toCol: lane, color });
      }

      for (let m = 1; m < parents.length; m++) {
        const pm = parents[m];
        const existingPm = lanes.findIndex((l) => l?.expectedHash === pm);
        if (existingPm >= 0) {
          bottomLines.push({ fromCol: lane, toCol: existingPm, color: lanes[existingPm]!.color });
        } else {
          const newCol = allocateLane(lanes);
          const newColor = pickColor();
          lanes[newCol] = { expectedHash: pm, color: newColor };
          bottomLines.push({ fromCol: lane, toCol: newCol, color: newColor });
        }
      }
    }

    trimTrailingNulls(lanes);
    const afterLanes: GraphLaneRef[] = [];
    for (let k = 0; k < lanes.length; k++) {
      if (lanes[k]) afterLanes.push({ col: k, color: lanes[k]!.color });
    }

    let maxCol = lane;
    for (const seg of topLines) maxCol = Math.max(maxCol, seg.fromCol, seg.toCol);
    for (const seg of bottomLines) maxCol = Math.max(maxCol, seg.fromCol, seg.toCol);

    const isHead = c.refs.some((r) => r === "HEAD" || r.startsWith("HEAD -> "));
    return {
      lane,
      color,
      isHead,
      isMerge: parents.length > 1,
      topLines,
      bottomLines,
      afterLanes,
      rowCols: maxCol + 1,
    };
  });
}

const REF_ORDER: Record<ClassifiedRef["kind"], number> = {
  head: 0,
  branch: 1,
  remote: 2,
  tag: 3,
};

export function classifyCommitRefs(refs: readonly string[]): ClassifiedRef[] {
  const out: ClassifiedRef[] = [];
  for (const raw of refs) {
    const trimmed = raw.trim();
    if (!trimmed) continue;
    if (trimmed.includes("/HEAD -> ")) continue;
    if (trimmed.startsWith("HEAD -> ")) {
      out.push({ kind: "head", label: trimmed.slice("HEAD -> ".length), raw: trimmed });
    } else if (trimmed === "HEAD") {
      out.push({ kind: "head", label: "HEAD", raw: trimmed });
    } else if (trimmed.startsWith("tag: ")) {
      out.push({ kind: "tag", label: trimmed.slice("tag: ".length), raw: trimmed });
    } else if (trimmed.includes("/")) {
      out.push({ kind: "remote", label: trimmed, raw: trimmed });
    } else {
      out.push({ kind: "branch", label: trimmed, raw: trimmed });
    }
  }
  out.sort((a, b) => REF_ORDER[a.kind] - REF_ORDER[b.kind]);
  return out;
}
