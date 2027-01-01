/** How much memory a model would take with the chosen options. */

import { ContextMemoryMeter } from "./ContextMemoryMeter";
import type { ModelTuningState } from "./useModelTuningState";

export function MemoryEstimate({ s }: { s: ModelTuningState }) {
  const {
    locale,
    L,
    activePath,
    runtimeMemory,
    memory,
    maxModelCtx,
    hostContextEstimate,
    weightsGb,
    estimatedKvGb,
    hasContextMeter,
    approxKvGb,
    hybridAttentionKvGb,
    recurrentReservedGb,
    totalRamGb,
    weightsPct,
    kvPct,
  } = s;
  const loaded = runtimeMemory?.modelPath === activePath ? runtimeMemory : null;
  const buffers = loaded?.buffers;
  const hasReportedBuffers = !!buffers?.weightsBytes && !!buffers.contextBytes;
  const reportedSegments = hasReportedBuffers ? [
    { name: L("Model weights"), bytes: buffers.weightsBytes, kind: "weights" },
    { name: L("Context cache"), bytes: buffers.contextBytes, kind: "kv" },
    { name: L("Compute buffers"), bytes: buffers.computeBytes, kind: "compute" },
  ].filter(({ bytes }) => bytes > 0) : [];
  const reportedTotal = reportedSegments.reduce((sum, { bytes }) => sum + bytes, 0);
  const barCapacity = Math.max(reportedTotal, (totalRamGb ?? 0) * 1073741824);

  return (
    <>
          <div className="sheet-mem">
            {hasReportedBuffers ? (
              <div className="ctx-mem" title={L("Buffers reported by llama.cpp")}>
                <div className="ctx-mem-head tabular-nums">
                  <span className="ctx-mem-total">{(reportedTotal / 1073741824).toFixed(2)} GiB</span>
                  {totalRamGb != null && (
                    <span className="ctx-mem-split">{L("of")} {totalRamGb.toFixed(0)} GiB RAM</span>
                  )}
                </div>
                <div className="ctx-mem-track" aria-hidden="true">
                  {reportedSegments.map(({ kind, bytes }) => (
                    <div key={kind} className={`vram-seg-${kind}`} style={{ width: `${bytes / barCapacity * 100}%` }} />
                  ))}
                </div>
                <div className="ctx-mem-legend tabular-nums">
                  {reportedSegments.map(({ kind, name, bytes }) => (
                    <span key={kind}><i className={`ctx-mem-dot vram-seg-${kind}`} />{name} {(bytes / 1073741824).toFixed(2)} GiB</span>
                  ))}
                </div>
              </div>
            ) : <ContextMemoryMeter s={s} />}
            {!hasContextMeter && !hasReportedBuffers && (
              <>
            <div className="sheet-mem-head tabular-nums">
              <span>{L("Estimated memory")}</span>
              <span>
                {weightsGb == null ? "—" : `${weightsGb.toFixed(2)} GiB ${L("weights")}`} ·{" "}
                {estimatedKvGb != null ? `${estimatedKvGb.toFixed(2)} GiB KV`
                  : hybridAttentionKvGb != null ? `${hybridAttentionKvGb.toFixed(2)} GiB ${L("attention KV only")}`
                  : approxKvGb != null ? `≤ ${approxKvGb.toFixed(2)} GiB KV`
                  : L("KV unknown")}
              </span>
            </div>
            <div className="vram-bar-track">
              <div className="vram-seg-weights" style={{ width: `${weightsPct}%` }} />
              <div className="vram-seg-kv" style={{ width: `${kvPct}%` }} />
            </div>
            <p className="context-hint" title={L("Excludes runtime buffers and GPU allocation limits.")}>{L("Weights and cache only, against total RAM.")}</p>
              </>
            )}
            {!hasReportedBuffers && hybridAttentionKvGb != null && (
              <p className="context-hint">{recurrentReservedGb != null
                ? L("Hybrid model: the memory bar and context estimate include attention KV and reserved base recurrent state.")
                : L("Recurrent state is excluded from this estimate.")}</p>
            )}
            {!hasReportedBuffers && memory?.recurrentBytesPerSequence != null && (
              <p className="context-hint">
                {L("Base recurrent state (F32) per sequence: ")}
                {(memory.recurrentBytesPerSequence / 1048576).toFixed(1)} MiB.
                {memory.recurrentSequenceReserve != null && recurrentReservedGb != null && (
                  <>{" "}{L("Reserved for")} {memory.recurrentSequenceReserve} {L("sequences")}: {(recurrentReservedGb * 1024).toFixed(1)} MiB.</>
                )}
                {" "}{L("Actual runtime slots and rollback snapshots may increase consumption.")}
              </p>
            )}
            {hostContextEstimate != null && (
              <p className="context-hint">
                {hostContextEstimate === 0
                  ? L("No room for the minimum KV context in the conservative host RAM budget.")
                  : L("Estimated host RAM context ceiling: ") + hostContextEstimate.toLocaleString(locale) + " " + L("tokens")}
                {" "}{L("Not a GPU limit or a guarantee of successful allocation.")}
              </p>
            )}
            {hostContextEstimate != null && maxModelCtx > hostContextEstimate && (
              <p className="context-hint" role="status">{L("Selected context exceeds the conservative host memory estimate; GPU offload or reducing context may be necessary.")}</p>
            )}
            {memory?.contextLimit != null && maxModelCtx > memory.contextLimit && (
              <p className="context-hint">{L("Selected context exceeds the model metadata limit.")}</p>
            )}
          </div>

    </>
  );
}
