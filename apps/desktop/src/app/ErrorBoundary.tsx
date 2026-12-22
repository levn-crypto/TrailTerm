import { Component, type ErrorInfo, type ReactNode } from "react";
import { formatMessage, getSavedLocale } from "../i18n";

interface Props {
  label?: string;
  children: ReactNode;
}

interface State {
  error: string | null;
}

export class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: unknown): State {
    return { error: error instanceof Error ? `${error.name}: ${error.message}` : String(error) };
  }

  componentDidCatch(error: unknown, info: ErrorInfo) {
    console.error(`[ErrorBoundary:${this.props.label ?? "root"}]`, error, info.componentStack);
  }

  render() {
    if (this.state.error) {
      const loc = getSavedLocale();
      return (
        <div role="alert" style={{ padding: 16, margin: 12, border: "1px solid rgba(220,38,38,0.28)", borderRadius: 8, background: "var(--rose-soft)", color: "#991b1b" }}>
          <div style={{ fontWeight: 600, marginBottom: 6 }}>
            {formatMessage(loc, "error.renderTitle", { label: this.props.label ?? "root" })}
          </div>
          <pre className="mono" style={{ color: "#7f1d1d", fontSize: 11.5, marginBottom: 10, whiteSpace: "pre-wrap" }}>{this.state.error}</pre>
          <button className="ae-btn" onClick={() => this.setState({ error: null })}>
            {formatMessage(loc, "common.retry")}
          </button>
        </div>
      );
    }
    return this.props.children;
  }
}
