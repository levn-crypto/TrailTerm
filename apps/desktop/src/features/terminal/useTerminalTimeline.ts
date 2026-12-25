import { useEffect, useRef, useState, type RefObject } from "react";
import type { IDecoration, IMarker, Terminal } from "@xterm/xterm";
import {
  readTerminalTimeline,
  type TerminalResumeChoice,
  type TerminalResumeLookup,
  type TerminalSubmissionProof,
  type TerminalTimelineTurn,
} from "../../bridge/terminalTimeline";
import {
  findTerminalPrompt,
  codexResumeIntent,
  codexResumePickerVisible,
  isTerminalEnter,
  normalizeSubmission,
  renderedCodexPrompts,
  replayPrefix,
  terminalPromptAt,
  TerminalSubmissionInput,
} from "./terminalTimeline";

export interface TimelineEntry extends TerminalTimelineTurn {
  id: string;
  conversationId: string;
}

export interface TimelineReview {
  entry: TimelineEntry;
  mode: "terminal" | "record";
}

interface PendingSubmission extends TerminalSubmissionProof {
  at: number;
  matched: boolean;
}

interface ResumeProbe {
  sessionId?: string;
  before: Set<string>;
  startedAt: number;
  sentFingerprint?: string;
  listed: boolean;
  waitingForSelection: boolean;
}

const RETAIN_SUBMISSION_MS = 25_000;
const MAX_DIRECTORY_ENTRIES = 160;
// Short-lived evidence lets two panes in the same checkout decline an identical concurrent submission.
const recentByTerminal = new Map<string, { cwd: string; submissions: PendingSubmission[] }>();

