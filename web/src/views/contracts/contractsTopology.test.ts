import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import type {
  ContractEdge,
  ContractEndpointCard,
  ContractFlowEdge,
  ContractFlowNode,
  ContractFlowRole,
  ContractGroupCard,
  ContractPartyNode,
  ContractsView,
  Relation,
} from "../../api/types";
import { contractParams } from "../../state/params";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { parseRecipe, serializeRecipe } from "../../state/recipeUrl";
import * as overviewModule from "./contractsTopology";
import {
  buildContractOverview,
  recipeForContractEndpoint,
  recipeForContractGroup,
  recipeForContractOverview,
} from "./contractsTopology";

const EMPTY_SIGNALS: ContractEndpointCard["signals"] = {
  dangling_client: false,
  zero_in_repo_callers: true,
  zero_test_refs: true,
  no_downstream_effects: true,
  read_method_has_write_effect: null,
  cross_domain_drift: [],
  similar_endpoints: [],
};

function flowNode(
  id: string,
  label: string,
  role: ContractFlowRole,
  kind: ContractFlowNode["kind"] = role === "endpoint" ? "api_endpoint" : "function",
): ContractFlowNode {
  return { id, label, role, kind, file: "src/routes.rs", line: 12, signature: null, is_test: false };
}

function flowEdge(src: string, dst: string, relation: Relation = "calls"): ContractFlowEdge {
  return {
    src,
    dst,
    relation,
    confidence: "EXTRACTED",
    file: "src/routes.rs",
    line: 13,
    effect: null,
    modality: null,
    call_count: 1,
    occurrences: [{ file: "src/routes.rs", line: 13 }],
    contract_role: null,
  };
}

function endpoint(
  id: string,
  path: string,
  options: Partial<ContractEndpointCard> = {},
): ContractEndpointCard {
  const method = options.method ?? "GET";
  const base: ContractEndpointCard = {
    id,
    protocol: "http",
    method,
    path,
    label: `${method} ${path}`,
    health: "connected",
    file: "src/routes/orders.rs",
    line: 10,
    caller_count: 0,
    handler_count: 1,
    domain_id: null,
    handler_signatures: ["fn handler()"],
    referenced_types: [],
    test_caller_count: 0,
    effects: {
      reads_tables: [],
      writes_tables: [],
      emits_events: [],
      external_calls: [],
      is_pure_utility: false,
    },
    signals: { ...EMPTY_SIGNALS, similar_endpoints: [], cross_domain_drift: [] },
    deprecated: false,
    doc: null,
    flow: {
      nodes: [flowNode(id, `${method} ${path}`, "endpoint", "api_endpoint")],
      edges: [],
    },
  };
  return { ...base, ...options, id, path };
}

function group(
  id: string,
  label: string,
  options: Partial<ContractGroupCard> = {},
): ContractGroupCard {
  return {
    id,
    label,
    protocol: "http",
    prefix: "",
    domain_id: null,
    route_files: [label],
    tables: [],
    // 故意放入失真的后端全量统计，验证模型只按当前可见端点重算卡片口径。
    signal_counts: { dangling: 99, read_write: 0, overlap: 0, cross_domain: 0, deprecated: 0 },
    summary: { total_endpoints: 99, connected_count: 0, dangling_client_count: 99, orphan_server_count: 0 },
    ...options,
  };
}

function party(
  side: ContractPartyNode["side"],
  id: string,
  containerId: string,
  file: string,
): ContractPartyNode {
  return {
    side,
    id,
    container_id: containerId,
    label: id.split("::").at(-1) ?? id,
    kind: "function",
    file,
    line: 5,
    signature: null,
  };
}

function contractEdge(
  src: string,
  dst: string,
  relation: ContractEdge["relation"],
  line = 20,
): ContractEdge {
  return { src, dst, relation, confidence: "EXTRACTED", file: "web/src/api.ts", line };
}

function projection(partial: Partial<ContractsView> = {}): ContractsView {
  const endpoints = partial.endpoints ?? [];
  const groups = partial.groups ?? [];
  return {
    summary: { total_endpoints: endpoints.length, connected_count: 0, dangling_client_count: 0, orphan_server_count: 0 },
    client_groups: [],
    server_groups: [],
    groups,
    group_edges: [],
    endpoints,
    parties: [],
    edges: [],
    truncated: false,
    total_count: endpoints.length,
    ...partial,
  };
}

