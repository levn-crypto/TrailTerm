import { useEffect, useRef, useState } from "react";
import { ModalDialog } from "../../app/ModalDialog";
import type { DocumentDto } from "../../bridge/commands";
import { useI18n } from "../../i18n";
import { keyOf, type Draft } from "./editorDrafts";
import { computeInlineChangeSegs } from "./sideBySideDiff";

export type DraftDialogState =
  | { kind: "manage" | "exit" }
  | { kind: "compare"; disk: DocumentDto | null; reviewed: Draft };

interface Props {
  state: DraftDialogState;
  drafts: Draft[];
  workspaceId?: string;
  saving: boolean;
  error: string;
  onClose: () => void;
  onManage: () => void;
  onOpen: (draft: Draft) => void;
  onCompare: (draft: Draft) => void;
  onDiscard: (draft: Draft, disk: DocumentDto | null) => void;
  onOverwrite: (draft: Draft, disk: DocumentDto) => void;
  onSaveAll: () => void;
  onExit: () => void;
}

function Comparison({ draft, disk }: { draft: Draft; disk: DocumentDto | null }) {
  const { t } = useI18n();
  const host = useRef<HTMLDivElement>(null);
  const diff = computeInlineChangeSegs(disk?.text ?? "", draft.text);

  useEffect(() => {
    const first = host.current?.querySelector("mark");
    if (first) {
      host.current?.querySelectorAll("pre").forEach((pre) => {
        pre.scrollTop = Math.max(0, first.offsetTop - 72);
      });
    }
  }, [draft, disk]);

  return <div className="ae-draft-diff" ref={host}>
    {[diff.left, diff.right].map((parts, index) => (
      <section key={index}>
        <strong>{index ? t("draft.mine") : t("draft.disk")}</strong>
        <pre tabIndex={0} onScroll={(event) => {
          const other = host.current?.querySelectorAll("pre")[1 - index];
          if (other && other.scrollHeight === event.currentTarget.scrollHeight) other.scrollTop = event.currentTarget.scrollTop;
        }}>{!disk && !index ? t("draft.unavailable") : parts.map(({ text, changed }, i) =>
          changed ? <mark key={i}>{text}</mark> : text)}</pre>
      </section>
    ))}
  </div>;
}

export function DraftDialog(props: Props) {
  const { t } = useI18n();
  const { state, drafts, saving, workspaceId } = props;
  const [confirm, setConfirm] = useState<"discard" | "overwrite" | "exit" | null>(null);
  useEffect(() => setConfirm(null), [state]);
  const exit = state.kind === "exit";
  const local = drafts.filter((d) => d.base.workspaceId === workspaceId);
  const review = state.kind === "compare" && drafts.includes(state.reviewed) ? state : null;

  if (review) {
    const { disk, reviewed } = review;
    const overwrite = reviewed.conflict && disk && !disk.readOnly;
    return <ModalDialog title={t("draft.compare")} className="ae-draft-modal wide" onClose={props.onClose}>
      <div className="ae-draft-content">
        <code>{reviewed.workspace.label} / {reviewed.base.relativePath}</code>
        <Comparison draft={reviewed} disk={disk} />
        {confirm ? <p role="alert">{t(confirm === "discard" ? "draft.discardWarning" : "draft.overwriteWarning")}</p>
          : <p>{t("draft.diffHint")}</p>}
        <div className="ae-draft-actions">
          {confirm ? <>
            <button className="ae-btn" disabled={saving} onClick={() => setConfirm(null)}>{t("common.cancel")}</button>
            <button className="ae-btn danger" disabled={saving} onClick={() => {
              if (confirm === "discard") props.onDiscard(reviewed, disk);
              else if (disk) props.onOverwrite(reviewed, disk);
            }}>{t(confirm === "discard" ? "draft.discard" : "draft.overwrite")}</button>
          </> : <>
            <button className="ae-btn" disabled={saving} onClick={props.onManage}>{t("draft.list")}</button>
            <button className="ae-btn danger" disabled={saving} onClick={() => setConfirm("discard")}>{t("draft.discard")}</button>
            {overwrite && <button className="ae-btn" disabled={saving} onClick={() => setConfirm("overwrite")}>{t("draft.overwrite")}</button>}
            <button className="ae-btn primary" disabled={saving} onClick={() => props.onOpen(reviewed)}>{t("draft.edit")}</button>
          </>}
        </div>
      </div>
    </ModalDialog>;
  }

  return <ModalDialog title={t(exit ? "draft.exitTitle" : "draft.list")} className="ae-draft-modal" onClose={props.onClose}>
    <div className="ae-draft-content">
      <p>{t("draft.memory")}</p>
      <ul>
        {drafts.map((item) => {
          const localFile = item.base.workspaceId === workspaceId;
          return <li key={keyOf(item.base)}>
            <button type="button" className="ae-draft-file" title={item.workspace.rootPath} disabled={saving} onClick={() => props.onOpen(item)}>
              <small>{item.workspace.label}{!localFile && ` · ${t("draft.switch")}`}</small>
              <code>{item.base.relativePath}</code>
            </button>
            {item.conflict && <span className="ae-pill amber">{t("draft.changed")}</span>}
            <button className="ae-btn" disabled={saving} onClick={() => props.onCompare(item)}>{t(localFile ? "draft.compare" : "draft.preview")}</button>
          </li>;
        })}
      </ul>
      {props.error && <p role="alert">{props.error}</p>}
      {confirm === "exit" && <p role="alert">{t("draft.exitWarning", { count: drafts.length })}</p>}
      <div className="ae-draft-actions">
        <button className="ae-btn" onClick={props.onClose}>{t("common.cancel")}</button>
        {exit && <button className="ae-btn danger" disabled={saving}
          onClick={() => confirm === "exit" ? props.onExit() : setConfirm("exit")}>
          {t(confirm === "exit" ? "draft.exitDiscard" : "draft.noSave")}
        </button>}
        {confirm !== "exit" && local.length > 0 && <button className="ae-btn primary" disabled={saving} onClick={props.onSaveAll}>
          {t(exit && local.length === drafts.length ? "draft.saveExit" : "draft.saveLocal", { count: local.length })}
        </button>}
      </div>
    </div>
  </ModalDialog>;
}
