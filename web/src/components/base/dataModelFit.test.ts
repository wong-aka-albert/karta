import { describe, expect, it } from "vitest";
import type { Node } from "@xyflow/react";
import {
  DATA_MODEL_FIT_OPTIONS,
  dataModelFitIdentity,
  shouldFitDataModel,
  type DataModelFitGate,
} from "./dataModelFit";

function node(
  id: string,
  x: number,
  y: number,
  width = 284,
  height = 150,
  extra: Partial<Node> = {},
): Node {
  return { id, position: { x, y }, width, height, data: {}, ...extra };
}

/** ownership 右侧「数据表列」里的几张表 + 一个模块容器，坐标取自 ELK 输出形状。 */
const ownershipNodes: Node[] = [
  node("container:orders", 0, 0, 300, 420),
  node("table:users", 412, 58, 284, 150),
  node("table:orders", 412, 242, 284, 150),
];

const ownershipIdentity = dataModelFitIdentity({
  mode: "ownership",
  focusTable: null,
  hops: 1,
  nodes: ownershipNodes,
});

const erdNodes: Node[] = [
  node("table:orders", 0, 0, 268, 140),
  node("table:users", 380, 0, 268, 140),
];

const erdIdentity = dataModelFitIdentity({
  mode: "erd",
  focusTable: "table:orders",
  hops: 1,
  nodes: erdNodes,
});

function gate(overrides: Partial<DataModelFitGate> = {}): DataModelFitGate {
  return {
    identity: ownershipIdentity,
    nodeCount: ownershipNodes.length,
    storeNodeCount: ownershipNodes.length,
    nodesInitialized: true,
    containerReady: true,
    request: 0,
    fitted: null,
    ...overrides,
  };
}

describe("数据模型视口适配（测量感知）", () => {
  it("适配口径保持既有：padding .1 / maxZoom 1 / 一次性视口设置（duration 0）", () => {
    expect(DATA_MODEL_FIT_OPTIONS.padding).toBe(0.1);
    expect(DATA_MODEL_FIT_OPTIONS.maxZoom).toBe(1);
    expect(DATA_MODEL_FIT_OPTIONS.duration).toBe(0);
    expect(DATA_MODEL_FIT_OPTIONS.minZoom).toBe(0.05);
  });

  it("布局未就位（没有节点）时没有身份，绝不 fit", () => {
    expect(dataModelFitIdentity({ mode: "ownership", focusTable: null, hops: 1, nodes: [] })).toBeNull();
    expect(shouldFitDataModel(gate({ identity: null }))).toBe(false);
  });

  it("身份包含模式、焦点表、跳数与 ELK 坐标签名；任一变化都要重新适配", () => {
    expect(ownershipIdentity).toBeTruthy();
    expect(ownershipIdentity).not.toBe(erdIdentity);
    // 同一次布局重复计算身份是稳定的（不会因为重渲染反复 fit）。
    expect(dataModelFitIdentity({
      mode: "ownership",
      focusTable: null,
      hops: 1,
      nodes: ownershipNodes.map((item) => ({ ...item })),
    })).toBe(ownershipIdentity);
    // 模式内的筛选/焦点/跳数变化都是新身份。
    expect(dataModelFitIdentity({ mode: "ownership", focusTable: null, hops: 2, nodes: ownershipNodes }))
      .not.toBe(ownershipIdentity);
    expect(dataModelFitIdentity({ mode: "ownership", focusTable: "table:users", hops: 1, nodes: ownershipNodes }))
      .not.toBe(ownershipIdentity);
    // 同一批节点但布局坐标不同（重新布局）也是新身份。
    expect(dataModelFitIdentity({
      mode: "ownership",
      focusTable: null,
      hops: 1,
      nodes: [node("container:orders", 0, 0, 300, 420), node("table:users", 500, 58), node("table:orders", 412, 242)],
    })).not.toBe(ownershipIdentity);
    // 方向身份独立参与签名：即便某次桩布局坐标恰好相同，方向切换也必定触发重新适配。
    const rightDirection = dataModelFitIdentity({
      mode: "ownership", focusTable: null, hops: 1, nodes: ownershipNodes, direction: "RIGHT",
    });
    const downDirection = dataModelFitIdentity({
      mode: "ownership", focusTable: null, hops: 1, nodes: ownershipNodes, direction: "DOWN",
    });
    expect(rightDirection).toBe(ownershipIdentity);
    expect(downDirection).not.toBe(rightDirection);
  });

  it("hover/选中/overlay 高亮/拖拽样式都不改身份（ReactFlow 的装饰字段不进签名）", () => {
    const decorated = ownershipNodes.map((item) => ({
      ...item,
      selected: true,
      className: "focus-node dimmed-node",
      style: { opacity: 0.25 },
      data: { ...item.data, hovered: true },
    }));
    expect(dataModelFitIdentity({ mode: "ownership", focusTable: null, hops: 1, nodes: decorated }))
      .toBe(ownershipIdentity);
  });

  it("只有全部节点量出宽高、画布量出尺寸后才 fit（首次进入的 zoom=1 裁切就是这里漏掉的）", () => {
    expect(shouldFitDataModel(gate())).toBe(true);
    expect(shouldFitDataModel(gate({ nodesInitialized: false }))).toBe(false);
    expect(shouldFitDataModel(gate({ containerReady: false }))).toBe(false);
  });

  it("受控 nodes 还落后于布局（半布局坐标）时拒绝 fit，等它追上再适配", () => {
    expect(shouldFitDataModel(gate({ storeNodeCount: 1 }))).toBe(false);
    expect(shouldFitDataModel(gate({ storeNodeCount: 0 }))).toBe(false);
    // 追上之后同一次渲染就能适配，不会永久卡住。
    expect(shouldFitDataModel(gate({ storeNodeCount: ownershipNodes.length }))).toBe(true);
  });

  it("同一身份只适配一次：选中表 / Blast / Inspector / Audit / 拖拽 / 面板尺寸变化都不重置视口", () => {
    const fitted = { identity: ownershipIdentity as string, request: 0 };
    // 选中、Inspector 打开（面板变窄 → 容器尺寸变化）、overlay 切换都不会重算身份。
    expect(shouldFitDataModel(gate({ fitted }))).toBe(false);
    expect(shouldFitDataModel(gate({ fitted, containerReady: true }))).toBe(false);
    // 身份变了（切到 orders 的 1 跳 ERD）才重新适配。
    expect(shouldFitDataModel(gate({
      fitted,
      identity: erdIdentity,
      nodeCount: erdNodes.length,
      storeNodeCount: erdNodes.length,
    }))).toBe(true);
    // 切回 ownership 是又一次新身份（上一次适配的是 ERD）。
    expect(shouldFitDataModel(gate({ fitted: { identity: erdIdentity as string, request: 0 } }))).toBe(true);
  });

  it("「重置布局」用请求序号显式要求全图适配一次，之后同身份仍然安静", () => {
    const fitted = { identity: ownershipIdentity as string, request: 0 };
    expect(shouldFitDataModel(gate({ fitted, request: 1 }))).toBe(true);
    expect(shouldFitDataModel(gate({ fitted: { ...fitted, request: 1 }, request: 1 }))).toBe(false);
  });
});