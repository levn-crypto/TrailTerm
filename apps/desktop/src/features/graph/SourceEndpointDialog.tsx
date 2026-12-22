import { useEffect, useState } from "react";
import { ModalDialog } from "../../app/ModalDialog";
import { listLinkedEndpoints, listWorkspaceEndpoints, sourceRequestsAtByte, type EndpointSummaryDto } from "../../bridge/graphS24";
import { useI18n } from "../../i18n";
import { directEndpoint, endpointCandidates, sourceLocation } from "./sourceEndpoint";

export interface SourceLookup {
  workspaceId: string;
  path: string;
  baseHash: string;
  offset: number;
  text: string;
  dirty: boolean;
}

export function SourceEndpointDialog({ source, label, linked: initialLinked, hasPeers, onChoose, onClose, onSearch }: {
  hasPeers: boolean;
  source: SourceLookup;
  label: string;
  linked: boolean;
  onChoose: (endpoint: EndpointSummaryDto, all: EndpointSummaryDto[]) => void;
  onClose: () => void;
  onSearch: (query: string) => void;
}) {
  const { t } = useI18n();
  const [linked, setLinked] = useState(initialLinked);
  const [location] = useState(() => sourceLocation(source.text, source.offset));
  const [result, setResult] = useState<{ candidates: EndpointSummaryDto[]; all: EndpointSummaryDto[] }>();
  const [error, setError] = useState<"sourceApi.changed" | "sourceApi.failed">();
  useEffect(() => {
    let active = true;
    async function lookup() {
      if (source.dirty) { setError("sourceApi.changed"); return; }
      const sites = await sourceRequestsAtByte(source.workspaceId, source.path, source.baseHash, location.byteOffset);
      if (!active) return;
      const all = linked ? await listLinkedEndpoints(source.workspaceId) : await listWorkspaceEndpoints();
      if (!active) return;
      const candidates = endpointCandidates(all, sites, source.path, location, source.text);
      const direct = directEndpoint(candidates, sites, source.path);
      if (direct) onChoose(direct, all);
      else setResult({ candidates, all });
    }
    void lookup().catch(err => {
      if (active) setError(String(err) === "source_changed" ? "sourceApi.changed" : "sourceApi.failed");
    });
    return () => { active = false; };
  }, [source, linked, location]);

  return <ModalDialog title={t("sourceApi.open")} onClose={onClose} backToSource className="ae-source-api">
    <p className="mono">{source.path}</p>
    <p role="status">{t(error ?? (!result ? "sourceApi.loading" :
      result.candidates.length ? "sourceApi.choose" : "sourceApi.empty"))}</p>
    {result && <div className="ae-api-options">
      {result.candidates.map(ep => <button type="button" className="ae-btn"
        key={JSON.stringify([ep.workspacePath, ep.endpointId])} onClick={() => onChoose(ep, result.all)}>
        <strong>{ep.workspaceLabel ?? label} · {ep.httpMethod} {ep.rawPath}</strong>
        <span className="mono">{ep.relativePath} · {ep.handlerName || ep.framework}</span>
      </button>)}
    </div>}
    {result && hasPeers && !linked && <button type="button" className="ae-btn" onClick={() => {
      setResult(undefined);
      setLinked(true);
    }}>{t("sourceApi.linked")}</button>}
    {(result || error) && <button type="button" className="ae-btn" onClick={() => onSearch(location.query)}>{t("sourceApi.search")}</button>}
  </ModalDialog>;
}
