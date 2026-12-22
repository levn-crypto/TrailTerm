import { useEffect, useState } from "react";
import {
  getNodeRelations,
  isTauriHost,
  type NodeRelationsDto,
  type SymbolSummaryDto,
} from "../../bridge/commands";
import type { GraphNodeItem } from "../graph/syntheticGraph";
import type { P09BenchmarkResult } from "../graph/GraphView";

function kindColor(kind: string): string {
  switch (kind) {
    case "File": return "#38bdf8";
    case "Test": return "#f59e0b";
    case "Class": return "#a78bfa";
    default: return "#34d399";
  }
}

function shortSymLabel(sym: SymbolSummaryDto): string {
  if (sym.kind === "File") {
    const parts = sym.label.split("/");
    return parts.length <= 2 ? sym.label : parts.slice(-2).join("/");
  }
  const parts = sym.label.split(".");
  return parts.length <= 2 ? sym.label : parts.slice(-2).join(".");
}

function RelationList(props: {
  title: string;
  items: SymbolSummaryDto[];
  onFocus: (id: string) => void;
  onJump: (sym: SymbolSummaryDto) => void;
}) {
  if (props.items.length === 0) return null;
  return (
    <div className="ae-rel-group">
      <div className="ae-rel-head">
        <span>{props.title}</span>
        <span className="ae-pill">{props.items.length}</span>
      </div>
      <div className="ae-rel-items">
        {props.items.map((sym) => (
          <div key={sym.id} className="ae-rel-row">
            <button
              className="ae-rel-main"
              onClick={() => props.onFocus(sym.id)}
              title={`${sym.label}\n${sym.file}`}
            >
              <span className="ae-kind-dot" style={{ background: kindColor(sym.kind) }} />
              <span className="ae-rel-label">{shortSymLabel(sym)}</span>
            </button>
            <button
              className="ae-rel-src"
              onClick={() => props.onJump(sym)}
              title={`打开 ${sym.file}`}
            >
              源码
            </button>
          </div>
        ))}
      </div>
    </div>
  );
}

export function NodeDetailsPanel(props: {
  node: GraphNodeItem | null;
  isRealGraph: boolean;
  devMode: boolean;
  benchResult: P09BenchmarkResult | null;
  onFocusNode: (id: string) => void;
  onOpenNodeSource: (node: GraphNodeItem) => void;
  onOpenSymbolSource: (sym: SymbolSummaryDto) => void;
  onOpenContext: () => void;
}) {
  const [relations, setRelations] = useState<NodeRelationsDto | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    const id = props.node?.id;
    if (!id || !props.isRealGraph || !isTauriHost()) {
      setRelations(null);
      setError("");
      return;
    }
    let active = true;
    setLoading(true);
    setError("");
    void getNodeRelations(id)
      .then((res) => { if (active) setRelations(res); })
      .catch((err) => { if (active) { setRelations(null); setError(String(err)); } })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [props.node?.id, props.isRealGraph]);

  return (
    <div className="ae-inspector">
      <div className="ae-explorer-head">
        <span className="ae-section-title">符号详情</span>
        {props.node && (
          <span className="ae-pill" style={{ color: kindColor(props.node.kind), borderColor: kindColor(props.node.kind) }}>
            {props.node.kind}
          </span>
        )}
      </div>
      {!props.node ? (
        <div className="ae-empty-card">
          <p className="ae-empty-title">未选中节点</p>
          <p className="ae-empty-sub">在语义图中单击任意节点，或在顶部搜索符号，即可查看调用方、被调用方、导入与关联测试。</p>
        </div>
      ) : (
        <div className="ae-inspector-body">
          <div className="ae-node-card">
            <div className="ae-node-name" title={props.node.label}>{props.node.label}</div>
            <div className="ae-node-meta">
              <code>{props.node.file}</code>
              <span>bytes {props.node.byteStart}..{props.node.byteEnd}</span>
            </div>
            <div className="ae-action-row">
              {props.isRealGraph && (
                <button className="ae-btn primary" onClick={() => props.onFocusNode(props.node!.id)}>
                  聚焦关系图
                </button>
              )}
              <button className="ae-btn" onClick={() => props.onOpenNodeSource(props.node!)}>
                打开源码
              </button>
              {props.isRealGraph && (
                <button className="ae-btn" onClick={props.onOpenContext}>
                  构建 Context
                </button>
              )}
            </div>
          </div>

          {loading && <div className="ae-empty-hint">正在查询调用与依赖关系…</div>}
          {error && <div role="alert" className="ae-error-inline">{error}</div>}
          {relations && (
            <div className="ae-relations">
              <RelationList title="调用方 · Callers" items={relations.callers} onFocus={props.onFocusNode} onJump={props.onOpenSymbolSource} />
              <RelationList title="被调用方 · Callees" items={relations.callees} onFocus={props.onFocusNode} onJump={props.onOpenSymbolSource} />
              <RelationList title="模块导入 · Imports" items={relations.imports} onFocus={props.onFocusNode} onJump={props.onOpenSymbolSource} />
              <RelationList title="被导入 · Imported By" items={relations.importedBy} onFocus={props.onFocusNode} onJump={props.onOpenSymbolSource} />
              <RelationList title="关联测试 · Tests" items={relations.tests} onFocus={props.onFocusNode} onJump={props.onOpenSymbolSource} />
              <RelationList title="引用 · References" items={relations.references} onFocus={props.onFocusNode} onJump={props.onOpenSymbolSource} />
              <RelationList title="文件内符号" items={relations.fileSymbols} onFocus={props.onFocusNode} onJump={props.onOpenSymbolSource} />
              {relations.callers.length === 0 &&
                relations.callees.length === 0 &&
                relations.imports.length === 0 &&
                relations.importedBy.length === 0 &&
                relations.tests.length === 0 &&
                relations.fileSymbols.length === 0 && (
                  <div className="ae-empty-hint">当前静态快照中暂无关联边（可能为入口点或动态调用）。</div>
                )}
            </div>
          )}

          {props.devMode && (
            <details style={{ marginTop: 10 }}>
              <summary className="ae-empty-hint" style={{ cursor: "pointer" }}>原始节点 JSON</summary>
              <pre className="ae-pre">{JSON.stringify(props.node, null, 2)}</pre>
            </details>
          )}
        </div>
      )}

      {props.devMode && (
        <div style={{ marginTop: 12 }}>
          <div className="ae-section-title" style={{ marginBottom: 6 }}>P0-09 Telemetry</div>
          <pre id="p09-benchmark-json" className="ae-pre">
            {props.benchResult ? JSON.stringify(props.benchResult, null, 2) : '{"completed":false}'}
          </pre>
        </div>
      )}
    </div>
  );
}
