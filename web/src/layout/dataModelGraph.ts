/**
 * 数据模型视图（视图 9）的 ELK 布局输入。
 *
 * 本文件包含:
 * - [`DATA_MODEL_LAYOUT_OPTIONS`] —layered RIGHT + 正交路由 + INCLUDE_CHILDREN（仅在 Worker 里跑）;
 * - [`ownershipLayoutGraph`] —左「业务模块复合容器 + 真实读写函数/文件卡」、
 *   右「数据表列」两个语义段；边仍挂在 root（最低共同祖先），由 `extractElkLayout`
 *   把 `sections` 按容器原点转成画布绝对坐标;
 * - [`erdLayoutGraph`] —局部聚合 ERD：只有焦点切片内的表与外键，没有模块容器与参与方;
 * - [`dataModelLayoutGraph`] —按 `mode` 选择上面两份纯函数之一。
 *
 * 口径:
 * - 表卡统一放进「数据表列」复合容器：即使某张表没有任何读写方（只有 DDL 或只有外键），
 *   也不会被 ELK 的孤立节点规则甩到左栏;
 * - 端点不在本次投影里的边不进入布局（[`dataEdgeLinks`] 已过滤），因此不会产生悬空线，
 *   也不会把新参与方挂到上一轮的旧容器里;
 * - 这里不生成任何伪边；两张表之间的外键仍是真实的 `foreign_key`（子表 → 父表）。
 */

import type { ElkNode } from "elkjs/lib/elk-api";
import type { DataModelView } from "../api/types";
import {
  DATA_TABLE_COLUMN_ID,
  dataContainerKey,
  dataEdgeLinks,
  dataPartyKey,
} from "../shared/dataModelShared";
import { BUSINESS_LAYOUT_OPTIONS } from "./businessGraph";
import type { GraphDirection } from "../shared/graphDirection";

export const DATA_MODEL_LAYOUT_OPTIONS: Record<string, string> = {
  ...BUSINESS_LAYOUT_OPTIONS,
  "elk.spacing.nodeNode": "34",
  "elk.layered.spacing.nodeNodeBetweenLayers": "112",
};

/**
 * 按方向生成数据模型布局选项：ownership 业务模块段 → 数据表段，ERD 沿外键分层；
 * 复合容器内层关闭外层分区激活，由父容器的 partition 只约束根层两段顺序。
 */
export function dataModelLayoutOptions(direction: GraphDirection): Record<string, string> {
  return {
    ...DATA_MODEL_LAYOUT_OPTIONS,
    "elk.direction": direction,
    "elk.partitioning.activate": "true",
    "elk.separateConnectedComponents": "false",
  };
}

/**
 * 复合容器内边距。top 必须容得下容器头的最坏情况：模块名 + 「N 表 · 读/写」+
 * 「N 读写方」+ 「⚠ N 张共写表」四行（约 62px）+ 与首张子卡片的间距。
 * 58 时第一张子卡片会压住副标题，84 让头部完整露出。
 */
const CONTAINER_PADDING = "[top=84,left=22,bottom=22,right=22]";

/** 所有权模式的表卡尺寸（含列摘要、读写计数与风险徽章）。 */
export const DATA_TABLE_SIZE = { width: 284, height: 150 } as const;
/** ERD 模式的表卡尺寸（字段摘要 + 跳数徽章 + 展开按钮，高度留出两行徽章的余量）。 */
export const DATA_TABLE_SIZE_ERD = { width: 268, height: 140 } as const;
/** 读/写方函数或文件卡尺寸。 */
export const DATA_PARTY_SIZE = { width: 240, height: 88 } as const;

type OwnershipInput = Pick<DataModelView, "containers" | "parties" | "tables" | "edges">;
type ErdInput = Pick<DataModelView, "tables" | "parties" | "edges">;

/** 只保留两端都已落位的边，避免 ELK 因未知端点报错或画出悬空线。 */
function placeableEdges(
  view: Pick<DataModelView, "tables" | "parties" | "edges">,
  mode: DataModelView["mode"],
  placed: ReadonlySet<string>,
): NonNullable<ElkNode["edges"]> {
  return dataEdgeLinks({ ...view, mode })
    .filter((link) => placed.has(link.source) && placed.has(link.target))
    .map((link) => ({
      id: link.id,
      sources: [link.source],
      targets: [link.target],
    }));
}

/** 所有权布局：业务模块复合容器段（含读写参与方）→ 数据表列段；LEFT→RIGHT / TOP→BOTTOM 由全局 direction 决定。 */
export function ownershipLayoutGraph(view: OwnershipInput): ElkNode {
  const root: ElkNode = { id: "root", children: [], edges: [] };
  const placed = new Set<string>();
  const containers = new Map<string, ElkNode>();
  for (const container of view.containers) {
    const elkId = dataContainerKey(container.id);
    const children: NonNullable<ElkNode["children"]> = [];
    const seen = new Set<string>();
    for (const party of view.parties) {
      if (party.container_id !== container.id) continue;
      const id = dataPartyKey(party);
      // 同一个函数既读又写同一张表：core 给出两条参与方记录，视图只放一张卡。
      if (seen.has(id)) continue;
      seen.add(id);
      placed.add(id);
      children.push({ id, width: DATA_PARTY_SIZE.width, height: DATA_PARTY_SIZE.height });
    }
    containers.set(container.id, {
      id: elkId,
      children,
      layoutOptions: {
        "elk.partitioning.activate": "false",
        "elk.partitioning.partition": "0",
        "elk.padding": CONTAINER_PADDING,
        "elk.spacing.nodeNode": "18",
      },
    });
  }
  const tableColumn: ElkNode = {
    id: DATA_TABLE_COLUMN_ID,
    children: view.tables.map((table) => {
      placed.add(table.id);
      return { id: table.id, width: DATA_TABLE_SIZE.width, height: DATA_TABLE_SIZE.height };
    }),
    layoutOptions: {
      "elk.partitioning.activate": "false",
      "elk.partitioning.partition": "1",
      "elk.padding": CONTAINER_PADDING,
      "elk.spacing.nodeNode": "22",
    },
  };
  // 顺序即语义：业务模块段（partition 0）→ 数据表列段（partition 1），横/纵由根 direction 决定。
  root.children = [...containers.values(), tableColumn];
  root.edges = placeableEdges(view, "ownership", placed);
  return root;
}

/** 局部聚合 ERD：只有切片内的表与外键（没有模块容器、没有读写参与方）。 */
export function erdLayoutGraph(view: ErdInput): ElkNode {
  const placed = new Set(view.tables.map((table) => table.id));
  const root: ElkNode = {
    id: "root",
    children: view.tables.map((table) => ({
      id: table.id,
      width: DATA_TABLE_SIZE_ERD.width,
      height: DATA_TABLE_SIZE_ERD.height,
    })),
    edges: [],
  };
  root.edges = placeableEdges(view, "erd", placed);
  return root;
}

/** 按当前投影模式选择布局输入（两种模式不会共用同一份坐标）。 */
export function dataModelLayoutGraph(
  view: Pick<DataModelView, "mode" | "tables" | "parties" | "containers" | "edges">,
): ElkNode {
  return view.mode === "erd"
    ? erdLayoutGraph(view)
    : ownershipLayoutGraph(view);
}