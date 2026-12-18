import { describe, expect, it } from "vitest";
import type { ContractEdge, ContractEndpointCard, ContractPartyNode } from "../../api/types";
import { CONTRACT_BUS_ID, contractEdgeLinks } from "../../layout/contractsGraph";
import type { LayoutPosition } from "../../layout/types";
import {
  CONTRACT_FOCUS_MARGIN,
  CONTRACT_FOCUS_MAX_ZOOM,
  CONTRACT_FOCUS_MIN_ZOOM,
  contractAbsoluteRect,
  contractFocusEndpoint,
  contractFocusTarget,
  contractFocusViewport,
} from "./contractsFocus";

const CONTAINER = "server:container:crates/karta-viz-server";
const CLIENT_CONTAINER = "client:container:web";

function endpoint(overrides: Partial<ContractEndpointCard> = {}): ContractEndpointCard {
  return {
    id: "endpoint:http:GET:/api/one",
    protocol: "http",
    method: "GET",
    path: "/api/one",
    label: "GET /api/one",
    health: "connected",
    file: "crates/karta-viz-server/src/api.rs",
    line: 10,
    caller_count: 1,
    handler_count: 1,
    ...overrides,
  };
}

function party(overrides: Partial<ContractPartyNode> = {}): ContractPartyNode {
  return {
    side: "server",
    container_id: "container:crates/karta-viz-server",
    id: "crates/karta-viz-server/src/api.rs::Bridge::api",
    label: "Bridge::api",
    kind: "function",
    file: "crates/karta-viz-server/src/api.rs",
    line: 12,
    ...overrides,
  };
}

const clientParty = party({
  side: "client",
  container_id: "container:web",
  id: "web/src/api/client.ts::HttpBridgeClient::one",
  label: "HttpBridgeClient::one",
  kind: "method",
  file: "web/src/api/client.ts",
  line: 33,
});
const serverParty = party();

function callEdge(dst: string): ContractEdge {
  return {
    src: clientParty.id,
    dst,
    relation: "calls_endpoint",
    confidence: "EXTRACTED",
    file: "web/src/api/client.ts",
    line: 34,
  };
}

function handleEdge(src: string): ContractEdge {
  return {
    src,
    dst: serverParty.id,
    relation: "handled_by",
    confidence: "EXTRACTED",
    file: "crates/karta-viz-server/src/api.rs",
    line: 11,
  };
}

/** 三段布局：左客户端容器 (0,0,300x600) / 中总线 (400,0,320x600) / 右服务端容器 (900,0,300x600)。 */
function positions(): Record<string, LayoutPosition> {
  const target = endpoint().id;
  return {
    [CLIENT_CONTAINER]: { x: 0, y: 0, width: 300, height: 600 },
    [CONTRACT_BUS_ID]: { x: 400, y: 0, width: 320, height: 600 },
    [CONTAINER]: { x: 900, y: 0, width: 300, height: 600 },
    // 父相对坐标：端点在总线内 (22, 100) → 绝对 (422, 100)。
    [target]: { x: 22, y: 100, width: 276, height: 124, parent: CONTRACT_BUS_ID },
    // 参与方在各自容器内 (22, 240) → 绝对 (22, 240) / (922, 240)。
    [`client:${clientParty.id}`]: { x: 22, y: 240, width: 240, height: 86, parent: CLIENT_CONTAINER },
    [`server:${serverParty.id}`]: { x: 22, y: 240, width: 240, height: 86, parent: CONTAINER },
  };
}

describe("契约初始焦点：目标端点选择", () => {
  it("优先首个已联通 HTTP 端点，与数据顺序一致", () => {
    const picked = contractFocusEndpoint([
      endpoint({ id: "mcp", protocol: "mcp", health: "orphan_server" }),
      endpoint({ id: "first-http" }),
      endpoint({ id: "second-http" }),
    ]);
    expect(picked?.id).toBe("first-http");
  });

  it("没有已联通 HTTP 时退到首个已联通端点，再退到首个端点", () => {
    expect(contractFocusEndpoint([
      endpoint({ id: "orphan", health: "orphan_server" }),
      endpoint({ id: "connected-mcp", protocol: "mcp", health: "connected" }),
    ])?.id).toBe("connected-mcp");
    expect(contractFocusEndpoint([
      endpoint({ id: "dangling", health: "dangling_client" }),
      endpoint({ id: "orphan", health: "orphan_server" }),
    ])?.id).toBe("dangling");
    expect(contractFocusEndpoint([])).toBeNull();
  });
});

describe("契约初始焦点：绝对坐标换算", () => {
  it("累加 parent 链把父相对坐标转成画布绝对坐标", () => {
    expect(contractAbsoluteRect(positions(), endpoint().id)).toEqual({
      x: 422,
      y: 100,
      width: 276,
      height: 124,
    });
    expect(contractAbsoluteRect(positions(), `server:${serverParty.id}`)).toEqual({
      x: 922,
      y: 240,
      width: 240,
      height: 86,
    });
  });

  it("节点缺失或 parent 链断裂/成环时返回 null（不定位也不死循环）", () => {
    const broken = positions();
    broken[CONTRACT_BUS_ID] = { x: 400, y: 0, width: 320, height: 600 };
    broken[endpoint().id] = {
      x: 22, y: 100, width: 276, height: 124, parent: "missing:bus",
    };
    expect(contractAbsoluteRect(broken, endpoint().id)).toBeNull();
    expect(contractAbsoluteRect(positions(), "endpoint:absent")).toBeNull();

    const cyclic = positions();
    cyclic[endpoint().id] = {
      x: 22, y: 100, width: 276, height: 124, parent: CONTRACT_BUS_ID,
    };
    cyclic[CONTRACT_BUS_ID] = { x: 400, y: 0, width: 320, height: 600, parent: endpoint().id };
    expect(contractAbsoluteRect(cyclic, endpoint().id)).toBeNull();
  });
});

