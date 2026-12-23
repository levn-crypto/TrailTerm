export interface DropRect {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

export interface TerminalDropZone {
  sessionId: string;
  title: string;
  rect: DropRect;
}

export type DropTarget =
  | { kind: "terminal"; sessionId: string; title: string; rect: DropRect }
  | { kind: "preview" };

export function pointInRect(x: number, y: number, rect: DropRect): boolean {
  return (
    rect.right > rect.left &&
    rect.bottom > rect.top &&
    x >= rect.left &&
    x <= rect.right &&
    y >= rect.top &&
    y <= rect.bottom
  );
}

export function resolveDropTarget(
  position: { x: number; y: number },
  dpr: number,
  zones: TerminalDropZone[],
  previewPillRect?: DropRect | null,
  modalOpen?: boolean,
): DropTarget {
  const scale = dpr > 0 ? dpr : 1;
  const x = position.x / scale;
  const y = position.y / scale;
  if (modalOpen) return { kind: "preview" };
  if (previewPillRect && pointInRect(x, y, previewPillRect)) {
    return { kind: "preview" };
  }
  const hit = zones.find((zone) => pointInRect(x, y, zone.rect));
  if (hit) {
    return {
      kind: "terminal",
      sessionId: hit.sessionId,
      title: hit.title,
      rect: hit.rect,
    };
  }
  return { kind: "preview" };
}

export function formatDroppedTerminalPaths(paths: string[]): string {
  const formatted: string[] = [];
  for (const raw of paths) {
    const clean = raw.replace(/[\x00-\x1f\x7f]/g, "").trim();
    if (!clean) continue;
    if (/[\s'"&|;()<>`$]/.test(clean)) {
      formatted.push(`'${clean.replace(/'/g, "''")}'`);
    } else {
      formatted.push(clean);
    }
  }
  return formatted.length > 0 ? `${formatted.join(" ")} ` : "";
}