describe("L1 契约全景纯模型", () => {
  it("空数据或空可见端点集合返回空聚簇与零模块计数，不伪造分组、边或告警", () => {
    const staleGroup = group("contract-group:route:src/routes/stale.rs", "src/routes/stale.rs");
    const view = projection({
      groups: [staleGroup],
      summary: { total_endpoints: 8, connected_count: 3, dangling_client_count: 5, orphan_server_count: 0 },
      group_edges: [{
        src_container_id: "container:web",
        group_id: staleGroup.id,
        dst_container_id: null,
        call_count: 8,
        handler_count: 0,
        dangling_count: 5,
      }],
    });
    const empty = buildContractOverview(view, []);
    expect(empty).toEqual({
      groups: [],
      clusters: [],
      clientModuleCount: 0,
      clientEndpointCount: 0,
      serverModuleCount: 0,
      serverEndpointCount: 0,
      endpointCount: 0,
    });
    expect(buildContractOverview(projection(), [])).toEqual(empty);
  });

  it("按真实 group_ids 与可见端点重算卡片健康、信号和去重下游服务数，并去重输入端点", () => {
    const gA = group("g-a", "src/routes/orders.rs", { route_files: ["src/routes/orders.rs"] });
    const gB = group("g-b", "src/routes/users.rs", { route_files: ["src/routes/users.rs"] });
    const serviceShared = flowNode("src/svc.rs::OrderService", "OrderService", "service");
    const serviceExtra = flowNode("src/svc.rs::AuditService", "AuditService", "service");
    const e1 = endpoint("ep-1", "/api/orders", {
      group_ids: [gA.id],
      flow: {
        nodes: [
          flowNode("ep-1", "GET /api/orders", "endpoint", "api_endpoint"),
          flowNode("caller:1", "caller1", "caller"),
          serviceShared,
          serviceExtra,
        ],
        edges: [flowEdge("caller:1", "ep-1", "calls_endpoint"), flowEdge("ep-1", serviceShared.id)],
      },
    });
    const e2 = endpoint("ep-2", "/api/orders/:id", {
      group_ids: [gA.id],
      flow: {
        nodes: [flowNode("ep-2", "GET /api/orders/:id", "endpoint", "api_endpoint"), serviceShared],
        edges: [flowEdge("ep-2", serviceShared.id)],
      },
      signals: {
        ...EMPTY_SIGNALS,
        similar_endpoints: [{
          endpoint_id: "ep-other",
          label: "GET /other",
          shared_tables: [],
          shared_calls: [],
          shared_types: [],
          jaccard_bps: 6000,
        }],
      },
    });
    const e3 = endpoint("ep-3", "/api/users", {
      file: "src/routes/users.rs",
      group_ids: [gB.id],
      flow: { nodes: [flowNode("ep-3", "GET /api/users", "endpoint", "api_endpoint")], edges: [] },
    });
    const hidden = endpoint("ep-hidden", "/api/orders/hidden", { group_ids: [gA.id] });
    const view = projection({ groups: [gA, gB], endpoints: [e1, e2, e3, hidden] });

    const model = buildContractOverview(view, [e3, e1, e2, e1]);
    expect(model.endpointCount).toBe(3);
    expect(model.groups.map(({ group: card }) => card.id)).toEqual([gA.id, gB.id]);
    const cardA = model.groups.find(({ group: card }) => card.id === gA.id)!;
    expect(cardA.endpoints.map((item) => item.id)).toEqual([e1.id, e2.id]);
    expect(cardA.group.summary).toEqual({
      total_endpoints: 2,
      connected_count: 2,
      dangling_client_count: 0,
      orphan_server_count: 0,
    });
    expect(cardA.group.signal_counts).toEqual({
      dangling: 0,
      read_write: 0,
      overlap: 1,
      cross_domain: 0,
      deprecated: 0,
    });
    // serviceShared 被两条接口使用但只计一次，serviceExtra 计一次；不纳入 endpoint/caller 节点。
    expect(cardA.downstreamServiceCount).toBe(2);
    const cardB = model.groups.find(({ group: card }) => card.id === gB.id)!;
    expect(cardB.endpoints.map((item) => item.id)).toEqual([e3.id]);
    expect(cardB.downstreamServiceCount).toBe(0);
    expect(model.groups.some(({ endpoints: members }) => members.some((item) => item.id === hidden.id))).toBe(false);
  });

  it("危险与健康统计只认 dangling_client；orphan_server、无测试和无副作用保持中性", () => {
    const g = group("g-health", "src/routes/health.rs", { route_files: ["src/routes/health.rs"] });
    const connected = endpoint("ep-connected", "/api/ok", { group_ids: [g.id], health: "connected" });
    const orphan = endpoint("ep-orphan", "/api/hook", {
      group_ids: [g.id],
      health: "orphan_server",
      signals: { ...EMPTY_SIGNALS, zero_in_repo_callers: true, zero_test_refs: false, no_downstream_effects: false },
    });
    const dangling = endpoint("ep-dangling", "/api/missing", {
      group_ids: [g.id],
      health: "dangling_client",
      handler_count: 0,
      caller_count: 1,
      signals: { ...EMPTY_SIGNALS, dangling_client: true, zero_in_repo_callers: false },
    });
    const orphanDeprecated = endpoint("ep-old", "/api/old", {
      group_ids: [g.id],
      health: "orphan_server",
      deprecated: true,
    });
    const view = projection({ groups: [g], endpoints: [connected, orphan, dangling, orphanDeprecated] });
    const model = buildContractOverview(view, [orphan, connected, orphanDeprecated, dangling]);
    expect(model.groups).toHaveLength(1);
    const summary = model.groups[0]!.group.summary;
    expect(summary).toEqual({
      total_endpoints: 4,
      connected_count: 1,
      dangling_client_count: 1,
      orphan_server_count: 2,
    });
    expect(summary.connected_count + summary.dangling_client_count + summary.orphan_server_count)
      .toBe(summary.total_endpoints);
    expect(model.groups[0]!.group.signal_counts).toEqual({
      dangling: 1,
      read_write: 0,
      overlap: 0,
      cross_domain: 0,
      deprecated: 1,
    });
    expect(model.groups[0]!.downstreamServiceCount).toBe(0);
  });

  it("模块耦合条只按真实 client/server 边与对应侧参与方聚合，去重并按可见端点过滤", () => {
    const g = group("g-mod", "src/routes/mod.rs", { route_files: ["src/routes/mod.rs"] });
    const e1 = endpoint("ep-m1", "/api/m1", { group_ids: [g.id] });
    const e2 = endpoint("ep-m2", "/api/m2", { group_ids: [g.id] });
    const eOutside = endpoint("ep-outside", "/api/outside", { group_ids: [g.id] });
    const sharedPartyId = "src/shared.rs::invoke";
    const parties: ContractPartyNode[] = [
      party("client", "c1", "container:web-a", "web/a.ts"),
      party("client", "c2", "container:web-a", "web/a.ts"),
      party("client", sharedPartyId, "container:web-b", "web/b.ts"),
      party("server", "h1", "container:api-a", "src/a.rs"),
      party("server", "h2", "container:api-b", "src/b.rs"),
      // 与客户端同字符串 ID 的服务端参与方必须落在服务端模块命名空间。
      party("server", sharedPartyId, "container:api-shared", "src/shared.rs"),
    ];
    const edges: ContractEdge[] = [
      contractEdge("c1", e1.id, "calls_endpoint", 101),
      contractEdge("c2", e1.id, "calls_endpoint", 102),
      contractEdge(sharedPartyId, e1.id, "calls_endpoint", 103), // client|sharedPartyId 存在 → web-b
      contractEdge("c1", eOutside.id, "calls_endpoint", 104), // 不属于当前可见端点
      contractEdge("missing-client", e1.id, "calls_endpoint", 105), // 非真实参与方
      contractEdge("c1", e1.id, "calls", 106), // 非 calls_endpoint
      contractEdge(e1.id, "h1", "handled_by", 107),
      contractEdge(e1.id, "h2", "handled_by", 108),
      contractEdge(eOutside.id, "h2", "handled_by", 109), // 非可见端点
      contractEdge(e1.id, "missing-handler", "handled_by", 110),
      contractEdge(e1.id, sharedPartyId, "handled_by", 111), // server|sharedPartyId → api-shared
      contractEdge(e2.id, "h1", "handled_by", 112), // e2 只有处理方边、无仓内调用边
    ];
    const view = projection({
      groups: [g],
      endpoints: [e1, e2, eOutside],
      parties,
      edges,
      // group_edges 不能替代精确边证据，也不能在缺少对应 parties 时凭空计数。
      group_edges: [{
        src_container_id: "container:phantom",
        group_id: g.id,
        dst_container_id: "container:phantom-server",
        call_count: 50,
        handler_count: 50,
        dangling_count: 0,
      }],
    });

    const model = buildContractOverview(view, [e1]);
    expect(model.clientModuleCount).toBe(2); // web-a（两个调用方合并）、web-b
    expect(model.clientEndpointCount).toBe(1); // e1 被三个客户端调用仍只算 1 个端点
    expect(model.serverModuleCount).toBe(3); // api-a、api-b、api-shared
    expect(model.serverEndpointCount).toBe(1);

    const both = buildContractOverview(view, [e1, e2, eOutside]);
    expect(both.clientModuleCount).toBe(2);
    expect(both.clientEndpointCount).toBe(2); // eOutside 也计入，因为这次它在可见集合中
    expect(both.serverModuleCount).toBe(3);
    expect(both.serverEndpointCount).toBe(3);
  });

  it("未解析路由置顶，业务域按域聚簇，同名父目录的不同路径不混簇且排序确定", () => {
    const unresolved = group("contract-group:route:unresolved:http", "未解析路由", {
      route_files: [],
      prefix: "/apis/missing",
      signal_counts: { dangling: 1, read_write: 0, overlap: 0, cross_domain: 0, deprecated: 0 },
    });
    const domainB = group("g-domain-b", "billing/users.rs", { domain_id: "billing", route_files: [] });
    const domainA = group("g-domain-a", "billing/orders.rs", { domain_id: "billing", route_files: [] });
    const pathA = group("g-path-a", "src/a/shared/users.rs", { domain_id: null, route_files: ["src/a/shared/users.rs"] });
    const pathB = group("g-path-b", "src/b/shared/users.rs", { domain_id: null, route_files: ["src/b/shared/users.rs"] });
    const groups = [pathB, domainA, unresolved, pathA, domainB];
    const endpoints = groups.map((g) => endpoint(`ep-${g.id}`, `/${g.id}`, { group_ids: [g.id], file: g.route_files[0] ?? "src/unresolved.rs" }));
    const model = buildContractOverview(projection({ groups, endpoints }), endpoints);

    expect(model.groups[0]!.group.label).toBe("未解析路由");
    expect(model.clusters[0]).toMatchObject({ id: "unresolved", label: "未解析路由" });
    expect(model.clusters.map((cluster) => cluster.id)).toEqual([
      "unresolved",
      "domain:billing",
      "directory:src/a/shared",
      "directory:src/b/shared",
    ]);
    expect(model.clusters.find((cluster) => cluster.id === "domain:billing")!.groups).toHaveLength(2);
    expect(model.groups).toHaveLength(5);
  });

  it("旧输入顺序与重复聚簇结果确定性稳定", () => {
    const g1 = group("g1", "src/z/users.rs", { route_files: ["src/z/users.rs"] });
    const g2 = group("g2", "src/z/orders.rs", { route_files: ["src/z/orders.rs"] });
    const e1 = endpoint("ep1", "/1", { group_ids: [g1.id] });
    const e2 = endpoint("ep2", "/2", { group_ids: [g2.id] });
    const view = projection({ groups: [g1, g2], endpoints: [e1, e2] });
    const forward = buildContractOverview(view, [e1, e2]);
    const reverse = buildContractOverview(view, [e2, e1]);
    expect(forward.groups.map((item) => item.group.id)).toEqual(reverse.groups.map((item) => item.group.id));
    expect(forward.clusters.map((item) => item.id)).toEqual(reverse.clusters.map((item) => item.id));
  });
});

