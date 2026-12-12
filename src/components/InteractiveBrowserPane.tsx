
import { ArrowLeft, ArrowRight, Check, Copy, ExternalLink, Globe, Lock, Maximize2, Minimize2, Plus, RotateCw, X } from "lucide-react";
import { useState } from "react";
import { invoke } from "../lib/bridge";
import { useInteractiveBrowser, type InteractiveBrowserPaneProps } from "./interactiveBrowser/useInteractiveBrowser";

export type { BrowserTabInfo } from "./interactiveBrowser/useInteractiveBrowser";

export function InteractiveBrowserPane({ sessionId, agentFrame, agentBusy: agentRunning = false, expanded, onToggleExpand, onClosePane }: InteractiveBrowserPaneProps) {
  // While the agent waits for the person (a login, a CAPTCHA), the panel is theirs.
  const [resumedFrame, setResumedFrame] = useState<typeof agentFrame>(null);
  const handoff = agentRunning && agentFrame?.action === "handoff" && agentFrame !== resumedFrame;
  const agentBusy = agentRunning && !handoff;
  const resume = () => {
    setResumedFrame(agentFrame);
    void invoke("browser_interact", { request: { action: "resume", sessionId } }).catch(() => {});
  };
  const {
    L,
    active,
    url,
    omnibox,
    setOmnibox,
    setOmniboxFocused,
    tabs,
    canGoBack,
    canGoForward,
    hasFrame,
    loading,
    errorMsg,
    setErrorMsg,
    copiedUrl,
    viewportFocused,
    setViewportFocused,
    viewportRef,
    canvasRef,
    omniboxInputRef,
    callBrowser,
    handleNavigate,
    handleViewportMouseDown,
    handleViewportWheel,
    handleViewportKeyDown,
    handleViewportPaste,
    handleCopyUrl,
    isSecure,
  } = useInteractiveBrowser({ sessionId, agentFrame, agentBusy });
  return (
    <div className="embedded-browser">
      {/* Row 1: Chrome-style tab strip */}
      <div className="embedded-browser-tabbar">
        <div className="embedded-browser-tabs">
          {tabs.length > 0 ? (
            tabs.map((tab) => (
              <div
                key={tab.id}
                className={`embedded-browser-tab ${tab.active ? "active" : ""}`}
                title={tab.url || tab.title}
                onClick={() => {
                  if (!tab.active && !agentBusy) {
                    void callBrowser({ action: "switch_tab", tabId: tab.id }, { showSpinner: true });
                  }
                }}
              >
                <Globe size={12} className="embedded-browser-tab-icon" />
                <span className="truncate-text">{tab.title || L("New Tab", "Nueva pestaña")}</span>
                <button
                  type="button"
                  className="embedded-browser-tab-close"
                  disabled={agentBusy}
                  title={L("Close tab", "Cerrar pestaña")}
                  onClick={(e) => {
                    e.stopPropagation();
                    if (!agentBusy) {
                      void callBrowser({ action: "close_tab", tabId: tab.id }, { showSpinner: true });
                    }
                  }}
                >
                  <X size={12} />
                </button>
              </div>
            ))
          ) : (
            <div className="embedded-browser-tab active">
              <Globe size={12} className="embedded-browser-tab-icon" />
              <span className="truncate-text">{L("New Tab", "Inicio")}</span>
            </div>
          )}
          <button
            type="button"
            className="embedded-browser-icon-btn"
            disabled={agentBusy}
            title={L("New tab", "Nueva pestaña")}
            onClick={() => {
              if (agentBusy) return;
              setOmnibox("");
              void callBrowser({ action: "new_tab", url: "about:blank" }, { showSpinner: true });
              window.setTimeout(() => omniboxInputRef.current?.focus(), 60);
            }}
          >
            <Plus size={14} />
          </button>
        </div>
        <div className="embedded-browser-tabbar-actions">
          <button
            type="button"
            className="embedded-browser-icon-btn"
            title={expanded ? L("Restore width", "Restaurar ancho") : L("Expand browser pane", "Expandir panel del navegador")}
            onClick={onToggleExpand}
          >
            {expanded ? <Minimize2 size={14} /> : <Maximize2 size={14} />}
          </button>
          <button
            type="button"
            className="embedded-browser-icon-btn"
            title={L("Close panel", "Cerrar panel")}
            onClick={onClosePane}
          >
            <X size={14} />
          </button>
        </div>
      </div>

      {/* Row 2: Navigation + Editable Omnibox */}
      <div className="embedded-browser-navbar">
        <div className="embedded-browser-nav-btns">
          <button
            type="button"
            className="embedded-browser-icon-btn"
            disabled={!canGoBack || agentBusy}
            title={L("Back", "Atrás")}
            onClick={() => void callBrowser({ action: "back" }, { showSpinner: true })}
          >
            <ArrowLeft size={14} />
          </button>
          <button
            type="button"
            className="embedded-browser-icon-btn"
            disabled={!canGoForward || agentBusy}
            title={L("Forward", "Adelante")}
            onClick={() => void callBrowser({ action: "forward" }, { showSpinner: true })}
          >
            <ArrowRight size={14} />
          </button>
          <button
            type="button"
            className="embedded-browser-icon-btn"
            disabled={!active || agentBusy}
            title={L("Reload", "Recargar")}
            onClick={() => void callBrowser({ action: "reload" }, { showSpinner: true })}
          >
            <RotateCw size={14} className={loading ? "spin" : ""} />
          </button>
        </div>

        <form
          className="embedded-browser-omnibox"
          onSubmit={(e) => {
            e.preventDefault();
            if (!agentBusy) handleNavigate();
          }}
        >
          {isSecure ? (
            <Lock size={12} className="embedded-browser-lock secure" />
          ) : (
            <Globe size={12} className="embedded-browser-lock" />
          )}
          <input
            ref={omniboxInputRef}
            type="text"
            disabled={agentBusy}
            value={omnibox}
            placeholder={L("Enter URL or search...", "Escribe una URL o busca en la web...")}
            onFocus={(e) => {
              setOmniboxFocused(true);
              e.currentTarget.select();
            }}
            onBlur={() => setOmniboxFocused(false)}
            onChange={(e) => setOmnibox(e.target.value)}
          />
        </form>

        <div className="embedded-browser-nav-btns">
          <button
            type="button"
            className="embedded-browser-icon-btn"
            disabled={!url}
            title={copiedUrl ? L("Copied!", "¡Copiado!") : L("Copy URL", "Copiar URL")}
            onClick={handleCopyUrl}
          >
            {copiedUrl ? <Check size={14} /> : <Copy size={14} />}
          </button>
          <button
            type="button"
            className="embedded-browser-icon-btn"
            disabled={!url}
            title={L("Open in external browser", "Abrir en navegador externo")}
            onClick={() => void callBrowser({ action: "open_external", url }, { silent: true })}
          >
            <ExternalLink size={14} />
          </button>
        </div>
      </div>

      {/* Row 3: Full-bleed live interactive viewport */}
      <div
        ref={viewportRef}
        tabIndex={0}
        className={`embedded-browser-viewport ${viewportFocused ? "focused" : ""}`}
        onWheel={handleViewportWheel}
        onKeyDown={handleViewportKeyDown}
        onPaste={handleViewportPaste}
        onFocus={() => setViewportFocused(true)}
        onBlur={() => setViewportFocused(false)}
        onContextMenu={(e) => {
          if (active) e.preventDefault();
        }}
      >
        {loading && <div className="embedded-browser-progress" />}

        {errorMsg && (
          <div className="embedded-browser-toast">
            <span>{errorMsg}</span>
            <button type="button" onClick={() => setErrorMsg(null)}>
              <X size={12} />
            </button>
          </div>
        )}

        <canvas
          ref={canvasRef}
          className="embedded-browser-surface"
          style={{ display: active && hasFrame ? "block" : "none" }}
          onMouseDown={handleViewportMouseDown}
        />

        {!(active && hasFrame) && (
          <div className="embedded-browser-start">
            <Globe size={24} style={{ color: "var(--muted)", opacity: 0.55 }} />
            <span style={{ fontSize: 12.5, color: "var(--muted)" }}>
              {L("Enter a URL above to browse", "Escribe una URL arriba para navegar")}
            </span>
          </div>
        )}

        {handoff && (
          <div className="embedded-browser-handoff">
            <span>{agentFrame?.target_label || L("The agent needs you to continue in the browser.", "El agente necesita que continúes en el navegador.")}</span>
            <button type="button" onClick={resume}>
              <Check size={13} />
              {L("Done", "Listo")}
            </button>
          </div>
        )}

        {agentBusy && (
          <div
            className="embedded-browser-agent-lock"
            onMouseDown={(e) => e.preventDefault()}
            onWheel={(e) => e.stopPropagation()}
          >
            <div className="embedded-browser-agent-pill">
              <span className="embedded-browser-agent-dot" />
              <span>
                {L("Agent is controlling the browser…", "El agente está controlando el navegador…")}
              </span>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
