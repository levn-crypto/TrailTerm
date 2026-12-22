// Shared by Git and the terminal dialog. Only paths and content fingerprints
// survive closing a panel. The native host bounds concurrent baselines to three.
type Marked = ReadonlyMap<string, string>;
interface Progress {
  started: number;
  marked: Marked;
}
const active = new Map<string, Progress>();
const empty: Marked = new Map();
const listeners = new Set<() => void>();

export function watchProgress(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function readProgress(workspaceId: string, started?: number): Marked {
  const entry = active.get(workspaceId);
  return entry && entry.started === started ? entry.marked : empty;
}

export function endProgress(workspaceId: string, started: number) {
  if (active.get(workspaceId)?.started !== started) return;
  active.delete(workspaceId);
  listeners.forEach(listener => listener());
}

export function toggleReviewed(workspaceId: string, started: number, path: string, version: string) {
  const marked = new Map(readProgress(workspaceId, started));
  if (marked.get(path) === version) marked.delete(path);
  else marked.set(path, version);
  active.set(workspaceId, { started, marked });
  listeners.forEach(listener => listener());
}

interface Change {
  path: string;
  prior: boolean;
  version?: string;
}

export function reviewQueue<T extends Change>(changes: T[], unknown: string[], marked: Marked) {
  const remaining = new Set(marked.keys());
  for (const path of unknown) remaining.delete(path);
  let reviewed = 0;
  let recheck = 0;
  const rows = changes.map(change => {
    remaining.delete(change.path);
    const previous = marked.get(change.path);
    const seen = !!change.version && previous === change.version;
    const changed = !!previous && !seen;
    if (seen) reviewed++;
    if (changed) recheck++;
    return { change, seen, changed };
  });
  // Previously edited files deserve a look first, without reordering on each click.
  rows.sort((a, b) => Number(b.change.prior) - Number(a.change.prior));
  return { rows, reviewed, recheck, absent: [...remaining] };
}
