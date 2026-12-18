import { describe, expect, it } from "vitest";
import ELK from "elkjs/lib/elk.bundled.js";
import type {
  ContractEdge,
  ContractEndpointCard,
  ContractPartyNode,
  ContractsView,
} from "../api/types";
import { contractContainerKey, contractPartyKey } from "../shared/contractsShared";
import {
  CONTRACTS_LAYOUT_OPTIONS,
  CONTRACT_BUS_ID,
  contractEdgeLinks,
  contractsLayoutGraph,
} from "./contractsGraph";
import { extractElkLayout } from "./routes";

const endpoint: ContractEndpointCard = {
  id: "endpoint:http:GET:/api/view/arch",
  protocol: "http",
  method: "GET",
  path: "/api/view/arch",
  label: "GET /api/view/arch",
  health: "connected",
  file: "crates/karta-viz-server/src/api.rs",
  line: 10,
  caller_count: 1,
  handler_count: 1,
};

const client: ContractPartyNode = {
  side: "client",
  container_id: "container:web",
  id: "web/src/api/client.ts::HttpBridgeClient::arch",
  label: "HttpBridgeClient::arch",
  kind: "method",
  file: "web/src/api/client.ts",
  line: 38,
};

const server: ContractPartyNode = {
  side: "server",
  container_id: "container:crates/karta-viz-server",
  id: "crates/karta-viz-server/src/api.rs::Bridge::api",
  label: "Bridge::api",
  kind: "function",
  file: "crates/karta-viz-server/src/api.rs",
  line: 12,
};

const callEdge: ContractEdge = {
  src: client.id,
  dst: endpoint.id,
  relation: "calls_endpoint",
  confidence: "EXTRACTED",
  file: "web/src/api/client.ts",
  line: 39,
};

const handleEdge: ContractEdge = {
  src: endpoint.id,
  dst: server.id,
  relation: "handled_by",
  confidence: "EXTRACTED",
  file: "crates/karta-viz-server/src/api.rs",
  line: 11,
};

function sampleView(overrides: Partial<ContractsView> = {}): ContractsView {
  return {
    summary: {
      total_endpoints: 1,
      connected_count: 1,
      dangling_client_count: 0,
      orphan_server_count: 0,
    },
    client_groups: [{ id: "container:web", label: "web", path: "web", endpoint_count: 1, party_count: 1 }],
    server_groups: [{
      id: "container:crates/karta-viz-server",
      label: "karta-viz-server",
      path: "crates/karta-viz-server",
      endpoint_count: 1,
      party_count: 1,
    }],
    endpoints: [endpoint],
    parties: [client, server],
    edges: [callEdge, handleEdge],
    truncated: false,
    total_count: 1,
    ...overrides,
  };
}

