import Graph from "graphology";
import forceAtlas2 from "graphology-layout-forceatlas2";

export interface LayoutNodeInput {
  id: string;
  x: number;
  y: number;
}

export interface LayoutEdgeInput {
  source: string;
  target: string;
}

export interface LayoutRequest {
  requestGeneration: number;
  snapshotId: string;
  topologyHash: string;
  iterations: number;
  nodes: LayoutNodeInput[];
  edges: LayoutEdgeInput[];
}

export interface LayoutResponse {
  requestGeneration: number;
  snapshotId: string;
  topologyHash: string;
  positions: Record<string, { x: number; y: number }>;
  durationMs: number;
  iterations: number;
}

self.onmessage = (ev: MessageEvent<LayoutRequest>) => {
  const req = ev.data;
  const t0 = performance.now();
  const graph = new Graph({ multi: false, allowSelfLoops: false });
  const goldenAngle = Math.PI * (3 - Math.sqrt(5));
  req.nodes.forEach((n, idx) => {
    if (!graph.hasNode(n.id)) {
      const r = 6 * Math.sqrt(idx + 1);
      const theta = idx * goldenAngle;
      graph.addNode(n.id, {
        x: Math.cos(theta) * r,
        y: Math.sin(theta) * r,
      });
    }
  });
  for (const e of req.edges) {
    if (
      e.source !== e.target &&
      graph.hasNode(e.source) &&
      graph.hasNode(e.target) &&
      !graph.hasEdge(e.source, e.target)
    ) {
      graph.addEdge(e.source, e.target);
    }
  }

  const settings = forceAtlas2.inferSettings(graph);
  const positions = forceAtlas2(graph, {
    iterations: req.iterations,
    settings: {
      ...settings,
      barnesHutOptimize: true,
      barnesHutTheta: 0.6,
      scalingRatio: Math.max(settings.scalingRatio ?? 2, 12),
      gravity: 0.2,
      slowDown: 2,
    },
  });

  const durationMs = Math.round((performance.now() - t0) * 100) / 100;
  const resp: LayoutResponse = {
    requestGeneration: req.requestGeneration,
    snapshotId: req.snapshotId,
    topologyHash: req.topologyHash,
    positions,
    durationMs,
    iterations: req.iterations,
  };
  self.postMessage(resp);
};
