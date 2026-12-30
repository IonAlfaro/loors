/** What the selected node did in the last run. */

import { getPortLabel } from "../nodePorts";
import type { InspectorCtx } from "./nodeView";

export function LastExecution({
  ctx,
  executionResult,
}: {
  ctx: InspectorCtx;
  executionResult: NonNullable<InspectorCtx["executionResult"]>;
}) {
  const { node, createsDocument, readsDocument, L, selectedPort, locale, valuePort } = ctx;
  return (
    <details className="inspector-disclosure inspector-execution" open={node.data.kind === "data_transform" || createsDocument || readsDocument || undefined}>
      <summary>{L("Last execution")}</summary>
      <dl>
        <dt>{L("Status")}</dt>
        <dd>{executionResult.status === "success" ? L("Step completed")
          : executionResult.status === "paused" ? L("Limit reached")
          : L("Interrupted")}</dd>
        <dt>{L("Run##noun")}</dt><dd><code>{executionResult.run_id}</code></dd>
        <dt>{L("Iteration")}</dt><dd>{executionResult.iteration}</dd>
        <dt>{L("Step in run")}</dt><dd>{executionResult.step}</dd>
        {selectedPort && <>
          <dt>{L("Selected output")}</dt>
          <dd>{getPortLabel(selectedPort, locale, node.data.kind)}</dd>
        </>}
      </dl>
      {valuePort && executionResult.value_preview !== null && (
        <div className="inspector-execution-value">
          <strong>{createsDocument ? L("Output path")
            : readsDocument ? L("Extracted text")
            : node.data.kind === "data_transform" ? L("Transformed JSON")
            : getPortLabel(valuePort, locale, node.data.kind)}</strong>
          <pre>{executionResult.value_preview || L("Empty value")}</pre>
          {executionResult.value_truncated && <small>{L("Preview shortened")}</small>}
        </div>
      )}
    </details>
  );
}
