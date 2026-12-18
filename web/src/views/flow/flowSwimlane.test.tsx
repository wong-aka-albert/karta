/**
 * 横泳道画布的**组件挂载**门禁（P0-1 / P1-UI-3 / P1-UI-4 / P2-2）。
 *
 * 这里不用假坐标、也不用假的边类型：
 * 1. `layoutFlowSwimlane` + 真实 `elkjs` 出坐标；
 * 2. [`swimlaneCardNode`]/[`swimlaneEdges`] 出 ReactFlow 的 nodes/edges（组件用的同一份实现）；
 * 3. `renderToStaticMarkup(<ReactFlow …>)` 挂载**真实** `<ReactFlow>`，配上真实的自定义
 *    节点组件（内含 `<Handle>`）与真实 `ElkOrthogonalEdge`；
 * 4. 断言每条边都被 ReactFlow 接受（`rf__edge-*` 出现在输出里）。
 *
 * 为什么这样能挡住 P0-1：`@xyflow/system` 的 `getEdgePosition` 只认「能解析到的 handle」
 * （`node.internals.handleBounds` 或节点声明的 `handles`），解析不到就 `onError('008')`
 * 并直接不渲染该边。因此「边出现在输出里」等价于「handle id 与边端点对得上」；
 * 对照组（去掉 `handles`）必须一条边都渲染不出来，否则这条门禁是假绿。
 *
 * 本仓库没有 jsdom（全部测试跑在 node 环境、组件用 SSR 渲染），因此「挂载」= 真实的
 * `<ReactFlow>` 组件树 + 真实的建边判定，而不是浏览器的 `createRoot`。浏览器侧的差异
 * 只有 handle 包围盒来自 DOM 实测，而 handle id/方位的一致性正是下面断言的对象。
 */

import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { renderToStaticMarkup } from "react-dom/server";
import ELK from "elkjs/lib/elk.bundled.js";
import type { Edge } from "@xyflow/react";
import { ReactFlow } from "@xyflow/react";
import type { BusinessFlowEdge, BusinessFlowNode, FlowEffect } from "../../api/types";
import { sampleBusinessFlowView, sampleOrderFlowView } from "../../api/flowFixture";
import { decorateGraph } from "../../hooks/useInteractiveGraph";
import {
  CARD_HEAD_HEIGHT,
  CARD_LABEL_HEIGHT,
  CARD_PADDING_Y,
  CARD_ROW_GAP,
  CARD_ROW_HEIGHT,
  flowCardRows,
  flowEdgeId,
  flowNodeSize,
  flowPortId,
  isEarlyExitNode,
  layoutFlowSwimlane,
  SWIMLANES,
  SWIMLANE_EARLY_EXIT_HEIGHT,
  type SwimlaneGeometry,
} from "../../layout/flowSwimlaneLayout";
import {
  edgeLabelClass,
  flowSwimlaneEdgeTypes,
  flowSwimlaneNodeTypes,
  LANE_NODE_PREFIX,
  laneStripId,
  stabilizeBackgroundNodes,
  swimlaneCardHandles,
  swimlaneCardNode,
  swimlaneEdges,
  visibleFlowSlice,
  type FlowEdge,
  type GraphNode,
} from "./FlowSwimlane";
import { flowEdgeKey, irreversibleEffects, outcomeHighlightEdges, outcomeHighlightNodes } from "../../shared/flowShared";

const engine = new ELK();

interface Built {
  nodes: BusinessFlowNode[];
  edges: BusinessFlowEdge[];
  nodeById: Map<string, BusinessFlowNode>;
  geometry: SwimlaneGeometry;
  reactNodes: GraphNode[];
  reactEdges: FlowEdge[];
}

