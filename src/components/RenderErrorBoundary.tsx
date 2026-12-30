import { Component, type ErrorInfo, type ReactNode } from "react";
import { recordDiagnostic } from "../lib/bridge";
import { TABS_STORAGE_KEY } from "../store/harnessPersistence";
import { readLocale } from "../store/uiPreferences";
import { translator } from "../translations/translate.ts";

type State = { failed: boolean };

/**
 * Last line of defence for a render crash. Without it a document the UI cannot draw (for example a
 * restored draft that uses a node kind from a newer version) leaves a blank window with no way out,
 * and because the draft is restored on every start, the next launch fails the same way.
 */
export class RenderErrorBoundary extends Component<{ children: ReactNode }, State> {
  state: State = { failed: false };

  static getDerivedStateFromError(): State {
    return { failed: true };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    recordDiagnostic("ERROR", `Render crash: ${error.message} ${info.componentStack?.split("\n")[1]?.trim() ?? ""}`);
  }

  private resetDraft = () => {
    try {
      window.localStorage.removeItem(TABS_STORAGE_KEY);
    } catch {
      /* storage unavailable: reloading is all that is left */
    }
    window.location.reload();
  };

  render() {
    if (!this.state.failed) return this.props.children;
    // Outside the hooks: the store itself may be what failed.
    const L = translator(readLocale());
    return (
      <div role="alert" style={{ padding: 32, maxWidth: 560, margin: "10vh auto", fontFamily: "system-ui, sans-serif", color: "var(--text, #ddd)" }}>
        <h1 style={{ fontSize: 20, marginBottom: 12 }}>{L("Loors could not draw this workspace")}</h1>
        <p style={{ opacity: 0.8, lineHeight: 1.5 }}>
          {L("The open workflows may use features from a newer version of Loors. Your saved workflows on disk are not touched. Discarding the unsaved draft restores a clean workspace.")}
        </p>
        <div style={{ display: "flex", gap: 8, marginTop: 20 }}>
          <button type="button" onClick={() => window.location.reload()}>{L("Try again")}</button>
          <button type="button" onClick={this.resetDraft}>{L("Discard draft and reload")}</button>
        </div>
      </div>
    );
  }
}
