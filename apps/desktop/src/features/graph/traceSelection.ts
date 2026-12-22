import type { StackTraceDto } from "../../bridge/graphS24";

export function stackIssue(text: string) {
  if (!text.trim()) return "trace.unrecognized";
  if (text.length > 131072 || new TextEncoder().encode(text).length > 131072) return "trace.tooLong";
  return null;
}

export function traceSummary(result: StackTraceDto) {
  const frames = result.frames.filter((frame): frame is typeof frame & { relativePath: string } => Boolean(frame.relativePath));
  const filtered = result.filteredExternalFrames;
  const unindexed = frames.filter(frame => !frame.nodeId || frame.nodeId.startsWith("trace:")).length;
  return {
    frames, filtered, unindexed,
    parsed: result.frames.length + filtered,
    missing: result.frames.length - frames.length,
  };
}
