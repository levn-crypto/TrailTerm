import { useEffect, useRef, useState, type CSSProperties } from "react";
import type { LaunchedPluginPaneDto } from "../../bridge/plugins";
import { loadTerminalThemeKind, type TerminalThemeKind } from "./terminalLinks";
import { useI18n } from "../../i18n";
import { deliverPluginText, type InsertResult } from "./pluginDelivery";

const notices = {
  delivered: "plugins.injectedNotice",
  target_closed: "plugins.targetGone",
  denied: "plugins.injectDenied",
  failed: "plugins.injectFailed",
  empty: "plugins.injectEmpty",
  too_large: "plugins.injectTooLarge",
} as const;

export interface PluginPaneProps {
  pane: LaunchedPluginPaneDto;
  targetLabel: string;
  visible: boolean;
  active: boolean;
  draggingSplit: boolean;
  paneStyle?: CSSProperties;
  onActivate: () => void;
  onClose: () => void;
  onInjectTerminal: (text: string) => Promise<InsertResult>;
  onNotify: (msg: string) => void;
}

export function PluginPane(props: PluginPaneProps) {
  const { locale, t } = useI18n();
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const [reloadNonce, setReloadNonce] = useState(0);
  const [termTheme, setTermTheme] = useState<TerminalThemeKind>(() => loadTerminalThemeKind());

  const injectRef = useRef(props.onInjectTerminal);
  const notifyRef = useRef(props.onNotify);
  const tRef = useRef(t);
  injectRef.current = props.onInjectTerminal;
  notifyRef.current = props.onNotify;
  tRef.current = t;

  const hostTheme = termTheme === "dark" ? "dark" : "light";
  const hostLocale = locale.toLowerCase().startsWith("zh") ? "zh" : "en";

  function postHostState(themeVal: string, localeVal: string) {
    iframeRef.current?.contentWindow?.postMessage(
      {
        type: "trailterm:host-state",
        theme: themeVal,
        locale: localeVal,
      },
      props.pane.origin,
    );
  }

  useEffect(() => {
    const onTheme = (ev: Event) => {
      const next = ((ev as CustomEvent<TerminalThemeKind>).detail === "dark"
        ? "dark"
        : "daylight") as TerminalThemeKind;
      setTermTheme(next);
      postHostState(next === "dark" ? "dark" : "light", hostLocale);
    };
    window.addEventListener("ae-term-theme-changed", onTheme);
    return () => window.removeEventListener("ae-term-theme-changed", onTheme);
  }, [hostLocale, props.pane.origin]);

  useEffect(() => {
    postHostState(hostTheme, hostLocale);
  }, [hostTheme, hostLocale, props.pane.origin]);

  useEffect(() => {
    const onMessage = (ev: MessageEvent) => {
      if (ev.origin !== props.pane.origin) return;
      if (ev.source !== iframeRef.current?.contentWindow) return;
      const payload = ev.data as Record<string, unknown> | null;
      if (!payload || typeof payload !== "object") return;
      if (payload.bridgeToken !== props.pane.bridgeToken) return;

      if (payload.type === "trailterm:ready") {
        postHostState(hostTheme, hostLocale);
        return;
      }
      if (payload.type === "trailterm:terminal.inject") {
        const source = iframeRef.current?.contentWindow;
        const requestId = payload.requestId;
        void deliverPluginText(payload.text, props.pane.permissions.includes("terminal.inject"), injectRef.current).then(status => {
          if (!source || iframeRef.current?.contentWindow !== source) return;
          if (typeof requestId === "string" && requestId.length > 0 && requestId.length <= 128) {
            source.postMessage({
              type: "trailterm:terminal.inject.result", requestId, status, bridgeToken: props.pane.bridgeToken,
            }, props.pane.origin);
          } else {
            // Older plugins don't consume receipts.
            notifyRef.current(tRef.current(notices[status]));
          }
        });
      }
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [props.pane, hostTheme, hostLocale]);

  return (
    <div
      className={`ae-term-pane ae-plugin-pane ${props.active ? "split-active" : ""}`}
      style={props.paneStyle ?? { display: props.visible ? "flex" : "none" }}
      onMouseDown={props.onActivate}
    >
      <div className="ae-term-split-bar">
        <span className="ae-plugin-pane-title">
          <span className="ae-plugin-dot" aria-hidden="true" />
          <span className="mono ae-term-split-title" title={props.pane.pluginId}>
            {props.pane.name}
            {props.pane.permissions.includes("terminal.inject") && ` → ${props.targetLabel}`}
          </span>
        </span>
        <span className="ae-term-split-acts">
          <button
            type="button"
            className="ae-mini-act"
            title={t("common.refresh")}
            aria-label={t("common.refresh")}
            onClick={(e) => {
              e.stopPropagation();
              setReloadNonce((n) => n + 1);
            }}
          >
            <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
              <path d="M13 8a5 5 0 1 1-1.3-3.4M13 2.8v2.6h-2.6" strokeLinecap="round" strokeLinejoin="round" />
            </svg>
          </button>
          <button
            type="button"
            className="ae-mini-act"
            title={t("common.close")}
            aria-label={t("common.close")}
            onClick={(e) => {
              e.stopPropagation();
              props.onClose();
            }}
          >
            <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
              <path d="M4.5 4.5l7 7M11.5 4.5l-7 7" />
            </svg>
          </button>
        </span>
      </div>
      <iframe
        key={reloadNonce}
        ref={iframeRef}
        src={props.pane.url}
        title={props.pane.name}
        sandbox="allow-scripts allow-forms allow-same-origin"
        allow="clipboard-write"
        className="ae-plugin-iframe"
        style={props.draggingSplit ? { pointerEvents: "none" } : undefined}
        onLoad={() => postHostState(hostTheme, hostLocale)}
      />
    </div>
  );
}
