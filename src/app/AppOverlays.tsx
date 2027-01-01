/** Everything that opens over the Studio: dialogs, notices and the approval of a human gate. */

import { Suspense } from "react";
import { WebAuthGate } from "../components/WebAuthGate";
import { NewHarnessLauncher } from "../components/NewHarnessLauncher";
import { X } from "lucide-react";
import { ModalBackdrop } from "../components/ModalBackdrop";
import { HumanGateModal } from "../components/HumanGateModal";
import { OperatorInbox, WorkflowIoModal, SettingsModal, ModelTuningModal } from "./appShared";
import type { StudioCtx } from "./useStudioState";
import { useGraphStore } from "../store/useGraphStore";
import { tr } from "../translations/translate.ts";
import type { MiniApps } from "./miniapps/useMiniApps";

export function AppOverlays({ ctx, miniapps }: { ctx: StudioCtx; miniapps: MiniApps }) {
  const { locale, launcherOpen, setLauncherOpen, settingsOpen, setSettingsOpen, inboxOpen, setInboxOpen, settingsTab, updateInfo, setUpdateInfo, ioOpen, setIoOpen, webAuthRequired, setWebAuthRequired, banner, setBannerText, bannerSeq, setBannerHovered, pendingHarnessClose, closeError, closingHarnessId, activeHarnessTabId, setBanner, launcherHandlers, getHarnessSnapshot, saveHarness, dismissHarnessClose, finishHarnessClose, setAppMode } = ctx;
  return (
    <>
      <Suspense fallback={null}>
      {inboxOpen && <OperatorInbox onClose={() => setInboxOpen(false)} />}
      {settingsOpen && <SettingsModal
        open={settingsOpen}
        initialTab={settingsTab}
        updateInfo={updateInfo}
        onUpdateChecked={setUpdateInfo}
        onClose={() => {
          setSettingsOpen(false);
          useGraphStore.getState().setModelPickNodeId(null);
        }}
        onNotice={(msg) => setBanner(msg)}
      />}
      {ioOpen && <WorkflowIoModal
        open={ioOpen}
        onSave={() => saveHarness(activeHarnessTabId)}
        onClose={() => setIoOpen(false)}
        onOpenWorkflow={() => {
          setIoOpen(false);
          setAppMode("harness");
          miniapps.setActive(null);
          miniapps.closeDesigner();
        }}
        onCloseWorkflow={(tabId) => {
          setIoOpen(false);
          ctx.requestHarnessClose(tabId);
        }}
        onNotice={(msg) => setBanner(msg)}
      />}
      </Suspense>
      {pendingHarnessClose && (
        <ModalBackdrop
          label={tr(locale, "Close workflow")}
          onClose={closingHarnessId ? undefined : dismissHarnessClose}
        >
          <div className="modal-card">
            <div className="modal-header">
              <strong>{tr(locale, "Unsaved changes")}</strong>
            </div>
            <div className="modal-body">
              <p>{getHarnessSnapshot(pendingHarnessClose)?.workflowName}</p>
              {closeError && <p role="alert">{closeError}</p>}
            </div>
            <div className="modal-footer harness-close-actions">
              <button type="button" className="btn-secondary" disabled={!!closingHarnessId} onClick={dismissHarnessClose}>
                {tr(locale, "Cancel")}
              </button>
              <button type="button" className="btn-secondary" disabled={!!closingHarnessId} onClick={() => void finishHarnessClose(pendingHarnessClose, false, true)}>
                {tr(locale, "Discard")}
              </button>
              <button type="button" className="btn-primary" disabled={!!closingHarnessId} onClick={() => void finishHarnessClose(pendingHarnessClose, true)}>
                {closingHarnessId
                  ? tr(locale, "Saving…")
                  : tr(locale, "Save")}
              </button>
            </div>
          </div>
        </ModalBackdrop>
      )}
      <NewHarnessLauncher open={launcherOpen} onClose={() => setLauncherOpen(false)} {...launcherHandlers} />
      <Suspense fallback={null}><ModelTuningModal /></Suspense>
      <HumanGateModal />
      <div className="app-toast-region" role="status" aria-live="polite">
        {banner && (
          <div
            key={bannerSeq}
            className="app-toast"
            onMouseEnter={() => setBannerHovered(true)}
            onMouseLeave={() => setBannerHovered(false)}
          >
            <span className="app-toast-text">{banner}</span>
            <button
              type="button"
              className="app-toast-close"
              aria-label={tr(locale, "Dismiss notice")}
              onClick={() => { setBannerHovered(false); setBannerText(null); }}
            >
              <X size={12} />
            </button>
          </div>
        )}
      </div>
      {webAuthRequired && (
        <WebAuthGate
          onAuthenticated={() => {
            setWebAuthRequired(false);
            window.location.reload();
          }}
        />
      )}
    </>
  );
}
