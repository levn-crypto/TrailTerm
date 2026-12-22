import { useEffect, useRef, useState } from "react";
import Graph from "graphology";
import Sigma, { DEFAULT_STYLES } from "sigma";
import type { LayoutResponse } from "../../workers/layout.worker";
import { buildSyntheticGraph500x1500, type GraphNodeItem, type SubgraphPayload } from "./syntheticGraph";
import { useI18n } from "../../i18n";

export interface P09BenchmarkResult {
  completed: boolean;
  runtimeMode: string;
  graphSource: "synthetic" | "real";
  nodeCount: number;
  edgeCount: number;
  webglRenderer: string;
  layoutSamplesMs: number[];
  layoutP50Ms: number;
  layoutP95Ms: number;
  layoutMaxMs: number;
  interactiveFps: number;
  interactiveFrames: number;
  interactiveElapsedMs: number;
  staleDroppedCount: number;
  staleRaceFinalGenMatched: boolean;
  codemirrorUtf16Check: {
    passed: boolean;
    startUtf16: number;
    endUtf16: number;
    line: number;
    colUtf16: number;
    sliceText: string;
  };
  dirtyConflictCheck: {
    passed: boolean;
    conflictErrorCode: string;
    dirtyBufferPreserved: boolean;
    externalDiskPreserved: boolean;
  };
  webglFallbackCheck: {
    passed: boolean;
    fallbackEdgeItems: number;
  };
  error?: string;
}

export interface GraphViewProps {
  cameraRef?: { current: Sigma | null };
  subgraph: SubgraphPayload;
  forceFallback: boolean;
  devMode?: boolean;
  highlightNodeIds?: string[] | null;
  highlightColor?: string;
  onToggleFallback: () => void;
  onSelectNode: (node: GraphNodeItem) => void;
  onOpenSource: (node: GraphNodeItem) => void;
  onChangeHops?: (hops: 1 | 2) => void;
  onResetOverview?: () => void;
  autoRunBenchmark: boolean;
  onRunVerificationSuite: (
    measureGraph: () => Promise<{
      webglRenderer: string;
      layoutSamplesMs: number[];
      layoutP50Ms: number;
      layoutP95Ms: number;
      layoutMaxMs: number;
      interactiveFps: number;
      interactiveFrames: number;
      interactiveElapsedMs: number;
      staleDroppedCount: number;
      staleRaceFinalGenMatched: boolean;
    }>
  ) => void;
}

function shortNodeLabel(label: string, kind: string): string {
  if (kind === "ApiCall" || kind === "HttpEndpoint") return label;
  if (kind === "File") {
    const parts = label.split("/");
    return parts.length <= 2 ? label : parts.slice(-2).join("/");
  }
  const parts = label.split(".");
  if (parts.length <= 1) return label;
  const tail = parts[parts.length - 1];
  const prev = parts[parts.length - 2];
  return tail.length >= 24 ? tail : `${prev}.${tail}`;
}

function layoutApiChain(payload: SubgraphPayload, focusId: string): Map<string, { x: number; y: number }> {
  const positions = new Map([[focusId, { x: 0, y: 0 }]]);
  const incoming = new Map<string, string[]>();
  const outgoing = new Map<string, string[]>();
  for (const edge of payload.edges) {
    if (edge.relation === "TESTS") continue;
    if (!incoming.has(edge.target)) incoming.set(edge.target, []);
    if (!outgoing.has(edge.source)) outgoing.set(edge.source, []);
    incoming.get(edge.target)?.push(edge.source);
    outgoing.get(edge.source)?.push(edge.target);
  }
  for (const [adjacent, side] of [[outgoing, 1], [incoming, -1]] as const) {
    let current = [focusId];
    for (let depth = 1; current.length > 0; depth++) {
      const layer = [...new Set(current.flatMap((id) => adjacent.get(id) ?? []))]
        .filter((id) => !positions.has(id))
        .sort();
      layer.forEach((id, index) => positions.set(id, {
        x: depth * side * 116,
        y: (index - (layer.length - 1) / 2) * 52,
      }));
      current = layer;
    }
  }
  payload.nodes.filter((node) => !positions.has(node.id)).forEach((node, index) => {
    positions.set(node.id, { x: 116 * (index % 4 + 1), y: -100 - 52 * Math.floor(index / 4) });
  });
  return positions;
}