describe("契约三段 ELK 图", () => {
  it("边按左右命名空间解析，缺参与方/端点的边不进入布局", () => {
    const links = contractEdgeLinks(sampleView());
    expect(links.map((link) => [link.id, link.source, link.target])).toEqual([
      ["e0", `client:${client.id}`, endpoint.id],
      ["e1", endpoint.id, `server:${server.id}`],
    ]);

    const dangling = contractEdgeLinks(sampleView({
      edges: [
        { ...callEdge, src: "web/src/api/client.ts::missing" },
        handleEdge,
        { ...handleEdge, dst: "crates/karta-viz-server/src/api.rs::missing" },
      ],
    }));
    expect(dangling.map((link) => link.id)).toEqual(["e1"]);
  });

  it("左容器/端点总线/右容器在同一条 root 布局输入中，跨容器边挂 root", () => {
    const graph = contractsLayoutGraph(sampleView());
    expect(graph.children?.map((node) => node.id)).toEqual([
      contractContainerKey("client", "container:web"),
      CONTRACT_BUS_ID,
      contractContainerKey("server", "container:crates/karta-viz-server"),
    ]);
    expect(graph.children?.[0]?.children?.map((node) => node.id))
      .toEqual([contractPartyKey(client)]);
    expect(graph.children?.[1]?.children?.map((node) => node.id)).toEqual([endpoint.id]);
    expect(graph.children?.[2]?.children?.map((node) => node.id))
      .toEqual([contractPartyKey(server)]);
    expect(graph.edges?.map((edge) => [edge.id, edge.sources, edge.targets])).toEqual([
      ["e0", [`client:${client.id}`], [endpoint.id]],
      ["e1", [endpoint.id], [`server:${server.id}`]],
    ]);
  });

  it("ELK 实际布局出三段顺序，sections 按容器原点转为绝对坐标", async () => {
    const graph = contractsLayoutGraph(sampleView());
    const laidOut = await new ELK().layout(graph, { layoutOptions: CONTRACTS_LAYOUT_OPTIONS });
    const extracted = extractElkLayout(laidOut);

    const clientContainer = extracted.positions[contractContainerKey("client", "container:web")];
    const serverContainer = extracted.positions[contractContainerKey("server", "container:crates/karta-viz-server")];
    const bus = extracted.positions[CONTRACT_BUS_ID];
    const endpointPosition = extracted.positions[endpoint.id];
    const clientPosition = extracted.positions[contractPartyKey(client)];
    const serverPosition = extracted.positions[contractPartyKey(server)];

    expect(clientContainer).toBeDefined();
    expect(serverContainer).toBeDefined();
    expect(bus).toBeDefined();
    expect(endpointPosition).toMatchObject({ parent: CONTRACT_BUS_ID });
    expect(clientPosition).toMatchObject({ parent: contractContainerKey("client", "container:web") });
    expect(serverPosition).toMatchObject({ parent: contractContainerKey("server", "container:crates/karta-viz-server") });

    // 三段顺序：左容器 → 端点总线 → 右容器；端点在总线内部。
    const endpointX = bus!.x + endpointPosition!.x;
    expect(clientContainer!.x + clientContainer!.width).toBeLessThanOrEqual(bus!.x + 0.5);
    expect(bus!.x + bus!.width).toBeLessThanOrEqual(serverContainer!.x + 0.5);
    expect(endpointX).toBeGreaterThanOrEqual(bus!.x);
    expect(endpointX + endpointPosition!.width).toBeLessThanOrEqual(bus!.x + bus!.width);

    const callRoute = extracted.edges.e0;
    const handleRoute = extracted.edges.e1;
    expect(callRoute?.points.length).toBeGreaterThanOrEqual(2);
    expect(handleRoute?.points.length).toBeGreaterThanOrEqual(2);

    // 若 sections 没有加上容器原点，右栏终点会落在 ~22px 的相对坐标；
    // 这里要求它落在右容器的绝对坐标之后。
    const handleEnd = handleRoute!.points.at(-1)!;
    expect(handleEnd.x).toBeGreaterThanOrEqual(serverContainer!.x + serverPosition!.x);
    // 左栏起点也在左容器的绝对坐标内。
    const callStart = callRoute!.points[0]!;
    expect(callStart.x).toBeGreaterThanOrEqual(clientContainer!.x + clientPosition!.x);
  });

  it("多容器 + 漂移/孤立/仅有定义端点仍能布局且所有节点有坐标", async () => {
    const dangling: ContractEndpointCard = {
      ...endpoint,
      id: "endpoint:http:POST:/api/missing",
      method: "POST",
      path: "/api/missing",
      label: "POST /api/missing",
      health: "dangling_client",
      signature: "unresolved_endpoint",
      file: "web/src/api/client.ts",
      line: 41,
      caller_count: 1,
      handler_count: 0,
    };
    const orphan: ContractEndpointCard = {
      id: "endpoint:mcp:query_contracts",
      protocol: "mcp",
      path: "query_contracts",
      label: "query_contracts",
      health: "orphan_server",
      file: endpoint.file,
      line: endpoint.line,
      caller_count: 0,
      handler_count: 1,
    };
    const definitionOnly: ContractEndpointCard = {
      id: "endpoint:rpc:svc.Api/Ping",
      protocol: "rpc",
      path: "svc.Api/Ping",
      label: "svc.Api/Ping",
      health: "orphan_server",
      file: endpoint.file,
      line: endpoint.line,
      caller_count: 0,
      handler_count: 0,
    };
    const clientB: ContractPartyNode = {
      ...client,
      id: "web/src/views/flow/FlowView.tsx::mount",
      label: "mount",
      file: "web/src/views/flow/FlowView.tsx",
      container_id: "container:web",
    };
    const serverB: ContractPartyNode = {
      ...server,
      id: "crates/karta-mcp/src/tools.rs::query_contracts",
      label: "query_contracts",
      file: "crates/karta-mcp/src/tools.rs",
      container_id: "container:crates/karta-mcp",
    };
    const view = sampleView({
      client_groups: [
        { id: "container:web", label: "web", path: "web", endpoint_count: 2, party_count: 2 },
      ],
      server_groups: [
        {
          id: "container:crates/karta-viz-server",
          label: "karta-viz-server",
          path: "crates/karta-viz-server",
          endpoint_count: 1,
          party_count: 1,
        },
        {
          id: "container:crates/karta-mcp",
          label: "karta-mcp",
          path: "crates/karta-mcp",
          endpoint_count: 1,
          party_count: 1,
        },
      ],
      endpoints: [endpoint, dangling, orphan, definitionOnly],
      parties: [client, clientB, server, serverB],
      edges: [
        callEdge,
        { ...callEdge, src: clientB.id, dst: dangling.id, line: 42 },
        handleEdge,
        { ...handleEdge, src: orphan.id, dst: serverB.id, line: 21 },
      ],
    });
    const graph = contractsLayoutGraph(view);
    const laidOut = await new ELK().layout(graph, { layoutOptions: CONTRACTS_LAYOUT_OPTIONS });
    const extracted = extractElkLayout(laidOut);
    const bus = extracted.positions[CONTRACT_BUS_ID];
    expect(bus).toBeDefined();
    for (const endpoint of view.endpoints) {
      expect(extracted.positions[endpoint.id]).toMatchObject({ parent: CONTRACT_BUS_ID });
      const position = extracted.positions[endpoint.id]!;
      // 所有端点（含孤立/仅有定义）都被锁在中间总线容器内。
      expect(bus!.x + position.x).toBeGreaterThanOrEqual(bus!.x);
      expect(bus!.x + position.x + position.width).toBeLessThanOrEqual(bus!.x + bus!.width);
    }
    for (const party of view.parties) {
      expect(extracted.positions[contractPartyKey(party)]).toBeDefined();
    }
    expect(extracted.positions[contractContainerKey("client", "container:web")])
      .toBeDefined();
    expect(extracted.positions[contractContainerKey("server", "container:crates/karta-mcp")])
      .toBeDefined();
    expect(extracted.edges.e0?.points.length).toBeGreaterThanOrEqual(2);
    expect(extracted.edges.e1?.points.length).toBeGreaterThanOrEqual(2);
    expect(extracted.edges.e2?.points.length).toBeGreaterThanOrEqual(2);
    expect(extracted.edges.e3?.points.length).toBeGreaterThanOrEqual(2);
  });
});