import { useEffect, useState } from "react";
import { getModelEndpoints, type EndpointSummaryDto, type ModelEndpointsDto } from "../../bridge/graphS24";
import { useI18n } from "../../i18n";

export function ModelEndpointLinks({ modelIdentity, onSelect }: {
  modelIdentity: string;
  onSelect: (endpoint: EndpointSummaryDto) => void;
}) {
  const { t } = useI18n();
  const [data, setData] = useState<ModelEndpointsDto | null>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    let current = true;
    void getModelEndpoints(modelIdentity).then((value) => {
      if (current) setData(value);
    }, () => {
      if (current) setFailed(true);
    });
    return () => { current = false; };
  }, [modelIdentity]);

  if (data && !data.model.framework) return null;
  return (
    <div className="ae-model-endpoints">
      {failed ? <span role="alert">{t("modelEndpoints.failed")}</span>
        : !data ? <span role="status">{t("modelEndpoints.loading")}</span>
          : data.endpoints.length === 0 ? <span>{t("modelEndpoints.empty")}</span>
            : <>
              <strong>{t("modelEndpoints.title", { count: data.endpoints.length })}</strong>
              <ul>
                {data.endpoints.map((endpoint) => (
                  <li key={endpoint.endpointId}>
                    <button className="ae-btn mono" onClick={() => onSelect(endpoint)}>
                      {endpoint.httpMethod} {endpoint.rawPath}
                    </button>
                  </li>
                ))}
              </ul>
            </>}
    </div>
  );
}
