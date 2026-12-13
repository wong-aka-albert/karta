/**
 * 横泳道布局的真实 `elkjs` 几何门禁（Phase 3 Step 9/10）。
 *
 * 这里不用假引擎、也不 mock 坐标：直接 `new ELK()` 跑 `layoutFlowSwimlane`，
 * 再对**真实输出**做几何硬断言，避免「配方写对了但 ELK 画出来是错的」这类假绿：
 * 1. 任意两节点重叠面积 === 0；
 * 2. 同泳道主干节点 X 单调递增（循环回边不得倒置主时间轴）；
 * 3. 四条水平泳道 Y 带严格分离：client < middleware < domain < data_cache；
 * 4. 早退胶囊紧贴触发它的分支节点（距离有界，不横穿全图停在末端）；
 * 5. 跨泳道往返边（domain → data&cache → domain）不回绕成全图外缘的 2 倍环；
 * 6. 构图本身是**完全扁平**的：没有泳道父容器、没有 `INCLUDE_CHILDREN`。
 */

import { describe, expect, it } from "vitest";
import ELK from "elkjs/lib/elk.bundled.js";
import type { BusinessFlowEdge, BusinessFlowNode, FlowLane } from "../api/types";
import { sampleBusinessFlowView, sampleOrderFlowView } from "../api/flowFixture";
import { overlapArea, type GeomRect } from "./geometry";
import {
  CARD_HEAD_HEIGHT,
  CARD_LABEL_HEIGHT,
  CARD_PADDING_Y,
  CARD_ROW_GAP,
  CARD_ROW_HEIGHT,
  FLOW_SWIMLANE_OPTIONS,
  flowCardRows,
  flowEdgeId,
  flowEdgeSourceSide,
  flowNodePorts,
  flowNodeSize,
  flowPortId,
  flowSwimlaneGraph,
  isEarlyExitNode,
  layoutFlowSwimlane,
  modelOrder,
  projectSwimlaneBands,
  SWIMLANES,
  SWIMLANE_EARLY_EXIT_HEIGHT,
  SWIMLANE_LANE_GAP,
  type SwimlaneGeometry,
} from "./flowSwimlaneLayout";

const engine = new ELK();

/** 场景 A 的横泳道输入（去掉纯工具折叠节点，避免与 `show_pure` 交互干扰门禁）。 */
function scenarioA(): { nodes: BusinessFlowNode[]; edges: BusinessFlowEdge[] } {
  const view = sampleBusinessFlowView();
  return { nodes: view.icfg_nodes, edges: view.icfg_edges };
}

function rectOf(geometry: SwimlaneGeometry, id: string): GeomRect & { lane: FlowLane } {
  const position = geometry.positions[id];
  if (!position) throw new Error(`布局缺少节点坐标:${id}`);
  return { ...position, lane: laneOf(id) };
}

function laneOf(id: string): FlowLane {
  const node = scenarioA().nodes.find((candidate) => candidate.id === id);
  if (!node) throw new Error(`找不到节点:${id}`);
  return node.lane;
}

function boundsOf(geometry: SwimlaneGeometry, lane: FlowLane): { min: number; max: number } {
  const band = geometry.bands[lane];
  if (!band) throw new Error(`泳道为空:${lane}`);
  return { min: band.min, max: band.max };
}

