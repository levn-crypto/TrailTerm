import { useEffect, useState } from "react";
import {
  type ContextPreviewDto,
  type SavedSnapshotDiffDto,
  draftContext,
  getContextStatus,
  getSavedSnapshotDiff,
  reviewContext,
  sendContext,
} from "../bridge/commands";
import { useI18n } from "../i18n";

export function ContextPanel({ snapshot, node }: { snapshot: string; node: string }) {
  const { t } = useI18n();
  const [preview, setPreview] = useState<ContextPreviewDto | null>(null);
  const [pending, setPending] = useState(false);
  const [diff, setDiff] = useState<SavedSnapshotDiffDto | null>(null);
  const [error, setError] = useState("");
  const storageKey = `ae:context:${snapshot}:${node}`;
  useEffect(() => {
    let active = true;
    const saved = sessionStorage.getItem(storageKey);
    if (saved) {
      setPending(true);
      void (async () => {
        try {
          const key = JSON.parse(saved) as { id: string; hash: string };
          const result = await getContextStatus(key.id, key.hash);
          if (active) setPreview(result);
        } catch (err) {
          if (active) setError(String(err));
        } finally {
          if (active) setPending(false);
        }
      })();
    }
    return () => { active = false; };
  }, [storageKey]);

  async function act(command: "draft_context" | "review_context" | "send_context" | "context_status") {
    setError("");
    setPending(true);
    try {
      const next = command === "draft_context"
        ? await draftContext(snapshot, node)
        : command === "review_context"
          ? await reviewContext(preview!.id, preview!.hash)
          : command === "send_context"
            ? await sendContext(preview!.id, preview!.hash)
            : await getContextStatus(preview!.id, preview!.hash);
      setPreview(next);
      sessionStorage.setItem(storageKey, JSON.stringify({ id: next.id, hash: next.hash }));
    } catch (err) {
      setError(String(err));
      if (preview) {
        try { setPreview(await getContextStatus(preview.id, preview.hash)); }
        catch { /* Keep the reviewed preview if the store is temporarily unavailable. */ }
      }
    } finally { setPending(false); }
  }

  return <section aria-label={t("tools.contextTitle")} style={{ padding: 6 }}>
    <p>{t("ctx.destination")}</p>
    <p>{t("ctx.selectedSnapshot")} <code>{snapshot.slice(7, 19)}</code></p>
    {!preview && <button className="ae-btn" disabled={pending} onClick={() => void act("draft_context")}>{t("ctx.previewBtn")}</button>}
    {preview && <>
      <pre className="ae-pre" style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>{preview.payload}</pre>
      <p>Revision {preview.revision} · {preview.hash}</p>
      <p role="status">{preview.state}{preview.receipt && ` · ${preview.receipt}`}{preview.turnStatus && ` · Turn ${preview.turnStatus}`}</p>
      {preview.state === "DRAFT" && <button className="ae-btn" disabled={pending} onClick={() => void act("review_context")}>{t("ctx.approveBtn")}</button>}
      {["REVIEWED", "PREPARED"].includes(preview.state) && <button className="ae-btn" disabled={pending} onClick={() => void act("send_context")}>{t("ctx.sendBtn")}</button>}
      {["UNKNOWN", "DISPATCHING"].includes(preview.state) && <button className="ae-btn" disabled={pending} onClick={() => void act("context_status")}>{t("ctx.checkReceipt")}</button>}
    </>}
    <button className="ae-btn" style={{ marginLeft: 6 }} disabled={pending} onClick={async () => {
      setPending(true);
      setError("");
      try { setDiff(await getSavedSnapshotDiff(snapshot, node)); }
      catch (err) { setDiff(null); setError(String(err)); }
      finally { setPending(false); }
    }}>{t("ctx.compareDiff")}</button>
    {diff && (diff.added.length || diff.removed.length ? <pre className="ae-pre">{[
      `Line ${diff.line}\n`, ...diff.removed.map(line => "-" + line), ...diff.added.map(line => "+" + line)
    ].join("")}</pre> : <p>{t("ctx.matchesSnapshot")}</p>)}
    {pending && <p role="status">{t("ctx.working")}</p>}
    {error && <p role="alert">{error}</p>}
  </section>;
}
