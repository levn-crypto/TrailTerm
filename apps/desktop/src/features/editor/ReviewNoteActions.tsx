import { useI18n } from "../../i18n";
import type { LiveTerminalTarget } from "../terminal/TerminalStage";

export function ReviewNoteActions({
  count, terminals, targetId, sending, onChoose, onSend, onClear,
}: {
  count: number;
  terminals: LiveTerminalTarget[];
  targetId?: string;
  sending: boolean;
  onChoose: (id: string) => void;
  onSend: () => void;
  onClear: () => void;
}) {
  const { t } = useI18n();
  return <div className="ae-review-actions">
    <select className="ae-input" aria-label={t("review.terminalTarget")} value={targetId ?? ""}
      disabled={!terminals.length || sending} onChange={event => onChoose(event.target.value)}>
      <option value="" disabled>{t(terminals.length ? "review.chooseTerminal" : "review.noTerminal")}</option>
      {terminals.map(term => <option key={term.sessionId} value={term.sessionId}>
        {term.title} · {term.dirLabel}
      </option>)}
    </select>
    <button type="button" className="ae-btn primary" disabled={!targetId || sending} onClick={onSend}>
      {sending ? t("review.checking") : t("review.sendToTerminal", { count })}
    </button>
    <button type="button" className="ae-btn" disabled={sending} onClick={onClear}>{t("review.clearAll")}</button>
    <small>{t("review.retained")}</small>
  </div>;
}
