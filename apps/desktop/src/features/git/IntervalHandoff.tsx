import { useRef, useState } from "react";
import { redactIntervalHandoff, workspaceTestEvidence } from "../../bridge/commands";
import { useI18n, type Locale } from "../../i18n";
import { formatIntervalHandoff, type HandoffInput } from "./formatIntervalHandoff";

type ReviewMarks = ReadonlyMap<string, string>;

export function IntervalHandoff({ workspaceId, reviewMarks, input }: {
  workspaceId: string;
  reviewMarks: ReviewMarks;
  input: Omit<HandoffInput, "evidence">;
}) {
  const { t, locale } = useI18n();
  const [preview, setPreview] = useState<{ markdown: string; marks: ReviewMarks; locale: Locale }>();
  const [preparing, setPreparing] = useState(false);
  const [copying, setCopying] = useState(false);
  const [error, setError] = useState(false);
  const [feedback, setFeedback] = useState<{ preview: NonNullable<typeof preview>; copied: boolean }>();
  const source = useRef<HTMLTextAreaElement>(null);
  const packet = preview?.marks === reviewMarks && preview.locale === locale ? preview : undefined;

  async function generate() {
    if (preparing || packet) return;
    setPreparing(true);
    setError(false);
    setFeedback(undefined);
    try {
      const evidence = await workspaceTestEvidence(workspaceId, false).catch(() => undefined);
      const markdown = await redactIntervalHandoff(workspaceId, formatIntervalHandoff({ ...input, evidence }, t));
      setPreview({ markdown, marks: reviewMarks, locale });
    } catch {
      setError(true);
    } finally {
      setPreparing(false);
    }
  }

  async function copy() {
    if (!packet || copying) return;
    const field = source.current;
    setCopying(true);
    setFeedback(undefined);
    try {
      await navigator.clipboard.writeText(packet.markdown);
      setFeedback({ preview: packet, copied: true });
    } catch {
      if (source.current === field && field?.value === packet.markdown) {
        field.focus({ preventScroll: true });
        field.select();
      }
      setFeedback({ preview: packet, copied: false });
    } finally {
      setCopying(false);
    }
  }

  return <div className="ae-interval-handoff">
    {!packet && <button type="button" className="ae-hud-chip" disabled={preparing} onClick={() => void generate()}>
      {t(preparing ? "common.loading" : "interval.handoffGenerate")}
    </button>}
    {error && <small role="alert">{t("interval.handoffFailed")}</small>}
    {packet && <>
      <div className="ae-interval-heading">
        <button type="button" className="ae-btn primary" disabled={copying} onClick={() => void copy()}>
          {t(copying ? "common.loading" : "interval.handoffCopy")}
        </button>
        <button type="button" className="ae-hud-chip" onClick={() => setPreview(undefined)}>{t("common.close")}</button>
      </div>
      <textarea ref={source} className="ae-input mono" readOnly rows={7} value={packet.markdown}
        aria-label={t("interval.handoffTitle")} />
      {feedback && feedback.preview === packet &&
        <small role="status">{t(feedback.copied ? "sess.copiedToast" : "sess.copySelected")}</small>}
    </>}
  </div>;
}