async function build(
  input: { nodes: BusinessFlowNode[]; edges: BusinessFlowEdge[] },
  options: { highlight?: ReadonlySet<string> | null } = {},
): Promise<Built> {
  const { nodes, edges } = input;
  const nodeById = new Map(nodes.map((node) => [node.id, node]));
  const geometry = await layoutFlowSwimlane(input, engine);
  const reactNodes: GraphNode[] = [];
  for (const lane of SWIMLANES) {
    const band = geometry.bands[lane];
    if (!band) continue;
    reactNodes.push({
      id: laneStripId(lane),
      type: "flowLaneStrip",
      position: { x: geometry.bounds.minX, y: band.min },
      width: geometry.bounds.maxX - geometry.bounds.minX,
      height: band.max - band.min,
      draggable: false,
      selectable: false,
      zIndex: -1,
      data: { lane, count: 1, width: 100 },
    });
  }
  for (const node of nodes) {
    const position = geometry.positions[node.id];
    if (!position) continue;
    reactNodes.push(swimlaneCardNode(node, position, edges, nodeById));
  }
  const highlight = options.highlight
    ? { nodes: options.highlight, edges: outcomeHighlightEdges(edges, options.highlight) }
    : null;
  const reactEdges = swimlaneEdges(edges, geometry.edges, geometry.positions, nodeById, highlight);
  return { nodes, edges, nodeById, geometry, reactNodes, reactEdges };
}

function mount(nodes: readonly GraphNode[], edges: readonly Edge[]): string {
  return renderToStaticMarkup(
    <ReactFlow
      nodes={[...nodes]}
      edges={[...edges]}
      nodeTypes={flowSwimlaneNodeTypes}
      edgeTypes={flowSwimlaneEdgeTypes}
    />,
  );
}

/**
 * 单张卡片的 SSR 输出（走真实的 `FlowSwimlaneCard`，不 mock 组件）。
 *
 * 尺寸取 [`flowNodeSize`]（ELK 输入用的同一份），因此渲染出来的节点盒子高度与
 * 布局算出的高度可以直接对照——风险行被裁掉时这里对不上。
 */
function cardMarkup(node: BusinessFlowNode): string {
  const nodeById = new Map([[node.id, node]]);
  const size = flowNodeSize(node);
  const card = swimlaneCardNode(node, { x: 0, y: 0, width: size.width, height: size.height }, [], nodeById);
  return mount([card], []);
}

function scenarioA(): { nodes: BusinessFlowNode[]; edges: BusinessFlowEdge[] } {
  const view = sampleBusinessFlowView();
  return { nodes: view.icfg_nodes, edges: view.icfg_edges };
}

function renderedEdgeIds(html: string): string[] {
  return [...html.matchAll(/data-testid="rf__edge-(e\d+)"/g)].map((match) => match[1]!);
}