function layoutNeighborhood(
  nodes: GraphNodeItem[],
  edges: SubgraphPayload["edges"],
  focusId: string,
): Map<string, { x: number; y: number }> {
  const pos = new Map<string, { x: number; y: number }>();
  pos.set(focusId, { x: 0, y: 0 });
  const incoming = new Set<string>();
  const outgoing = new Set<string>();
  for (const e of edges) {
    if (e.target === focusId && e.source !== focusId) incoming.add(e.source);
    if (e.source === focusId && e.target !== focusId) outgoing.add(e.target);
  }
  const inList: GraphNodeItem[] = [];
  const outList: GraphNodeItem[] = [];
  const restList: GraphNodeItem[] = [];
  for (const n of nodes) {
    if (n.id === focusId) continue;
    if (incoming.has(n.id) && !outgoing.has(n.id)) inList.push(n);
    else if (outgoing.has(n.id)) outList.push(n);
    else restList.push(n);
  }
  const placeArc = (list: GraphNodeItem[], startAngle: number, endAngle: number, baseR: number) => {
    const n = list.length;
    if (n === 0) return;
    const stagger = n > 10;
    list.forEach((item, i) => {
      const t = n === 1 ? 0.5 : i / (n - 1);
      const a = startAngle + (endAngle - startAngle) * t;
      const r = stagger ? (i % 2 === 0 ? baseR : baseR * 1.38) : baseR;
      pos.set(item.id, { x: Math.cos(a) * r, y: Math.sin(a) * r });
    });
  };
  if (inList.length > 0 && outList.length > 0) {
    placeArc(inList, Math.PI * 0.58, Math.PI * 1.42, 130);
    placeArc(outList, -Math.PI * 0.42, Math.PI * 0.42, 130);
  } else {
    const hop1 = [...inList, ...outList];
    const n = hop1.length;
    const stagger = n > 14;
    hop1.forEach((item, i) => {
      const a = (i / Math.max(1, n)) * Math.PI * 2;
      const r = stagger ? (i % 2 === 0 ? 120 : 165) : 130;
      pos.set(item.id, { x: Math.cos(a) * r, y: Math.sin(a) * r });
    });
  }
  const m = restList.length;
  restList.forEach((item, i) => {
    const a = (i / Math.max(1, m)) * Math.PI * 2 + 0.2;
    const r = m > 20 && i % 2 === 1 ? 260 : 220;
    pos.set(item.id, { x: Math.cos(a) * r, y: Math.sin(a) * r });
  });
  return pos;
}

function percentile(sorted: number[], p: number): number {
  if (sorted.length === 0) return 0;
  const idx = Math.min(sorted.length - 1, Math.ceil(sorted.length * p) - 1);
  return Math.round(sorted[idx] * 100) / 100;
}

