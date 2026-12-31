/** Inspector section of the model node. */

import { Settings } from "lucide-react";


import type { InspectorCtx } from "../nodeView";
import { tr } from "../../../translations/translate.ts";

export function LocalModelSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, openTuningModal, runtimeLabel, renderModelSelect, cfg, fieldWarning, node } = ctx;
  return (
    <>
          <>
            <div className="field">
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                <span>{L("Model for this workflow")}</span>
                <span className="runtime-mini-tag">{runtimeLabel}</span>
              </div>
              <div className="u-row-6">
                {renderModelSelect(node)}
                <button
                  type="button"
                  className="btn-secondary"
                  style={{ padding: "0 9px", flexShrink: 0 }}
                  disabled={!String(cfg.modelPath ?? "").trim()}
                  title={L("Model options (context, KV cache, compaction, GPU, temperature)")}
                  onClick={() => openTuningModal(String(cfg.modelPath ?? ""))}
                >
                  <Settings size={14} />
                </button>
              </div>
            </div>

            {fieldWarning("modelPath")}
            <div className="hw-note">
              {tr(locale, "Context size, KV cache, GPU layers, temperature, and compaction threshold are managed via the settings gear next to the model.")}
            </div>
          </>
    </>
  );
}
