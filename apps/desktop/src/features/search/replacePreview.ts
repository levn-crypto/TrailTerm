import type { ReplaceReportDto, SearchResultDto } from "../../bridge/searchGit";

export interface SearchRequest {
  workspaceId: string;
  tab: "text" | "symbols";
  query: string;
  pathPrefix: string;
  useRegex: boolean;
  caseSensitive: boolean;
  wholeWord: boolean;
}

export function hitKey(rel: string, byteStart: number) {
  return `${rel}:${byteStart}`;
}

export function buildPreview(
  request: SearchRequest, result: SearchResultDto, replacement: string,
  excluded: Set<string>, drafts: string[],
) {
  if (!request.workspaceId || request.tab !== "text" || !request.query || result.query !== request.query) return null;
  const protectedPaths = new Set(drafts);
  let pattern: RegExp | undefined;
  if (request.useRegex) {
    try {
      pattern = new RegExp(request.query, request.caseSensitive ? "" : "i");
    } catch {
      // The native search engine also accepts patterns unsupported by JS.
      if (replacement.includes("$")) return null;
    }
  }
  const items = [];
  const changes = new Map<string, string>();
  for (const file of result.files) {
    if (protectedPaths.has(file.relativePath)) continue;
    const replacements = [];
    for (const hit of file.hits) {
      const key = hitKey(file.relativePath, hit.byteStart);
      if (excluded.has(key)) continue;
      const newText = pattern ? hit.matchText.replace(pattern, replacement) : replacement;
      changes.set(key, newText);
      replacements.push({ byteStart: hit.byteStart, byteEnd: hit.byteEnd, expectedSlice: hit.matchText, newText });
    }
    if (replacements.length) {
      items.push({ relativePath: file.relativePath, expectedFileHash: file.fileHash, replacements });
    }
  }
  return { request, items, changes };
}

export function problemPaths(report: ReplaceReportDto) {
  return [...new Set([...report.skippedConflicts, ...report.failed].map((e) => e.relativePath).filter(Boolean))];
}

export function replaceReasonKey(reason: string) {
  if (reason.startsWith("atomic write failed")) return "search.writeFailed";
  switch (reason) {
    case "temporary file cleanup failed": return "search.tempFailed";
    case "file changed on disk since search preview": return "search.changed";
    case "replacement span mismatch or overlap": return "search.spanMismatch";
    case "file not found": return "search.missingFile";
    case "failed to read file": return "search.readFailed";
    case "workspace root invalid": return "search.rootMissing";
    case "sensitive file blocked by security policy":
    case "path outside workspace": return "search.protected";
    case "binary file rejected":
    case "file is not valid UTF-8": return "search.unsupported";
    default: return "search.fileFailed";
  }
}
