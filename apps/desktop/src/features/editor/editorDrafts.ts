import type { ActiveWorkspaceDto, DocumentDto } from "../../bridge/commands";
import type { EditorView } from "@codemirror/view";

export interface EditorPosition {
  anchor: number;
  head: number;
  top: number;
  left: number;
  scroll?: ReturnType<EditorView["scrollSnapshot"]>;
}

export interface Draft {
  base: DocumentDto;
  text: string;
  workspace: ActiveWorkspaceDto;
  conflict: boolean;
}

export const MAX_DRAFTS = 12;

export function documentKey(workspaceId: string, path: string) {
  return JSON.stringify([workspaceId, path]);
}

export function keyOf(file: DocumentDto) {
  return documentKey(file.workspaceId, file.relativePath);
}

// One in-memory book per window. A read-only linked peek must never reveal a
// working copy from another workspace, even if the relative paths match.
export class EditorDrafts {
  private readonly entries = new Map<string, Draft>();
  private readonly positions = new Map<string, { value?: EditorPosition }>();
  private readonly changed: () => void;

  constructor(changed: () => void) {
    this.changed = changed;
  }

  get all() { return Array.from(this.entries.values()); }
  get size() { return this.entries.size; }
  get(key: string) { return this.entries.get(key); }
  position(key: string) { return this.positions.get(key)?.value; }

  remember(key: string, position: EditorPosition) {
    this.positionSlot(key).value = position;
  }

  // The old editor writes its final selection on unmount, after the key has moved.
  positionSlot(key: string) {
    const slot = this.positions.get(key) ?? {};
    this.positions.delete(key);
    this.positions.set(key, slot);
    if (this.positions.size > 50) {
      for (const old of this.positions.keys()) {
        if (!this.entries.has(old)) {
          this.positions.delete(old);
          break;
        }
      }
    }
    return slot;
  }

  movePositions(workspaceId: string, remap: (path: string) => string | null) {
    for (const [key, slot] of [...this.positions]) {
      const [owner, path] = JSON.parse(key) as [string, string];
      if (owner !== workspaceId) continue;
      const next = remap(path);
      if (next === path) continue;
      this.positions.delete(key);
      if (next !== null) this.positions.set(documentKey(owner, next), slot);
    }
  }

  edit(file: DocumentDto, workspace: ActiveWorkspaceDto, text: string, saving = false) {
    if (file.readOnly || file.workspaceId !== workspace.workspaceId) return;
    const key = keyOf(file);
    const previous = this.get(key);
    const base = previous?.base ?? file;
    if (text === base.text && !previous?.conflict && !saving) {
      this.discard(key);
      return;
    }
    this.entries.set(key, { base, text, workspace, conflict: previous?.conflict ?? false });
    this.changed();
  }

  discard(key: string) {
    if (this.entries.delete(key)) this.changed();
  }

  // A late disk read may report a conflict but must never replace typed text.
  observe(key: string, disk: DocumentDto | null) {
    const draft = this.get(key);
    if (!draft || (disk && keyOf(disk) !== key)) return;
    if (disk && !disk.readOnly && disk.text === draft.text) {
      this.discard(key);
      return;
    }
    const conflict = !disk || !!disk.readOnly || disk.baseHash !== draft.base.baseHash;
    if (conflict !== draft.conflict) {
      this.entries.set(key, { ...draft, conflict });
      this.changed();
    }
  }

  saved(saved: DocumentDto) {
    const key = keyOf(saved);
    const latest = this.get(key);
    if (!latest || latest.text === saved.text) {
      this.discard(key);
    } else {
      this.entries.set(key, { ...latest, base: saved, conflict: false });
      this.changed();
    }
  }
}
