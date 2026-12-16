import { BaseEdge, type EdgeProps } from "@xyflow/react";

const STUB = 22;
const RADIUS = 10;

/** An edge that goes back to an earlier step: routed under the nodes so it does not cross them. */
export function LoopbackEdge({
  id, sourceX, sourceY, targetX, targetY, data, markerEnd, style, label, labelStyle, labelBgStyle, interactionWidth,
}: EdgeProps) {
  const laneY = Math.max(Number(data?.laneY ?? 0), sourceY + 40, targetY + 40);
  const right = sourceX + STUB;
  const left = targetX - STUB;
  const path = [
    `M ${sourceX} ${sourceY}`,
    `H ${right - RADIUS} Q ${right} ${sourceY} ${right} ${sourceY + RADIUS}`,
    `V ${laneY - RADIUS} Q ${right} ${laneY} ${right - RADIUS} ${laneY}`,
    `H ${left + RADIUS} Q ${left} ${laneY} ${left} ${laneY - RADIUS}`,
    `V ${targetY + RADIUS} Q ${left} ${targetY} ${left + RADIUS} ${targetY}`,
    `H ${targetX}`,
  ].join(" ");
  return (
    <BaseEdge
      id={id}
      path={path}
      markerEnd={markerEnd}
      style={style}
      label={label}
      labelX={(left + right) / 2}
      labelY={laneY}
      labelStyle={labelStyle}
      labelBgStyle={labelBgStyle}
      interactionWidth={interactionWidth}
    />
  );
}
