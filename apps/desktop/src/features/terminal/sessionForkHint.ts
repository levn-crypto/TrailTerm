export function normalizeWorkspaceDir(raw: string): string {
  const normalized = raw
    .trim()
    .replace(/^\\\\\?\\/, "")
    .replace(/\\/g, "/")
    .replace(/\/+$/, "");
  return /^[a-z]:/i.test(normalized) ? normalized.toLowerCase() : normalized;
}

export function isClaudeCrossWorkspace(
  provider: string | undefined,
  sessionCwd: string | null | undefined,
  allowedRoots?: string[],
): boolean {
  if (provider !== "claude" || !allowedRoots || allowedRoots.length === 0) {
    return false;
  }
  if (!sessionCwd || !sessionCwd.trim()) {
    return true;
  }
  const cwdKey = normalizeWorkspaceDir(sessionCwd);
  const roots = allowedRoots.map(normalizeWorkspaceDir).filter(Boolean);
  return !roots.some((root) => cwdKey === root || cwdKey.startsWith(`${root}/`));
}
