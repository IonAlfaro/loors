import { Suspense } from "react";
import { WebAuthGate } from "../components/WebAuthGate";
import { NewHarnessLauncher } from "../components/NewHarnessLauncher";
import { X } from "lucide-react";
import { ModalBackdrop } from "../components/ModalBackdrop";
import { HumanGateModal } from "../components/HumanGateModal";
import { DownloadsDock } from "../components/DownloadsDock";
import { OperatorInbox, WorkflowIoModal, SettingsModal, ModelTuningModal } from "./appShared";
import type { StudioCtx } from "./useStudioState";

export function AppOverlays({ ctx }: { ctx: StudioCtx }) {
  const { locale, launcherOpen, setLauncherOpen, studioWelcome, settingsOpen, setSettingsOpen, inboxOpen, setInboxOpen, settingsTab, updateInfo, setUpdateInfo, ioOpen, setIoOpen, webAuthRequired, setWebAuthRequired, banner, setBannerText, bannerSeq, setBannerHovered, pendingHarnessClose, closeError, closingHarnessId, activeHarnessTabId, setBanner, launcherHandlers, getHarnessSnapshot, saveHarness, dismissHarnessClose, finishHarnessClose } = ctx;
  return (
    <>
      <Suspense fallback={null}>
      {inboxOpen && <OperatorInbox onClose={() => setInboxOpen(false)} />}
      {settingsOpen && <SettingsModal
        open={settingsOpen}
        initialTab={settingsTab}
        updateInfo={updateInfo}
        onUpdateChecked={setUpdateInfo}
        onClose={() => setSettingsOpen(false)}
        onNotice={(msg) => setBanner(msg)}
      />}
      {ioOpen && <WorkflowIoModal
        open={ioOpen}
        onSave={() => saveHarness(activeHarnessTabId)}
        onClose={() => setIoOpen(false)}
        onNotice={(msg) => setBanner(msg)}
      />}
      </Suspense>
      {pendingHarnessClose && (
        <ModalBackdrop
          label={locale === "es" ? "Cerrar flujo de trabajo" : "Close workflow"}
          onClose={closingHarnessId ? undefined : dismissHarnessClose}
        >
          <div className="modal-card">
            <div className="modal-header">
              <strong>{locale === "es" ? "Cambios sin guardar" : "Unsaved changes"}</strong>
            </div>
            <div className="modal-body">
              <p>{getHarnessSnapshot(pendingHarnessClose)?.workflowName}</p>
              {closeError && <p role="alert">{closeError}</p>}
            </div>
            <div className="modal-footer harness-close-actions">
              <button type="button" className="btn-secondary" disabled={!!closingHarnessId} onClick={dismissHarnessClose}>
                {locale === "es" ? "Cancelar" : "Cancel"}
              </button>
              <button type="button" className="btn-secondary" disabled={!!closingHarnessId} onClick={() => void finishHarnessClose(pendingHarnessClose, false, true)}>
                {locale === "es" ? "Descartar" : "Discard"}
              </button>
              <button type="button" className="btn-primary" disabled={!!closingHarnessId} onClick={() => void finishHarnessClose(pendingHarnessClose, true)}>
                {closingHarnessId
                  ? locale === "es" ? "Guardando…" : "Saving…"
                  : locale === "es" ? "Guardar" : "Save"}
              </button>
            </div>
          </div>
        </ModalBackdrop>
      )}
      <NewHarnessLauncher open={launcherOpen} welcome={studioWelcome} onClose={() => setLauncherOpen(false)} {...launcherHandlers} />
      <Suspense fallback={null}><ModelTuningModal /></Suspense>
      <HumanGateModal />
      <DownloadsDock onNotice={(msg) => setBanner(msg)} />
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
              aria-label={locale === "es" ? "Cerrar aviso" : "Dismiss notice"}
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
