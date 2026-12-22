export interface GraphNodeItem {
  id: string;
  label: string;
  kind: "File" | "Function" | "Class" | "Test" | string;
  file: string;
  byteStart: number;
  byteEnd: number;
  x: number;
  y: number;
  size: number;
  color: string;
  workspaceLabel?: string;
  workspacePath?: string;
}

export interface GraphEdgeItem {
  id: string;
  source: string;
  target: string;
  relation: "CALLS" | "IMPORTS" | "TESTS" | "REFERENCES" | string;
  color: string;
}

export interface SubgraphPayload {
  source: "synthetic" | "real";
  mode?: "overview" | "neighborhood" | "trace" | "api";
  focusNodeId?: string;
  hops?: number;
  snapshotId: string;
  topologyHash: string;
  truncated?: boolean;
  nodes: GraphNodeItem[];
  edges: GraphEdgeItem[];
}

function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

export function buildSyntheticGraph500x1500(seed = 20261201): SubgraphPayload {
  const rng = mulberry32(seed);
  const nodes: GraphNodeItem[] = [];
  const edges: GraphEdgeItem[] = [];
  const edgeKeys = new Set<string>();

  for (let i = 0; i < 500; i++) {
    const cluster = i % 20;
    const angle = (cluster / 20) * Math.PI * 2 + (rng() - 0.5) * 0.25;
    const radius = 12 + (i % 5) * 3 + rng() * 4;
    const isTest = i % 10 === 9;
    const isFile = i % 25 === 0;
    nodes.push({
      id: `syn-node-${i}`,
      label: isFile ? `mod_${cluster}.py` : isTest ? `test_fn_${i}` : `fn_${i}`,
      kind: isFile ? "File" : isTest ? "Test" : "Function",
      file: i === 0 ? "utf8_crlf_case.py" : i % 2 === 0 ? "pkg/math_ops.py" : "pkg/service.py",
      byteStart: i === 0 ? 15 : 0,
      byteEnd: i === 0 ? 25 : 10,
      x: Math.cos(angle) * radius,
      y: Math.sin(angle) * radius,
      size: isFile ? 6 : isTest ? 4.5 : 3.5,
      color: isFile ? "#38bdf8" : isTest ? "#22c55e" : "#818cf8",
    });
  }

  let idx = 0;
  while (edges.length < 1500) {
    const src = idx % 500;
    const hop = 1 + Math.floor(rng() * 19);
    const dst = (src + hop) % 500;
    idx++;
    if (src === dst) continue;
    const key = `${src}->${dst}`;
    if (edgeKeys.has(key)) continue;
    edgeKeys.add(key);
    const relation: "CALLS" | "IMPORTS" | "TESTS" =
      src % 10 === 9 ? "TESTS" : src % 25 === 0 ? "IMPORTS" : "CALLS";
    edges.push({
      id: `syn-edge-${edges.length}`,
      source: `syn-node-${src}`,
      target: `syn-node-${dst}`,
      relation,
      color: relation === "TESTS" ? "#166534" : relation === "IMPORTS" ? "#0369a1" : "#334155",
    });
  }

  return {
    source: "synthetic",
    snapshotId: `synthetic-500x1500-seed-${seed}`,
    topologyHash: `topo-syn-${seed}-500-1500`,
    nodes,
    edges,
  };
}

export function buildRealMinimalSubgraph(): SubgraphPayload {
  const nodes: GraphNodeItem[] = [
    { id: "pkg/math_ops.py", label: "pkg/math_ops.py", kind: "File", file: "pkg/math_ops.py", byteStart: 0, byteEnd: 48, x: -4, y: 0, size: 7, color: "#38bdf8" },
    { id: "pkg.math_ops.add", label: "pkg.math_ops.add", kind: "Function", file: "pkg/math_ops.py", byteStart: 0, byteEnd: 48, x: -2, y: 2, size: 5.5, color: "#818cf8" },
    { id: "pkg/service.py", label: "pkg/service.py", kind: "File", file: "pkg/service.py", byteStart: 0, byteEnd: 88, x: 0, y: -3, size: 7, color: "#38bdf8" },
    { id: "pkg.service.total", label: "pkg.service.total", kind: "Function", file: "pkg/service.py", byteStart: 34, byteEnd: 88, x: 2, y: 1, size: 5.5, color: "#818cf8" },
    { id: "tests/test_service.py", label: "tests/test_service.py", kind: "File", file: "tests/test_service.py", byteStart: 0, byteEnd: 74, x: 4, y: -2, size: 7, color: "#38bdf8" },
    { id: "tests.test_service.test_total", label: "tests.test_service.test_total", kind: "Test", file: "tests/test_service.py", byteStart: 28, byteEnd: 74, x: 5, y: 3, size: 5.5, color: "#22c55e" },
  ];
  const edges: GraphEdgeItem[] = [
    { id: "e-imp-1", source: "pkg/service.py", target: "pkg/math_ops.py", relation: "IMPORTS", color: "#0369a1" },
    { id: "e-imp-2", source: "tests/test_service.py", target: "pkg/service.py", relation: "IMPORTS", color: "#0369a1" },
    { id: "e-call-1", source: "pkg.service.total", target: "pkg.math_ops.add", relation: "CALLS", color: "#475569" },
    { id: "e-call-2", source: "tests.test_service.test_total", target: "pkg.service.total", relation: "CALLS", color: "#475569" },
    { id: "e-test-1", source: "tests.test_service.test_total", target: "pkg.service.total", relation: "TESTS", color: "#22c55e" },
  ];
  return {
    source: "real",
    snapshotId: "real-minimal-baseline",
    topologyHash: "topo-real-minimal-v1",
    nodes,
    edges,
  };
}