describe("横泳道 ELK 配方（扁平 + 固定端口）", () => {
  it("构图是完全扁平的：没有泳道父容器，也没有 INCLUDE_CHILDREN", () => {
    const input = scenarioA();
    const graph = flowSwimlaneGraph(input);
    expect(graph.children?.length).toBeGreaterThan(10);
    for (const child of graph.children ?? []) {
      expect(child.children, `${child.id} 不应有子容器`).toBeUndefined();
    }
    expect(FLOW_SWIMLANE_OPTIONS["elk.algorithm"]).toBe("layered");
    expect(FLOW_SWIMLANE_OPTIONS["elk.direction"]).toBe("RIGHT");
    expect(FLOW_SWIMLANE_OPTIONS["elk.layered.cycleBreaking.strategy"]).toBe("MODEL_ORDER");
    expect(FLOW_SWIMLANE_OPTIONS["elk.layered.considerModelOrder.groupModelOrder.cmGroupOrderStrategy"])
      .toBe("ENFORCED");
    expect(FLOW_SWIMLANE_OPTIONS["elk.hierarchyHandling"]).toBeUndefined();
    // elkjs 0.11.x 的 JSON 适配器无法实例化 int 列表属性：传了会直接抛异常。
    expect(FLOW_SWIMLANE_OPTIONS["elk.layered.considerModelOrder.groupModelOrder.cmEnforcedGroupOrders"])
      .toBeUndefined();
    expect(FLOW_SWIMLANE_OPTIONS["elk.edgeRouting"]).toBe("ORTHOGONAL");
  });

  it("每个节点都声明 FIXED_SIDE 端口；早退分支额外有 SOUTH 端口", () => {
    const graph = flowSwimlaneGraph(scenarioA());
    for (const child of graph.children ?? []) {
      expect(child.layoutOptions?.["elk.portConstraints"]).toBe("FIXED_SIDE");
      const sides = (child.ports ?? []).map((port) => port.layoutOptions?.["elk.port.side"]);
      expect(sides).toContain("WEST");
      expect(sides).toContain("EAST");
      expect(child.layoutOptions?.["elk.layered.considerModelOrder.groupModelOrder.crossingMinimizationId"])
        .toMatch(/^[0-3]$/);
    }
    // `mw:rate_limit` 有一条早退分支：必须声明 SOUTH 端口。
    const rateLimit = graph.children?.find((child) => child.id === "mw:rate_limit");
    expect(rateLimit?.ports?.map((port) => port.layoutOptions?.["elk.port.side"])).toContain("SOUTH");
  });

  it("端口口径与画布 handle 同源：ELK 端口 id = `flowPortId`，早退出边走 SOUTH（P0-1）", () => {
    const input = scenarioA();
    const nodeById = new Map(input.nodes.map((node) => [node.id, node]));
    const graph = flowSwimlaneGraph(input);
    // 每个 ELK 端口都能被 `flowNodePorts` 复现（ReactFlow `<Handle>` 用同一份 id）。
    for (const child of graph.children ?? []) {
      const declared = (child.ports ?? []).map((port) => port.id).sort();
      const expected = flowNodePorts(child.id, input.edges, nodeById).map((side) => flowPortId(child.id, side)).sort();
      expect(declared).toEqual(expected);
    }
    // 早退出边（`mw:rate_limit → exit:429`）走 SOUTH，主干出边走 EAST，入边恒定 WEST。
    const south = input.edges.findIndex((edge) => edge.src === "mw:rate_limit" && edge.dst === "exit:429");
    const trunk = input.edges.findIndex((edge) => edge.src === "mw:rate_limit" && edge.dst === "mw:auth");
    expect(flowEdgeSourceSide(input.edges[south]!, nodeById)).toBe("south");
    expect(flowEdgeSourceSide(input.edges[trunk]!, nodeById)).toBe("east");
    const elkEdges = graph.edges ?? [];
    expect(elkEdges[south]?.sources).toEqual([flowPortId("mw:rate_limit", "south")]);
    expect(elkEdges[south]?.targets).toEqual([flowPortId("exit:429", "west")]);
    expect(elkEdges[trunk]?.sources).toEqual([flowPortId("mw:rate_limit", "east")]);
    // 异常出边同理走 SOUTH（不跟主干抢 EAST 端口）。
    const exception = input.edges.findIndex((edge) => edge.kind === "exception");
    expect(flowEdgeSourceSide(input.edges[exception]!, nodeById)).toBe("south");
  });

  it("卡片高度按内容行数自适应，早退胶囊不再被压成 40px 直角方框（P1-UI-4）", () => {
    const input = scenarioA();
    const nodeById = new Map(input.nodes.map((node) => [node.id, node]));
    for (const node of input.nodes) {
      const size = flowNodeSize(node);
      const rows = flowCardRows(node).total;
      const content = CARD_PADDING_Y + CARD_HEAD_HEIGHT + CARD_LABEL_HEIGHT + rows * (CARD_ROW_HEIGHT + CARD_ROW_GAP);
      // 内容永远装得下：旧口径固定 64px + `overflow: hidden` 会裁掉风险行。
      expect(size.height, `${node.id} 高度装不下 ${rows} 行`).toBeGreaterThanOrEqual(content);
      if (isEarlyExitNode(node)) {
        expect(size.height).toBeGreaterThanOrEqual(SWIMLANE_EARLY_EXIT_HEIGHT);
        expect(size.height).toBeGreaterThan(40);
        expect(size.width).toBeGreaterThanOrEqual(160);
      }
    }
    // 带谓词 + 副作用 + 风险的卡片必须高于旧的最小高度。
    const withRisk = input.nodes.filter((node) => flowCardRows(node).total >= 2);
    expect(withRisk.length).toBeGreaterThan(0);
    for (const node of withRisk) expect(flowNodeSize(node).height).toBeGreaterThan(64);
    // 构图里用的是同一份尺寸（ELK 不会拿到旧高度）。
    const graph = flowSwimlaneGraph(input);
    for (const child of graph.children ?? []) {
      const node = nodeById.get(child.id);
      if (!node) continue;
      expect(child.height).toBe(flowNodeSize(node).height);
    }
  });

  it("模型序确定性：同一份 ICFG 两次得到同一 children 顺序，且入口在前", () => {
    const input = scenarioA();
    const first = modelOrder(input);
    const second = modelOrder(scenarioA());
    expect(first).toEqual(second);
    expect(first[0]).toBe("c:getUserById");
    expect(new Set(first).size).toBe(input.nodes.length);
  });
});

