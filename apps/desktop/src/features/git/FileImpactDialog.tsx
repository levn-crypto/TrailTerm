import { lazy, Suspense, useEffect, useState } from "react";
import { ErrorBoundary } from "../../app/ErrorBoundary";
import { ModalDialog } from "../../app/ModalDialog";
import { openSnapshotDocument } from "../../bridge/commands";
import { getImpactRadius, getLinkedImpactRadius } from "../../bridge/graphS24";
import { useI18n } from "../../i18n";
import type { GraphNodeItem } from "../graph/syntheticGraph";
import { inspectFile, type ImpactTarget } from "./fileImpact";

const GraphView = lazy(async () => ({ default: (await import("../graph/GraphView")).GraphView }));

type Report = Awaited<ReturnType<typeof inspectFile>>;

export function FileImpactDialog({ target, hasPeers, initialLinked, revision, onClose, onOpenSource }: {
  target: ImpactTarget; hasPeers: boolean; initialLinked: boolean; revision: number;
  onClose: () => void; onOpenSource?: (node: GraphNodeItem) => void;
}) {
  const { t } = useI18n();
  const [linked, setLinked] = useState(initialLinked);
  const [request, setRequest] = useState({ revision });
  const [result, setResult] = useState<Report | { state: "failed" }>();
  const cross = linked && hasPeers;
  useEffect(() => {
    let active = true;
    setResult(undefined);
    void inspectFile(target, (paths, workspaceId) => cross
      ? getLinkedImpactRadius(paths, { workspaceId })
      : getImpactRadius(paths, undefined, workspaceId),
    async (snapshot, id) => (await openSnapshotDocument(snapshot, id)).document)
      .then(report => { if (active) setResult(report); })
      .catch(() => { if (active) setResult({ state: "failed" }); });
    return () => { active = false; };
  }, [target, cross, request]);

  return <ModalDialog title={t("fileImpact.title")} onClose={onClose} backToSource className="ae-file-impact">
    <div className="ae-impact-body">
      <strong className="mono">{target.path}</strong>
      <div>{target.baseline}</div>
      <div className="ae-impact-opts">
        {hasPeers && <label><input type="checkbox" checked={cross} onChange={e => {
          setLinked(e.target.checked);
          setRequest({ revision });
        }} />
          {t("fileImpact.linked")}</label>}
        {result && result.state !== "deleted" && <button type="button" className="ae-hud-chip" onClick={() => setRequest({ revision })}>
          {t("fileImpact.refresh")}</button>}
      </div>
      {request.revision !== revision && result?.state === "ready" &&
        <p role="status" className="ae-review-warning">{t("fileImpact.updated")}</p>}
      {result?.state === "ready" ? <ImpactReport result={result} linked={cross} onOpenSource={onOpenSource} /> :
        <p role="status">{t(result ? `fileImpact.${result.state}` : "fileImpact.loading")}</p>}
    </div>
    <button type="button" className="ae-btn" onClick={onClose}>{t("fileImpact.back")}</button>
  </ModalDialog>;
}

function ImpactReport({ result, linked, onOpenSource }: {
  result: Extract<Report, { state: "ready" }>; linked: boolean; onOpenSource?: (node: GraphNodeItem) => void;
}) {
  const { t } = useI18n();
  const { impact, mapped, direct, indirect } = result;
  const [graph, setGraph] = useState(false);
  const [fallback, setFallback] = useState(false);
  const [node, setNode] = useState<GraphNodeItem>();
  return <>
    {result.changedSince && <p role="alert" className="ae-review-warning">{t("fileImpact.changed")}</p>}
    <p>{t("fileImpact.scope", { snapshot: impact.snapshotId.slice(-12) })}</p>
    <button type="button" className="ae-hud-chip" aria-expanded={graph} onClick={() => setGraph(v => !v)}>
      {t(graph ? "fileImpact.hideGraph" : "fileImpact.graph")}</button>
    {graph && <ErrorBoundary label={t("graph.canvasLabel")}>
      <Suspense fallback={t("common.loading")}>
        <div className="ae-impact-map">
          <GraphView subgraph={impact.subgraph} forceFallback={fallback} onToggleFallback={() => setFallback(v => !v)}
            highlightNodeIds={impact.changedNodeIds} onSelectNode={setNode}
            onOpenSource={(item) => { setNode(item); onOpenSource?.(item); }}
            autoRunBenchmark={false} onRunVerificationSuite={() => {}} />
        </div>
        {node && <code>{node.workspaceLabel} {node.file} · {node.label}</code>}
      </Suspense>
    </ErrorBoundary>}
    {([["mapped", mapped], ["direct", direct], ["indirect", indirect]] as const).map(([key, symbols]) =>
      <details key={key} open={key === "direct" && symbols.length > 0}>
        <summary>{t(`fileImpact.${key}`)} ({symbols.length})</summary>
        {symbols.map(s => <div key={s.id}><code>{s.label}</code> · {s.file}</div>)}
      </details>)}
    {!direct.length && !indirect.length && <p>{t("fileImpact.none")}</p>}
    <details open={impact.affectedEndpoints.length > 0}>
      <summary>{t("fileImpact.routes")} ({impact.affectedEndpoints.length})</summary>
      {impact.affectedEndpoints.map(ep => <div key={ep.endpointId}><code>{ep.httpMethod} {ep.rawPath}</code> · {ep.relativePath}</div>)}
    </details>
    {linked && <details open={Boolean(impact.crossRepoCallers?.length)}>
      <summary>{t("fileImpact.requests")} ({impact.crossRepoCallers?.length ?? 0})</summary>
      {impact.crossRepoCallers?.map(c => <div key={JSON.stringify([c.workspacePath, c.relativePath, c.startByte])}>
        <strong>{c.workspaceLabel}</strong> · {c.relativePath} · <code>{c.httpMethod} {c.normalizedPath}</code>
        {!c.targetEndpointId && <> · {t("graph.apiAmbiguous")}</>}
      </div>)}
    </details>}
    <details open={impact.recommendedTests.length > 0}>
      <summary>{t("fileImpact.tests")} ({impact.recommendedTests.length})</summary>
      {impact.recommendedTests.map(path => <div key={path}><code>{path}</code></div>)}
    </details>
  </>;
}