describe("契约初始焦点：包围盒", () => {
  it("并集覆盖目标端点与其真实边的调用方/处理方", () => {
    const view = { endpoints: [endpoint()] };
    const links = contractEdgeLinks({
      endpoints: view.endpoints,
      parties: [clientParty, serverParty],
      edges: [callEdge(endpoint().id), handleEdge(endpoint().id)],
    });
    const target = contractFocusTarget(view, links, positions());
    expect(target).not.toBeNull();
    // 左参与方 x=22 .. 右参与方右边界 922+240=1162；上端点 y=100 .. 下参与方 240+86=326。
    expect(target?.rect).toEqual({ x: 22, y: 100, width: 1140, height: 226 });
    expect(target?.endpointRect).toEqual({ x: 422, y: 100, width: 276, height: 124 });
    expect(target?.endpointId).toBe(endpoint().id);
    expect(target?.key).toBe(`${endpoint().id}|22|100|1140|226`);
  });

  it("无关端点的边不进入包围盒；同一布局给出同一身份键", () => {
    const other = endpoint({ id: "endpoint:http:GET:/api/two", path: "/api/two" });
    const view = { endpoints: [endpoint(), other] };
    const links = contractEdgeLinks({
      endpoints: view.endpoints,
      parties: [clientParty, serverParty],
      edges: [callEdge(other.id), handleEdge(endpoint().id)],
    });
    const first = contractFocusTarget(view, links, positions());
    // 只有处理方在包围盒里：左右两侧分别是端点与处理方。
    expect(first?.rect).toEqual({ x: 422, y: 100, width: 740, height: 226 });
    expect(contractFocusTarget(view, links, positions())?.key).toBe(first?.key);
  });

  it("端点没有真实边时只框端点本身；布局未就位时不定位", () => {
    const view = { endpoints: [endpoint({ health: "orphan_server" })] };
    expect(contractFocusTarget(view, [], positions())?.rect).toEqual({
      x: 422, y: 100, width: 276, height: 124,
    });
    expect(contractFocusTarget({ endpoints: [endpoint()] }, [], {})).toBeNull();
    expect(contractFocusTarget({ endpoints: [] }, [], positions())).toBeNull();
  });
});

describe("契约初始焦点：视口换算", () => {
  const rect = { x: 22, y: 100, width: 1140, height: 226 };
  const endpointRect = { x: 422, y: 100, width: 276, height: 124 };

  it("装得下时居中并留出边距，zoom 不超过可读上限", () => {
    const viewport = contractFocusViewport(rect, { width: 1188, height: 787 }, { anchor: endpointRect });
    expect(viewport).toEqual({ x: 592, y: 213, zoom: CONTRACT_FOCUS_MAX_ZOOM });
  });

  it("装不下时贴着可读下限，并改用目标端点自身居中", () => {
    const huge = { x: 0, y: 0, width: 2400, height: 4000 };
    expect(contractFocusViewport(huge, { width: 1188, height: 787 })).toEqual({
      x: 1200, y: 2000, zoom: CONTRACT_FOCUS_MIN_ZOOM,
    });
    expect(contractFocusViewport(huge, { width: 1188, height: 787 }, { anchor: endpointRect })).toEqual({
      x: 560, y: 162, zoom: CONTRACT_FOCUS_MIN_ZOOM,
    });
    // 窄画布同理：主卡居中可读，左右参与方交给平移。
    expect(contractFocusViewport(
      rect,
      { width: 668, height: 787 },
      { anchor: endpointRect },
    )).toEqual({ x: 560, y: 162, zoom: CONTRACT_FOCUS_MIN_ZOOM });
  });

  it("边距参与适配计算，退化尺寸也不产生非法 zoom", () => {
    const tall = { x: 0, y: 0, width: 400, height: 1000 };
    const available = (787 - CONTRACT_FOCUS_MARGIN * 2) / 1000;
    expect(contractFocusViewport(tall, { width: 1188, height: 787 }).zoom)
      .toBeCloseTo(Math.min(CONTRACT_FOCUS_MAX_ZOOM, Math.max(CONTRACT_FOCUS_MIN_ZOOM, available)), 6);
    const degenerate = contractFocusViewport(
      { x: 0, y: 0, width: 0, height: 0 },
      { width: 0, height: 0 },
    );
    expect(degenerate.zoom).toBe(CONTRACT_FOCUS_MAX_ZOOM);
    expect(Number.isFinite(degenerate.x)).toBe(true);
    expect(Number.isFinite(degenerate.y)).toBe(true);
  });
});