import { ORTHOGONAL_ROUTING_OPTIONS } from "./routes";

/** 业务图视图（契约/数据模型/事件/反射）共用的 ELK 分层布局选项。 */
export const BUSINESS_LAYOUT_OPTIONS: Record<string, string> = {
  "elk.algorithm": "elk.layered",
  "elk.direction": "RIGHT",
  "elk.hierarchyHandling": "INCLUDE_CHILDREN",
  "elk.layered.cycleBreaking.strategy": "BFS",
  "elk.layered.crossingMinimization.strategy": "LAYER_SWEEP",
  "elk.layered.nodePlacement.strategy": "NETWORK_SIMPLEX",
  "elk.spacing.nodeNode": "42",
  "elk.layered.spacing.nodeNodeBetweenLayers": "84",
  ...ORTHOGONAL_ROUTING_OPTIONS,
};