describe("横泳道 ReactFlow 挂载：每条边都必须被接受（P0-1）", () => {
  it("真实 ELK 坐标 + 真实 ReactFlow：所有边都渲染出来，没有一条被丢", async () => {
    const built = await build(scenarioA());
    expect(built.reactEdges.length).toBeGreaterThan(10);
    const html = mount(built.reactNodes, built.reactEdges);
    const rendered = renderedEdgeIds(html);
    expect(rendered.sort()).toEqual(built.reactEdges.map((edge) => edge.id).sort());
    // 边真的连到了两个不同节点上（不是空壳）。
    expect(html).toContain('data-id="mw:auth"');
    expect(html).toContain('data-id="d:get_user"');
  });

  it("对照组：节点不挂 handle 时 ReactFlow 会把所有边静默丢弃", async () => {
    const built = await build(scenarioA());
    // 只摘掉 handle 声明（模拟 P0-1 的 `FlowSwimlaneCard` 缺 `<Handle>`）。
    const withoutHandles = built.reactNodes.map((node) => {
      const { handles: _handles, ...rest } = node as GraphNode & { handles?: unknown };
      return rest as GraphNode;
    });
    const html = mount(withoutHandles, built.reactEdges);
    expect(renderedEdgeIds(html)).toEqual([]);
  });

  it("卡片真的挂载了 handle，且 id 与边端点逐一对应", async () => {
    const built = await build(scenarioA());
    const html = mount(built.reactNodes, built.reactEdges);
    const handlesById = new Map(built.reactNodes.map((node) => [node.id, (node.handles ?? []).map((h) => h.id)]));

    for (const edge of built.reactEdges) {
      expect(edge.sourceHandle, `${edge.id} 缺 sourceHandle`).toBeTruthy();
      expect(edge.targetHandle, `${edge.id} 缺 targetHandle`).toBeTruthy();
      expect(handlesById.get(edge.source), `${edge.id} 的源没声明 ${edge.sourceHandle}`)
        .toContain(edge.sourceHandle);
      expect(handlesById.get(edge.target), `${edge.id} 的目标没声明 ${edge.targetHandle}`)
        .toContain(edge.targetHandle);
      // 渲染出来的 DOM 侧 handle 也带着同一个 id（浏览器建边时按它匹配）。
      expect(html).toContain(`data-handleid="${edge.sourceHandle}"`);
      expect(html).toContain(`data-handleid="${edge.targetHandle}"`);
    }

    // 主干出边走 EAST，入边走 WEST，失败/早退分支额外有 SOUTH。
    const rateLimit = built.nodeById.get("mw:rate_limit")!;
    const sides = swimlaneCardHandles(rateLimit, built.edges, built.nodeById);
    expect(sides.map((handle) => handle.id)).toEqual([
      flowPortId("mw:rate_limit", "west"),
      flowPortId("mw:rate_limit", "east"),
      flowPortId("mw:rate_limit", "south"),
    ]);
    expect(sides.map((handle) => handle.position)).toEqual(["left", "right", "bottom"]);
    expect(sides.filter((handle) => handle.type === "target").map((handle) => handle.position)).toEqual(["left"]);
    expect(html).toContain(`data-handleid="${flowPortId("mw:rate_limit", "south")}"`);
  });

  it("边语义一并写进 labelClass：标签图层不靠祖先选择器上色（P1-UI-3）", async () => {
    const built = await build(scenarioA());
    const labels = new Map(built.reactEdges.map((edge) => [edge.id, edge.data?.labelClass]));
    expect(labels.get(flowEdgeId(built.edges.findIndex((edge) => edge.is_back_edge)))).toBe("flow-edge-label flow-back-edge");
    expect(labels.get(flowEdgeId(built.edges.findIndex((edge) => edge.kind === "exception")))).toBe("flow-edge-label flow-exception-edge");
    expect(labels.get(flowEdgeId(built.edges.findIndex((edge) => edge.kind === "false")))).toBe("flow-edge-label flow-branch-edge");
    expect(labels.get(flowEdgeId(built.edges.findIndex((edge) => edge.kind === "return")))).toBe("flow-edge-label flow-return-edge");
    expect(edgeLabelClass({ src: "a", dst: "b", kind: "call", label: null, is_back_edge: false, converges_to: null }))
      .toBe("flow-edge-label");
    // 每条边都必须带 labelClass（缺省就是基础 class），不能只有少数几条有。
    for (const edge of built.reactEdges) expect(edge.data?.labelClass).toContain("flow-edge-label");

    /*
     * 标签本体由 `EdgeLabelRenderer` 渲染在独立图层，SSR 里没有 DOM 容器（它返回 null），
     * 因此这里改锁「class 出口 + CSS 选择器」两端：
     * - TS 侧把语义写进 `data.labelClass`（上面）；
     * - CSS 侧必须按标签**自身**的 class 上色，而不是 `.flow-back-edge .elk-edge-label`。
     */
    const css = readFileSync(fileURLToPath(new URL("../../styles/views-flow.css", import.meta.url)), "utf8")
      // 注释里会提到旧选择器（说明为什么不能用），这里只看真正的规则体。
      .replace(/\/\*[\s\S]*?\*\//g, "");
    for (const semantic of ["flow-back-edge", "flow-exception-edge", "flow-branch-edge", "flow-return-edge"]) {
      expect(css, `CSS 缺少 .elk-edge-label.${semantic}`).toContain(`.elk-edge-label.${semantic}`);
      expect(css, `CSS 仍在用匹配不到的祖先选择器 .${semantic} .elk-edge-label`)
        .not.toContain(`.${semantic} .elk-edge-label`);
    }
  });
});

describe("横泳道高亮身份与泳道背景（P2-2）", () => {
  it("隐藏纯工具节点后高亮仍按端点身份对齐，不会指错边", () => {
    const view = sampleBusinessFlowView();
    const slice = visibleFlowSlice(view.icfg_nodes, view.icfg_edges, false);
    const row = view.outcomes.find((outcome) => outcome.id === "o_404")!;
    const nodes = outcomeHighlightNodes(row, view.icfg_nodes);
    const edges = outcomeHighlightEdges(view.icfg_edges, nodes);
    // 画布边被重新编号（下标与原 `icfg_edges` 不同），身份仍命中。
    const nodeById = new Map(slice.nodes.map((node) => [node.id, node]));
    const reactEdges = swimlaneEdges(
      slice.edges,
      {},
      Object.fromEntries(slice.nodes.map((node, index) => [node.id, { x: index * 10, y: 0, width: 1, height: 1 }])),
      nodeById,
      { nodes, edges },
    );
    const dimmed = reactEdges.filter((edge) => edge.style?.opacity === 0.12).length;
    const kept = reactEdges.filter((edge) => edge.style?.opacity === 0.95);
    expect(kept.length).toBeGreaterThan(0);
    expect(kept.length + dimmed).toBe(reactEdges.length);
    for (const edge of kept) {
      expect(edges.has(flowEdgeKey({ src: edge.source, dst: edge.target }))).toBe(true);
    }
  });

  it("选中节点/矩阵行时泳道背景条不被淡化", async () => {
    const built = await build(scenarioA());
    const laneIds = built.reactNodes.map((node) => node.id).filter((id) => id.startsWith(LANE_NODE_PREFIX));
    expect(laneIds.length).toBe(SWIMLANES.length);

    const decorated = decorateGraph(
      built.reactNodes,
      built.reactEdges,
      { kind: "node", id: "d:get_user", mode: "selected" },
      new Set<string>(),
      null,
    );
    const dimmedStrip = decorated.nodes.find((node) => node.id === laneStripId("client"));
    expect(dimmedStrip?.style?.opacity).toBeLessThan(1);
    const stabilized = stabilizeBackgroundNodes(decorated.nodes);
    for (const id of laneIds) {
      const strip = stabilized.find((node) => node.id === id);
      expect(strip?.style?.opacity).toBe(1);
      expect(String(strip?.className ?? "")).not.toContain("dimmed-node");
    }
    // 内容卡片仍然被淡化：只对背景条做减法。
    const content = stabilized.find((node) => node.id === "mw:tracing");
    expect(content?.style?.opacity).toBeLessThan(1);

    // impact 叠加（矩阵行高亮）同理。
    const impact = decorateGraph(
      built.reactNodes,
      built.reactEdges,
      null,
      new Set<string>(),
      { mode: "impact", highlightedNodeIds: new Set(["dc:db_find", "d:not_found"]) },
    );
    const impactStrips = stabilizeBackgroundNodes(impact.nodes).filter((node) => node.id.startsWith(LANE_NODE_PREFIX));
    for (const strip of impactStrips) expect(strip.style?.opacity).toBe(1);
  });

  it("层叠秩序：泳道条 < 默认边 < 节点卡片，未高亮时 decorateGraph 保留边的正 zIndex", async () => {
    const built = await build(scenarioA());
    const strips = built.reactNodes.filter((node) => node.id.startsWith(LANE_NODE_PREFIX));
    const cards = built.reactNodes.filter((node) => !node.id.startsWith(LANE_NODE_PREFIX));
    expect(strips.length).toBeGreaterThan(0);
    expect(cards.length).toBeGreaterThan(0);
    expect(built.reactEdges.length).toBeGreaterThan(0);
    for (const strip of strips) expect(strip.zIndex).toBeLessThan(0);
    for (const edge of built.reactEdges) {
      expect(edge.zIndex).toBeGreaterThan(0);
      expect(edge.zIndex).toBeLessThan(10);
    }
    for (const card of cards) expect(card.zIndex).toBe(10);

    // 未选中也无叠加高亮时，decorateGraph 必须保留边自带的正 zIndex（不能归零被泳道条盖住）。
    const decorated = decorateGraph(built.reactNodes, built.reactEdges, null, new Set<string>(), null);
    for (const edge of decorated.edges) {
      expect(edge.zIndex).toBeGreaterThan(0);
    }
  });
});

describe("卡片尺寸按内容自适应（P1-UI-4）", () => {
  it("谓词/副作用/风险都在时，卡片高度足以放下全部行", () => {
    const view = sampleBusinessFlowView();
    const base = view.icfg_nodes.find((node) => node.predicate !== null)!;
    // 构造最拥挤的卡片：谓词 + 副作用 + 一致性风险三行同时出现。
    const busiest: BusinessFlowNode = {
      ...base,
      predicate: "cache_hit?",
      effects: [
        { ...base.effects[0]!, kind: "db_read", resource: "users", consistency_risk: null },
        {
          kind: "event_emit",
          resource: "kafka:user.read",
          modality: "must",
          status: "committed",
          tx_escaped: false,
          transactional_outbox: false,
          idempotent: false,
          consistency_risk: "事务回滚后仍已发出",
        },
      ],
    };
    const required = CARD_PADDING_Y + CARD_HEAD_HEIGHT + CARD_LABEL_HEIGHT + 3 * (CARD_ROW_HEIGHT + CARD_ROW_GAP);
    expect(flowNodeSize(busiest).height).toBeGreaterThanOrEqual(required);
    // 旧口径的 64px 装不下这张卡（会被 `overflow: hidden` 裁掉风险行）。
    expect(flowNodeSize(busiest).height).toBeGreaterThan(64);

    // 行数直接决定高度（未触底时每多一行就多一行的高度）。
    const twoRows: BusinessFlowNode = { ...busiest, effects: [busiest.effects[0]!] };
    const expectedTwo = CARD_PADDING_Y + CARD_HEAD_HEIGHT + CARD_LABEL_HEIGHT + 2 * (CARD_ROW_HEIGHT + CARD_ROW_GAP);
    expect(flowNodeSize(twoRows).height).toBe(expectedTwo);
    expect(flowNodeSize(busiest).height - flowNodeSize(twoRows).height).toBe(CARD_ROW_HEIGHT + CARD_ROW_GAP);
    // 只有 label 的朴素节点仍用最小高度（内容高度更小也不缩到最小高度以下）。
    const plain: BusinessFlowNode = { ...busiest, predicate: null, effects: [] };
    expect(flowNodeSize(plain).height).toBe(64);
  });

  it("风险红字与卡片高度同一口径：普通回滚只标回滚色，不可逆副作用才多一行（R2-M9）", () => {
    const view = sampleOrderFlowView();
    const branch = view.icfg_nodes.find((node) => node.id === "o:stock")!;
    const rolledBack = view.icfg_nodes
      .flatMap((node) => node.effects)
      .find((effect) => effect.status === "rolled_back")!;
    // 普通回滚不是「回滚后仍已提交」的一致性风险（`flowNodeSize` 算高度用的是同一份口径）。
    expect(irreversibleEffects([rolledBack])).toEqual([]);

    const ordinary: BusinessFlowNode = { ...branch, effects: [rolledBack] };
    const ordinaryHtml = cardMarkup(ordinary);
    expect(ordinaryHtml).toContain(`data-id="${ordinary.id}"`);
    // 回滚仍然显示为红色副作用点（用户看得见「已回滚」），但不升级成一致性风险红字。
    expect(ordinaryHtml).toContain("flow-effect-dot tone-risk");
    expect(ordinaryHtml).not.toContain("一致性风险");

    // 同一张卡上再加一条不可逆副作用（非 Outbox 的必经事件已提交）：红字出现。
    const escaped: FlowEffect = {
      ...rolledBack,
      kind: "event_emit",
      resource: "kafka:order.created",
      status: "committed",
      modality: "must",
      transactional_outbox: false,
      consistency_risk: null,
    };
    expect(irreversibleEffects([escaped])).toEqual([escaped]);
    const risky: BusinessFlowNode = { ...branch, effects: [rolledBack, escaped] };
    const riskyHtml = cardMarkup(risky);
    expect(riskyHtml).toContain("一致性风险");

    // 高度严格按「风险行」加一行：布局与渲染同源，卡片不会把红字裁掉。
    expect(flowNodeSize(risky).height - flowNodeSize(ordinary).height).toBe(CARD_ROW_HEIGHT + CARD_ROW_GAP);
    // ReactFlow 的节点盒子写的是布局高度（`style="…width:208px;height:73px"`）。
    expect(ordinaryHtml).toContain(`height:${flowNodeSize(ordinary).height}px`);
    expect(riskyHtml).toContain(`height:${flowNodeSize(risky).height}px`);
  });

  it("两个夹具逐节点对齐：SSR 风险行 === flowCardRows.risk，高度装得下该行", () => {
    const nodes = [...sampleBusinessFlowView().icfg_nodes, ...sampleOrderFlowView().icfg_nodes];
    expect(nodes.length).toBeGreaterThan(20);
    let risky = 0;
    let rolledBackOnly = 0;
    for (const node of nodes) {
      const rows = flowCardRows(node);
      const size = flowNodeSize(node);
      const html = cardMarkup(node);
      expect(html, `${node.id} 卡片没渲染出来`).toContain(`data-id="${node.id}"`);
      // 红字行与高度预算必须来自同一条规则：多一行或漏一行都会在这里炸。
      expect(html.includes('class="flow-node-risk"'), `${node.id} 的风险行与 flowNodeSize 口径不一致`)
        .toBe(rows.risk);
      expect(size.height).toBeGreaterThanOrEqual(
        CARD_PADDING_Y + CARD_HEAD_HEIGHT + CARD_LABEL_HEIGHT + rows.total * (CARD_ROW_HEIGHT + CARD_ROW_GAP),
      );
      // 渲染的节点盒子就是布局高度（风险行不会被 `overflow: hidden` 裁掉）。
      expect(html).toContain(`height:${size.height}px`);
      if (rows.risk) risky += 1;
      if (!rows.risk && node.effects.some((effect) => effect.status === "rolled_back")) rolledBackOnly += 1;
    }
    // 两个方向都必须有真实样本，否则这条门禁是空转。
    expect(risky).toBeGreaterThan(0);
    expect(rolledBackOnly).toBeGreaterThan(0);
  });

  it("早退胶囊有足够高度与宽度（不再是 40px 直角方框）", () => {
    const view = sampleOrderFlowView();
    const early = view.icfg_nodes.filter(isEarlyExitNode);
    expect(early.length).toBeGreaterThan(0);
    for (const node of early) {
      const size = flowNodeSize(node);
      expect(size.height).toBeGreaterThanOrEqual(SWIMLANE_EARLY_EXIT_HEIGHT);
      expect(size.height).toBeGreaterThanOrEqual(44);
      expect(size.width).toBeGreaterThanOrEqual(160);
    }
  });
});
