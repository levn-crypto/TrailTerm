import { useEffect, useId, useRef, type ReactNode } from "react";
import { useI18n } from "../i18n";

export function ModalDialog({ title, onClose, children, className, backToSource }: {
  backToSource?: boolean;
  title: string;
  onClose: () => void;
  children: ReactNode;
  className?: string;
}) {
  const { t } = useI18n();
  const dialogRef = useRef<HTMLDialogElement>(null);
  const titleId = useId();

  useEffect(() => {
    const dialog = dialogRef.current;
    dialog?.showModal();
    return () => dialog?.close();
  }, []);

  return (
    <dialog ref={dialogRef} className={`ae-modal ae-native-modal ${className ?? ""}`} aria-labelledby={titleId}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (backToSource && event.altKey && event.key === "ArrowLeft") {
          event.preventDefault();
          onClose();
        }
      }}
      onCancel={(event) => { event.preventDefault(); onClose(); }}>
      <div className="ae-modal-head">
        <strong id={titleId}>{title}</strong>
        <button type="button" className="ae-btn" onClick={onClose}>{t("common.close")}</button>
      </div>
      {children}
    </dialog>
  );
}
