interface RestoreScope {
  writes: string[];
  overwrites: string[];
  trash: string[];
}

// Conservatively block aliases of an unsaved draft, including Windows paths.
const pathKey = (path: string) => path.replaceAll("\\", "/").toLowerCase();

export function restoreGuard(plan: RestoreScope, drafts: string[], acknowledged: boolean) {
  const affected = [...plan.writes, ...plan.trash];
  const draftKeys = new Set(drafts.map(pathKey));
  const hasDraft = affected.some(path => draftKeys.has(pathKey(path)));
  const overwrites = new Set(plan.overwrites);
  return {
    count: affected.length,
    recreate: plan.writes.filter(path => !overwrites.has(path)),
    hasDraft,
    allowed: acknowledged && !hasDraft && affected.length > 0,
  };
}