describe("横泳道几何门禁（真实 elkjs）", () => {
  it("任意两节点重叠面积为 0", async () => {
    const input = scenarioA();
    const geometry = await layoutFlowSwimlane(input, engine);
    const ids = Object.keys(geometry.positions);
    expect(ids.length).toBe(input.nodes.length);
    const rects = ids.map((id) => ({ id, ...geometry.positions[id]! }));
    for (let left = 0; left < rects.length; left += 1) {
      for (let right = left + 1; right < rects.length; right += 1) {
        const a = rects[left];
        const b = rects[right];
        if (!a || !b) continue;
        expect(overlapArea(a, b), `${a.id} 与 ${b.id} 重叠`).toBe(0);
      }
    }
  });

  it("四条泳道 Y 带严格分离且顺序固定（client → middleware → domain → data_cache）", async () => {
    const geometry = await layoutFlowSwimlane(scenarioA(), engine);
    for (let index = 0; index < SWIMLANES.length - 1; index += 1) {
      const upper = SWIMLANES[index];
      const lower = SWIMLANES[index + 1];
      if (!upper || !lower) continue;
      const upperBand = geometry.bands[upper];
      const lowerBand = geometry.bands[lower];
      if (!upperBand || !lowerBand) continue;
      expect(upperBand.max, `${upper} 应整体在 ${lower} 之上`).toBeLessThan(lowerBand.min);
      // 最小净空：不只是「不重叠」，要给可读留白。
      expect(lowerBand.min - upperBand.max).toBeGreaterThanOrEqual(SWIMLANE_LANE_GAP - 1);
    }
  });

  it("同泳道主干节点 X 单调递增（回边不翻转主时间轴）", async () => {
    const geometry = await layoutFlowSwimlane(scenarioA(), engine);
    const trunk = ["mw:tracing", "mw:rate_limit", "mw:auth", "d:get_user"];
    for (let index = 0; index < trunk.length - 1; index += 1) {
      const current = trunk[index];
      const next = trunk[index + 1];
      if (!current || !next) continue;
      const currentRect = geometry.positions[current];
      const nextRect = geometry.positions[next];
      expect(currentRect, current).toBeDefined();
      expect(nextRect, next).toBeDefined();
      expect(currentRect!.x).toBeLessThan(nextRect!.x);
    }
    // 环回边（`d:error` → `d:get_user`，is_back_edge）不允许把 `d:error` 放到主干左侧。
    const get = geometry.positions["d:get_user"];
    const error = geometry.positions["d:error"];
    expect(error!.x).toBeGreaterThanOrEqual(get!.x);
  });

  it("早退胶囊紧贴触发它的分支节点（距离有界）", async () => {
    const geometry = await layoutFlowSwimlane(scenarioA(), engine);
    const pairs: Array<[string, string]> = [
      ["mw:rate_limit", "exit:429"],
      ["mw:auth", "exit:401"],
      ["dc:db_find", "d:not_found"],
    ];
    for (const [trigger, capsule] of pairs) {
      const source = rectOf(geometry, trigger);
      const target = rectOf(geometry, capsule);
      const dx = Math.max(0, target.x - (source.x + source.width), source.x - (target.x + target.width));
      const dy = Math.max(0, target.y - (source.y + source.height), source.y - (target.y + target.height));
      expect(Math.hypot(dx, dy), `${capsule} 离 ${trigger} 太远`).toBeLessThan(520);
    }
  });

  it("跨泳道往返边不回绕成全图外缘的 2 倍环", async () => {
    const input = scenarioA();
    const laneById = new Map(input.nodes.map((node) => [node.id, node.lane]));
    const geometry = await layoutFlowSwimlane(input, engine);
    const width = geometry.bounds.maxX - geometry.bounds.minX;
    const height = geometry.bounds.maxY - geometry.bounds.minY;
    const crossLane = input.edges.filter((edge) => laneById.get(edge.src) !== laneById.get(edge.dst));
    // domain ↔ data&cache 的往返在场景 A 里至少有 4 条，门禁不能因为找不到样本而空转。
    expect(crossLane.length).toBeGreaterThanOrEqual(4);
    for (const edge of crossLane) {
      const index = input.edges.indexOf(edge);
      const route = geometry.edges[flowEdgeId(index)];
      expect(route, `${edge.src} → ${edge.dst} 没有路由`).toBeDefined();
      for (const point of route!.points) {
        // 允许半个图宽/高的必要绕行，超过就意味着整边外绕了一圈。
        expect(point.x).toBeGreaterThanOrEqual(geometry.bounds.minX - width / 2);
        expect(point.x).toBeLessThanOrEqual(geometry.bounds.maxX + width / 2);
        expect(point.y).toBeGreaterThanOrEqual(geometry.bounds.minY - height / 2);
        expect(point.y).toBeLessThanOrEqual(geometry.bounds.maxY + height / 2);
      }
    }
    // 显式的 data&cache → domain 回流边必须存在且被路由。
    const backToDomain = input.edges.findIndex((edge) => edge.src === "dc:audit_emit" && edge.dst === "d:ok_db");
    expect(backToDomain).toBeGreaterThanOrEqual(0);
    expect(geometry.edges[flowEdgeId(backToDomain)]).toBeDefined();
  });

  it("正交边折点仍然正交，且端点贴在节点盒子上", async () => {
    const input = scenarioA();
    const geometry = await layoutFlowSwimlane(input, engine);
    for (const [id, route] of Object.entries(geometry.edges)) {
      for (let index = 0; index < route.points.length - 1; index += 1) {
        const start = route.points[index];
        const end = route.points[index + 1];
        if (!start || !end) continue;
        const horizontal = Math.abs(start.y - end.y) < 0.6;
        const vertical = Math.abs(start.x - end.x) < 0.6;
        expect(horizontal || vertical, `${id} 第 ${index} 段不是正交段`).toBe(true);
      }
      const edgeIndex = Number(id.replace(/^e/, ""));
      const edge = input.edges[edgeIndex];
      if (!edge) continue;
      const srcRect = geometry.positions[edge.src];
      const dstRect = geometry.positions[edge.dst];
      if (!srcRect || !dstRect) continue;
      const first = route.points[0];
      const last = route.points.at(-1);
      expect(first).toBeDefined();
      expect(last).toBeDefined();
      expect(first!.x).toBeGreaterThanOrEqual(srcRect.x - 1);
      expect(first!.x).toBeLessThanOrEqual(srcRect.x + srcRect.width + 1);
      expect(last!.x).toBeGreaterThanOrEqual(dstRect.x - 1);
      expect(last!.x).toBeLessThanOrEqual(dstRect.x + dstRect.width + 1);
    }
  });

  it("场景 B（事务回滚）同样保持零重叠与泳道分离", async () => {
    const view = sampleOrderFlowView();
    const geometry = await layoutFlowSwimlane({ nodes: view.icfg_nodes, edges: view.icfg_edges }, engine);
    const ids = Object.keys(geometry.positions);
    for (let left = 0; left < ids.length; left += 1) {
      for (let right = left + 1; right < ids.length; right += 1) {
        const a = ids[left];
        const b = ids[right];
        if (!a || !b) continue;
        expect(overlapArea(geometry.positions[a]!, geometry.positions[b]!)).toBe(0);
      }
    }
    const domain = boundsOf(geometry, "domain");
    const data = boundsOf(geometry, "data_cache");
    expect(domain.max).toBeLessThan(data.min);
    const early = view.icfg_nodes.filter(isEarlyExitNode).map((node) => node.id);
    expect(early.length).toBeGreaterThan(0);
    for (const id of early) expect(geometry.positions[id]).toBeDefined();
  });

  it("跨泳道 2 点水平边经带投影后仍锁死源/目标端口且保持正交 Z 形（不扯飞端点）", () => {
    const view = sampleBusinessFlowView();
    const template = view.icfg_nodes[0]!;
    const clientNode: BusinessFlowNode = {
      ...template,
      id: "c:caller",
      label: "caller",
      lane: "client",
      predicate: null,
      http_status: null,
      effects: [],
    };
    const domainNode: BusinessFlowNode = {
      ...template,
      id: "d:handler",
      label: "handler",
      lane: "domain",
      predicate: null,
      http_status: null,
      effects: [],
    };
    const edge: BusinessFlowEdge = {
      src: "c:caller",
      dst: "d:handler",
      kind: "call",
      label: null,
      is_back_edge: false,
      converges_to: null,
    };
    // 模拟 ELK 把两端节点放在同一 Y=20 的 2 点水平边（projection 会把 domainNode 拉到下方泳道）。
    const flatPositions = {
      "c:caller": { x: 0, y: 20, width: 208, height: 64 },
      "d:handler": { x: 320, y: 20, width: 208, height: 64 },
    };
    const flatRoutes = {
      e0: {
        points: [{ x: 208, y: 52 }, { x: 320, y: 52 }],
        labelPos: { x: 264, y: 52 },
      },
    };
    const geometry = projectSwimlaneBands(flatPositions, flatRoutes, {
      nodes: [clientNode, domainNode],
      edges: [edge],
    });
    const srcPos = geometry.positions["c:caller"]!;
    const dstPos = geometry.positions["d:handler"]!;
    expect(dstPos.y).toBeGreaterThan(srcPos.y + srcPos.height);
    const route = geometry.edges.e0!;
    // 首尾点必须精确留在平移后的端口中心 Y（不被拉斜或扯飞）。
    expect(route.points[0]).toEqual({ x: 208, y: srcPos.y + 32 });
    expect(route.points.at(-1)).toEqual({ x: 320, y: dstPos.y + 32 });
    expect(route.points.length).toBeGreaterThanOrEqual(4);
    for (let index = 0; index < route.points.length - 1; index += 1) {
      const start = route.points[index]!;
      const end = route.points[index + 1]!;
      expect(Math.abs(start.x - end.x) <= 0.5 || Math.abs(start.y - end.y) <= 0.5).toBe(true);
    }
  });
});
