import { useRef } from "react";
import type { ActiveWorkspaceDto } from "../../bridge/commands";
import { useI18n } from "../../i18n";

export interface TerminalStageProps {
  workspace: ActiveWorkspaceDto | null;
  fileCount: number;
  gitChangedCount: number;
  terminalDraft: string;
  recentLogs: { time: string; tag: string; text: string }[];
  onChangeDraft: (val: string) => void;
  onSubmitDraft: () => void;
  onPureTerminal: () => void;
  onOpenDrawer: (kind: "files" | "search") => void;
  onOpenGraph: () => void;
  onOpenToolsModal: (kind: "tests" | "context") => void;
}

export function TerminalStagePlaceholder(props: TerminalStageProps) {
  const { t } = useI18n();
  const inputRef = useRef<HTMLInputElement | null>(null);

  return (
    <main className="ae-cli-stage">
      <div className="ae-cli-head">
        <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0, overflow: "hidden" }}>
          <span className="ae-cli-tab">
            <i style={{ width: 6, height: 6, borderRadius: 99, background: "var(--green)" }} />
            pwsh #1
          </span>
          <span className="ae-pill" style={{ fontSize: 10.5, overflow: "hidden", textOverflow: "ellipsis" }}>{t("term.placeholderSlot")}</span>
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 4, flexShrink: 0 }}>
          <button className="ae-btn" style={{ padding: "3px 8px", fontSize: 11 }} onClick={() => props.onOpenToolsModal("tests")}>
            {t("term.testsBtn")}
          </button>
          <button className="ae-btn" style={{ padding: "3px 8px", fontSize: 11 }} onClick={() => props.onOpenToolsModal("context")}>
            {t("term.contextBtn")}
          </button>
          <button className="ae-btn" style={{ padding: "3px 8px", fontSize: 11 }} onClick={props.onPureTerminal} title={t("term.pureTip")}>
            {t("term.pureBtn")}
          </button>
        </div>
      </div>

      <div className="ae-scroll" style={{ flex: 1, padding: "16px 16px", display: "flex", flexDirection: "column", gap: 14, minWidth: 0 }}>
        <div style={{ padding: "11px 13px", borderRadius: 10, background: "var(--paper)", border: "1px solid var(--line)", display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, flexWrap: "wrap" }}>
          <div style={{ display: "flex", flexDirection: "column", gap: 3, minWidth: 0, flex: 1 }}>
            <div className="mono" style={{ fontSize: 12, fontWeight: 600, color: "var(--ink-0)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
              {props.workspace?.label ?? "workspace"}{" "}
              <span style={{ color: "var(--ink-2)", fontWeight: 400 }}>· {props.workspace?.rootPath ?? ""}</span>
            </div>
            <div style={{ fontSize: 11.5, color: "var(--ink-1)", lineHeight: 1.45 }}>
              本地语义索引就绪 · {props.fileCount} 个受控文件 · {props.gitChangedCount} 处未提交改动 · ae-proxy (D-11)
            </div>
          </div>
          <span className="ae-pill good mono" style={{ flexShrink: 0 }}>READY</span>
        </div>

        <div style={{ display: "flex", flexDirection: "column", gap: 8, fontFamily: "var(--font-mono)", fontSize: 12 }}>
          {props.recentLogs.length === 0 ? (
            <div style={{ color: "var(--ink-2)", lineHeight: 1.8 }}>
              <div>❯ 按 <kbd className="ae-kbd">1</kbd> 打开项目文件树 · <kbd className="ae-kbd">2</kbd> 搜索符号 · <kbd className="ae-kbd">3</kbd> 查看 Git Diff · <kbd className="ae-kbd">4</kbd> 展开/收起代码星图</div>
              <div>❯ 在源码窗按 <kbd className="ae-kbd">Ctrl+Click</kbd> / <kbd className="ae-kbd">F12</kbd> 免 LSP 跳定义 · <kbd className="ae-kbd">Alt+←/→</kbd> 往返 · <kbd className="ae-kbd">Ctrl+L</kbd> 注入选中代码行</div>
            </div>
          ) : (
            props.recentLogs.map((item, idx) => (
              <div key={idx} style={{ display: "flex", alignItems: "baseline", gap: 8, padding: "6px 10px", borderRadius: 7, background: "var(--paper)", border: "1px solid var(--line)" }}>
                <span style={{ fontSize: 10.5, color: "var(--ink-2)", flexShrink: 0 }}>{item.time}</span>
                <span className="ae-pill accent" style={{ fontSize: 10 }}>{item.tag}</span>
                <span style={{ color: "var(--ink-0)", wordBreak: "break-word" }}>{item.text}</span>
              </div>
            ))
          )}
        </div>
      </div>

      <div style={{ padding: "0 14px 14px", flexShrink: 0, minWidth: 0 }}>
        <div style={{ borderRadius: 12, background: "var(--surface)", border: "1px solid var(--line-strong)", boxShadow: "var(--shadow-md)", padding: "8px 10px", display: "flex", flexDirection: "column", gap: 8, minWidth: 0 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
            <span className="mono" style={{ color: "var(--blue)", fontWeight: 700, fontSize: 12, flexShrink: 0 }}>PS&gt;</span>
            <input
              ref={inputRef}
              value={props.terminalDraft}
              onChange={(e) => props.onChangeDraft(e.target.value)}
              onKeyDown={(e) => { if (e.key === "Enter") props.onSubmitDraft(); }}
              placeholder={t("term.placeholderInput")}
              style={{ flex: 1, minWidth: 0, width: 0, border: 0, outline: "none", background: "transparent", fontFamily: "var(--font-mono)", fontSize: 12 }}
            />
            <button className="ae-btn primary" style={{ flexShrink: 0 }} onClick={props.onSubmitDraft}>{t("term.placeholderSubmit")}</button>
          </div>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 6, fontSize: 11, color: "var(--ink-2)" }}>
            <div style={{ display: "flex", gap: 4, flexWrap: "wrap" }}>
              <button className="ae-btn" style={{ padding: "2px 7px", fontSize: 10.5 }} onClick={() => props.onOpenDrawer("files")}>{t("nav.files")} (1)</button>
              <button className="ae-btn" style={{ padding: "2px 7px", fontSize: 10.5 }} onClick={() => props.onOpenDrawer("search")}>{t("nav.search")} (2)</button>
              <button className="ae-btn" style={{ padding: "2px 7px", fontSize: 10.5 }} onClick={props.onOpenGraph}>{t("nav.graph")} (3)</button>
            </div>
            <span className="mono" style={{ whiteSpace: "nowrap", fontSize: 10.5 }}>Daylight v4.1 · D-11 Safe</span>
          </div>
        </div>
      </div>
    </main>
  );
}
