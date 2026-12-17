/**
 * 契约视图的三段式 ELK 布局输入。
 *
 * 本文件包含:
 * - [`CONTRACTS_LAYOUT_OPTIONS`] —layered RIGHT + 正交路由 + INCLUDE_CHILDREN;
 * - [`contractEdgeLinks`] —把 `calls_endpoint`/`handled_by` 解析成带命名空间的 React Flow 端点;
 * - [`contractsLayoutGraph`] —左「客户端模块容器」/中「端点卡」/右「服务端模块容器」的 ELK 根图。
 *
 * 口径:
 * - 同一模块可能同时是调用方与处理方，因此容器与参与方节点都按 `client:`/`server:` 命名空间隔离;
 * - 端点卡统一放进中间「契约端点总线」复合容器:即使端点没有任何边（仅有定义），
 *   也不会被 ELK 的孤立节点规则甩到左栏;
 * - 跨容器边全部挂在 root（ELK `INCLUDE_CHILDREN` + 最低共同祖先），
 *   由 `extractElkLayout` 把 `sections` 按容器原点转成画布绝对坐标;
 * - 这里不生成任何伪边;没有真实边的端点作为总线内的孤立节点保留，不会漂出中栏。
 */

import type { ElkNode } from "elkjs/lib/elk-api";
import type { ContractEdge, ContractPartyNode, ContractsView } from "../api/types";
import { BUSINESS_LAYOUT_OPTIONS } from "./businessGraph";
import { contractContainerKey, contractPartyKey } from "../shared/contractsShared";

export const CONTRACTS_LAYOUT_OPTIONS: Record<string, string> = {
  ...BUSINESS_LAYOUT_OPTIONS,
  "elk.spacing.nodeNode": "38",
  "elk.layered.spacing.nodeNodeBetweenLayers": "104",
};

const CONTAINER_PADDING = "[top=58,left=22,bottom=22,right=22]";

/** 中间「契约端点总线」复合容器；把所有端点卡锁在同一列，孤立端点也不会漂到左栏。 */
export const CONTRACT_BUS_ID = "contract:endpoint-bus";

export const CONTRACT_ENDPOINT_SIZE = { width: 276, height: 124 } as const;
export const CONTRACT_PARTY_SIZE = { width: 240, height: 86 } as const;

export interface ContractEdgeLink {
  /** ELK/React Flow 边 ID；保留在原始 edges 数组中的索引，便于回取 route。 */
  id: string;
  edge: ContractEdge;
  source: string;
  target: string;
}

/**
 * 把契约边解析成可布局的端点。
 *
 * 只有两端都真实存在于 `parties`/`endpoints` 的边才进入布局；
 * 这样不会因为缺参与方而画出悬空线，也不会混用上一轮布局的旧容器。
 */
export function contractEdgeLinks(
  view: Pick<ContractsView, "endpoints" | "parties" | "edges">,
): ContractEdgeLink[] {
  const endpoints = new Set(view.endpoints.map((endpoint) => endpoint.id));
  const clientParties = new Set<string>();
  const serverParties = new Set<string>();
  for (const party of view.parties) {
    if (party.side === "client") clientParties.add(party.id);
    else serverParties.add(party.id);
  }
  const links: ContractEdgeLink[] = [];
  view.edges.forEach((edge, index) => {
    if (edge.relation === "calls_endpoint") {
      if (!clientParties.has(edge.src) || !endpoints.has(edge.dst)) return;
      links.push({
        id: `e${index}`,
        edge,
        source: contractPartyKey({ side: "client", id: edge.src }),
        target: edge.dst,
      });
      return;
    }
    if (edge.relation === "handled_by") {
      if (!endpoints.has(edge.src) || !serverParties.has(edge.dst)) return;
      links.push({
        id: `e${index}`,
        edge,
        source: edge.src,
        target: contractPartyKey({ side: "server", id: edge.dst }),
      });
    }
  });
  return links;
}

function containerChildren(
  view: Pick<ContractsView, "parties">,
  side: ContractPartyNode["side"],
  containerId: string,
): ElkNode[] {
  return view.parties
    .filter((party) => party.side === side && party.container_id === containerId)
    .map((party) => ({
      id: contractPartyKey(party),
      width: CONTRACT_PARTY_SIZE.width,
      height: CONTRACT_PARTY_SIZE.height,
    }));
}

/** 三段式 ELK 根图：左侧调用方容器、中间端点卡、右侧处理方容器。 */
export function contractsLayoutGraph(
  view: Pick<ContractsView, "client_groups" | "server_groups" | "endpoints" | "parties" | "edges">,
): ElkNode {
  const root: ElkNode = { id: "root", children: [], edges: [] };
  const clientContainers: ElkNode[] = view.client_groups.map((group) => ({
    id: contractContainerKey("client", group.id),
    children: containerChildren(view, "client", group.id),
    layoutOptions: {
      "elk.padding": CONTAINER_PADDING,
      "elk.spacing.nodeNode": "18",
    },
  }));
  const serverContainers: ElkNode[] = view.server_groups.map((group) => ({
    id: contractContainerKey("server", group.id),
    children: containerChildren(view, "server", group.id),
    layoutOptions: {
      "elk.padding": CONTAINER_PADDING,
      "elk.spacing.nodeNode": "18",
    },
  }));
  const bus: ElkNode = {
    id: CONTRACT_BUS_ID,
    children: view.endpoints.map((endpoint) => ({
      id: endpoint.id,
      width: CONTRACT_ENDPOINT_SIZE.width,
      height: CONTRACT_ENDPOINT_SIZE.height,
    })),
    layoutOptions: {
      "elk.padding": CONTAINER_PADDING,
      "elk.spacing.nodeNode": "26",
    },
  };
  // 顺序即三段语义：左调用方容器 → 中契约总线 → 右处理方容器。
  root.children = [...clientContainers, bus, ...serverContainers];
  root.edges = contractEdgeLinks(view).map((link) => ({
    id: link.id,
    sources: [link.source],
    targets: [link.target],
  }));
  return root;
}