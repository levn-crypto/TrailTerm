import { createContext, useContext } from "react";
import { useI18n } from "../../i18n";
import type { ImpactTarget } from "./fileImpact";

export const FileImpactContext = createContext<((target: ImpactTarget) => void) | null>(null);

export function FileImpactButton({ target, compact }: { target: ImpactTarget; compact?: boolean }) {
  const { t } = useI18n();
  const open = useContext(FileImpactContext);
  if (!open) return null;
  return (
    <button
      type="button"
      className={compact ? "ae-mini-act ae-impact-button" : "ae-hud-chip"}
      aria-label={t("fileImpact.action", { path: target.path })}
      title={t("fileImpact.title")}
      onClick={(event) => {
        event.stopPropagation();
        open(target);
      }}
    >
      {compact ? t("fileImpact.short") : t("fileImpact.title")}
    </button>
  );
}