describe("契约三层 recipe 导航纯函数", () => {
  function contextRecipe(): ViewRecipe {
    return {
      ...defaultRecipe(),
      view: "contracts",
      contractDisplay: "endpoint",
      contractGroup: "contract-group:route:src/old.rs",
      contractEndpoint: "endpoint:http:GET:/old",
      contractSearch: "orders",
      contractSignal: "overlap",
      contractProtocols: ["http"],
      contractGroupBy: "route_file",
      contractHideTests: false,
      filters: { ...defaultRecipe().filters, extracted_only: true },
    };
  }

  it("回全景清理组与端点选择；进分组保留组上下文并清端点；进接口保留必要上下文", () => {
    const recipe = contextRecipe();
    const snapshot = structuredClone(recipe);

    const overview = recipeForContractOverview(recipe);
    expect(overview).toMatchObject({
      view: "contracts",
      contractDisplay: "overview",
      contractGroup: null,
      contractEndpoint: null,
    });

    const grouped = recipeForContractGroup(overview, "contract-group:route:src/new.rs");
    expect(grouped).toMatchObject({
      view: "contracts",
      contractDisplay: "group",
      contractGroup: "contract-group:route:src/new.rs",
      contractEndpoint: null,
    });

    const detailed = recipeForContractEndpoint(grouped, "endpoint:http:POST:/api/orders");
    expect(detailed).toMatchObject({
      view: "contracts",
      contractDisplay: "endpoint",
      contractGroup: "contract-group:route:src/new.rs",
      contractEndpoint: "endpoint:http:POST:/api/orders",
    });

    const crossGroup = recipeForContractEndpoint(recipe, "endpoint:http:GET:/cross", "contract-group:domain:billing");
    expect(crossGroup.contractGroup).toBe("contract-group:domain:billing");
    const groupLess = recipeForContractEndpoint(recipe, "endpoint:http:GET:/lonely", null);
    expect(groupLess.contractGroup).toBeNull();
    expect(groupLess.contractEndpoint).toBe("endpoint:http:GET:/lonely");

    for (const next of [overview, grouped, detailed, crossGroup, groupLess]) {
      expect(next.contractSearch).toBe("orders");
      expect(next.contractSignal).toBe("overlap");
      expect(next.contractProtocols).toEqual(["http"]);
      expect(next.contractGroupBy).toBe("route_file");
      expect(next.contractHideTests).toBe(false);
      expect(next.filters).toEqual(recipe.filters);
      // 前端 L2 分组焦点绝不能下传为后端 group 过滤。
      expect(contractParams(next).group).toBeNull();
      expect(contractParams(next).health).toEqual([]);
      expect(contractParams(next).scope).toBeNull();
      expect(contractParams(next).path_prefix).toBeNull();
    }
    expect(recipe).toEqual(snapshot);
  });

  it("三层 URL 往返一致，不写出旧字段，diagnostics/topology 旧值不复活", () => {
    const base = contextRecipe();
    const states = [
      recipeForContractOverview(base),
      recipeForContractGroup(base, "contract-group:http:/api/orders"),
      recipeForContractEndpoint(base, "endpoint:http:GET:/api/orders", "contract-group:http:/api/orders"),
    ];
    for (const state of states) {
      const encoded = serializeRecipe(state);
      const params = new URLSearchParams(encoded);
      expect(params.get("contract_display")).toBe(state.contractDisplay);
      expect(params.get("contract_group")).toBe(state.contractGroup);
      expect(params.get("contract_endpoint")).toBe(state.contractEndpoint);
      for (const legacyKey of ["health", "scope", "path_prefix"]) {
        expect(params.has(legacyKey)).toBe(false);
      }
      const decoded = parseRecipe(encoded);
      expect(decoded.contractDisplay).toBe(state.contractDisplay);
      expect(decoded.contractGroup).toBe(state.contractGroup);
      expect(decoded.contractEndpoint).toBe(state.contractEndpoint);
    }

    for (const legacy of ["diagnostics", "topology", "bogus"]) {
      const parsed = parseRecipe(`v=contracts&contract_display=${legacy}&health=connected&scope=web&path_prefix=/old`);
      expect(parsed.contractDisplay).toBe("group");
      expect("contractHealth" in parsed).toBe(false);
      expect("contractScope" in parsed).toBe(false);
      expect("contractPathPrefix" in parsed).toBe(false);
      const navigated = recipeForContractOverview(parsed);
      expect(navigated.contractDisplay).toBe("overview");
      expect(serializeRecipe(navigated)).not.toContain(legacy);
    }
  });

  it("纯模型模块不恢复旧 ELK API、旧两态或诊断别名导出", () => {
    for (const retired of [
      "buildContractTopology",
      "contractTopologyGraph",
      "CONTRACT_TOPOLOGY_LAYOUT_OPTIONS",
      "recipeAfterTopologyGroupClick",
      "filterContractTopology",
      "contractTopologyEdgeTitle",
    ]) {
      expect(retired in overviewModule).toBe(false);
    }
    const source = readFileSync(new URL("./contractsTopology.ts", import.meta.url), "utf8");
    expect(source).not.toContain("elkjs");
    expect(source).not.toContain("ElkNode");
    expect(source).not.toContain('"diagnostics"');
    expect(source).not.toContain('"topology"');
  });
});
