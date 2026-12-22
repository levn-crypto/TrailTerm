import { useEffect, useState } from "react";
import { ModalDialog } from "../../app/ModalDialog";
import { gitFunctionHistory, gitLogHistory, type FunctionHistoryDto, type FunctionHistoryLocation, type CommitEntryDto } from "../../bridge/searchGit";
import { useI18n } from "../../i18n";

export interface FunctionHistoryTarget {
  relativePath: string;
  startLine: number;
  endLine: number;
  functionName?: string;
  location?: FunctionHistoryLocation;
}

export function FunctionHistoryDialog({ target, onClose }: { target: FunctionHistoryTarget; onClose: () => void }) {
  const { t } = useI18n();
  const [history, setHistory] = useState<FunctionHistoryDto | null>(null);
  const [failed, setFailed] = useState(false);
  const [fileMode, setFileMode] = useState(false);
  const [entries, setEntries] = useState<CommitEntryDto[] | null>(null);
  const [fileError, setFileError] = useState(false);
  const { relativePath, startLine, endLine, functionName, location } = target;
  const displayedRange = history ?? target;
  useEffect(() => {
    if (!fileMode) return;
    let current = true;
    setFileError(false);
    setEntries(null);
    void gitLogHistory({ relativePath, limit: 40 }).then(
      rows => { if (current) setEntries(rows); },
      () => { if (current) setFileError(true); },
    );
    return () => { current = false; };
  }, [fileMode, relativePath]);

  useEffect(() => {
    let current = true;
    void gitFunctionHistory(relativePath, startLine, endLine, functionName, location).then((result) => {
      if (current) setHistory(result);
    }, () => {
      if (current) setFailed(true);
    });
    return () => { current = false; };
  }, [relativePath, startLine, endLine, functionName, location]);

  return (
    <ModalDialog title={t(fileMode ? "fileLog.title" : "functionHistory.title")} onClose={onClose} backToSource>
      <div className="ae-dialog-body">
        <div className="ae-function-history-range mono">
          {relativePath}{!fileMode && displayedRange.startLine > 0 && `:${displayedRange.startLine}–${displayedRange.endLine}`}
        </div>
        {fileMode ? <>
          <button className="ae-btn" onClick={() => setFileMode(false)}>← {t("functionHistory.title")}</button>
          <p>{t("fileLog.scope")}</p>
          {fileError ? <p role="alert">{t("fileLog.failed")}</p>
            : !entries ? <p role="status">{t("common.loading")}</p>
              : !entries.length ? <p>{t("fileLog.empty")}</p>
                : entries.map(entry => <div className="ae-function-commit" key={entry.hash}>
                  <div><code>{entry.shortHash}</code> {entry.subject}</div>
                  <small>{entry.author} · {new Date(entry.timestamp * 1000).toLocaleString()}</small>
                </div>)}
        </> : failed || history?.commits.length === 0 ? <>
          <p role={failed ? "alert" : "status"}>{t(failed ? "functionHistory.failed" : "functionHistory.empty")}</p>
          <button className="ae-btn" onClick={() => setFileMode(true)}>{t("fileLog.title")} →</button>
        </>
          : !history ? <p role="status">{t("functionHistory.loading")}</p>
              : history.commits.map((commit, index) => (
                <details className="ae-function-commit" key={commit.hash} open={index === 0 || undefined}>
                  <summary><code>{commit.shortHash}</code> {commit.subject}</summary>
                  <small>{commit.author} · {new Date(commit.timestamp * 1000).toLocaleString()}</small>
                  <pre>{commit.patch.split("\n").map((line, lineIndex) => (
                    <span key={lineIndex} className={line.startsWith("+") ? "ae-function-add" : line.startsWith("-") ? "ae-function-remove" : undefined}>{line}{"\n"}</span>
                  ))}</pre>
                  {commit.truncated && <small>{t("functionHistory.truncated")}</small>}
                </details>
              ))}
      </div>
    </ModalDialog>
  );
}
