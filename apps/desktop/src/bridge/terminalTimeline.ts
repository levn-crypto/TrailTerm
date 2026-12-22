import { invoke } from "@tauri-apps/api/core";
import type { CliSessionTurnDto } from "./sessions";

export interface TerminalSubmissionProof {
  digest: string;
  after: string;
  before: string;
}

export type TerminalTimelineTurn = Omit<CliSessionTurnDto, "rawLineEnd">;

export interface TerminalResumeChoice {
  sessionId: string;
  title: string;
  lastActiveSecs: number;
}

export interface TerminalResumeLookup {
  sessionId?: string;
  replayed: { digest: string; strong: boolean }[];
  listUnmatched: boolean;
}

export type TerminalTimelineResponse =
  | { kind: "unavailable" | "unchanged" }
  | { kind: "resumeUnmatched"; choices: TerminalResumeChoice[]; selected: boolean }
  | {
    kind: "updated";
    conversationId: string;
    revision: string;
    turns: TerminalTimelineTurn[];
    matchedSubmission?: boolean;
    matchedResume?: boolean;
  };

export async function readTerminalTimeline(
  sessionId: string,
  knownRevision: string | null,
  submissions: TerminalSubmissionProof[],
  resume?: TerminalResumeLookup,
): Promise<TerminalTimelineResponse> {
  return invoke("terminal_timeline_cmd", { sessionId, knownRevision, submissions, resume: resume ?? null });
}
