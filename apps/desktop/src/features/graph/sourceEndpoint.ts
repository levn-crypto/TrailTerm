import type { EndpointSummaryDto, RequestAtSource } from "../../bridge/graphS24";

export function sourceLocation(text: string, offset: number) {
  const start = text.lastIndexOf("\n", offset - 1) + 1;
  const end = text.indexOf("\n", offset);
  const line = text.slice(start, end < 0 ? undefined : end).trimEnd();
  const encoder = new TextEncoder();
  const startByte = encoder.encode(text.slice(0, start)).length;
  const byteOffset = startByte + encoder.encode(text.slice(start, offset)).length;
  const endByte = startByte + encoder.encode(line).length;
  const literal = line.match(/["'`](\/[\w./:{}-]+)/)?.[1];
  const query = literal && literal.length > 1 ? literal :
    line.match(/\b(?:fetch|axios|\w+Mapping)\b/)?.[0] ?? line.match(/\b\w+\b/)?.[0] ?? "";
  return { line, startByte, endByte, byteOffset, query };
}

export function endpointCandidates(
  endpoints: EndpointSummaryDto[], sites: RequestAtSource[], path: string,
  location: ReturnType<typeof sourceLocation>, text: string,
) {
  if (sites.length) {
    const matches = new Set<EndpointSummaryDto>();
    for (const site of sites) {
      const samePath = endpoints.filter(ep => ep.resolutionStatus === "resolved" && ep.normalizedPath === site.path);
      const exact = samePath.filter(ep => ep.httpMethod === site.method);
      for (const ep of exact.length ? exact : samePath.filter(ep => ep.httpMethod === "ANY")) matches.add(ep);
    }
    return [...matches];
  }

  const { line, startByte, endByte, byteOffset } = location;
  // An unresolved dynamic request inside a handler must not select its enclosing route.
  if (!line.trim() || /\b(?:fetch\s*\(|axios\s*[.(])/.test(line)) return [];
  const local = endpoints.filter(ep => !ep.isLinked && ep.relativePath === path);
  const direct = local.filter(ep => ep.startByte <= byteOffset && byteOffset < ep.endByte);
  if (direct.length) return direct;
  const sameLine = local.filter(ep => ep.startByte < endByte && ep.endByte > startByte);
  if (sameLine.length) return sameLine;
  // FastAPI/Flask annotations precede the indexed function span.
  if (/^\s*@/.test(line)) {
    const bytes = new TextEncoder().encode(text);
    return local.filter(ep => ep.startByte >= endByte && ep.startByte - endByte < 4096 &&
      new TextDecoder().decode(bytes.slice(endByte, ep.startByte)).split("\n")
        .every(part => !part.trim() || part.trim().startsWith("@")));
  }
  // Express may point at a named handler in a different file. Show only literal registration matches.
  const route = line.match(/^\s*\w+\.\s*(get|post|put|patch|delete|options|head|all)\s*\(\s*["'](\/[^"']*)["']\s*,/i);
  if (!route) return [];
  const method = route[1].toLowerCase() === "all" ? "ANY" : route[1].toUpperCase();
  return endpoints.filter(ep => !ep.isLinked && ep.framework === "express" &&
    ep.httpMethod === method && ep.rawPath === route[2]);
}

export function directEndpoint(candidates: EndpointSummaryDto[], sites: RequestAtSource[], path: string) {
  if (candidates.length !== 1 || sites.length > 1) return undefined;
  const ep = candidates[0];
  if (ep.resolutionStatus !== "resolved") return undefined;
  // A registration inferred from a literal in another file needs confirmation.
  return sites.length || ep.relativePath === path ? ep : undefined;
}
