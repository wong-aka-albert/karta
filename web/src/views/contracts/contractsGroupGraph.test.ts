import { describe, expect, it } from "vitest";
import type {
  ContractEndpointCard,
  ContractFlowEdge,
  ContractFlowNode,
  ContractFlowRole,
  Relation,
} from "../../api/types";
import {
  buildContractGroupGraph,
  contractGroupConnectedIds,
  qualifiedContractFlowLabel,
} from "./contractsGroupGraph";

function flowNode(
  id: string,
  label: string,
  role: ContractFlowRole,
  kind: ContractFlowNode["kind"] = "function",
): ContractFlowNode {
  return {
    id,
    label,
    role,
    kind,
    file: `src/${role}.rs`,
    line: 10,
    signature: null,
    is_test: false,
  };
}

function flowEdge(
  src: string,
  dst: string,
  relation: Relation = "calls",
  line = 12,
): ContractFlowEdge {
  return {
    src,
    dst,
    relation,
    confidence: "EXTRACTED",
    file: "src/routes.rs",
    line,
    effect: relation === "reads_table" ? "db_read" : null,
    modality: relation === "reads_table" ? "must" : null,
    call_count: 1,
    occurrences: [{ file: "src/routes.rs", line }],
    contract_role: null,
  };
}

function endpoint(
  id: string,
  path: string,
  nodes: ContractFlowNode[],
  edges: ContractFlowEdge[],
  options: { method?: string; handlerCount?: number; health?: ContractEndpointCard["health"] } = {},
): ContractEndpointCard {
  const method = options.method ?? "GET";
  return {
    id,
    protocol: "http",
    method,
    path,
    label: `${method} ${path}`,
    health: options.health ?? "connected",
    file: `src/routes/${path.replaceAll("/", "_")}.rs`,
    line: 8,
    caller_count: 1,
    handler_count: options.handlerCount ?? (nodes.some((node) => node.role === "handler") ? 1 : 0),
    domain_id: null,
    handler_signatures: [],
    referenced_types: [],
    test_caller_count: 0,
    effects: {
      reads_tables: [],
      writes_tables: [],
      emits_events: [],
      external_calls: [],
      is_pure_utility: false,
    },
    signals: {
      dangling_client: false,
      zero_in_repo_callers: false,
      zero_test_refs: false,
      no_downstream_effects: false,
      read_method_has_write_effect: null,
      cross_domain_drift: [],
      similar_endpoints: [],
    },
    deprecated: false,
    doc: null,
    flow: { nodes, edges },
  };
}

function basicFlow(
  endpointId: string,
  handlerId: string,
  extras: ContractFlowNode[] = [],
  extraEdges: ContractFlowEdge[] = [],
): { nodes: ContractFlowNode[]; edges: ContractFlowEdge[] } {
  return {
    nodes: [
      flowNode(`caller:${endpointId}`, "webCaller", "caller"),
      flowNode(endpointId, endpointId, "endpoint", "api_endpoint"),
      flowNode(handlerId, handlerId.split("::").at(-1) ?? handlerId, "handler"),
      ...extras,
    ],
    edges: [
      flowEdge(`caller:${endpointId}`, endpointId, "calls_endpoint"),
      flowEdge(`caller:${endpointId}`, handlerId, "calls"),
      flowEdge(endpointId, handlerId, "handled_by"),
      ...extraEdges,
    ],
  };
}

describe("qualifiedContractFlowLabel", () => {
  it("从 id 提取泛化方法的 Type::method，普通标签保持不变", () => {
    expect(qualifiedContractFlowLabel({
      id: "crates/app/src/plugin.rs::PluginService::new",
      label: "new",
    })).toBe("PluginService::new");
    expect(qualifiedContractFlowLabel({
      id: "src/error.rs::AppError::from_state",
      label: "from_state",
    })).toBe("AppError::from_state");
    expect(qualifiedContractFlowLabel({
      id: "crate::config::AppConfig::default",
      label: "default",
    })).toBe("AppConfig::default");
    expect(qualifiedContractFlowLabel({
      id: "crate::dto::OrderDto::from",
      label: "from",
    })).toBe("OrderDto::from");

    expect(qualifiedContractFlowLabel({ id: "src/lib.rs::new", label: "new" })).toBe("new");
    expect(qualifiedContractFlowLabel({ id: "src/a.rs::foo::bar", label: "bar" })).toBe("bar");
    expect(qualifiedContractFlowLabel({
      id: "src/a.rs::PluginService::new",
      label: "PluginService::new",
    })).toBe("PluginService::new");
  });
});

