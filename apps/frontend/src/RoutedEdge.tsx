import { BaseEdge, type EdgeProps } from '@xyflow/react';
import { roundedPath, routeMidpoint, type Point } from './overviewLayout.js';

/** An edge along a route computed by the overview layout. */
export function RoutedEdge({ data, markerEnd, style, label, labelStyle, labelShowBg, labelBgStyle, labelBgPadding, labelBgBorderRadius, interactionWidth }: EdgeProps) {
  const points = (data as { points: Point[] }).points;
  const mid = routeMidpoint(points);
  return (
    <BaseEdge
      path={roundedPath(points)}
      markerEnd={markerEnd}
      style={style}
      label={label}
      labelX={mid.x}
      labelY={mid.y}
      labelStyle={labelStyle}
      labelShowBg={labelShowBg}
      labelBgStyle={labelBgStyle}
      labelBgPadding={labelBgPadding}
      labelBgBorderRadius={labelBgBorderRadius}
      interactionWidth={interactionWidth}
    />
  );
}
