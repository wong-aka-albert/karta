/**
 * 视图 10 的 ELK 布局输入（纯函数）。
 *
 * 本文件包含:
 * - [`REFLEXION_LAYOUT_OPTIONS`] —layered RIGHT + 正交路由;
 * - [`clusterLinks`]/[`reflexionLinks`] —把 core 投影的边解析成可布局的端点；
 * - [`clusterLayoutGraph`]/[`reflexionLayoutGraph`] —两种模式的 ELK 根图。
 *
 * 口径:
 * - 图里只画**真实边**：聚类模式用 `ClusterEdge`，反射模式用 `ReflexionEdge`；
 *   `Absent` 规则单独画灰虚线（规则允许但代码里没有），不从缺边补造依赖;
 * - 端点必须真实存在于节点集合里，否则丢弃该边（不画悬空线）;
 * - 「未归档文件」是一个独立节点，只显示计数，不伪造它属于哪个模块。
 */

import type { ElkNode } from "elkjs/lib/elk-api";
import type { ClusterNode, ClusterView, ReflexionView } from "../api/types";
import { BUSINESS_LAYOUT_OPTIONS } from "./businessGraph";
import {
  UNMAPPED_NODE_ID,
  moduleNodeId,
} from "../shared/reflexionShared";

export const REFLEXION_LAYOUT_OPTIONS: Record<string, string> = {
  ...BUSINESS_LAYOUT_OPTIONS,
  "elk.spacing.nodeNode": "34",
  "elk.layered.spacing.nodeNodeBetweenLayers": "116",
};

/**
 * 聚类卡片尺寸：`height` 是**头部基准**（kicker/标题/指标/内聚条/路径），不含文件列表。
 *
 * 卡片是 `height: 100%; overflow: hidden`，所以节点高度必须覆盖真实行数——
 * 写死一个高度会把列表最后一行裁掉。
 */
export const CLUSTER_NODE_SIZE = { width: 270, height: 108 } as const;
/** 文件列表最多渲染的行数（core 的 `files_shown` 已截断，这里只做视觉兜底）。 */
export const CLUSTER_FILE_ROWS = 4;
/** 每行文件占的高度：9.5px 等宽 + 行高 1.5 + 上下边框 + 列表 gap（实测 20.5，取 21 留余量）。 */
export const CLUSTER_FILE_ROW_HEIGHT = 21;

/** 聚类卡片实际尺寸：头部基准 + 真实文件行数。 */
export function clusterNodeSize(
  cluster: Pick<ClusterNode, "files">,
): { width: number; height: number } {
  const rows = Math.min(cluster.files.length, CLUSTER_FILE_ROWS);
  return {
    width: CLUSTER_NODE_SIZE.width,
    height: CLUSTER_NODE_SIZE.height + rows * CLUSTER_FILE_ROW_HEIGHT,
  };
}

export const MODULE_NODE_SIZE = { width: 236, height: 108 } as const;
/** 未归档卡片头部基准（kicker/标题/说明），不含文件列表。 */
export const UNMAPPED_NODE_SIZE = { width: 236, height: 79 } as const;
export const UNMAPPED_FILE_ROWS = 3;
export const UNMAPPED_FILE_ROW_HEIGHT = 21;

/** 未归档卡片实际尺寸：头部基准 + 真实文件行数（最多 3 行）。 */
export function unmappedNodeSize(fileCount: number): { width: number; height: number } {
  const rows = Math.min(Math.max(fileCount, 0), UNMAPPED_FILE_ROWS);
  return {
    width: UNMAPPED_NODE_SIZE.width,
    height: UNMAPPED_NODE_SIZE.height + rows * UNMAPPED_FILE_ROW_HEIGHT,
  };
}

export type ReflexionLinkKind = "cluster" | "convergent" | "divergent" | "absent";

interface ReflexionLinkBase {
  /** ELK/React Flow 边 ID。 */
  id: string;
  source: string;
  target: string;
  /** 原始引用数（absent 为 0）。 */
  refs: number;
}

/** 判别联合：调用方按 `kind` 收窄就能拿到正确的 `edge` 类型。 */
export type ReflexionLink =
  | (ReflexionLinkBase & {
      kind: "cluster";
      edge: ClusterView["edges"][number];
    })
  | (ReflexionLinkBase & {
      kind: "convergent" | "divergent";
      edge: ReflexionView["edges"][number];
    })
  | (ReflexionLinkBase & {
      kind: "absent";
      edge: null;
    });

/** 聚类边 → 布局端点；端点缺席的边直接丢弃。 */
export function clusterLinks(view: Pick<ClusterView, "clusters" | "edges">): ReflexionLink[] {
  const known = new Set(view.clusters.map((cluster) => cluster.id));
  const links: ReflexionLink[] = [];
  view.edges.forEach((edge, index) => {
    if (!known.has(edge.src) || !known.has(edge.dst)) return;
    links.push({
      id: `ce${index}`,
      source: edge.src,
      target: edge.dst,
      kind: "cluster",
      refs: edge.ref_count,
      edge,
    });
  });
  return links;
}

/** 反射边 + 缺失规则 → 布局端点。 */
export function reflexionLinks(view: Pick<ReflexionView, "modules" | "edges" | "absent_rules">): ReflexionLink[] {
  const known = new Set(view.modules.map((module) => moduleNodeId(module.id)));
  const links: ReflexionLink[] = [];
  view.edges.forEach((edge, index) => {
    const source = moduleNodeId(edge.src);
    const target = moduleNodeId(edge.dst);
    if (!known.has(source) || !known.has(target)) return;
    links.push({
      id: `re${index}`,
      source,
      target,
      kind: edge.state === "divergent" ? "divergent" : "convergent",
      refs: edge.ref_count,
      edge,
    });
  });
  view.absent_rules.forEach((rule, index) => {
    const source = moduleNodeId(rule.from);
    const target = moduleNodeId(rule.to);
    if (!known.has(source) || !known.has(target)) return;
    links.push({
      id: `ab${index}`,
      source,
      target,
      kind: "absent",
      refs: 0,
      edge: null,
    });
  });
  return links;
}

/** 聚类模式的 ELK 根图（平铺卡片，无边容器）。 */
export function clusterLayoutGraph(view: Pick<ClusterView, "clusters" | "edges">): ElkNode {
  return {
    id: "reflexion-clusters",
    children: view.clusters.map((cluster) => ({
      id: cluster.id,
      width: clusterNodeSize(cluster).width,
      height: clusterNodeSize(cluster).height,
    })),
    edges: clusterLinks(view).map((link) => ({
      id: link.id,
      sources: [link.source],
      targets: [link.target],
    })),
  };
}

/** 反射模式的 ELK 根图；存在未归档文件时追加一个独立汇总节点。 */
export function reflexionLayoutGraph(view: Pick<ReflexionView, "modules" | "edges" | "absent_rules" | "unmapped_files">): ElkNode {
  const children: NonNullable<ElkNode["children"]> = view.modules.map((module) => ({
    id: moduleNodeId(module.id),
    width: MODULE_NODE_SIZE.width,
    height: MODULE_NODE_SIZE.height,
  }));
  if (view.unmapped_files.length > 0) {
    children.push({
      id: UNMAPPED_NODE_ID,
      width: unmappedNodeSize(view.unmapped_files.length).width,
      height: unmappedNodeSize(view.unmapped_files.length).height,
    });
  }
  return {
    id: "reflexion-rules",
    children,
    edges: reflexionLinks(view).map((link) => ({
      id: link.id,
      sources: [link.source],
      targets: [link.target],
    })),
  };
}