describe("buildContractGroupGraph", () => {
  it("按 node.id 去重、排除 caller 及其边，用 endpoint.id 复用真实 handled_by，不伪造边", () => {
    const sharedHandler = flowNode("src/h.rs::sharedHandler", "sharedHandler", "handler");
    const sharedService = flowNode(
      "src/services/plugin.rs::PluginService::new",
      "new",
      "service",
      "struct",
    );
    const table = flowNode("table:orders", "orders", "table", "db_table");

    const f1 = basicFlow("ep-1", sharedHandler.id, [sharedService, table], [
      flowEdge(sharedHandler.id, sharedService.id),
      flowEdge(sharedHandler.id, table.id, "reads_table"),
      flowEdge("ep-1", "missing:ghost"),
      flowEdge("caller:ep-1", "table:phantom", "reads_table"),
    ]);
    // 同一 flow 内重复节点 / 边也不能产生重复模型节点或边。
    f1.nodes.push(sharedService);
    f1.edges.push(flowEdge(sharedHandler.id, sharedService.id));

    const f2 = basicFlow("ep-2", sharedHandler.id, [sharedService, table], [
      flowEdge(sharedHandler.id, sharedService.id),
      flowEdge(sharedHandler.id, table.id, "reads_table"),
    ]);

    const firstEndpoint = endpoint("ep-1", "/api/v1/orders", f1.nodes, f1.edges);
    const model = buildContractGroupGraph([
      firstEndpoint,
      endpoint("ep-2", "/api/v1/orders/:id", f2.nodes, f2.edges),
      firstEndpoint,
    ]);

    expect(model.endpointCount).toBe(2);
    expect(model.nodeCount).toBe(model.nodes.length);
    expect(new Set(model.nodes.map((node) => node.id)).size).toBe(model.nodes.length);
    expect(model.columns.map((column) => column.id)).toEqual([
      "endpoints",
      "handlers",
      "services",
      "resources",
    ]);
    expect(model.columns.reduce((sum, column) => sum + column.count, 0)).toBe(model.nodes.length);
    expect(model.columns[0]!.nodes.map((node) => node.id)).toEqual(["ep-1", "ep-2"]);
    expect(model.nodes.some((node) => node.role === "caller" || node.id.startsWith("caller:"))).toBe(false);
    expect(model.nodes.some((node) => node.id === "table:phantom")).toBe(false);

    const modelEdgesByPair = model.edges.map((edge) => `${edge.source}->${edge.target}:${edge.flowEdge.relation}`);
    expect(modelEdgesByPair.filter((key) => key === `${sharedHandler.id}->${sharedService.id}:calls`)).toHaveLength(1);
    expect(modelEdgesByPair.filter((key) => key.includes("handled_by"))).toEqual([
      `ep-1->${sharedHandler.id}:handled_by`,
      `ep-2->${sharedHandler.id}:handled_by`,
    ]);
    for (const edge of model.edges) {
      expect(edge.source).toBe(edge.flowEdge.src);
      expect(edge.target).toBe(edge.flowEdge.dst);
      const existsInInput = [f1, f2].some((flow) => flow.edges.some((raw) => (
        raw.src === edge.flowEdge.src
        && raw.dst === edge.flowEdge.dst
        && raw.relation === edge.flowEdge.relation
        && raw.line === edge.flowEdge.line
      )));
      expect(existsInInput).toBe(true);
      expect(edge.flowEdge.src.startsWith("caller:")).toBe(false);
      expect(edge.flowEdge.dst.startsWith("caller:")).toBe(false);
    }

    const service = model.nodes.find((node) => node.id === sharedService.id)!;
    expect(service.label).toBe("PluginService::new");
    expect(service.endpointIds).toEqual(["ep-1", "ep-2"]);
    expect(service.hitCount).toBe(2);
    expect(service.sharedLabel).toBe("2/2 个接口共享");
    expect(model.sharedResources.map((node) => node.id)).toContain(sharedService.id);
    expect(model.sharedResourceCount).toBe(model.sharedResources.length);

    expect(model.groupEndpoints.map((item) => item.shortPath)).toEqual([
      "/orders",
      "…/:id",
    ]);
    expect(model.groupEndpoints[0]).toMatchObject({
      id: "ep-1",
      nodeId: "ep-1",
      method: "GET",
      path: "/api/v1/orders",
      hasHandler: true,
    });
  });

  it("同组多接口命中同一稳定 effect 虚拟副作用节点时在 L2 合并为单节点", () => {
    const virtualEffect = flowNode(
      "effect:cache_read:session-cache",
      "session-cache",
      "resource",
      "unknown",
    );
    const handlerA = flowNode("src/a.rs::list_a", "list_a", "handler");
    const handlerB = flowNode("src/b.rs::list_b", "list_b", "handler");
    const flowA = basicFlow("ep-a", handlerA.id, [virtualEffect], [
      flowEdge(handlerA.id, virtualEffect.id, "uses", 31),
    ]);
    const flowB = basicFlow("ep-b", handlerB.id, [virtualEffect], [
      flowEdge(handlerB.id, virtualEffect.id, "uses", 41),
    ]);
    const model = buildContractGroupGraph([
      endpoint("ep-a", "/api/a", flowA.nodes, flowA.edges),
      endpoint("ep-b", "/api/b", flowB.nodes, flowB.edges),
    ]);
    const effectNodes = model.nodes.filter((node) => node.id === virtualEffect.id);
    expect(effectNodes).toHaveLength(1);
    expect(effectNodes[0]).toMatchObject({
      id: "effect:cache_read:session-cache",
      role: "resource",
      hitCount: 2,
      isShared: true,
      endpointIds: ["ep-a", "ep-b"],
    });
    expect(model.sharedResources.map((node) => node.id)).toContain(virtualEffect.id);
    expect(model.nodes.filter((node) => node.id.startsWith("effect:"))).toHaveLength(1);
    expect(model.edges.filter((edge) => edge.target === virtualEffect.id)).toHaveLength(2);
    expect(model.edges.filter((edge) => edge.source === handlerA.id && edge.target === virtualEffect.id)).toHaveLength(1);
    expect(model.edges.filter((edge) => edge.source === handlerB.id && edge.target === virtualEffect.id)).toHaveLength(1);
  });

  it("服务与资源按命中数降序再按 label/id 排序，并隐藏空列", () => {
    const sSharedB = flowNode("src/s.rs::Beta::from", "from", "service", "struct");
    const sSharedA = flowNode("src/s.rs::Alpha::from", "from", "service", "struct");
    const sSingle = flowNode("src/s.rs::OnlyOne", "OnlyOne", "service");
    const tableShared = flowNode("table:shared", "z_table", "table", "db_table");
    const eventSingle = flowNode("event:one", "a_event", "event", "event_channel");
    const externalShared = flowNode("external:pay", "PayAPI", "external");

    const make = (id: string, handlerLabel: string, extra: ContractFlowNode[]) => {
      const handler = flowNode(`src::${handlerLabel}`, handlerLabel, "handler");
      const flow = basicFlow(id, handler.id, extra, [
        ...extra.map((node) => flowEdge(handler.id, node.id)),
      ]);
      return endpoint(id, `/${id}`, flow.nodes, flow.edges, { handlerCount: 1 });
    };

    const e1 = make("e1", "z_handler", [sSharedB, sSharedA, sSingle, tableShared, externalShared]);
    const e2 = make("e2", "a_handler", [sSharedB, sSharedA, tableShared, eventSingle, externalShared]);
    const model = buildContractGroupGraph([e1, e2]);

    const services = model.columns.find((column) => column.id === "services")!;
    // from 标签限定后分别为 Alpha::from 与 Beta::from，二者均命中 2 次。
    expect(services.nodes.map((node) => node.label)).toEqual([
      "Alpha::from",
      "Beta::from",
      "OnlyOne",
    ]);
    expect(services.nodes.map((node) => node.hitCount)).toEqual([2, 2, 1]);

    const resources = model.columns.find((column) => column.id === "resources")!;
    expect(resources.nodes.map((node) => node.id)).toEqual([
      externalShared.id,
      tableShared.id,
      eventSingle.id,
    ]);
    expect(resources.nodes.map((node) => node.sharedLabel)).toEqual([
      "2/2 个接口共享",
      "2/2 个接口共享",
      null,
    ]);

    const handlers = model.columns.find((column) => column.id === "handlers")!;
    expect(handlers.nodes.map((node) => node.label)).toEqual(["a_handler", "z_handler"]);

    const endpointOnly = buildContractGroupGraph([
      endpoint("only", "/only", [flowNode("only", "only", "endpoint", "api_endpoint")], []),
    ]);
    expect(endpointOnly.columns.map((column) => column.id)).toEqual(["endpoints"]);
    expect(endpointOnly.edges).toEqual([]);
    expect(endpointOnly.sharedResources).toEqual([]);
    expect(endpointOnly.deviations).toEqual([]);
  });

  it("服务与资源同命中数时按 label 再按 id 决胜（含非泛化同名节点）", () => {
    const makeEndpoint = (id: string, serviceIds: string[]) => {
      const handler = flowNode(`h:${id}`, "handler", "handler");
      const services = serviceIds.map((serviceId) => flowNode(serviceId, "same", "service"));
      const flow = basicFlow(id, handler.id, services, services.map((node) => flowEdge(handler.id, node.id)));
      return endpoint(id, `/${id}`, flow.nodes, flow.edges);
    };
    const e1 = makeEndpoint("e1", ["svc-b", "svc-a"]);
    const e2 = makeEndpoint("e2", ["svc-b", "svc-a", "svc-c"]);
    const e3 = makeEndpoint("e3", ["svc-c"]);
    const model = buildContractGroupGraph([e1, e2, e3]);
    const services = model.columns.find((column) => column.id === "services")!;
    expect(services.nodes.every((node) => node.hitCount === 2)).toBe(true);
    // label 都是 same 时按 id 升序：svc-a、svc-b、svc-c。
    expect(services.nodes.map((node) => node.id)).toEqual(["svc-a", "svc-b", "svc-c"]);
  });

  it("deviations 仅统计带处理方接口，满足 >=50% 且 >=2 且有缺失时列出缺失接口", () => {
    const commonService = flowNode("svc:auth", "AuthService", "service");
    const halfService = flowNode("svc:half", "HalfService", "service");
    const fullService = flowNode("svc:full", "FullService", "service");
    const rareService = flowNode("svc:rare", "RareService", "service");

    const withServices = (id: string, path: string, extra: ContractFlowNode[]) => {
      const handler = flowNode(`h:${id}`, `handler_${id}`, "handler");
      const flow = basicFlow(id, handler.id, extra, extra.map((node) => flowEdge(handler.id, node.id)));
      return endpoint(id, path, flow.nodes, flow.edges);
    };
    const handlerless = (id: string, services: ContractFlowNode[]) => endpoint(
      id,
      `/orphan/${id}`,
      [flowNode(id, id, "endpoint", "api_endpoint"), ...services],
      services.map((node) => flowEdge(id, node.id)),
      { handlerCount: 0 },
    );

    const model = buildContractGroupGraph([
      withServices("e1", "/api/a", [commonService, halfService, fullService]),
      withServices("e2", "/api/b", [commonService, halfService, fullService]),
      withServices("e3", "/api/c", [commonService, fullService]),
      withServices("e4", "/api/d", [fullService, rareService]),
      handlerless("e5", [commonService, halfService]),
    ]);

    expect(model.deviations.map((item) => item.serviceId).sort()).toEqual([
      "svc:auth",
      "svc:half",
    ]);
    const authGap = model.deviations.find((item) => item.serviceId === "svc:auth")!;
    expect(authGap).toMatchObject({
      kind: "service-usage-gap",
      serviceLabel: "AuthService",
      hitCount: 3,
      handlerEndpointCount: 4,
      ratio: 0.75,
      missingEndpointIds: ["e4"],
      coveredEndpointIds: ["e1", "e2", "e3"],
    });
    expect(authGap.missingEndpoints.map((item) => item.id)).toEqual(["e4"]);
    expect(authGap.message).toContain("AuthService 被 3/4");

    const halfGap = model.deviations.find((item) => item.serviceId === "svc:half")!;
    expect(halfGap.hitCount).toBe(2);
    expect(halfGap.ratio).toBe(0.5);
    expect(halfGap.missingEndpointIds).toEqual(["e3", "e4"]);

    // 无 handler 接口不参与分母或缺失列表：svc 在 2/2 带处理方接口全覆盖，即使只占全部 2/3 接口也不报差异。
    const covered = flowNode("svc:covered", "CoveredService", "service");
    const oneOfThree = flowNode("svc:one", "OneService", "service");
    const noFalsePositive = buildContractGroupGraph([
      withServices("h1", "/api/h1", [covered, oneOfThree]),
      withServices("h2", "/api/h2", [covered]),
      handlerless("orphan", [covered, oneOfThree]),
    ]);
    // oneOfThree 只命中 1 个带处理方接口（另加 1 个无 handler 接口），也不能因总命中数 >=2 而误报。
    expect(noFalsePositive.deviations).toEqual([]);

    // 带处理方接口不足 2 个时不产出 deviations。
    const onlyOneHandled = buildContractGroupGraph([
      withServices("single", "/api/single", [commonService]),
      handlerless("orphan-a", [commonService]),
      handlerless("orphan-b", []),
    ]);
    expect(onlyOneHandled.deviations).toEqual([]);
  });

  it("contractGroupConnectedIds 计算上游 + 下游 BFS，不向兄弟分支扩散", () => {
    const s = flowNode("svc:shared", "Shared", "service");
    const tableA = flowNode("table:a", "a", "table", "db_table");
    const tableB = flowNode("table:b", "b", "table", "db_table");
    const siblingService = flowNode("svc:sibling", "Sibling", "service");

    const f1 = basicFlow("e1", "h1", [s, tableA, siblingService], [
      flowEdge("h1", s.id),
      flowEdge(s.id, tableA.id, "reads_table"),
      flowEdge("h1", siblingService.id),
    ]);
    const f2 = basicFlow("e2", "h2", [s, tableB], [
      flowEdge("h2", s.id),
      flowEdge(s.id, tableB.id, "reads_table"),
    ]);
    const model = buildContractGroupGraph([
      endpoint("e1", "/1", f1.nodes, f1.edges),
      endpoint("e2", "/2", f2.nodes, f2.edges),
    ]);

    const fromService = contractGroupConnectedIds(model, s.id);
    expect(fromService.nodes).toEqual(new Set([
      s.id,
      "e1",
      "e2",
      "h1",
      "h2",
      tableA.id,
      tableB.id,
    ]));
    expect(fromService.nodes.has(siblingService.id)).toBe(false);
    expect(fromService.nodes.has("caller:e1")).toBe(false);
    for (const edge of model.edges) {
      const expected = fromService.nodes.has(edge.source) && fromService.nodes.has(edge.target);
      expect(fromService.edges.has(edge.id)).toBe(expected);
    }

    // 从 e1 向下游 BFS 可穿过共享服务到 tableA/tableB，但不会逆流到 e2 或 h2。
    const fromEndpoint = contractGroupConnectedIds(model, "e1");
    expect(fromEndpoint.nodes).toEqual(new Set([
      "e1",
      "h1",
      s.id,
      tableA.id,
      tableB.id,
      siblingService.id,
    ]));
    expect(fromEndpoint.nodes.has("e2")).toBe(false);
    expect(fromEndpoint.nodes.has("h2")).toBe(false);

    const missing = contractGroupConnectedIds(model, "does-not-exist");
    expect(missing.nodes.size).toBe(0);
    expect(missing.edges.size).toBe(0);
  });
});
