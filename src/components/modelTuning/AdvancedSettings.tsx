/** The advanced load options: cache types, sampling, memory and threads. */

import { ChevronDown, ChevronRight } from "lucide-react";
import { KV_TYPES, type ModelTuningState } from "./useModelTuningState";

export function AdvancedSettings({ s }: { s: ModelTuningState }) {
  const {
    L,
    profile,
    advancedOpen,
    setAdvancedOpen,
    mmprojFiles,
    projectorGroups,
    patch,
  } = s;
  return (
    <>
          {/* Collapsible Advanced Section */}
          <button
            type="button"
            className="sheet-advanced-toggle"
            aria-expanded={advancedOpen}
            onClick={() => setAdvancedOpen((v) => !v)}
          >
            {advancedOpen ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
            <span>{L("Advanced")}</span>
          </button>

          {advancedOpen && (
            <div className="sheet-advanced-grid">
              <label className="sheet-field">
                <span>{L("KV cache K")}</span>
                <select value={profile.cacheTypeK} onChange={(e) => patch({ cacheTypeK: e.target.value })}>
                  {KV_TYPES.map((k) => <option key={k} value={k}>{k.toUpperCase()}</option>)}
                </select>
              </label>
              <label className="sheet-field">
                <span>{L("KV cache V")}</span>
                <select value={profile.cacheTypeV} onChange={(e) => patch({ cacheTypeV: e.target.value })}>
                  {KV_TYPES.map((k) => <option key={k} value={k}>{k.toUpperCase()}</option>)}
                </select>
              </label>
              <label className="sheet-field">
                <span>{L("Max output tokens")}</span>
                <input
                  type="number"
                  step="512"
                  min="256"
                  value={profile.maxTokens}
                  onChange={(e) => patch({ maxTokens: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field">
                <span>Top-P</span>
                <input
                  type="number"
                  step="0.02"
                  min="0"
                  max="1"
                  value={profile.topP}
                  onChange={(e) => patch({ topP: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field">
                <span>Min-P</span>
                <input
                  type="number"
                  step="0.01"
                  min="0"
                  max="1"
                  value={profile.minP}
                  onChange={(e) => patch({ minP: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field">
                <span>{L("Repeat penalty")}</span>
                <input
                  type="number"
                  step="0.02"
                  min="0.8"
                  max="2"
                  value={profile.repeatPenalty}
                  onChange={(e) => patch({ repeatPenalty: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field">
                <span>Batch (-b)</span>
                <input
                  type="number"
                  step="128"
                  min="128"
                  value={profile.batchSize}
                  onChange={(e) => patch({ batchSize: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field">
                <span>Micro-batch (-ub)</span>
                <input
                  type="number"
                  step="64"
                  min="64"
                  value={profile.ubatchSize}
                  onChange={(e) => patch({ ubatchSize: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field">
                <span>{L("Free GPU memory to keep, GiB (0 = auto)")}</span>
                <input
                  type="number"
                  step="0.5"
                  min="0"
                  value={(profile.gpuMarginMb ?? 0) / 1024}
                  onChange={(e) => patch({ gpuMarginMb: Math.max(0, Math.round(Number(e.target.value) * 1024)) })}
                />
                <small>{L("Only with automatic GPU layers. Raise it if the desktop stutters or crashes while a model runs.")}</small>
              </label>
              <label className="sheet-field">
                <span>{L("CPU threads (-t)")}</span>
                <input
                  type="number"
                  min="0"
                  value={profile.threads}
                  onChange={(e) => patch({ threads: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field">
                <span>{L("Seed (-1 = random)")}</span>
                <input
                  type="number"
                  step="1"
                  value={profile.seed}
                  onChange={(e) => patch({ seed: Number(e.target.value) })}
                />
              </label>
              <label className="sheet-field sheet-span-2">
                <span>{L("Vision projector (mmproj)")}</span>
                <select
                  value={profile.mmprojPath}
                  onChange={(e) => patch({ mmprojPath: e.target.value })}
                >
                  <option value="">{L("Automatic (the one downloaded with the model)")}</option>
                  <option value="none">{L("None (no image input)")}</option>
                  {profile.mmprojPath && profile.mmprojPath !== "none" && !mmprojFiles.some((m) => m.path === profile.mmprojPath) && (
                    <option value={profile.mmprojPath}>{L("Saved projector (not discovered)")}: {profile.mmprojPath}</option>
                  )}
                  {projectorGroups.nearby.length > 0 && (
                    <optgroup label={L("Same folder — candidates")}>
                      {projectorGroups.nearby.map((m) => <option key={m.path} value={m.path}>{m.name} ({m.size_mb} MB)</option>)}
                    </optgroup>
                  )}
                  {projectorGroups.other.length > 0 && (
                    <optgroup label={L("Other folders — verify compatibility")}>
                      {projectorGroups.other.map((m) => <option key={m.path} value={m.path}>{m.name} ({m.size_mb} MB) — {m.path}</option>)}
                    </optgroup>
                  )}
                </select>
              </label>
              <label className="sheet-field sheet-span-2">
                <span>{L("Additional CLI flags")}</span>
                <input
                  type="text"
                  placeholder="--rope-scaling linear"
                  value={profile.extraArgs}
                  onChange={(e) => patch({ extraArgs: e.target.value })}
                />
                <small>{L("Only RoPE and YaRN tuning flags are accepted here. Use the dedicated controls for runtime options.")}</small>
              </label>
              <label className="check-inline">
                <input
                  type="checkbox"
                  checked={profile.mlock}
                  onChange={(e) => patch({ mlock: e.target.checked })}
                />
                <span>{L("Lock in RAM (--mlock)")}</span>
              </label>
              <label className="check-inline">
                <input
                  type="checkbox"
                  checked={profile.noMmap}
                  onChange={(e) => patch({ noMmap: e.target.checked })}
                />
                <span>{L("Disable mmap (--no-mmap)")}</span>
              </label>
              <label className="check-inline">
                <input
                  type="checkbox"
                  checked={!!profile.disableMtp}
                  onChange={(e) => patch({ disableMtp: e.target.checked })}
                />
                <span>{L("Disable MTP speculative decoding (otherwise automatic when the model supports it)")}</span>
              </label>
            </div>
          )}
    </>
  );
}
