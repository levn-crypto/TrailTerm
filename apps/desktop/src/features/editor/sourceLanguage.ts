export type SourceLanguage = "python" | "javascript" | "jsx" | "typescript" | "tsx" | "java";

export function sourceLanguage(path: string): SourceLanguage | undefined {
  const dot = path.lastIndexOf(".");
  if (dot < 0) return undefined;
  switch (path.slice(dot + 1)) {
    case "py": return "python";
    case "js":
    case "mjs":
    case "cjs": return "javascript";
    case "jsx": return "jsx";
    case "ts":
    case "mts":
    case "cts": return "typescript";
    case "tsx": return "tsx";
    case "java": return "java";
    default: return undefined;
  }
}

export function isGraphSourceFile(path: string): boolean {
  return sourceLanguage(path) !== undefined;
}
