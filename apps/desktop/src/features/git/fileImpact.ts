import type { ImpactRadiusDto } from "../../bridge/graphS24";

export interface ImpactTarget {
  workspaceId: string;
  path: string;
  baseline: string;
  status: string;
  version?: string;
}

interface Evidence {
  workspaceId: string;
  relativePath: string;
  baseHash: string;
}

export async function inspectFile(
  target: ImpactTarget,
  query: (paths: string[], workspace: string) => Promise<ImpactRadiusDto>,
  verify: (snapshot: string, node: string) => Promise<Evidence>,
) {
  if (target.status === "D" || target.version === "deleted") return { state: "deleted" } as const;
  const impact = await query([target.path], target.workspaceId);
  const seed = impact.changedNodeIds[0];
  const mapped = impact.affectedSymbols.filter(s => s.hop === 0);
  if (!seed || !mapped.length) return { state: "unmapped" } as const;
  if (mapped.some(s => s.file !== target.path)) return { state: "stale" } as const;
  const file = await verify(impact.snapshotId, seed).catch(() => null);
  if (!file || file.workspaceId !== target.workspaceId || file.relativePath !== target.path) {
    return { state: "stale" } as const;
  }
  return {
    state: "ready", impact, mapped,
    changedSince: Boolean(target.version && target.version !== file.baseHash),
    direct: impact.affectedSymbols.filter(s => s.hop === 1),
    indirect: impact.affectedSymbols.filter(s => s.hop === 2),
  } as const;
}