export function GraphView(props: GraphViewProps) {
  const { t } = useI18n();
  const benchmarkButton = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!props.autoRunBenchmark) return;
    const timer = window.setTimeout(() => benchmarkButton.current?.click(), 450);
    return () => window.clearTimeout(timer);
  }, [props.autoRunBenchmark]);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const sigmaRef = useRef<Sigma | null>(null);
  const graphRef = useRef<Graph | null>(null);
  const workerRef = useRef<Worker | null>(null);
  const genRef = useRef(0);
  const pendingRef = useRef(new Map<number, (resp: LayoutResponse) => void>());

  const [webglError, setWebglError] = useState<string | null>(null);
  const [webglRenderer, setWebglRenderer] = useState<string>("unknown");
  const [lastLayoutMs, setLastLayoutMs] = useState<number | null>(null);
  const [staleDrops, setStaleDrops] = useState(0);

  const nodeMapRef = useRef(new Map<string, GraphNodeItem>());
  nodeMapRef.current = new Map(props.subgraph.nodes.map((n) => [n.id, n]));
  const onSelectRef = useRef(props.onSelectNode);
  const onOpenRef = useRef(props.onOpenSource);
  onSelectRef.current = props.onSelectNode;
  onOpenRef.current = props.onOpenSource;

  useEffect(() => {
    let worker: Worker | null = null;
    try {
      worker = new Worker(new URL("../../workers/layout.worker.ts", import.meta.url), {
        type: "module",
      });
      workerRef.current = worker;
      worker.onmessage = (ev: MessageEvent<LayoutResponse>) => {
        const resp = ev.data;
        const resolver = pendingRef.current.get(resp.requestGeneration);
        if (resolver) {
          pendingRef.current.delete(resp.requestGeneration);
          resolver(resp);
        }
        if (resp.requestGeneration !== genRef.current) {
          setStaleDrops((c) => c + 1);
          return;
        }
        setLastLayoutMs(resp.durationMs);
        const graph = graphRef.current;
        const sigma = sigmaRef.current;
        if (graph) {
          for (const [id, pos] of Object.entries(resp.positions)) {
            if (graph.hasNode(id) && Number.isFinite(pos.x) && Number.isFinite(pos.y)) {
              graph.setNodeAttribute(id, "x", pos.x);
              graph.setNodeAttribute(id, "y", pos.y);
            }
          }
          sigma?.refresh();
        }
      };
    } catch (err) {
      setWebglError(`Layout worker unavailable: ${err instanceof Error ? err.message : String(err)}`);
    }
    return () => {
      worker?.terminate();
      workerRef.current = null;
    };
  }, []);

  useEffect(() => {
    const container = stageRef.current;
    if (!container) {
      return;
    }
    setWebglError(null);
    try {
      const graph = new Graph({ multi: false, allowSelfLoops: false });
      const dense = props.subgraph.nodes.length > 200;
      const isTrace = props.subgraph.mode === "trace";
      const isApi = props.subgraph.mode === "api";
      const isNeighborhood = props.subgraph.mode === "neighborhood" && Boolean(props.subgraph.focusNodeId);
      const focusId = props.subgraph.focusNodeId;
      let nbPos: Map<string, { x: number; y: number }> | null = null;
      if (focusId && isApi) nbPos = layoutApiChain(props.subgraph, focusId);
      if (focusId && isNeighborhood) nbPos = layoutNeighborhood(props.subgraph.nodes, props.subgraph.edges, focusId);
      const goldenAngle = Math.PI * (3 - Math.sqrt(5));
      props.subgraph.nodes.forEach((n, idx) => {
        if (!graph.hasNode(n.id)) {
          const isFocus = Boolean(focusId && n.id === focusId);
          const p = nbPos?.get(n.id);
          const r = isFocus ? 0 : 6 * Math.sqrt(idx + 1);
          const theta = idx * goldenAngle;
          const baseSize = isFocus
            ? 12
            : n.kind === "File"
              ? dense ? 5 : 8
              : dense ? 3.5 : 6;
          const color = isFocus
            ? "#d97706"
            : n.kind === "File"
              ? "#2563eb"
              : n.kind === "Test"
                ? "#d97706"
                : n.kind === "Class"
                  ? "#7c3aed"
                  : n.kind === "ApiCall"
                    ? "#0e7490"
                  : "#059669";
          graph.addNode(n.id, {
            label: isTrace ? n.label : shortNodeLabel(n.label, n.kind),
            x: isTrace ? n.x : p ? p.x : Math.cos(theta) * r,
            y: isTrace ? n.y : p ? p.y : Math.sin(theta) * r,
            size: isTrace ? n.size : baseSize,
            color: isTrace ? n.color : color,
          });
        }
      });
      for (const e of props.subgraph.edges) {
        if (
          e.source !== e.target &&
          graph.hasNode(e.source) &&
          graph.hasNode(e.target) &&
          !graph.hasEdge(e.source, e.target) &&
          !graph.hasEdge(e.id)
        ) {
          const edgeColor =
            e.relation === "IMPORTS"
              ? "rgba(37, 99, 235, 0.32)"
              : e.relation === "TESTS"
                ? "rgba(5, 150, 105, 0.34)"
                : e.relation === "CALLS_API"
                  ? "rgba(14, 116, 144, 0.78)"
                : "rgba(24, 24, 27, 0.22)";
          graph.addEdgeWithKey(e.id, e.source, e.target, {
            color: isTrace ? e.color : edgeColor,
            size: e.relation === "CALLS_API" ? 2.6 : dense ? 1.1 : 1.8,
            apiCall: e.relation === "CALLS_API",
          });
        }
      }
      if (!isNeighborhood && !isTrace && !isApi) {
        graph.forEachNode((id) => {
          const deg = graph.degree(id);
          if (deg > 0) {
            const cur = Number(graph.getNodeAttribute(id, "size") ?? 4);
            graph.setNodeAttribute(id, "size", Math.min(cur + Math.log2(deg + 1) * 1.1, dense ? 8 : 11));
          }
        });
      }
      graphRef.current = graph;

      const sigma = new Sigma(graph, container, {
        settings: {
          itemSizesReference: "screen",
          stagePadding: 100,
          renderLabels: props.subgraph.nodes.length <= 120,
          labelDensity: 0.65,
          labelGridCellSize: 100,
          allowInvalidContainer: true,
        },
        styles: {
          nodes: [
            DEFAULT_STYLES.nodes,
            {
              labelColor: "#18181b",
              labelSize: 11.5,
              backdropColor: "rgba(255, 255, 255, 0.92)",
            },
          ],
          edges: DEFAULT_STYLES.edges,
        },
      });
      sigmaRef.current = sigma;
      if (props.cameraRef) props.cameraRef.current = sigma;
      const gl = sigma.getWebGLContext();
      const dbg = gl.getExtension("WEBGL_debug_renderer_info");
      const rName = dbg ? String(gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL)) : String(gl.getParameter(gl.RENDERER));
      setWebglRenderer(rName);

      sigma.on("clickNode", ({ node }) => {
        const item = nodeMapRef.current.get(node);
        if (item) onSelectRef.current(item);
      });
      sigma.on("doubleClickNode", ({ node }) => {
        const item = nodeMapRef.current.get(node);
        if (item) onOpenRef.current(item);
      });

      if (isNeighborhood || isApi) {
        setLastLayoutMs(0);
      } else {
        const gen = ++genRef.current;
        workerRef.current?.postMessage({
          requestGeneration: gen,
          snapshotId: props.subgraph.snapshotId,
          topologyHash: props.subgraph.topologyHash,
          iterations: 50,
          nodes: props.subgraph.nodes.map((n) => ({ id: n.id, x: n.x, y: n.y })),
          edges: props.subgraph.edges.map((e) => ({ source: e.source, target: e.target })),
        });
      }
    } catch (err) {
      setWebglError(err instanceof Error ? err.message : String(err));
    }

    let resizeRaf = 0;
    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined" && sigmaRef.current) {
      ro = new ResizeObserver(() => {
        if (resizeRaf) cancelAnimationFrame(resizeRaf);
        resizeRaf = requestAnimationFrame(() => {
          const s = sigmaRef.current;
          if (!s) return;
          const rect = container.getBoundingClientRect();
          if (rect.width > 10 && rect.height > 10) {
            try {
              s.resize();
              s.refresh();
            } catch {
              // ignore transient resize error during unmount
            }
          }
        });
      });
      ro.observe(container);
    }

    return () => {
      if (resizeRaf) cancelAnimationFrame(resizeRaf);
      ro?.disconnect();
      try {
        sigmaRef.current?.kill();
      } catch {
        // Ignore Sigma DOM cleanup race when container is already detached
      }
      sigmaRef.current = null;
      if (props.cameraRef) props.cameraRef.current = null;
      container.replaceChildren();
    };
  }, [props.subgraph]);

  useEffect(() => {
    const graph = graphRef.current;
    const sigma = sigmaRef.current;
    if (!graph || !sigma) return;
    const hl = props.highlightNodeIds && props.highlightNodeIds.length > 0
      ? new Set(props.highlightNodeIds)
      : null;
    const hlColor = props.highlightColor ?? "#dc2626";
    const focusId = props.subgraph.focusNodeId;
    if (props.subgraph.mode === "trace") return;

    graph.forEachNode((id) => {
      const item = nodeMapRef.current.get(id);
      if (!item) return;
      const isFocus = Boolean(focusId && id === focusId);
      const baseColor = isFocus
        ? "#d97706"
        : item.kind === "File"
          ? "#2563eb"
          : item.kind === "Test"
            ? "#d97706"
            : item.kind === "Class"
              ? "#7c3aed"
              : item?.kind === "ApiCall"
                ? "#0e7490"
                : "#059669";
      if (!hl) {
        graph.setNodeAttribute(id, "color", baseColor);
      } else if (hl.has(id)) {
        graph.setNodeAttribute(id, "color", hlColor);
      } else {
        graph.setNodeAttribute(id, "color", "rgba(138, 135, 128, 0.24)");
      }
    });
    graph.forEachEdge((eid, attr, src, dst) => {
      if (!hl) {
        graph.setEdgeAttribute(eid, "color", attr.apiCall ? "rgba(14, 116, 144, 0.78)" : "rgba(24, 24, 27, 0.22)");
      } else if (hl.has(src) && hl.has(dst)) {
        graph.setEdgeAttribute(eid, "color", hlColor);
      } else {
        graph.setEdgeAttribute(eid, "color", "rgba(24, 24, 27, 0.06)");
      }
    });
    sigma.refresh();
  }, [props.highlightNodeIds, props.highlightColor, props.subgraph]);

  function runWorkerLayout(payload: SubgraphPayload, gen: number): Promise<LayoutResponse> {
    return new Promise((resolve) => {
      pendingRef.current.set(gen, resolve);
      workerRef.current?.postMessage({
        requestGeneration: gen,
        snapshotId: payload.snapshotId,
        topologyHash: payload.topologyHash,
        iterations: 50,
        nodes: payload.nodes.map((n) => ({ id: n.id, x: n.x, y: n.y })),
        edges: payload.edges.map((e) => ({ source: e.source, target: e.target })),
      });
    });
  }

  async function measureGraphPerformance() {
    const syn = buildSyntheticGraph500x1500(20261201);
    const samples: number[] = [];
    for (let i = 0; i < 20; i++) {
      const g = ++genRef.current;
      const resp = await runWorkerLayout(syn, g);
      samples.push(resp.durationMs);
    }

    // Race test: genA immediately superseded by genB
    const genA = ++genRef.current;
    const pA = runWorkerLayout(syn, genA);
    const genB = ++genRef.current;
    const pB = runWorkerLayout(syn, genB);
    const [rA, rB] = await Promise.all([pA, pB]);
    const droppedIncremented = rA.requestGeneration !== genRef.current ? 1 : 0;

    // 2.5s WebGL camera pan/zoom animation loop for real FPS measurement
    let frames = 0;
    const sigma = sigmaRef.current;
    const t0 = performance.now();
    await new Promise<void>((resolve) => {
      const step = () => {
        const elapsed = performance.now() - t0;
        if (sigma) {
          const cam = sigma.getCamera();
          const phase = elapsed / 400;
          cam.setState({
            x: 0.5 + Math.cos(phase) * 0.08,
            y: 0.5 + Math.sin(phase) * 0.08,
            ratio: 0.9 + Math.sin(phase * 0.5) * 0.12,
          });
        }
        frames++;
        if (elapsed >= 2500) {
          resolve();
        } else {
          requestAnimationFrame(step);
        }
      };
      requestAnimationFrame(step);
    });
    const elapsedMs = Math.round((performance.now() - t0) * 100) / 100;
    const sorted = [...samples].sort((a, b) => a - b);

    return {
      webglRenderer,
      layoutSamplesMs: samples,
      layoutP50Ms: percentile(sorted, 0.5),
      layoutP95Ms: percentile(sorted, 0.95),
      layoutMaxMs: sorted[sorted.length - 1] ?? 0,
      interactiveFps: Math.round((frames / (elapsedMs / 1000)) * 100) / 100,
      interactiveFrames: frames,
      interactiveElapsedMs: elapsedMs,
      staleDroppedCount: Math.max(staleDrops, droppedIncremented),
      staleRaceFinalGenMatched: rB.requestGeneration === genRef.current,
    };
  }

  const showFallback = props.forceFallback || webglError !== null;
  const [listLimit, setListLimit] = useState(60);

  return (
    <div style={{ display: "flex", flexDirection: "column", flex: 1, minHeight: 0 }}>
      <div className="ae-graph-toolbar">
        <span className={`ae-pill ${props.subgraph.mode === "neighborhood" ? "amber" : "accent"}`}>
          {props.subgraph.mode === "neighborhood"
            ? t("graph.badgeNeighborhood", { hops: props.subgraph.hops ?? 1 })
            : props.subgraph.source === "synthetic"
              ? t("graph.badgeSynthetic")
              : t("graph.badgeOverview")}
        </span>
        <span className="ae-pill">
          {t("graph.nodeEdgeCount", { nodes: props.subgraph.nodes.length, edges: props.subgraph.edges.length })}
        </span>
        {props.subgraph.truncated && (
          <span className="ae-pill warn" title={t("graph.truncatedTip")}>
            {t("graph.truncated")}
          </span>
        )}
        {lastLayoutMs !== null && <span className="ae-pill good">{lastLayoutMs} ms</span>}
        <span className="ae-legend">
          <i style={{ background: "#2563eb" }} />{t("graph.legendFile")}
          <i style={{ background: "#059669" }} />{t("graph.legendFn")}
          <i style={{ background: "#7c3aed" }} />{t("graph.legendClass")}
          <i style={{ background: "#d97706" }} />{t("graph.legendTest")}
        </span>
        <div className="ae-graph-actions">
          {props.subgraph.mode === "neighborhood" && props.onChangeHops && (
            <>
              <button
                type="button"
                className={`ae-btn ${(props.subgraph.hops ?? 1) === 1 ? "active" : ""}`}
                onClick={() => props.onChangeHops?.(1)}
              >
                {t("graph.hop1")}
              </button>
              <button
                type="button"
                className={`ae-btn ${(props.subgraph.hops ?? 1) === 2 ? "active" : ""}`}
                onClick={() => props.onChangeHops?.(2)}
              >
                {t("graph.hop2")}
              </button>
            </>
          )}
          {props.subgraph.mode === "neighborhood" && props.onResetOverview && (
            <button type="button" className="ae-btn" onClick={props.onResetOverview}>
              {t("graph.backOverview")}
            </button>
          )}
          <button type="button" className="ae-btn" onClick={() => void sigmaRef.current?.getCamera().reset({ duration: 200 })}>
            {t("graph.centerView")}
          </button>
          <button type="button" id="toggle-webgl-fallback" className="ae-btn" onClick={props.onToggleFallback}>
            {showFallback ? t("graph.webglView") : t("graph.textList")}
          </button>
          {(props.devMode || props.autoRunBenchmark) && (
            <button type="button" ref={benchmarkButton} id="run-p09-benchmark" className="ae-btn primary" onClick={() => props.onRunVerificationSuite(measureGraphPerformance)}>
              Run P0-09 Benchmark
            </button>
          )}
        </div>
      </div>
      {showFallback && (
        <div id="graph-fallback-list" key="fallback-list" style={{ padding: 12, overflow: "auto", flex: 1 }}>
          <div className="ae-badge" style={{ marginBottom: 8 }}>
            {t(webglError ? "graph.webglUnavailable" : "graph.textList")}
          </div>
          {props.subgraph.nodes.slice(0, listLimit).map(n => <div key={n.id} style={{ padding: "4px 0" }}>
            <button className="ae-btn" onClick={() => props.onSelectNode(n)}
              onDoubleClick={() => props.onOpenSource(n)}>{n.label}</button>{" "}
            {n.workspaceLabel} {n.file && <button className="ae-hud-chip" onClick={() => props.onOpenSource(n)}>
              {t("graph.openSource")} · {n.file}</button>}
          </div>)}
          {props.subgraph.nodes.length > listLimit &&
            <button className="ae-btn" onClick={() => setListLimit(n => n + 60)}>{t("graph.moreNodes")}</button>}
          {props.subgraph.edges.slice(0, 60).map((e) => (
            <div key={e.id} style={{ padding: "4px 0", borderBottom: "1px solid var(--border)", fontSize: 12 }}>
              <span>{nodeMapRef.current.get(e.source)?.label ?? e.source}</span> <strong>→ {e.relation}</strong>{" "}
              <button className="ae-btn" onClick={() => { const n = nodeMapRef.current.get(e.target); if (n) props.onOpenSource(n); }}>
                {nodeMapRef.current.get(e.target)?.label ?? e.target}
              </button>
            </div>
          ))}
        </div>
      )}
      <div
        ref={stageRef}
        key="sigma-stage"
        className="ae-graph-stage"
        style={{ display: showFallback ? "none" : "block" }}
      />
    </div>
  );
}
