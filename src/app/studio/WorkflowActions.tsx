/** The buttons of the Studio header: save, publish, run, stop and simulate. */

import { useState } from "react";
import { Check, CloudUpload, Play, Radio, Save, Square } from "lucide-react";
import { PublishModal } from "../../components/PublishModal";
import { SimulateButton } from "../../components/SimulateButton";
import { REMOTE_SERVERS_ENABLED } from "../../lib/experimentalFeatures";
import { isTauriDesktop } from "../../lib/bridge";
import { tr } from "../../translations/translate.ts";
import type { StudioCtx } from "../useStudioState";

export function WorkflowActions({ ctx, noHarness }: { ctx: StudioCtx; noHarness: boolean }) {
  const {
    statusCluster,
    justSaved,
    locale,
    handleSaveWorkflow,
    dirty,
    isRunning,
    triggerArmed,
    handleStop,
    t,
    readiness,
    openSetupChecklist,
    nodes,
    handleRun,
  } = ctx;
  const [publishing, setPublishing] = useState(false);
  const runTitle = readiness.ready ? undefined : tr(locale, "Finish setup to run");
  const run = (testOnly = false) => {
    if (!readiness.ready) {
      openSetupChecklist();
      return;
    }
    void handleRun(undefined, testOnly);
  };
  return (
    <div className="harness-header-actions">
      {statusCluster}
      {!noHarness && (
      <button
          type="button"
          className="icon-btn harness-save-btn"
          title={justSaved ? (tr(locale, "Saved")) : (tr(locale, "Save workflow (Ctrl+S)"))}
          aria-label={tr(locale, "Save workflow")}
          onClick={() => void handleSaveWorkflow(false)}
        >
          {justSaved ? <Check size={16} className="u-success" /> : <Save size={16} />}
          {dirty && !justSaved && <span className="harness-save-dot" />}
        </button>
      )}
      {REMOTE_SERVERS_ENABLED && !noHarness && isTauriDesktop() && (
        <button
          type="button"
          className="icon-btn"
          title={tr(locale, "Publish to a server")}
          aria-label={tr(locale, "Publish to a server")}
          onClick={() => setPublishing(true)}
        >
          <CloudUpload size={16} />
        </button>
      )}
      {REMOTE_SERVERS_ENABLED && publishing && <PublishModal onClose={() => setPublishing(false)} />}
      {!noHarness && <span className="header-sep" aria-hidden="true" />}
      {noHarness ? null : isRunning || triggerArmed ? (
        <button type="button" className="btn-danger" onClick={() => void handleStop()}>
          <Square size={14} />
          <span>{t("nav.stop")}</span>
        </button>
      ) : nodes.some((node) => node.data.kind === "trigger") ? (
        <>
          <button type="button" className="btn-secondary" title={runTitle} onClick={() => run(true)}>
            <Play size={14} />
            <span>{tr(locale, "Test now")}</span>
          </button>
          <button type="button" className="btn-primary" title={runTitle} onClick={() => run()}>
            <Radio size={14} />
            <span>{tr(locale, "Activate")}</span>
          </button>
        </>
      ) : (
        <button type="button" className="btn-primary" title={runTitle} onClick={() => run()}>
          <Play size={14} />
          <span>{t("nav.run")}</span>
        </button>
      )}
      {readiness.ready && <SimulateButton disabled={isRunning} />}
    </div>
  );
}
