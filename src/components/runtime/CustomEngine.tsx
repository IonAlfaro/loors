/** Using a llama-server binary of your own. */

import { FolderOpen } from "lucide-react";
import type { Translate } from "../../translations/translate.ts";
import type { RuntimeManager } from "./useRuntimeManager";

export function CustomEngine({ runtime, L }: { runtime: RuntimeManager; L: Translate }) {
  const {
    status,
    customPath,
    setCustomPath,
    savingCustom,
    handleBrowseCustomRuntime,
    handleSaveCustomRuntime,
    customNotice,
  } = runtime;
  return (
    <details className="runtime-advanced">
      <summary>
        <span>{L("Use my own llama-server")}</span>
        {status?.custom_binary_path && <span className="runtime-version">{L("In use")}</span>}
      </summary>
      <div className="runtime-custom-body">
        <p>{L("Use a compatible llama-server binary instead of the Loors-managed runtime.")}</p>
        <label className="cloud-field-label">
          <span>{L("Binary path")}</span>
          <input type="text" className="cloud-field-input" value={customPath}
            onChange={(event) => setCustomPath(event.target.value)}
            placeholder={L("/path/to/llama-server")} />
        </label>
        <div className="runtime-custom-actions">
          <button type="button" className="btn-secondary" disabled={savingCustom} onClick={() => void handleBrowseCustomRuntime()}>
            <FolderOpen size={14} /> {L("Browse…")}
          </button>
          <button type="button" className="btn-primary" disabled={savingCustom} onClick={() => void handleSaveCustomRuntime()}>
            {L("Apply")}
          </button>
          {status?.custom_binary_path && (
            <button type="button" className="btn-secondary" disabled={savingCustom} onClick={() => void handleSaveCustomRuntime("")}>
              {L("Use Loors runtime")}
            </button>
          )}
        </div>
        {customNotice && <p role="status">{customNotice}</p>}
      </div>
    </details>
  );
}