async function hashPrompt(text: string) {
  const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return Array.from(new Uint8Array(bytes), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

export function useTerminalTimeline(
  sessionId: string,
  cwd: string,
  visible: boolean,
  terminalRef: RefObject<Terminal | null>,
) {
  const input = useRef(new TerminalSubmissionInput());
  const pending = useRef<PendingSubmission[]>([]);
  const revision = useRef<string | null>(null);
  const currentConversation = useRef<string | null>(null);
  const inFlight = useRef(false);
  const closed = useRef(false);
  const startedAt = useRef(Date.now());
  const markers = useRef(new Map<string, IMarker>());
  const locating = useRef(new Map<string, { entry: TimelineEntry; expiresAt: number }>());
  const lastLocationAttempt = useRef(0);
  const decoration = useRef<IDecoration | undefined>(undefined);
  const selectedEntry = useRef<TimelineEntry | null>(null);
  const selectedMarker = useRef<IMarker | undefined>(undefined);
  const [entries, setEntries] = useState<TimelineEntry[]>([]);
  const [review, setReview] = useState<TimelineReview | null>(null);
  const resumeProbe = useRef<ResumeProbe | null>(null);
  const [resumeChoices, setResumeChoices] = useState<TerminalResumeChoice[] | null>(null);
  const [resumeError, setResumeError] = useState(false);
  const [bindingResume, setBindingResume] = useState(false);

  useEffect(() => {
    closed.current = false;
    recentByTerminal.set(sessionId, { cwd, submissions: pending.current });
    return () => {
      closed.current = true;
      recentByTerminal.delete(sessionId);
      decoration.current?.dispose();
      for (const marker of markers.current.values()) marker.dispose();
      markers.current.clear();
      locating.current.clear();
    };
  }, [sessionId, cwd]);

  useEffect(() => {
    if (!visible) return;
    let active = true;
    async function refresh() {
      if (inFlight.current) return;
      const now = Date.now();
      const recent = pending.current.filter((proof) => now - proof.at < RETAIN_SUBMISSION_MS);
      pending.current = recent;
      recentByTerminal.set(sessionId, { cwd, submissions: recent });
      const proofs = recent.filter((proof) => !proof.matched
        && !Array.from(recentByTerminal.entries()).some(([peerId, peer]) =>
          peerId !== sessionId && peer.cwd === cwd && peer.submissions.some(
            (candidate) => candidate.digest === proof.digest && Math.abs(candidate.at - proof.at) < 4000,
          ),
        ));
      const probe = resumeProbe.current;
      if (!probe && proofs.length === 0 && revision.current === null) return;
      inFlight.current = true;
      try {
        let lookup: TerminalResumeLookup | undefined;
        const terminal = terminalRef.current;
        const canLookUp = probe && !probe.waitingForSelection && terminal && !codexResumePickerVisible(terminal);
        const rendered = canLookUp ? renderedCodexPrompts(terminal) : [];
        if (canLookUp && probe) {
          const replayed = rendered.filter((prompt) => !probe.before.has(prompt)).slice(0, 6);
          const fingerprint = replayed.join("\n");
          const listUnmatched = !probe.listed && now - probe.startedAt >= 2600;
          if (probe.sessionId || listUnmatched || fingerprint && fingerprint !== probe.sentFingerprint) {
            lookup = {
              sessionId: probe.sessionId, listUnmatched,
              replayed: await Promise.all((crypto.subtle ? replayed : []).map(async (prompt) => ({
                digest: await hashPrompt(prompt), strong: Array.from(prompt).length >= 24,
              }))),
            };
          }
        }
        if (!lookup && proofs.length === 0 && revision.current === null) return;
        const result = await readTerminalTimeline(sessionId, revision.current, proofs.map(({ digest, after, before }) => ({
          digest, after, before,
        })), lookup);
        if (!active || (lookup && resumeProbe.current !== probe)) return;
        if (result.kind === "resumeUnmatched" && lookup && probe) {
          probe.sentFingerprint = rendered.filter((prompt) => !probe.before.has(prompt)).slice(0, 6).join("\n");
          if (lookup.listUnmatched && !lookup.sessionId) {
            probe.listed = true;
            setResumeChoices(result.choices);
          }
          if (result.selected) {
            probe.sessionId = undefined;
            setBindingResume(false);
            setResumeError(true);
          }
          return;
        }
        if (result.kind !== "updated") return;
        revision.current = result.revision;
        currentConversation.current = result.conversationId;
        if (result.matchedSubmission) {
          for (const proof of proofs) proof.matched = true;
        }
        if (result.matchedResume || result.matchedSubmission && probe) {
          resumeProbe.current = null;
          setResumeChoices(null);
          setResumeError(false);
          setBindingResume(false);
          returnLive(false);
          for (const marker of markers.current.values()) marker.dispose();
          markers.current.clear();
          locating.current.clear();
        }
        const updates = result.turns.map((turn) => ({
          ...turn, id: `${result.conversationId}:${turn.turnIndex}`, conversationId: result.conversationId,
        }));
        for (const entry of updates.slice(result.matchedResume ? -24 : -8)) {
          const time = entry.timestamp ? Date.parse(entry.timestamp) : NaN;
          const replayVisible = result.matchedResume && rendered.includes(replayPrefix(entry.prompt));
          const fresh = time >= startedAt.current - 1000 && now - time < RETAIN_SUBMISSION_MS;
          if ((replayVisible || fresh) && !markers.current.has(entry.id)) {
            locating.current.set(entry.id, { entry, expiresAt: replayVisible ? now + 5000 : time + RETAIN_SUBMISSION_MS });
          }
        }
        locateRecent();
        setEntries((previous) => {
          const existing = result.matchedResume || result.matchedSubmission && probe ? [] : previous;
          const merged = new Map(existing.map((entry) => [entry.id, entry]));
          for (const entry of updates) merged.set(entry.id, entry);
          return Array.from(merged.values()).slice(-MAX_DIRECTORY_ENTRIES);
        });
      } catch {
        // The next successful read can recover from a temporarily unavailable CLI log.
      } finally {
        inFlight.current = false;
      }
    }
    void refresh();
    const timer = window.setInterval(() => void refresh(), 2000);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [sessionId, cwd, visible]);

  function observeInput(data: string) {
    const submission = input.current.input(data);
    const intent = submission ? codexResumeIntent(submission) : undefined;
    const terminal = terminalRef.current;
    if (data === "\x1b" && terminal && codexResumePickerVisible(terminal)) {
      resumeProbe.current = null;
      setResumeChoices(null);
      setResumeError(false);
      setBindingResume(false);
      return;
    }
    const choosing = terminal && (isTerminalEnter(data) || /^\x1b\[<0;\d+;\d+M$/.test(data))
      && codexResumePickerVisible(terminal);
    if (intent || choosing) {
      resumeProbe.current = {
        sessionId: intent?.sessionId, startedAt: Date.now(),
        before: new Set(terminal ? renderedCodexPrompts(terminal) : []), listed: false,
        waitingForSelection: !choosing && !intent?.immediate,
      };
      setResumeChoices(null);
      setResumeError(false);
      setBindingResume(!!intent?.sessionId);
      return;
    }
    if (!submission || !crypto.subtle || /^(?:codex|claude|agy|pi|opencode)(?:\s|$)/i.test(submission)) return;
    const prefix = Array.from(normalizeSubmission(submission)).slice(0, 180).join("");
    if (Array.from(prefix).length < 2) return;
    const at = Date.now();
    const clock = (offset: number) => new Date(at + offset).toISOString().slice(0, 19);
    void hashPrompt(prefix).then((digest) => {
      if (closed.current) return;
      const proof = { digest, at, after: clock(-2000), before: clock(15000), matched: false };
      pending.current = [...pending.current.slice(-4), proof];
      recentByTerminal.set(sessionId, { cwd, submissions: pending.current });
    }).catch(() => {});
  }

  function bindResume(sessionId: string) {
    const probe = resumeProbe.current;
    if (!probe) return;
    resumeProbe.current = { ...probe, sessionId };
    setResumeError(false);
    setBindingResume(true);
  }

  function jump(entry: TimelineEntry) {
    decoration.current?.dispose();
    locateRecent();
    const terminal = terminalRef.current;
    const marker = markers.current.get(entry.id) ?? (terminal && recoverUnmarkedTurn(terminal, entry));
    selectedEntry.current = entry;
    if (!terminal || !marker || !terminalPromptAt(terminal, marker.line, entry.prompt)) {
      selectedMarker.current = undefined;
      setReview({ entry, mode: "record" });
      return;
    }
    selectedMarker.current = marker;
    setReview({ entry, mode: "terminal" });
    terminal.scrollToLine(Math.max(0, marker.line - 2));
    const highlight = terminal.registerDecoration({
      marker, width: terminal.cols, backgroundColor: "#c0d8fa", foregroundColor: "#172b46",
    });
    decoration.current = highlight;
    if (highlight) window.setTimeout(() => highlight.dispose(), 1200);
  }

  function recoverUnmarkedTurn(terminal: Terminal, entry: TimelineEntry) {
    if (entry.conversationId !== currentConversation.current || terminal.buffer.active.type !== "normal") return;
    let earlier = -1;
    let later = terminal.buffer.active.length;
    const occupied = new Set<number>();
    for (const neighbor of entries) {
      if (neighbor.conversationId !== entry.conversationId) continue;
      const marker = markers.current.get(neighbor.id);
      if (!marker || !terminalPromptAt(terminal, marker.line, neighbor.prompt)) continue;
      occupied.add(marker.line);
      if (neighbor.turnIndex < entry.turnIndex) earlier = Math.max(earlier, marker.line);
      if (neighbor.turnIndex > entry.turnIndex) later = Math.min(later, marker.line);
    }
    const hasEarlier = earlier >= 0;
    const hasLater = later < terminal.buffer.active.length;
    if (!hasEarlier && !hasLater) return;
    if ((!hasEarlier || !hasLater) && Array.from(replayPrefix(entry.prompt)).length < 12) return;
    const marker = findTerminalPrompt(terminal, entry.prompt, occupied, { first: earlier + 1, last: later - 1 });
    if (marker) markers.current.set(entry.id, marker);
    return marker;
  }

  function locateRecent() {
    const terminal = terminalRef.current;
    if (!terminal || locating.current.size === 0) return;
    const now = Date.now();
    if (now - lastLocationAttempt.current < 500) return;
    lastLocationAttempt.current = now;
    const occupied = new Set(Array.from(markers.current.values(), (marker) => marker.line));
    for (const [id, { entry, expiresAt }] of locating.current) {
      if (now >= expiresAt) {
        locating.current.delete(id);
        continue;
      }
      const marker = findTerminalPrompt(terminal, entry.prompt, occupied);
      if (marker) {
        locating.current.delete(id);
        markers.current.set(id, marker);
        occupied.add(marker.line);
      }
    }
    while (markers.current.size > MAX_DIRECTORY_ENTRIES) {
      const first = markers.current.entries().next().value;
      if (!first) break;
      first[1].dispose();
      markers.current.delete(first[0]);
    }
  }

  function checkTerminalPosition() {
    locateRecent();
    const selected = selectedEntry.current;
    const marker = selectedMarker.current;
    const terminal = terminalRef.current;
    if (!selected || !marker || !terminal || terminalPromptAt(terminal, marker.line, selected.prompt)) return;
    decoration.current?.dispose();
    selectedMarker.current = undefined;
    setReview({ entry: selected, mode: "record" });
  }

  function returnLive(focus: boolean) {
    decoration.current?.dispose();
    selectedMarker.current = undefined;
    selectedEntry.current = null;
    setReview(null);
    const terminal = terminalRef.current;
    terminal?.scrollToBottom();
    if (focus) requestAnimationFrame(() => terminalRef.current?.focus());
  }

  return {
    entries,
    review,
    resumeChoices,
    resumeError,
    bindingResume,
    bindResume,
    jump,
    returnLive,
    observeInput,
    observePaste: (text: string) => input.current.paste(text),
    checkTerminalPosition,
  };
}
