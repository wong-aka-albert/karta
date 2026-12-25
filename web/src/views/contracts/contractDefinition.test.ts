import { describe, expect, it } from "vitest";
import type {
  ContractEndpointCard,
  ContractFlowEdge,
  ContractFlowNode,
  ContractFlowOccurrence,
  ContractHandlerPorts,
  ContractTypeRef,
  NodeKind,
} from "../../api/types";
import ELK from "elkjs/lib/elk.bundled.js";
import { extractElkLayout } from "../../layout/routes";
import { buildContractGroupGraph } from "./contractsGroupGraph";
import { haloPostsEndpoint, uploadAttachmentEndpoint } from "./haloPostsFixture";
import {
  CONTRACT_FLOW_LAYOUT_OPTIONS,
  buildContractDefinitionDisplay,
  buildContractDefinitionModel,
  contractDefinitionDtoSemantics,
  contractDefinitionEdgePresentation,
  contractDigestLinkedChildLabels,
  contractDtoRoleCode,
  contractDtoRoleLabel,
  contractEndpointDefinition,
  contractFlowCallCount,
  contractFlowCallerCallSite,
  contractFlowDigestCountText,
  contractFlowDigestItemText,
  contractFlowDigestView,
  contractFlowDtoSemantics,
  contractFlowEdgeLabel,
  contractFlowEdgeLinks,
  contractFlowEdgeStyle,
  contractFlowEdgeTitle,
  contractFlowLayoutGraph,
  contractFlowLayoutOptions,
  contractFlowNodeLocationText,
  contractFlowNodeRoleLabel,
  contractFlowNodeSize,
  contractFlowNodeSummary,
  contractFlowOccurrences,
  contractFlowRoleLabel,
  contractTypeMentionsLabel,
  parseContractTypeSummary,
  pathEdgeFromFlowEdge,
} from "./contractsDiagnostic";

// ---------------------------------------------------------------------------
// 夹具
// ---------------------------------------------------------------------------

function flowNode(
  partial: Partial<ContractFlowNode> & Pick<ContractFlowNode, "id" | "label" | "role">,
): ContractFlowNode {
  return {
    kind: "function",
    file: "src/lib.rs",
    line: 1,
    signature: null,
    is_test: false,
    ...partial,
  };
}

function flowEdge(
  partial: Partial<ContractFlowEdge> & Pick<ContractFlowEdge, "src" | "dst">,
): ContractFlowEdge {
  const line = partial.line ?? 10;
  const file = partial.file;
  return {
    relation: "calls",
    confidence: "EXTRACTED",
    ...(file !== undefined ? { file } : {}),
    line,
    effect: null,
    modality: null,
    call_count: 1,
    occurrences: [file ? { file, line } : { file: null, line }],
    contract_role: null,
    ...partial,
  };
}

type LegacyFlowEdge = Omit<ContractFlowEdge, "call_count" | "occurrences" | "contract_role">;
function legacyEdge(edge: LegacyFlowEdge): ContractFlowEdge {
  return edge as unknown as ContractFlowEdge;
}

function legacyNode(node: Omit<ContractFlowNode, "is_test">): ContractFlowNode {
  return node as unknown as ContractFlowNode;
}

function endpoint(
  id: string,
  nodes: ContractFlowNode[],
  edges: ContractFlowEdge[],
  extra: Partial<ContractEndpointCard> = {},
): ContractEndpointCard {
  return {
    id,
    protocol: "http",
    method: "POST",
    path: "/api/items",
    label: "POST /api/items",
    health: "connected",
    file: "src/routes.rs",
    line: 5,
    signature: "create_item - Create item",
    caller_count: 1,
    handler_count: 1,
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
      zero_test_refs: true,
      no_downstream_effects: false,
      read_method_has_write_effect: null,
      cross_domain_drift: [],
      similar_endpoints: [],
    },
    deprecated: false,
    doc: null,
    flow: { nodes, edges },
    ...extra,
  };
}

function handlerPortFixture(
  partial: Pick<ContractHandlerPorts, "signature" | "handler_name"> & Partial<ContractHandlerPorts>,
): ContractHandlerPorts {
  return {
    structured: true,
    inputs: [],
    outputs: [],
    errors: [],
    ...partial,
  };
}

// ---------------------------------------------------------------------------
// 1. 新 TS schema + L3 定义图规范化
// ---------------------------------------------------------------------------

describe("契约 API 新 schema 夹具与 L3 定义图模型", () => {
  it("ContractTypeRef / ContractFlowNode / ContractFlowEdge 必填新字段可类型检查并保留旧字段", () => {
    const typeRef: ContractTypeRef = {
      id: "src/dto.rs::CreateReq",
      label: "CreateReq",
      kind: "struct",
      file: "src/dto.rs",
      line: 3,
      role: "request",
      summary: "id: u64, name: String",
    };
    const node: ContractFlowNode = flowNode({
      id: "src/dto.rs::CreateReq",
      label: "CreateReq",
      role: "dto",
      kind: "struct",
      signature: typeRef.summary,
      is_test: false,
    });
    const occurrence: ContractFlowOccurrence = { file: "src/routes.rs", line: 10 };
    const edge: ContractFlowEdge = flowEdge({
      src: "endpoint:http:POST:/api/items",
      dst: typeRef.id,
      relation: "references",
      confidence: "EXTRACTED",
      file: "src/routes.rs",
      line: 10,
      effect: null,
      modality: null,
      call_count: 1,
      occurrences: [occurrence],
      contract_role: "request",
    });
    expect(typeRef.role).toBe("request");
    expect(typeRef.summary).toContain("id: u64");
    expect(node.is_test).toBe(false);
    expect(edge.call_count).toBe(1);
    expect(edge.occurrences).toEqual([occurrence]);
    expect(edge.contract_role).toBe("request");
  });

  it("只消费真实 flow：分类 DTO / 表 / 生产与测试 caller，缺失端点节点不伪造", () => {
    const prodCaller = flowNode({ id: "web/api.ts::createItem", label: "createItem", role: "caller", file: "web/api.ts", line: 4 });
    const endpointNode = flowNode({ id: "ep", label: "POST /api/items", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 10 });
    const testCaller = flowNode({ id: "tests/api.rs::creates_item", label: "creates_item", role: "caller", file: "tests/api.rs", line: 7, is_test: true });
    const handler = flowNode({ id: "h", label: "create_item", role: "handler", file: "src/routes.rs", line: 12 });
    const service = flowNode({ id: "svc", label: "ItemService", role: "service", kind: "struct", file: "src/svc.rs", line: 2 });
    const table = flowNode({ id: "table:items", label: "items", role: "table", kind: "db_table", file: "db/schema.sql", line: 2, signature: "id: bigint PK, name: text" });
    const dto = flowNode({ id: "dto:CreateReq", label: "CreateReq", role: "dto", kind: "struct", file: "src/dto.rs", line: 3, signature: "name: String, tags: Vec<String, A>" });
    const subDto = flowNode({ id: "dto:Tag", label: "Tag", role: "dto", kind: "enum", file: "src/dto.rs", line: 9, signature: "A, B, Custom(Config, u32)" });
    const nodes = [prodCaller, endpointNode, testCaller, handler, service, table, dto, subDto];
    const edges = [
      flowEdge({ src: prodCaller.id, dst: "ep", relation: "calls_endpoint", file: "web/api.ts", line: 5 }),
      flowEdge({ src: "ep", dst: "h", relation: "handled_by", file: "src/routes.rs", line: 10 }),
      flowEdge({ src: testCaller.id, dst: "ep", relation: "calls_endpoint", file: "tests/api.rs", line: 8 }),
      flowEdge({ src: testCaller.id, dst: "h", relation: "calls", file: "tests/api.rs", line: 9 }),
      flowEdge({ src: "h", dst: "svc", relation: "calls", file: "src/routes.rs", line: 14 }),
      flowEdge({ src: "h", dst: "table:items", relation: "reads_table", file: "src/routes.rs", line: 15, effect: "db_read", modality: "must" }),
      flowEdge({ src: "ep", dst: dto.id, relation: "references", file: "src/routes.rs", line: 10, contract_role: "request" }),
      flowEdge({ src: dto.id, dst: subDto.id, relation: "has_field", file: "src/dto.rs", line: 4 }),
    ];
    const card = endpoint("ep", nodes, edges);
    const model = buildContractDefinitionModel(card);
    expect(model.nodes.map((node) => node.id)).toEqual(nodes.map((node) => node.id));
    expect(model.endpointNode?.id).toBe("ep");
    expect(model.dtoNodes.map((node) => node.id)).toEqual(["dto:CreateReq", "dto:Tag"]);
    expect(model.tableNodes.map((node) => node.id)).toEqual(["table:items"]);
    expect(model.productionCallers.map((node) => node.id)).toEqual(["web/api.ts::createItem"]);
    expect(model.testCallers.map((node) => node.id)).toEqual(["tests/api.rs::creates_item"]);
    expect(model.edges).toHaveLength(edges.length);
    expect(model.flow.nodes).toBe(model.nodes);
    expect(model.flow.edges).toBe(model.edges);

    // 缺失 exact 端点节点时只兼容取真实 role=endpoint；都没有时不造 DTO / service。
    const roleEndpoint = flowNode({ id: "other:ep", label: "other", role: "endpoint", kind: "api_endpoint" });
    const fallback = buildContractDefinitionModel(endpoint("ep-missing", [roleEndpoint, handler], []));
    expect(fallback.endpointNode?.id).toBe("other:ep");
    expect(fallback.dtoNodes).toEqual([]);
    expect(fallback.nodes.map((node) => node.id)).toEqual(["other:ep", "h"]);
    const noEndpoint = buildContractDefinitionModel(endpoint("ep-missing", [handler], []));
    expect(noEndpoint.endpointNode).toBeNull();
    expect(noEndpoint.dtoNodes).toEqual([]);
    expect(noEndpoint.tableNodes).toEqual([]);
    expect(noEndpoint.edges).toEqual([]);
  });

  it("节点去重保持真实、缺省 is_test=false，过滤悬空非法边不造幽灵节点", () => {
    const first = legacyNode({ id: "a", label: "first", role: "caller", kind: "function", file: "src/a.rs", line: 1, signature: null });
    const duplicate = flowNode({ id: "a", label: "second", role: "caller", file: "src/a.rs", line: 2 });
    const b = flowNode({ id: "b", label: "b", role: "handler", file: "src/b.rs", line: 3 });
    const model = buildContractDefinitionModel(endpoint("ep", [first, duplicate, b], [
      flowEdge({ src: "a", dst: "b", line: 4, file: "src/a.rs" }),
      flowEdge({ src: "a", dst: "ghost", line: 5, file: "src/a.rs" }),
      flowEdge({ src: "ghost", dst: "b", line: 6, file: "src/a.rs" }),
    ]));
    expect(model.nodes.map((node) => node.id)).toEqual(["a", "b"]);
    expect(model.nodes[0]!.label).toBe("first");
    expect(model.nodes[0]!.is_test).toBe(false);
    expect(model.productionCallers.map((node) => node.id)).toEqual(["a"]);
    expect(model.edges.map((edge) => `${edge.src}->${edge.dst}`)).toEqual(["a->b"]);
  });

  it("重复边按 (src,dst,relation,contract_role) 聚合：occurrences 排序去重、计数不虚增、links 全行", () => {
    const a = flowNode({ id: "a", label: "a", role: "handler" });
    const b = flowNode({ id: "b", label: "b", role: "service" });
    const rawEdges: ContractFlowEdge[] = [
      flowEdge({ src: "a", dst: "b", file: "src/b.rs", line: 20, occurrences: [{ file: "src/b.rs", line: 20 }] }),
      flowEdge({ src: "a", dst: "b", file: "src/a.rs", line: 10, occurrences: [{ file: "src/a.rs", line: 10 }] }),
      // 同一行的重复证据不能重复计数。
      flowEdge({ src: "a", dst: "b", file: "src/a.rs", line: 10, occurrences: [{ file: "src/a.rs", line: 10 }] }),
      flowEdge({ src: "a", dst: "b", file: "src/c.rs", line: 30, occurrences: [{ file: "src/c.rs", line: 30 }, { file: "src/c.rs", line: 30 }] }),
    ];
    const model = buildContractDefinitionModel(endpoint("ep", [a, b], rawEdges));
    expect(model.edges).toHaveLength(1);
    const merged = model.edges[0]!;
    expect(merged.occurrences).toEqual([
      { file: "src/a.rs", line: 10 },
      { file: "src/b.rs", line: 20 },
      { file: "src/c.rs", line: 30 },
    ]);
    expect(merged.call_count).toBe(3);
    expect(merged.file).toBe("src/a.rs");
    expect(merged.line).toBe(10);
    expect(contractFlowCallCount(merged)).toBe(3);
    expect(contractFlowOccurrences(merged)).toEqual(merged.occurrences);

    const links = contractFlowEdgeLinks(merged);
    expect(links).toEqual([
      { src: "a", dst: "b", relation: "calls", confidence: "EXTRACTED", file: "src/a.rs", line: 10 },
      { src: "a", dst: "b", relation: "calls", confidence: "EXTRACTED", file: "src/b.rs", line: 20 },
      { src: "a", dst: "b", relation: "calls", confidence: "EXTRACTED", file: "src/c.rs", line: 30 },
    ]);
    // 兼容旧接口只返回主位置。
    expect(pathEdgeFromFlowEdge(merged)).toEqual({
      src: "a",
      dst: "b",
      relation: "calls",
      confidence: "EXTRACTED",
      file: "src/a.rs",
      line: 10,
    });
  });

  it("旧夹具缺省 call_count/occurrences：每条至少 1、由 file/line 构造并去重", () => {
    const a = flowNode({ id: "a", label: "a", role: "handler" });
    const b = flowNode({ id: "b", label: "b", role: "service" });
    const legacy = [
      legacyEdge({ src: "a", dst: "b", relation: "calls", confidence: "EXTRACTED", file: "src/b.rs", line: 20, effect: null, modality: null }),
      legacyEdge({ src: "a", dst: "b", relation: "calls", confidence: "EXTRACTED", file: "src/a.rs", line: 10, effect: null, modality: null }),
      legacyEdge({ src: "a", dst: "b", relation: "calls", confidence: "EXTRACTED", file: "src/a.rs", line: 10, effect: null, modality: null }),
    ];
    expect(contractFlowOccurrences(legacy[0]!)).toEqual([{ file: "src/b.rs", line: 20 }]);
    expect(contractFlowCallCount(legacy[0]!)).toBe(1);
    const model = buildContractDefinitionModel(endpoint("ep", [a, b], legacy));
    expect(model.edges).toHaveLength(1);
    expect(model.edges[0]!.occurrences).toEqual([
      { file: "src/a.rs", line: 10 },
      { file: "src/b.rs", line: 20 },
    ]);
    expect(model.edges[0]!.call_count).toBe(2);
    expect(contractFlowEdgeLinks(legacy[0]!)).toEqual([
      { src: "a", dst: "b", relation: "calls", confidence: "EXTRACTED", file: "src/b.rs", line: 20 },
    ]);
  });

  it("后端已聚合边幂等：不重复计数、不改写 occurrences / role；合成 effect 保持空 occurrences", () => {
    const a = flowNode({ id: "a", label: "a", role: "handler" });
    const b = flowNode({ id: "b", label: "b", role: "table", kind: "db_table" });
    const aggregated = flowEdge({
      src: "a",
      dst: "b",
      relation: "reads_table",
      file: "src/a.rs",
      line: 10,
      effect: "db_read",
      modality: "must",
      call_count: 3,
      occurrences: [
        { file: "src/a.rs", line: 10 },
        { file: "src/a.rs", line: 12 },
        { file: "src/b.rs", line: 8 },
      ],
      contract_role: null,
    });
    const synthetic = flowEdge({
      src: "a",
      dst: "b",
      relation: "reads_table",
      confidence: "EXTRACTED",
      line: 0,
      effect: "db_read",
      modality: "may",
      call_count: 1,
      occurrences: [],
      contract_role: null,
    });
    // 同一 key 的合成 effect 会并入真实边（Must 压 May，保留真实行），单独一条合成边保持空 occurrences。
    const model = buildContractDefinitionModel(endpoint("ep", [a, b], [aggregated]));
    expect(model.flow.edges).toEqual([aggregated]);
    const again = buildContractDefinitionModel(endpoint("ep", model.nodes, model.flow.edges));
    expect(again.flow.edges).toEqual(model.flow.edges);
    expect(again.flow.edges[0]!.call_count).toBe(3);

    const syntheticOnly = buildContractDefinitionModel(endpoint("ep", [a, b], [synthetic]));
    expect(syntheticOnly.edges[0]!.occurrences).toEqual([]);
    expect(syntheticOnly.edges[0]!.call_count).toBe(1);
    expect(contractFlowOccurrences(syntheticOnly.edges[0]!)).toEqual([]);
    expect(contractFlowEdgeLinks(syntheticOnly.edges[0]!)).toEqual([]);
    expect(contractFlowCallCount(syntheticOnly.edges[0]!)).toBe(1);
  });

  it("Must 压过 May、effect 取非空值、置信度取更强证据，role 边独立 key", () => {
    const a = flowNode({ id: "a", label: "a", role: "handler" });
    const b = flowNode({ id: "b", label: "b", role: "table", kind: "db_table" });
    const dto = flowNode({ id: "dto", label: "Dto", role: "dto", kind: "struct" });
    const epNode = flowNode({ id: "ep", label: "ep", role: "endpoint", kind: "api_endpoint" });
    const edges: ContractFlowEdge[] = [
      flowEdge({ src: "a", dst: "b", relation: "reads_table", confidence: "INFERRED", file: "src/a.rs", line: 10, effect: null, modality: "may" }),
      flowEdge({ src: "a", dst: "b", relation: "reads_table", confidence: "EXTRACTED", file: "src/a.rs", line: 11, effect: "db_read", modality: "must" }),
      flowEdge({ src: "ep", dst: "dto", relation: "references", confidence: "EXTRACTED", file: "src/routes.rs", line: 5, occurrences: [{ file: "src/routes.rs", line: 5 }], contract_role: "request" }),
      flowEdge({ src: "ep", dst: "dto", relation: "references", confidence: "EXTRACTED", file: "src/routes.rs", line: 6, occurrences: [{ file: "src/routes.rs", line: 6 }], contract_role: "response" }),
    ];
    const model = buildContractDefinitionModel(endpoint("ep", [a, b, dto, epNode], edges));
    expect(model.edges).toHaveLength(3);
    const reads = model.edges.find((edge) => edge.src === "a")!;
    expect(reads.modality).toBe("must");
    expect(reads.effect).toBe("db_read");
    expect(reads.confidence).toBe("EXTRACTED");
    expect(reads.call_count).toBe(2);
    expect(reads.occurrences).toEqual([
      { file: "src/a.rs", line: 10 },
      { file: "src/a.rs", line: 11 },
    ]);
    const roleEdges = model.edges.filter((edge) => edge.src === "ep");
    expect(roleEdges.map((edge) => edge.contract_role)).toEqual(["request", "response"]);
    expect(roleEdges.map((edge) => edge.call_count)).toEqual([1, 1]);
  });

  it("L2 不得吞 DTO：附加 dto 节点 / 语义边 / 测试 caller 不改变 L2 模型与共享资源计数", () => {
    const sharedService = flowNode({ id: "svc:Shared", label: "SharedService", role: "service", kind: "struct", file: "src/svc.rs", line: 20 });
    const sharedTable = flowNode({ id: "table:orders", label: "orders", role: "table", kind: "db_table", file: "db/schema.sql", line: 2, signature: "id: bigint PK" });

    const make = (id: string, augmented: boolean): ContractEndpointCard => {
      const route = `src/routes/${id}.rs`;
      const caller = flowNode({ id: `caller:${id}`, label: `client_${id}`, role: "caller", file: "web/api.ts", line: 4 });
      const epNode = flowNode({ id, label: `POST /${id}`, role: "endpoint", kind: "api_endpoint", file: route, line: 10 });
      const handler = flowNode({ id: `${id}::handler`, label: `handler_${id}`, role: "handler", file: route, line: 12 });
      const nodes = [caller, epNode, handler, sharedService, sharedTable];
      const edges = [
        flowEdge({ src: caller.id, dst: id, relation: "calls_endpoint", file: "web/api.ts", line: 5 }),
        flowEdge({ src: id, dst: handler.id, relation: "handled_by", file: route, line: 10 }),
        flowEdge({ src: handler.id, dst: sharedService.id, relation: "calls", file: route, line: 14 }),
        flowEdge({ src: handler.id, dst: sharedTable.id, relation: "reads_table", file: route, line: 15, effect: "db_read", modality: "must" }),
      ];
      if (augmented) {
        const dto = flowNode({ id: `dto:${id}`, label: `Create${id}Req`, role: "dto", kind: "struct", file: "src/dto.rs", line: 3, signature: "name: String" });
        const nested = flowNode({ id: "dto:Shared", label: "Nested", role: "dto", kind: "enum", file: "src/dto.rs", line: 8, signature: "A, B" });
        const testCaller = flowNode({ id: `tests::${id}`, label: `test_${id}`, role: "caller", file: "tests/api.rs", line: 7, is_test: true });
        nodes.push(dto, nested, testCaller);
        edges.push(
          flowEdge({ src: id, dst: dto.id, relation: "references", file: route, line: 10, contract_role: "request" }),
          flowEdge({ src: dto.id, dst: nested.id, relation: "has_field", file: "src/dto.rs", line: 4 }),
          flowEdge({ src: testCaller.id, dst: id, relation: "calls_endpoint", file: "tests/api.rs", line: 8 }),
          flowEdge({ src: testCaller.id, dst: handler.id, relation: "calls", file: "tests/api.rs", line: 9 }),
        );
      }
      return endpoint(id, nodes, edges, { path: `/${id}`, label: `POST /${id}`, file: route, line: 10 });
    };

    const baseline = buildContractGroupGraph([make("a", false), make("b", false)]);
    const augmented = buildContractGroupGraph([make("a", true), make("b", true)]);
    expect(baseline.sharedResourceCount).toBe(2);
    expect(augmented.sharedResourceCount).toBe(baseline.sharedResourceCount);
    expect(augmented.sharedResources.map((node) => [node.id, node.hitCount, node.role])).toEqual(
      baseline.sharedResources.map((node) => [node.id, node.hitCount, node.role]),
    );
    expect(augmented.columns.map((column) => [column.id, column.count])).toEqual(
      baseline.columns.map((column) => [column.id, column.count]),
    );
    expect(augmented.nodes.some((node) => node.role === "dto" || node.role === "caller")).toBe(false);
    expect(augmented.edges.some((edge) => edge.flowEdge.contract_role !== null)).toBe(false);
    expect(augmented.edges.some((edge) => edge.source.startsWith("dto:") || edge.target.startsWith("dto:"))).toBe(false);
    expect(augmented.deviations).toEqual(baseline.deviations);

    const comparable = (model: typeof baseline) => ({
      ...model,
      nodes: model.nodes.map((node) => ({
        ...node,
        endpoint: node.endpoint ? { id: node.endpoint.id, label: node.endpoint.label, path: node.endpoint.path } : null,
      })),
      columns: model.columns.map((column) => ({
        ...column,
        nodes: column.nodes.map((node) => ({
          ...node,
          endpoint: node.endpoint ? { id: node.endpoint.id, label: node.endpoint.label, path: node.endpoint.path } : null,
        })),
      })),
      groupEndpoints: model.groupEndpoints.map((item) => ({
        ...item,
        endpoint: { id: item.endpoint.id, label: item.endpoint.label, path: item.endpoint.path },
      })),
    });
    expect(comparable(augmented)).toEqual(comparable(baseline));
  });
});

// ---------------------------------------------------------------------------
// 3. 字段 / 变体摘要解析
// ---------------------------------------------------------------------------

describe("parseContractTypeSummary", () => {
  it("struct / table 按顶层冒号拆字段，保留泛型 / 圆括号 / 方括号里的逗号", () => {
    const parsed = parseContractTypeSummary(
      "struct",
      "id: u64, name: String, items: Vec<String, A>, map: HashMap<String, Vec<u8>>, pair: (u8, u8), arr: [u8; 2], bare",
    );
    expect(parsed.truncated).toBe(false);
    expect(parsed.items).toEqual([
      { name: "id", detail: "u64", index: 0 },
      { name: "name", detail: "String", index: 1 },
      { name: "items", detail: "Vec<String, A>", index: 2 },
      { name: "map", detail: "HashMap<String, Vec<u8>>", index: 3 },
      { name: "pair", detail: "(u8, u8)", index: 4 },
      { name: "arr", detail: "[u8; 2]", index: 5 },
      { name: "bare", detail: null, index: 6 },
    ]);

    const tuple = parseContractTypeSummary("struct", "0: u32, 1: String");
    expect(tuple.items.map((item) => [item.name, item.detail])).toEqual([
      ["0", "u32"],
      ["1", "String"],
    ]);

    const table = parseContractTypeSummary("db_table", "id: bigint PK, user_id: bigint FK, created_at: timestamp");
    expect(table.items.map((item) => [item.name, item.detail])).toEqual([
      ["id", "bigint PK"],
      ["user_id", "bigint FK"],
      ["created_at", "timestamp"],
    ]);
    expect(contractFlowNodeSummary(flowNode({ id: "t", label: "t", role: "table", kind: "db_table", signature: "  id: bigint PK  " }))).toBe("id: bigint PK");
    expect(contractFlowNodeSummary(flowNode({ id: "t", label: "t", role: "table", signature: "   " }))).toBeNull();
  });

  it("支持 C++ 类型原文、Java 可变参数 Object... 与带引号/转义的逗号", () => {
    const cpp = parseContractTypeSummary("struct", "name: const char*, size: size_t");
    expect(cpp.items).toEqual([
      { name: "name", detail: "const char*", index: 0 },
      { name: "size", detail: "size_t", index: 1 },
    ]);
    const java = parseContractTypeSummary("struct", "fmt: String, args: Object...");
    expect(java.truncated).toBe(false);
    expect(java.items).toEqual([
      { name: "fmt", detail: "String", index: 0 },
      { name: "args", detail: "Object...", index: 1 },
    ]);
    const quoted = parseContractTypeSummary("struct", 'label: "a, b", escaped: "x\\", y", count: u8');
    expect(quoted.items.map((item) => [item.name, item.detail])).toEqual([
      ["label", '"a, b"'],
      ["escaped", '"x\\", y"'],
      ["count", "u8"],
    ]);
    const unicode = parseContractTypeSummary("struct", "名称: 文本, 数量: u32");
    expect(unicode.items.map((item) => [item.name, item.detail])).toEqual([
      ["名称", "文本"],
      ["数量", "u32"],
    ]);
  });

  it("enum 变体拆出 tuple / struct payload，不拆 payload 内部逗号", () => {
    const parsed = parseContractTypeSummary(
      "enum",
      "A, B, Custom(Config, u32), Named { config: Config, retries: Option<u8> }",
    );
    expect(parsed.truncated).toBe(false);
    expect(parsed.items).toEqual([
      { name: "A", detail: null, index: 0 },
      { name: "B", detail: null, index: 1 },
      { name: "Custom", detail: "(Config, u32)", index: 2 },
      { name: "Named", detail: "{ config: Config, retries: Option<u8> }", index: 3 },
    ]);
    const nested = parseContractTypeSummary("enum", "Map(HashMap<String, u32>), Empty");
    expect(nested.items.map((item) => [item.name, item.detail])).toEqual([
      ["Map", "(HashMap<String, u32>)"],
      ["Empty", null],
    ]);
  });

  it("截断标记 ... 置 truncated 并剥除，不生成名为 ... 的字段；空摘要为空", () => {
    const standalone = parseContractTypeSummary("struct", "id: u64, name: String, ...");
    expect(standalone.truncated).toBe(true);
    expect(standalone.items).toEqual([
      { name: "id", detail: "u64", index: 0 },
      { name: "name", detail: "String", index: 1 },
    ]);
    const onlyMarker = parseContractTypeSummary("struct", " ... ");
    expect(onlyMarker).toEqual({ items: [], truncated: true });
    const enumTruncated = parseContractTypeSummary("enum", "A, Custom(u32), ...");
    expect(enumTruncated.truncated).toBe(true);
    expect(enumTruncated.items.map((item) => item.name)).toEqual(["A", "Custom"]);

    const longFields = Array.from({ length: 12 }, (_, index) => `field_${String(index).padStart(2, "0")}: String`);
    const backendLike = `${longFields.join(", ")}...`;
    expect([...backendLike].length).toBeGreaterThan(100);
    const truncated = parseContractTypeSummary("struct", backendLike);
    expect(truncated.truncated).toBe(true);
    expect(truncated.items).toHaveLength(12);
    expect(truncated.items.some((item) => item.name.includes("..."))).toBe(false);
    expect(truncated.items.at(-1)).toEqual({ name: "field_11", detail: "String", index: 11 });

    for (const empty of [null, undefined, "", "   \n\t "]) {
      expect(parseContractTypeSummary("struct", empty)).toEqual({ items: [], truncated: false });
    }
  });

  it("不猜字段：空段跳过，index 连续从 0 开始；signature 缺失返回空 items", () => {
    const parsed = parseContractTypeSummary("struct" as NodeKind, "a: u8,, , b: u16,");
    expect(parsed.items).toEqual([
      { name: "a", detail: "u8", index: 0 },
      { name: "b", detail: "u16", index: 1 },
    ]);
    expect(parseContractTypeSummary("enum", "")).toEqual({ items: [], truncated: false });
    const emptyNode = flowNode({ id: "d", label: "Dto", role: "dto", kind: "struct", signature: null });
    expect(parseContractTypeSummary(emptyNode.kind, contractFlowNodeSummary(emptyNode))).toEqual({ items: [], truncated: false });
  });
});

// ---------------------------------------------------------------------------
// 4. Role / edge 语义辅助
// ---------------------------------------------------------------------------

describe("L3 role / edge 标签与样式", () => {
  it("dto 角色标签与测试 / 生产 caller 区分", () => {
    expect(contractFlowRoleLabel("dto")).toBe("数据契约");
    expect(contractFlowRoleLabel("handler")).toBe("处理方");
    expect(contractFlowNodeRoleLabel(flowNode({ id: "d", label: "Dto", role: "dto" }))).toBe("数据契约");
    expect(contractFlowNodeRoleLabel(flowNode({ id: "c", label: "caller", role: "caller", is_test: false }))).toBe("生产调用方");
    expect(contractFlowNodeRoleLabel(flowNode({ id: "t", label: "test", role: "caller", is_test: true }))).toBe("测试调用方");
    expect(contractFlowNodeRoleLabel(legacyNode({ id: "legacy", label: "legacy", role: "caller", kind: "function", file: "", line: 0, signature: null }))).toBe("生产调用方");
  });

  it("contract_role 优先、has_field 为字段、效果/modality 保留，聚合调用边追加 ×N", () => {
    const roleEdge = (role: ContractFlowEdge["contract_role"]) => flowEdge({
      src: "ep", dst: "dto", relation: "references", contract_role: role, effect: null, modality: null,
    });
    expect(contractFlowEdgeLabel(roleEdge("request"))).toBe("入参");
    expect(contractFlowEdgeLabel(roleEdge("response"))).toBe("返回");
    expect(contractFlowEdgeLabel(roleEdge("error"))).toBe("错误");
    expect(contractFlowEdgeLabel(roleEdge("reference"))).toBe("引用");
    expect(contractFlowEdgeLabel(flowEdge({ src: "a", dst: "b", relation: "references", contract_role: "response" }))).toBe("返回");

    const threeLines = [
      { file: "src/a.rs", line: 10 },
      { file: "src/a.rs", line: 11 },
      { file: "src/a.rs", line: 12 },
    ];
    expect(contractFlowEdgeLabel(flowEdge({ src: "a", dst: "b", relation: "calls", call_count: 3, occurrences: threeLines }))).toBe("调用 ×3");
    expect(contractFlowEdgeLabel(flowEdge({ src: "a", dst: "b", relation: "calls_endpoint", call_count: 3, occurrences: threeLines }))).toBe("调用 ×3");
    expect(contractFlowEdgeLabel(flowEdge({ src: "a", dst: "b", relation: "handled_by", call_count: 2, occurrences: threeLines.slice(0, 2) }))).toBe("处理 ×2");
    expect(contractFlowEdgeLabel(flowEdge({ src: "a", dst: "b", relation: "calls" }))).toBe("调用");
    expect(contractFlowEdgeLabel(legacyEdge({ src: "a", dst: "b", relation: "calls", confidence: "EXTRACTED", file: "src/a.rs", line: 10, effect: null, modality: null }))).toBe("调用");

    expect(contractFlowEdgeLabel(flowEdge({ src: "a", dst: "b", relation: "reads_table", effect: "db_read", modality: "must" }))).toBe("读库 · Must");
    expect(contractFlowEdgeLabel(flowEdge({ src: "a", dst: "b", relation: "publishes_event", effect: "event_emit", modality: "may" }))).toBe("发事件 · May");
    expect(contractFlowEdgeLabel(flowEdge({ src: "dto", dst: "field", relation: "has_field" }))).toBe("字段");
    expect(contractFlowEdgeLabel(flowEdge({ src: "dto", dst: "field", relation: "has_field", modality: "must" }))).toBe("字段 · Must");
    expect(contractFlowEdgeTitle(flowEdge({ src: "a", dst: "b", relation: "calls", call_count: 2, occurrences: threeLines.slice(0, 2) }))).toBe("调用 ×2 · a → b");
  });

  it("只有 dangling calls_endpoint 是告警红；error 角色边不染红；has_field 中性虚线", () => {
    const calls = flowEdge({ src: "a", dst: "b", relation: "calls_endpoint" });
    expect(contractFlowEdgeStyle(calls, true).stroke).toBe("var(--sem-risk)");
    expect(contractFlowEdgeStyle(calls, false).stroke).not.toBe("var(--sem-risk)");
    expect(contractFlowEdgeStyle(flowEdge({ src: "a", dst: "b", relation: "writes_table" }), false).stroke).not.toBe("var(--sem-risk)");

    const roleStrokes = (["request", "response", "error", "reference"] as const).map((role) => (
      contractFlowEdgeStyle(flowEdge({ src: "ep", dst: "dto", relation: "references", contract_role: role }), false).stroke
    ));
    for (const stroke of roleStrokes) expect(stroke).not.toBe("var(--sem-risk)");
    expect(new Set(roleStrokes).size).toBe(4);
    expect(contractFlowEdgeStyle(flowEdge({ src: "ep", dst: "dto", relation: "references", contract_role: "error" }), false).stroke).toBe("var(--sem-fn)");

    const fieldStyle = contractFlowEdgeStyle(flowEdge({ src: "dto", dst: "field", relation: "has_field" }), false);
    expect(fieldStyle.stroke).not.toBe("var(--sem-risk)");
    expect(fieldStyle.strokeDasharray).toBe("3 3");
    expect(contractFlowEdgeStyle(flowEdge({ src: "dto", dst: "field", relation: "has_field", confidence: "INFERRED" }), false).strokeDasharray).toBe("5 4");
  });
});

// ---------------------------------------------------------------------------
// 5. 尺寸 / ELK 输入
// ---------------------------------------------------------------------------

describe("L3 节点尺寸与 ELK 布局输入", () => {
  const fullSignature = "pub async fn create_plugin(State(state): State<AppState>, Extension(ctx): Extension<AuthCtx>, Json(payload): Json<CreatePluginReq>) -> Result<Json<PluginResp>, AppError>";
  const fullPorts = () => [handlerPortFixture({
    signature: fullSignature,
    handler_name: "create_plugin",
    inputs: [{ binding: "payload", source: "json", type_text: "CreatePluginReq", raw_type: "Json<CreatePluginReq>", dto_id: null }],
    outputs: [{ binding: null, source: "json", type_text: "PluginResp", raw_type: "Json<PluginResp>", dto_id: null }],
    errors: [{ binding: null, source: "error", type_text: "AppError", raw_type: "AppError", dto_id: null }],
  })];

  it("主卡 endpoint 比普通 handler 更宽更高，并按 handler 内容增长", () => {
    const endpointNode = flowNode({ id: "ep", label: "POST /api/plugins", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 10, signature: "create_plugin - create" });
    const handler = flowNode({ id: "h", label: "create_plugin", role: "handler", file: "src/routes.rs", line: 12, signature: fullSignature });
    const card = endpoint("ep", [endpointNode, handler], [], {
      method: "POST",
      path: "/api/plugins",
      handler_signatures: [fullSignature],
      handler_ports: fullPorts(),
    });
    const endpointSize = contractFlowNodeSize(endpointNode, card);
    const handlerSize = contractFlowNodeSize(handler);
    expect(endpointSize.width).toBeGreaterThan(handlerSize.width);
    expect(endpointSize.height).toBeGreaterThan(handlerSize.height);

    const bare = endpoint("ep", [endpointNode], [], { handler_signatures: [] });
    const bareSize = contractFlowNodeSize(endpointNode, bare);
    expect(endpointSize.height).toBeGreaterThan(bareSize.height);
    expect(endpointSize.width).toBeGreaterThanOrEqual(320);
    // 不传 endpoint 也保持主卡更大（兼容旧调用）。
    expect(contractFlowNodeSize(endpointNode).height).toBeGreaterThan(handlerSize.height);
  });

  it("DTO Enum / struct 与 Table 高度随字段数增长、宽度随摘要长度增长且有界", () => {
    const dtoFew = flowNode({ id: "d1", label: "Small", role: "dto", kind: "struct", signature: "id: u64" });
    const dtoMany = flowNode({ id: "d2", label: "Big", role: "dto", kind: "struct", signature: "id: u64, name: String, email: String, tags: Vec<String>, history: Vec<History>, meta: HashMap<String, String>" });
    const enumFew = flowNode({ id: "e1", label: "Status", role: "dto", kind: "enum", signature: "ACTIVE, INACTIVE" });
    const enumMany = flowNode({ id: "e2", label: "Event", role: "dto", kind: "enum", signature: "A, B, Custom(Config, u32), Named { config: Config, retries: Option<u8> }" });
    const fewSize = contractFlowNodeSize(dtoFew);
    const manySize = contractFlowNodeSize(dtoMany);
    expect(manySize.height).toBeGreaterThan(fewSize.height);
    expect(manySize.width).toBeGreaterThan(fewSize.width);
    expect(contractFlowNodeSize(enumMany).height).toBeGreaterThan(contractFlowNodeSize(enumFew).height);
    // dto 不再落入旧 default 尺寸。
    expect(fewSize.width).toBeGreaterThan(176);
    expect(fewSize.width).toBeGreaterThanOrEqual(244);

    const tableEmpty = flowNode({ id: "t0", label: "empty", role: "table", kind: "db_table", signature: null });
    const tableFew = flowNode({ id: "t1", label: "orders", role: "table", kind: "db_table", signature: "id: bigint PK" });
    const tableMany = flowNode({ id: "t2", label: "orders", role: "table", kind: "db_table", signature: "id: bigint PK, user_id: bigint FK, status: varchar(32), total: numeric(12, 2), created_at: timestamp, updated_at: timestamp" });
    expect(contractFlowNodeSize(tableFew).height).toBeGreaterThan(contractFlowNodeSize(tableEmpty).height);
    expect(contractFlowNodeSize(tableMany).height).toBeGreaterThan(contractFlowNodeSize(tableFew).height);
    expect(contractFlowNodeSize(tableFew).width).toBeGreaterThan(176);
    expect(contractFlowNodeSize(tableMany).width).toBeGreaterThanOrEqual(contractFlowNodeSize(tableFew).width);

    // 80 个真实字段全部显示，不再只画前 32/40 项；高度随完整行数增长，宽度仍封顶避免无限拉长。
    const allItems = Array.from({ length: 80 }, (_, index) => `f${index}: u8`);
    const hugeNode = flowNode({ id: "huge", label: "Huge", role: "dto", kind: "struct", signature: allItems.join(", ") });
    const hugeView = contractFlowDigestView(hugeNode);
    expect(hugeView.items).toHaveLength(80);
    expect(hugeView.items.at(-1)).toEqual({ name: "f79", detail: "u8", index: 79 });
    expect(hugeView.notes).toEqual([]);
    expect(contractFlowDigestCountText(hugeNode, hugeView)).toBe("80 字段");
    const hugeSize = contractFlowNodeSize(hugeNode);
    const halfSize = contractFlowNodeSize(flowNode({ id: "half", label: "Half", role: "dto", kind: "struct", signature: allItems.slice(0, 40).join(", ") }));
    expect(hugeSize.width).toBeLessThanOrEqual(340);
    expect(hugeSize.height).toBeGreaterThan(halfSize.height);
    expect(hugeSize.height).toBeGreaterThan(74 + 80 * 22);
  });

  it("ELK 输入仅含真实节点与聚合后的无重复边；节点宽高与 contractFlowNodeSize 一致", () => {
    const endpointNode = flowNode({ id: "ep", label: "POST /api/plugins", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 10 });
    const caller = flowNode({ id: "caller", label: "createPlugin", role: "caller", file: "web/api.ts", line: 4 });
    const handler = flowNode({ id: "h", label: "create_plugin", role: "handler", file: "src/routes.rs", line: 12, signature: fullSignature });
    const dto = flowNode({ id: "dto", label: "CreatePluginReq", role: "dto", kind: "struct", file: "src/dto.rs", line: 3, signature: "name: String, version: String, tags: Vec<String, A>" });
    const table = flowNode({ id: "table:plugins", label: "plugins", role: "table", kind: "db_table", file: "db/schema.sql", line: 2, signature: "id: bigint PK, name: varchar(64)" });
    const nodes = [caller, endpointNode, handler, dto, table];
    const edges: ContractFlowEdge[] = [
      flowEdge({ src: "caller", dst: "ep", relation: "calls_endpoint", file: "web/api.ts", line: 5 }),
      flowEdge({ src: "ep", dst: "h", relation: "handled_by", file: "src/routes.rs", line: 10 }),
      flowEdge({ src: "h", dst: "table:plugins", relation: "reads_table", file: "src/routes.rs", line: 14, effect: "db_read", modality: "may" }),
      flowEdge({ src: "h", dst: "table:plugins", relation: "reads_table", file: "src/routes.rs", line: 15, effect: "db_read", modality: "must", confidence: "INFERRED" }),
      flowEdge({ src: "ep", dst: "dto", relation: "references", file: "src/routes.rs", line: 10, contract_role: "request" }),
      flowEdge({ src: "caller", dst: "ghost", relation: "calls", file: "web/api.ts", line: 9 }),
    ];
    const card = endpoint("ep", nodes, edges, {
      method: "POST",
      path: "/api/plugins",
      handler_signatures: [fullSignature],
      handler_ports: fullPorts(),
      referenced_types: [{ id: "dto", label: "CreatePluginReq", kind: "struct", file: "src/dto.rs", line: 3, role: "request", summary: "name: String" }],
    });
    const model = buildContractDefinitionModel(card);
    // 原始规范化事实保留：4 条真实聚合边与 handler 节点都在 model.nodes / model.edges 里。
    expect(model.edges).toHaveLength(4);
    expect(model.nodes.map((node) => node.id)).toEqual(nodes.map((node) => node.id));
    const display = model.display;
    expect(display).not.toHaveProperty("merged");
    expect(display).not.toHaveProperty("mergedHandler");
    expect(display).not.toHaveProperty("mergedHandlerId");
    expect(display.handlerCount).toBe(1);
    expect(display.handlerIds).toEqual(["h"]);
    // 统一展示模型：全部真实节点（含独立 handler）保留，无合并、不重写 handler 的边。
    expect(display.nodes.map((node) => node.id)).toEqual(["caller", "ep", "h", "dto", "table:plugins"]);
    expect(display.edges.map((edge) => `${edge.src}->${edge.dst}:${edge.relation}:${edge.contract_role ?? ""}`).sort()).toEqual([
      "caller->ep:calls_endpoint:",
      "dto->ep:references:request",
      "ep->h:handled_by:",
      "h->table:plugins:reads_table:",
    ]);
    // 展示布局 children 与 display 完全一致：caller → request DTO → main → right1 handler → right2 table。
    const graph = contractFlowLayoutGraph(card.flow, card);
    expect(graph).not.toBeNull();
    expect(graph!.children?.map((node) => node.id)).toEqual(["caller", "dto", "ep", "h", "table:plugins"]);
    expect(graph!.children?.map((node) => node.id)).toEqual(display.nodes.slice().sort((left, right) => {
      const order = ["caller", "dto", "ep", "h", "table:plugins"];
      return order.indexOf(left.id) - order.indexOf(right.id);
    }).map((node) => node.id));
    expect(graph!.children?.some((node) => node.id === "ghost")).toBe(false);
    expect(graph!.children?.some((node) => node.id === "h")).toBe(true);
    for (const child of graph!.children ?? []) {
      const flowModelNode = display.nodes.find((node) => node.id === child.id)!;
      const expected = contractFlowNodeSize(flowModelNode, card);
      expect({ id: child.id, width: child.width, height: child.height }).toEqual({ id: child.id, ...expected });
    }
    expect(graph!.children?.map((child) => child.layoutOptions?.["elk.partitioning.partition"])).toEqual(["0", "1", "2", "3", "4"]);
    const readEdges = graph!.edges?.filter((edge) => edge.targets?.[0] === "table:plugins") ?? [];
    expect(readEdges).toHaveLength(1);
    expect(readEdges[0]?.sources).toEqual(["h"]);
    expect(graph!.edges?.map((edge) => [edge.sources?.[0], edge.targets?.[0]])).toContainEqual(["dto", "ep"]);
    expect(graph!.edges?.map((edge) => [edge.sources?.[0], edge.targets?.[0]])).toContainEqual(["ep", "h"]);
    expect(graph!.edges?.map((edge) => [edge.sources?.[0], edge.targets?.[0]])).not.toContainEqual(["ep", "table:plugins"]);
    expect(graph!.edges?.some((edge) => edge.id.includes(":handled_by"))).toBe(true);
    expect(graph!.edges).toHaveLength(4);

    const normalizedGraph = contractFlowLayoutGraph(model.flow, card);
    expect(normalizedGraph).toEqual(graph);
    expect(contractFlowLayoutGraph({ nodes: [], edges: [] })).toBeNull();
  });

  it("布局选项保留方向、层距 ≥ 84 与正交路由", () => {
    const right = contractFlowLayoutOptions("RIGHT");
    const down = contractFlowLayoutOptions("DOWN");
    expect(right["elk.direction"]).toBe("RIGHT");
    expect(down["elk.direction"]).toBe("DOWN");
    expect(Number(right["elk.layered.spacing.nodeNodeBetweenLayers"])).toBeGreaterThanOrEqual(84);
    expect(Number(CONTRACT_FLOW_LAYOUT_OPTIONS["elk.layered.spacing.nodeNodeBetweenLayers"])).toBeGreaterThanOrEqual(84);
    expect(right["elk.edgeRouting"]).toBe("ORTHOGONAL");
    expect(right["elk.algorithm"]).toBe("elk.layered");
  });
});

// ---------------------------------------------------------------------------
// 6. L3 定义卡内容模型 / caller 真实调用位置
// ---------------------------------------------------------------------------

describe("L3 定义卡内容模型与 caller 调用点", () => {
  it("主卡定义视图：结构化 handler_ports 原样渲染 inputs/outputs/errors；binding/type_text 直接显示、dto_id 决定链接", () => {
    const node = flowNode({ id: "ep", label: "POST /api/plugins", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 10 });
    const dtoReq = flowNode({ id: "dto:CreateReq", label: "CreateReq", role: "dto", kind: "struct", file: "src/dto.rs", line: 3 });
    const dtoResp = flowNode({ id: "dto:Resp", label: "Resp", role: "dto", kind: "struct", file: "src/dto.rs", line: 4 });
    const dtoErr = flowNode({ id: "dto:AppError", label: "AppError", role: "dto", kind: "enum", file: "src/error.rs", line: 5 });
    const full = endpoint("ep", [node, dtoReq, dtoResp, dtoErr], [], {
      method: "POST",
      path: "/api/plugins",
      handler_signatures: ["pub async fn create_plugin(State(state): State<AppState>, Json(payload): Json<CreateReq>) -> Result<Json<Resp>, AppError>"],
      handler_ports: [handlerPortFixture({
        signature: "pub async fn create_plugin(State(state): State<AppState>, Json(payload): Json<CreateReq>) -> Result<Json<Resp>, AppError>",
        handler_name: "create_plugin",
        inputs: [{ binding: "payload", source: "json", type_text: "CreateReq", raw_type: "Json<CreateReq>", dto_id: "dto:CreateReq" }],
        outputs: [{ binding: null, source: "json", type_text: "Resp", raw_type: "Json<Resp>", dto_id: "dto:Resp" }],
        errors: [{ binding: null, source: "error", type_text: "AppError", raw_type: "AppError", dto_id: "dto:AppError" }],
      })],
      doc: "Create a plugin",
    });
    const definition = contractEndpointDefinition(node, full);
    expect(definition.path).toBe("/api/plugins");
    expect(definition.doc).toBe("Create a plugin");
    expect(definition.emptyText).toBeNull();
    expect(definition.blocks).toHaveLength(1);
    const block = definition.blocks[0]!;
    expect(block.structured).toBe(true);
    expect(block.handlerName).toBe("create_plugin");
    expect(block.inputs).toHaveLength(1);
    expect(block.inputs[0]).toMatchObject({
      bindingName: "payload",
      source: "json",
      sourceLabel: "JSON",
      typeText: "CreateReq",
      rawType: "Json<CreateReq>",
      dtoId: "dto:CreateReq",
      dtoLabel: "CreateReq",
    });
    expect(block.inputs[0]!.typeText).not.toContain("State");
    expect(block.outputs).toHaveLength(1);
    expect(block.outputs[0]).toMatchObject({
      source: "json",
      transport: "json",
      transportCode: "JSON",
      transportLabel: "JSON 响应",
      typeText: "Resp",
      rawType: "Json<Resp>",
      dtoId: "dto:Resp",
      dtoLabel: "Resp",
    });
    expect(block.errors).toHaveLength(1);
    expect(block.errors[0]).toMatchObject({
      source: "error",
      transport: null,
      typeText: "AppError",
      rawType: "AppError",
      dtoId: "dto:AppError",
      dtoLabel: "AppError",
    });
    expect(block.hasNoInputs).toBe(false);

    // 无错误不造错误；普通响应无 transport；空 outputs/errors 保持空数组。
    const noError = endpoint("ep", [node], [], {
      handler_signatures: ["fn list_orders(State(state): State<AppState>) -> Vec<Order>"],
      handler_ports: [handlerPortFixture({
        signature: "fn list_orders(State(state): State<AppState>) -> Vec<Order>",
        handler_name: "list_orders",
        outputs: [{ binding: null, source: "response", type_text: "Vec<Order>", raw_type: "Vec<Order>", dto_id: null }],
      })],
    });
    const noErrorBlock = contractEndpointDefinition(node, noError).blocks[0]!;
    expect(noErrorBlock.inputs).toEqual([]);
    expect(noErrorBlock.hasNoInputs).toBe(true);
    expect(noErrorBlock.outputs).toMatchObject([{ typeText: "Vec<Order>", transport: null, transportCode: null }]);
    expect(noErrorBlock.errors).toEqual([]);

    const unit = endpoint("ep", [node], [], {
      handler_signatures: ["pub fn ping()"],
      handler_ports: [handlerPortFixture({ signature: "pub fn ping()", handler_name: "ping" })],
    });
    const unitBlock = contractEndpointDefinition(node, unit).blocks[0]!;
    expect(unitBlock.structured).toBe(true);
    expect(unitBlock.inputs).toEqual([]);
    expect(unitBlock.outputs).toEqual([]);
    expect(unitBlock.errors).toEqual([]);
    expect(unitBlock.hasNoInputs).toBe(true);

    // 后端显式 structured=false：诚实 raw，不造端口。
    const jsSignature = "function legacyHandler(req: Request): Response";
    const js = endpoint("ep", [node], [], {
      handler_signatures: [jsSignature],
      handler_ports: [handlerPortFixture({ signature: jsSignature, handler_name: "legacyHandler", structured: false })],
    });
    const jsBlock = contractEndpointDefinition(node, js).blocks[0]!;
    expect(jsBlock.structured).toBe(false);
    expect(jsBlock.raw).toBe(jsSignature);
    expect(jsBlock.inputs).toEqual([]);
    expect(jsBlock.outputs).toEqual([]);
    expect(jsBlock.errors).toEqual([]);
    expect(jsBlock.hasNoInputs).toBe(false);

    // 旧合成夹具缺省 handler_ports：只展示 raw 签名，绝不解析成结构化端口。
    const legacy = endpoint("ep", [node], [], {
      handler_signatures: ["pub async fn create_plugin(State(state): State<AppState>, Json(payload): Json<CreateReq>) -> Result<Json<Resp>, AppError>"],
    });
    const legacyBlock = contractEndpointDefinition(node, legacy).blocks[0]!;
    expect(legacyBlock.structured).toBe(false);
    expect(legacyBlock.raw).toContain("create_plugin");
    expect(legacyBlock.inputs).toEqual([]);
    expect(legacyBlock.outputs).toEqual([]);
    expect(legacyBlock.errors).toEqual([]);
    expect(legacyBlock.hasNoInputs).toBe(false);

    const none = endpoint("ep", [node], [], { handler_signatures: [] });
    const noneDefinition = contractEndpointDefinition(node, none);
    expect(noneDefinition.blocks).toEqual([]);
    expect(noneDefinition.emptyText).toBe("暂无处理函数签名");

    // 多处理方按 handler_ports 顺序逐项保留，不混合参数顺序。
    const multi = endpoint("ep", [node], [], {
      handler_signatures: ["fn a()", "fn b(Json(p): Json<P>) -> Result<(), E>"],
      handler_ports: [
        handlerPortFixture({ signature: "fn a()", handler_name: "a" }),
        handlerPortFixture({
          signature: "fn b(Json(p): Json<P>) -> Result<(), E>",
          handler_name: "b",
          inputs: [{ binding: "p", source: "json", type_text: "P", raw_type: "Json<P>", dto_id: null }],
          errors: [{ binding: null, source: "error", type_text: "E", raw_type: "E", dto_id: null }],
        }),
      ],
    });
    const multiBlocks = contractEndpointDefinition(node, multi).blocks;
    expect(multiBlocks.map((item) => item.handlerName)).toEqual(["a", "b"]);
    expect(multiBlocks[0]!.hasNoInputs).toBe(true);
    expect(multiBlocks[1]!.inputs.map((port) => port.bindingName)).toEqual(["p"]);
    expect(multiBlocks[1]!.errors.map((port) => port.typeText)).toEqual(["E"]);
  });

  it("DTO / 枚举 / 表摘要视图直接给出字段与变体，空摘要诚实提示", () => {
    const structNode = flowNode({ id: "d", label: "CreateReq", role: "dto", kind: "struct", signature: "name: String, tags: Vec<String>" });
    const digest = contractFlowDigestView(structNode);
    expect(digest.items.map((item) => [item.name, item.detail])).toEqual([["name", "String"], ["tags", "Vec<String>"]]);
    expect(digest.emptyText).toBeNull();
    expect(contractFlowDigestItemText("struct", digest.items[0]!)).toBe("name: String");

    const enumNode = flowNode({ id: "e", label: "Event", role: "dto", kind: "enum", signature: "A, Custom(Config, u32), Named { config: Config }" });
    const enumDigest = contractFlowDigestView(enumNode);
    expect(enumDigest.items.map((item) => item.name)).toEqual(["A", "Custom", "Named"]);
    expect(enumDigest.items[1]!.detail).toBe("(Config, u32)");
    expect(contractFlowDigestItemText("enum", enumDigest.items[1]!)).toBe("Custom(Config, u32)");

    const emptyDto = flowNode({ id: "x", label: "Empty", role: "dto", kind: "struct", signature: null });
    expect(contractFlowDigestView(emptyDto)).toEqual({ items: [], notes: [], emptyText: "未提供字段摘要" });
    const emptyTable = flowNode({ id: "t", label: "orders", role: "table", kind: "db_table", signature: "   " });
    expect(contractFlowDigestView(emptyTable).emptyText).toBe("暂无列摘要");

    const table = flowNode({ id: "t2", label: "orders", role: "table", kind: "db_table", signature: "id: bigint PK, status: varchar(32)" });
    expect(contractFlowDigestView(table).items.map((item) => [item.name, item.detail])).toEqual([
      ["id", "bigint PK"], ["status", "varchar(32)"],
    ]);
    const truncated = flowNode({ id: "tr", label: "Big", role: "dto", kind: "struct", signature: "a: u8, b: u8, ..." });
    expect(contractFlowDigestView(truncated).notes).toEqual(["旧索引的字段摘要不完整"]);
  });

  it("长签名/长字段折行计入尺寸：卡片高度随内容增长且宽度保持有界", () => {
    const node = flowNode({ id: "ep", label: "POST /api/items", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 10 });
    const shortSignature = "fn list_items(Json(p): Json<P>) -> Result<Json<R>, E>";
    const shortCard = endpoint("ep", [node], [], {
      method: "POST",
      path: "/api/items",
      handler_signatures: [shortSignature],
      handler_ports: [handlerPortFixture({
        signature: shortSignature,
        handler_name: "list_items",
        inputs: [{ binding: "p", source: "json", type_text: "P", raw_type: "Json<P>", dto_id: null }],
        outputs: [{ binding: null, source: "json", type_text: "R", raw_type: "Json<R>", dto_id: null }],
        errors: [{ binding: null, source: "error", type_text: "E", raw_type: "E", dto_id: null }],
      })],
    });
    const longSignature = "pub async fn approve_order(State(state): State<AppState>, Extension(actor): Extension<Actor>, Path(order_id): Path<u64>, Json(payload): Json<ApproveOrderReq>) -> Result<Json<OrderResp>, OrderError>";
    const longCard = endpoint("ep", [node], [], {
      method: "POST",
      path: "/api/orders/{order_id}/approve",
      doc: "Approve a pending order and record the approver.",
      handler_signatures: [longSignature],
      handler_ports: [handlerPortFixture({
        signature: longSignature,
        handler_name: "approve_order",
        inputs: [
          { binding: "order_id", source: "path", type_text: "u64", raw_type: "Path<u64>", dto_id: null },
          { binding: "payload", source: "json", type_text: "ApproveOrderReq", raw_type: "Json<ApproveOrderReq>", dto_id: null },
        ],
        outputs: [{ binding: null, source: "json", type_text: "OrderResp", raw_type: "Json<OrderResp>", dto_id: null }],
        errors: [{ binding: null, source: "error", type_text: "OrderError", raw_type: "OrderError", dto_id: null }],
      })],
    });
    const shortSize = contractFlowNodeSize(node, shortCard);
    const longSize = contractFlowNodeSize(node, longCard);
    expect(longSize.height).toBeGreaterThan(shortSize.height);
    expect(longSize.width).toBeGreaterThanOrEqual(shortSize.width);
    expect(longSize.width).toBeLessThanOrEqual(460);

    const narrowField = flowNode({ id: "d1", label: "Req", role: "dto", kind: "struct", signature: "id: u64" });
    const wrappedField = flowNode({
      id: "d2",
      label: "Req",
      role: "dto",
      kind: "struct",
      signature: "id: u64, very_long_field_name_that_wraps: HashMap<String, Vec<OrderTag>>, another: Option<std::collections::BTreeMap<String, u64>>",
    });
    expect(contractFlowNodeSize(wrappedField).height).toBeGreaterThan(contractFlowNodeSize(narrowField).height);
    expect(contractFlowNodeSize(wrappedField).width).toBeLessThanOrEqual(340);
  });

  it("caller 调用点：calls_endpoint 优先，其次 Calls→handler，聚合边取首个真实触发行，无调用边返回 null", () => {
    const endpointId = "endpoint:http:GET:/api/items";
    const handlerId = "src/api/items.rs::list_items";
    const epNode = flowNode({ id: endpointId, label: "GET /api/items", role: "endpoint", kind: "api_endpoint", file: "src/api/items.rs", line: 10 });
    const handler = flowNode({ id: handlerId, label: "list_items", role: "handler", file: "src/api/items.rs", line: 15 });
    const prod = flowNode({ id: "web::load", label: "loadItems", role: "caller", file: "web/src/items.ts", line: 8 });
    const testHandlerOnly = flowNode({ id: "tests::test_list", label: "test_list", role: "caller", file: "tests/items_test.rs", line: 5, is_test: true });
    const testBoth = flowNode({ id: "tests::test_api", label: "test_api", role: "caller", file: "tests/api_test.rs", line: 7, is_test: true });
    const card = endpoint(endpointId, [prod, epNode, handler, testHandlerOnly, testBoth], [
      flowEdge({ src: prod.id, dst: endpointId, relation: "calls_endpoint", file: "web/src/items.ts", line: 12 }),
      flowEdge({
        src: testHandlerOnly.id,
        dst: handlerId,
        relation: "calls",
        file: "tests/items_test.rs",
        line: 24,
        call_count: 2,
        occurrences: [{ file: "tests/items_test.rs", line: 24 }, { file: "tests/items_test.rs", line: 18 }],
      }),
      flowEdge({ src: testBoth.id, dst: endpointId, relation: "calls_endpoint", file: "tests/api_test.rs", line: 30 }),
      flowEdge({ src: testBoth.id, dst: handlerId, relation: "calls", file: "tests/api_test.rs", line: 31 }),
    ]);

    expect(contractFlowCallerCallSite(card, prod)).toMatchObject({ file: "web/src/items.ts", line: 12 });
    const handlerOnlySite = contractFlowCallerCallSite(card, testHandlerOnly);
    expect(handlerOnlySite).toMatchObject({ file: "tests/items_test.rs", line: 18 });
    expect(handlerOnlySite!.edge.relation).toBe("calls");
    expect(contractFlowCallerCallSite(card, testBoth)).toMatchObject({ file: "tests/api_test.rs", line: 30 });
    expect(contractFlowCallerCallSite(card, testBoth)!.edge.relation).toBe("calls_endpoint");

    const orphanCaller = flowNode({ id: "web::other", label: "other", role: "caller", file: "web/src/items.ts", line: 40 });
    expect(contractFlowCallerCallSite(card, orphanCaller)).toBeNull();
    expect(contractFlowNodeLocationText(card, orphanCaller)).toBe("无真实调用位置");
    expect(contractFlowNodeLocationText(card, prod)).toBe("web/src/items.ts:12");
    expect(contractFlowNodeLocationText(card, handler)).toBe("src/api/items.rs:15");
    expect(contractFlowCallerCallSite(card, handler)).toBeNull();
  });
});

// ---------------------------------------------------------------------------
// 7. 接口契约蓝图：结构化端口 / DTO 语义 / 语义边 / 新尺寸
// ---------------------------------------------------------------------------

describe("L3 结构化端口：消费后端 handler_ports，不再拆解前端签名", () => {
  const deleteSignature = "pub async fn delete_content(State(state): State<AppState>, user: AuthUser, Path(path): Path<ContentPath>) -> Result<StatusCode, AppError>";

  it("delete_content：inputs 按后端顺序直接显示；dto_id 决定链接；State 不在入参；StatusCode 无 transport", () => {
    const auth = flowNode({ id: "dto:auth", label: "AuthUser", role: "dto", kind: "struct", file: "src/auth.rs", line: 1 });
    const pathDto = flowNode({ id: "dto:path", label: "ContentPath", role: "dto", kind: "struct", file: "src/content.rs", line: 2 });
    const errDto = flowNode({ id: "dto:err", label: "AppError", role: "dto", kind: "enum", file: "src/error.rs", line: 3 });
    const node = flowNode({ id: "ep", label: "DELETE /api/content/{path}", role: "endpoint", kind: "api_endpoint" });
    const card = endpoint("ep", [node, auth, pathDto, errDto], [], {
      method: "DELETE",
      path: "/api/content/{path}",
      handler_signatures: [deleteSignature],
      referenced_types: [
        { id: "dto:auth", label: "AuthUser", kind: "struct", file: "src/auth.rs", line: 1, role: "request", summary: "id: u64" },
        { id: "dto:path", label: "ContentPath", kind: "struct", file: "src/content.rs", line: 2, role: "request", summary: "raw: String" },
        { id: "dto:err", label: "AppError", kind: "enum", file: "src/error.rs", line: 3, role: "error", summary: "NotFound" },
      ],
      handler_ports: [handlerPortFixture({
        signature: deleteSignature,
        handler_name: "delete_content",
        inputs: [
          { binding: "user", source: "param", type_text: "AuthUser", raw_type: "AuthUser", dto_id: "dto:auth" },
          { binding: "path", source: "path", type_text: "ContentPath", raw_type: "Path<ContentPath>", dto_id: "dto:path" },
        ],
        outputs: [{ binding: null, source: "response", type_text: "StatusCode", raw_type: "StatusCode", dto_id: null }],
        errors: [{ binding: null, source: "error", type_text: "AppError", raw_type: "AppError", dto_id: "dto:err" }],
      })],
    });
    const block = contractEndpointDefinition(node, card).blocks[0]!;
    expect(block.hasNoInputs).toBe(false);
    expect(block.inputs.map((port) => ({
      binding: port.bindingName,
      source: port.source,
      label: port.sourceLabel,
      type: port.typeText,
      rawType: port.rawType,
      dtoId: port.dtoId,
      dtoLabel: port.dtoLabel,
    }))).toEqual([
      { binding: "user", source: "param", label: "参数", type: "AuthUser", rawType: "AuthUser", dtoId: "dto:auth", dtoLabel: "AuthUser" },
      { binding: "path", source: "path", label: "路径", type: "ContentPath", rawType: "Path<ContentPath>", dtoId: "dto:path", dtoLabel: "ContentPath" },
    ]);
    // State 只存在于签名原文里（由后端排除），前端绝不从 handler_signatures 推导端口。
    expect(block.inputs.some((port) => port.bindingName === "state" || port.typeText === "AppState")).toBe(false);
    expect(block.outputs).toMatchObject([{ typeText: "StatusCode", source: "response", transport: null, transportCode: null, dtoId: null, dtoLabel: null }]);
    expect(block.errors).toMatchObject([{ typeText: "AppError", source: "error", dtoId: "dto:err", dtoLabel: "AppError" }]);
  });

  it("source 只映射既有中文徽标/transport；裸 &Query 作为参数直接显示并由 dto_id 链接真实 Query DTO；dto_id 为空不按名字猜", () => {
    const queryDto = flowNode({ id: "dto:Query", label: "Query", role: "dto", kind: "struct", file: "src/dto.rs", line: 1 });
    const node = flowNode({ id: "ep", label: "GET /api/items", role: "endpoint", kind: "api_endpoint" });
    const card = endpoint("ep", [node, queryDto], [], {
      method: "GET",
      path: "/api/items",
      handler_signatures: ["fn list(query: &Query) -> Result<Html<String>, PageError>"],
      handler_ports: [handlerPortFixture({
        signature: "fn list(query: &Query) -> Result<Html<String>, PageError>",
        handler_name: "list",
        inputs: [{ binding: "query", source: "param", type_text: "&Query", raw_type: "&Query", dto_id: "dto:Query" }],
        outputs: [{ binding: null, source: "html", type_text: "String", raw_type: "Html<String>", dto_id: null }],
        errors: [{ binding: null, source: "error", type_text: "PageError", raw_type: "PageError", dto_id: null }],
      })],
    });
    const block = contractEndpointDefinition(node, card).blocks[0]!;
    expect(block.inputs[0]).toMatchObject({
      bindingName: "query",
      source: "param",
      sourceLabel: "参数",
      typeText: "&Query",
      rawType: "&Query",
      dtoId: "dto:Query",
      dtoLabel: "Query",
    });
    expect(block.outputs[0]).toMatchObject({
      source: "html",
      transport: "html",
      transportCode: "HTML",
      transportLabel: "HTML 页面",
      typeText: "String",
      rawType: "Html<String>",
    });
    expect(block.errors[0]).toMatchObject({ source: "error", typeText: "PageError" });

    // dto_id 为空时即便 type_text 恰好等于真实 DTO label 也不建立链接（不按类型名/标签文本猜）。
    const noId = endpoint("ep", [node, queryDto], [], {
      handler_signatures: ["fn list(Json(payload): Json<Query>) -> Json<Query>"],
      handler_ports: [handlerPortFixture({
        signature: "fn list(Json(payload): Json<Query>) -> Json<Query>",
        handler_name: "list",
        inputs: [{ binding: "payload", source: "json", type_text: "Query", raw_type: "Json<Query>", dto_id: null }],
        outputs: [{ binding: null, source: "json", type_text: "Query", raw_type: "Json<Query>", dto_id: null }],
      })],
    });
    const noIdBlock = contractEndpointDefinition(node, noId).blocks[0]!;
    expect(noIdBlock.inputs[0]).toMatchObject({ dtoId: null, dtoLabel: null });
    expect(noIdBlock.outputs[0]).toMatchObject({ dtoId: null, dtoLabel: null, transport: "json", transportCode: "JSON" });

    // dto_id 非空但 flow 中找不到对应节点：身份仍保留 dtoId，展示 label 缺失不伪造。
    const missingLabel = endpoint("ep", [node], [], {
      handler_signatures: ["fn load(payload: Payload) -> StatusCode"],
      handler_ports: [handlerPortFixture({
        signature: "fn load(payload: Payload) -> StatusCode",
        handler_name: "load",
        inputs: [{ binding: "payload", source: "param", type_text: "Payload", raw_type: "Payload", dto_id: "dto:Missing" }],
      })],
    });
    expect(contractEndpointDefinition(node, missingLabel).blocks[0]!.inputs[0]).toMatchObject({
      dtoId: "dto:Missing",
      dtoLabel: null,
    });
  });

  it("显式 Json<CreateSnapshotReq> 保留 binding/source/dto 链接；VizSnapshot 不在 inputs", () => {
    const snapDto = flowNode({ id: "dto:CreateSnapshotReq", label: "CreateSnapshotReq", role: "dto", kind: "struct", file: "src/dto.rs", line: 1 });
    const vizDto = flowNode({ id: "dto:VizSnapshot", label: "VizSnapshot", role: "dto", kind: "struct", file: "src/bridge.rs", line: 2 });
    const node = flowNode({ id: "ep", label: "POST /api/snapshots", role: "endpoint", kind: "api_endpoint" });
    const signature = "pub async fn create_snapshot(snapshot: &VizSnapshot, Json(payload): Json<CreateSnapshotReq>) -> Result<Json<SnapshotResp>, AppError>";
    const card = endpoint("ep", [node, snapDto, vizDto], [], {
      method: "POST",
      path: "/api/snapshots",
      handler_signatures: [signature],
      handler_ports: [handlerPortFixture({
        signature,
        handler_name: "create_snapshot",
        inputs: [{
          binding: "payload",
          source: "json",
          type_text: "CreateSnapshotReq",
          raw_type: "Json<CreateSnapshotReq>",
          dto_id: "dto:CreateSnapshotReq",
        }],
        outputs: [{ binding: null, source: "json", type_text: "SnapshotResp", raw_type: "Json<SnapshotResp>", dto_id: null }],
      })],
    });
    const block = contractEndpointDefinition(node, card).blocks[0]!;
    expect(block.inputs).toEqual([expect.objectContaining({
      bindingName: "payload",
      source: "json",
      sourceLabel: "JSON",
      typeText: "CreateSnapshotReq",
      rawType: "Json<CreateSnapshotReq>",
      dtoId: "dto:CreateSnapshotReq",
      dtoLabel: "CreateSnapshotReq",
    })]);
    expect(block.inputs.some((port) => (
      port.bindingName === "snapshot"
      || port.typeText.includes("VizSnapshot")
      || port.rawType.includes("VizSnapshot")
      || port.dtoId === "dto:VizSnapshot"
    ))).toBe(false);
    expect(block.structured).toBe(true);
  });

  it("Login/Post 多 source 逐项显示中文徽标/裸类型/transport；空 outputs/errors 不造端口", () => {
    const node = flowNode({ id: "ep", label: "POST /api/plugins", role: "endpoint", kind: "api_endpoint" });
    const login = "pub async fn login(State(state): State<AppState>, Query(query): Query<LoginQuery>, Json(payload): Json<LoginRequest>, mut multipart: Multipart) -> Result<Json<AuthResponse>, AppError>";
    const loginCard = endpoint("ep", [node], [], {
      handler_signatures: [login],
      handler_ports: [handlerPortFixture({
        signature: login,
        handler_name: "login",
        inputs: [
          { binding: "query", source: "query", type_text: "LoginQuery", raw_type: "Query<LoginQuery>", dto_id: null },
          { binding: "payload", source: "json", type_text: "LoginRequest", raw_type: "Json<LoginRequest>", dto_id: null },
          { binding: "multipart", source: "multipart", type_text: "Multipart", raw_type: "Multipart", dto_id: null },
        ],
        outputs: [{ binding: null, source: "json", type_text: "AuthResponse", raw_type: "Json<AuthResponse>", dto_id: null }],
        errors: [{ binding: null, source: "error", type_text: "AppError", raw_type: "AppError", dto_id: null }],
      })],
    });
    const loginBlock = contractEndpointDefinition(node, loginCard).blocks[0]!;
    expect(loginBlock.inputs.map((port) => ({
      binding: port.bindingName,
      type: port.typeText,
      rawType: port.rawType,
      source: port.source,
      label: port.sourceLabel,
    }))).toEqual([
      { binding: "query", type: "LoginQuery", rawType: "Query<LoginQuery>", source: "query", label: "查询" },
      { binding: "payload", type: "LoginRequest", rawType: "Json<LoginRequest>", source: "json", label: "JSON" },
      { binding: "multipart", type: "Multipart", rawType: "Multipart", source: "multipart", label: "文件" },
    ]);
    expect(loginBlock.outputs[0]).toMatchObject({
      typeText: "AuthResponse",
      rawType: "Json<AuthResponse>",
      transport: "json",
      transportCode: "JSON",
      transportLabel: "JSON 响应",
    });
    expect(loginBlock.errors[0]).toMatchObject({ typeText: "AppError", source: "error" });

    const post = "pub async fn create_post(Path(name): Path<String>, Form(form): Form<LoginForm>, TypedHeader(auth): TypedHeader<Authorization<Bearer>>, RawQuery(rq): RawQuery, RawForm(rf): RawForm) -> Result<Json<Vec<Post>>, AppError>";
    const postCard = endpoint("ep", [node], [], {
      handler_signatures: [post],
      handler_ports: [handlerPortFixture({
        signature: post,
        handler_name: "create_post",
        inputs: [
          { binding: "name", source: "path", type_text: "String", raw_type: "Path<String>", dto_id: null },
          { binding: "form", source: "form", type_text: "LoginForm", raw_type: "Form<LoginForm>", dto_id: null },
          { binding: "auth", source: "header", type_text: "Authorization<Bearer>", raw_type: "TypedHeader<Authorization<Bearer>>", dto_id: null },
          { binding: "rq", source: "query", type_text: "RawQuery", raw_type: "RawQuery", dto_id: null },
          { binding: "rf", source: "form", type_text: "RawForm", raw_type: "RawForm", dto_id: null },
        ],
        outputs: [{ binding: null, source: "json", type_text: "Vec<Post>", raw_type: "Json<Vec<Post>>", dto_id: null }],
      })],
    });
    const postBlock = contractEndpointDefinition(node, postCard).blocks[0]!;
    expect(postBlock.inputs.map((port) => [port.bindingName, port.typeText, port.source, port.sourceLabel])).toEqual([
      ["name", "String", "path", "路径"],
      ["form", "LoginForm", "form", "表单"],
      ["auth", "Authorization<Bearer>", "header", "请求头"],
      ["rq", "RawQuery", "query", "查询"],
      ["rf", "RawForm", "form", "表单"],
    ]);
    expect(postBlock.outputs[0]).toMatchObject({ typeText: "Vec<Post>", transport: "json", transportCode: "JSON" });
    expect(postBlock.errors).toEqual([]);

    const nothing = endpoint("ep", [node], [], {
      handler_signatures: ["pub fn ping()"],
      handler_ports: [handlerPortFixture({ signature: "pub fn ping()", handler_name: "ping" })],
    });
    const nothingBlock = contractEndpointDefinition(node, nothing).blocks[0]!;
    expect(nothingBlock.inputs).toEqual([]);
    expect(nothingBlock.outputs).toEqual([]);
    expect(nothingBlock.errors).toEqual([]);
    expect(nothingBlock.hasNoInputs).toBe(true);
  });

  it("不改写后端 inputs：绑定名恰为 state 的真实请求体照常显示；多 outputs/errors 原样保留", () => {
    const node = flowNode({ id: "ep", label: "PATCH /api/state", role: "endpoint", kind: "api_endpoint" });
    const card = endpoint("ep", [node], [], {
      method: "PATCH",
      path: "/api/state",
      handler_signatures: ["fn patch(@RequestBody state: OrderStatePatch) -> Result<StatusCode, ConflictError>"],
      handler_ports: [handlerPortFixture({
        signature: "fn patch(@RequestBody state: OrderStatePatch) -> Result<StatusCode, ConflictError>",
        handler_name: "patch",
        inputs: [{ binding: "state", source: "json", type_text: "OrderStatePatch", raw_type: "OrderStatePatch", dto_id: null }],
        outputs: [
          { binding: null, source: "response", type_text: "StatusCode", raw_type: "StatusCode", dto_id: null },
          { binding: null, source: "html", type_text: "String", raw_type: "Html<String>", dto_id: null },
        ],
        errors: [
          { binding: null, source: "error", type_text: "ConflictError", raw_type: "ConflictError", dto_id: null },
          { binding: null, source: "error", type_text: "ValidationError", raw_type: "ValidationError", dto_id: null },
        ],
      })],
    });
    const block = contractEndpointDefinition(node, card).blocks[0]!;
    expect(block.inputs.map((port) => [port.bindingName, port.source, port.typeText])).toEqual([["state", "json", "OrderStatePatch"]]);
    expect(block.outputs.map((port) => [port.typeText, port.transport])).toEqual([["StatusCode", null], ["String", "html"]]);
    expect(block.errors.map((port) => port.typeText)).toEqual(["ConflictError", "ValidationError"]);
  });

  it("contractTypeMentionsLabel 仍用于字段摘要的完整标识符匹配（不做子串猜测）", () => {
    expect(contractTypeMentionsLabel("Vec<Post>", "Post")).toBe(true);
    expect(contractTypeMentionsLabel("Option<PostStatus>", "PostStatus")).toBe(true);
    expect(contractTypeMentionsLabel("HashMap<String, Vec<OrderTag>>", "OrderTag")).toBe(true);
    expect(contractTypeMentionsLabel("PostStatus", "Post")).toBe(false);
    expect(contractTypeMentionsLabel("AuthUser", "Auth")).toBe(false);
    expect(contractTypeMentionsLabel("StatusCode", "Status")).toBe(false);
  });
});

describe("L3 DTO 语义角色与 schema 元数据", () => {
  it("直接 contract_role 优先；沿真实 HasField 继承最近根角色并标嵌套；无依据保持 reference", () => {
    const ep = flowNode({ id: "ep", label: "POST /api/posts", role: "endpoint", kind: "api_endpoint" });
    const req = flowNode({ id: "dto:req", label: "CreatePostReq", role: "dto", kind: "struct", signature: "id: u64" });
    const resp = flowNode({ id: "dto:resp", label: "PostResp", role: "dto", kind: "struct", signature: "id: u64, status: Option<PostStatus>, tags: Vec<Subject>" });
    const error = flowNode({ id: "dto:err", label: "PostError", role: "dto", kind: "enum", signature: "NotFound" });
    const reference = flowNode({ id: "dto:ref", label: "AuditMeta", role: "dto", kind: "struct", signature: "at: String" });
    const child = flowNode({ id: "dto:status", label: "PostStatus", role: "dto", kind: "enum", signature: "Draft, Published" });
    const grandChild = flowNode({ id: "dto:reason", label: "RejectReason", role: "dto", kind: "enum", signature: "Spam" });
    const orphan = flowNode({ id: "dto:orphan", label: "OrphanRoot", role: "dto", kind: "struct", signature: "x: u64" });
    const orphanChild = flowNode({ id: "dto:orphan-child", label: "OrphanChild", role: "dto", kind: "struct", signature: "y: u64" });
    // 名字像 request 但没有真实边的节点必须保持 reference（不按名字猜）。
    const suspicious = flowNode({ id: "dto:suspicious", label: "RequestResponseErrorDto", role: "dto", kind: "struct", signature: "z: u64" });
    const edge = (src: string, dst: string, role: ContractFlowEdge["contract_role"] = null, relation: ContractFlowEdge["relation"] = "references") => flowEdge({
      src, dst, relation, contract_role: role, effect: null, modality: null,
    });
    const flow = {
      nodes: [ep, req, resp, error, reference, child, grandChild, orphan, orphanChild, suspicious],
      edges: [
        edge("ep", "dto:req", "request"),
        edge("ep", "dto:resp", "response"),
        edge("ep", "dto:err", "error"),
        edge("ep", "dto:ref", "reference"),
        edge("dto:resp", "dto:status", null, "has_field"),
        edge("dto:status", "dto:reason", null, "has_field"),
        edge("dto:orphan", "dto:orphan-child", null, "has_field"),
      ],
    };
    const map = contractDefinitionDtoSemantics(flow, "ep");
    expect(map.get("dto:req")).toMatchObject({ role: "request", roleOrigin: "direct", isNested: false });
    expect(map.get("dto:resp")).toMatchObject({ role: "response", roleOrigin: "direct", isNested: false });
    expect(map.get("dto:err")).toMatchObject({ role: "error", roleOrigin: "direct", isNested: false });
    expect(map.get("dto:ref")).toMatchObject({ role: "reference", roleOrigin: "direct", isNested: false });
    expect(map.get("dto:status")).toMatchObject({ role: "response", roleOrigin: "inherited", isNested: true });
    expect(map.get("dto:reason")).toMatchObject({ role: "response", roleOrigin: "inherited", isNested: true });
    expect(map.get("dto:orphan")).toMatchObject({ role: "reference", roleOrigin: "default", isNested: false });
    expect(map.get("dto:orphan-child")).toMatchObject({ role: "reference", roleOrigin: "inherited", isNested: true });
    expect(map.get("dto:suspicious")).toMatchObject({ role: "reference", roleOrigin: "default", isNested: false });
    expect(map.get("dto:status")!.roleLabel).toBe("返回结构");
    expect(map.get("dto:err")!.roleCode).toBe("ERROR");
    expect(contractDtoRoleLabel("error")).toBe("错误类型");
    expect(contractDtoRoleCode("request")).toBe("REQUEST");

    const card = endpoint("ep", flow.nodes, flow.edges);
    expect(contractFlowDtoSemantics(child, card)).toMatchObject({ role: "response", isNested: true });
    expect(contractFlowDtoSemantics(error, card)).toMatchObject({ role: "error", isNested: false });
    expect(contractFlowDtoSemantics(suspicious, card)).toMatchObject({ role: "reference", isNested: false });
    // 未传 endpoint 时不猜角色，保持 reference。
    expect(contractFlowDtoSemantics(child)).toMatchObject({ role: "reference", roleOrigin: "default", isNested: false });
  });

  it("摘要计数文案与真实 HasField 子节点强调列表；枚举 payload 保留 detail", () => {
    const resp = flowNode({ id: "dto:resp", label: "PostResp", role: "dto", kind: "struct", signature: "id: u64, status: Option<PostStatus>, tags: Vec<Subject>" });
    const status = flowNode({ id: "dto:status", label: "PostStatus", role: "dto", kind: "enum", signature: "Draft, Published" });
    const subject = flowNode({ id: "dto:subject", label: "Subject", role: "dto", kind: "struct", signature: "name: String" });
    const table = flowNode({ id: "t:posts", label: "posts", role: "table", kind: "db_table", signature: "id: bigint PK, title: varchar(255)" });
    const empty = flowNode({ id: "dto:empty", label: "Empty", role: "dto", kind: "struct", signature: null });
    const flow = {
      nodes: [resp, status, subject],
      edges: [
        flowEdge({ src: "dto:resp", dst: "dto:status", relation: "has_field", effect: null, modality: null }),
        flowEdge({ src: "dto:resp", dst: "dto:subject", relation: "has_field", effect: null, modality: null }),
      ],
    };
    expect(contractDigestLinkedChildLabels(resp, flow)).toEqual(["PostStatus", "Subject"]);
    expect(contractDigestLinkedChildLabels(status, flow)).toEqual([]);
    expect(contractFlowDigestCountText(resp)).toBe("3 字段");
    expect(contractFlowDigestCountText(status)).toBe("2 变体");
    expect(contractFlowDigestCountText(table)).toBe("2 列");
    expect(contractFlowDigestCountText(empty)).toBeNull();
    const truncated = flowNode({ id: "dto:tr", label: "Big", role: "dto", kind: "struct", signature: "a: u8, b: u8, ..." });
    expect(contractFlowDigestView(truncated).items.map((item) => [item.name, item.detail])).toEqual([["a", "u8"], ["b", "u8"]]);
    expect(contractFlowDigestCountText(truncated)).toBe("已列 2 字段");
    const enumNode = flowNode({ id: "dto:event", label: "Event", role: "dto", kind: "enum", signature: "A, Custom(Config, u32), Named { config: Config }" });
    expect(contractFlowDigestView(enumNode).items.map((item) => [item.name, item.detail])).toEqual([
      ["A", null],
      ["Custom", "(Config, u32)"],
      ["Named", "{ config: Config }"],
    ]);
  });
});

describe("L3 语义化边展示：绑定名 / DTO label / HasField 真实字段名", () => {
  const nodes = [
    flowNode({ id: "ep", label: "POST /api/login", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 10 }),
    flowNode({ id: "dto:login-query", label: "LoginQuery", role: "dto", kind: "struct", file: "src/dto.rs", line: 1 }),
    flowNode({ id: "dto:login-req", label: "LoginRequest", role: "dto", kind: "struct", file: "src/dto.rs", line: 2 }),
    flowNode({ id: "dto:post-id", label: "PostId", role: "dto", kind: "type_alias", file: "src/dto.rs", line: 3 }),
    flowNode({ id: "dto:resp", label: "AuthResponse", role: "dto", kind: "struct", file: "src/dto.rs", line: 4 }),
    flowNode({ id: "dto:post", label: "Post", role: "dto", kind: "struct", file: "src/dto.rs", line: 5 }),
    flowNode({ id: "dto:err", label: "AppError", role: "dto", kind: "enum", file: "src/dto.rs", line: 6 }),
    flowNode({ id: "dto:ref", label: "AuditMeta", role: "dto", kind: "struct", file: "src/dto.rs", line: 7 }),
    flowNode({ id: "dto:mystery", label: "MysteryDto", role: "dto", kind: "struct", file: "src/dto.rs", line: 8 }),
    flowNode({ id: "dto:parent", label: "PostDetail", role: "dto", kind: "struct", file: "src/dto.rs", line: 9, signature: "id: u64, metadata: Option<PostStatus>, tags: Vec<Subject>, spec: DeepSpec, plain: String" }),
    flowNode({ id: "dto:status", label: "PostStatus", role: "dto", kind: "enum", file: "src/dto.rs", line: 10 }),
    flowNode({ id: "dto:subject", label: "Subject", role: "dto", kind: "struct", file: "src/dto.rs", line: 11 }),
    flowNode({ id: "dto:spec", label: "DeepSpec", role: "dto", kind: "struct", file: "src/dto.rs", line: 12 }),
    flowNode({ id: "dto:unknown", label: "UnknownChild", role: "dto", kind: "struct", file: "src/dto.rs", line: 13 }),
    flowNode({ id: "enum:event", label: "Event", role: "dto", kind: "enum", file: "src/dto.rs", line: 14, signature: "Ping, Custom(Config, u32)" }),
    flowNode({ id: "dto:config", label: "Config", role: "dto", kind: "struct", file: "src/dto.rs", line: 15 }),
    flowNode({ id: "dto:truncated-parent", label: "TruncatedParent", role: "dto", kind: "struct", file: "src/dto.rs", line: 16, signature: "id: u64, metadata: Option<PostStatus>, ..." }),
  ];
  const makeEndpoint = (signature: string, handlerPorts: ContractHandlerPorts[] = []) => endpoint("ep", nodes, [], {
    handler_signatures: [signature],
    handler_ports: handlerPorts,
    referenced_types: nodes.filter((node) => node.role === "dto").map((node) => ({
      id: node.id,
      label: node.label,
      kind: node.kind,
      file: node.file,
      line: node.line,
      role: "reference" as const,
      summary: node.signature ?? null,
    })),
  });
  const roleEdge = (src: string, dst: string, role: ContractFlowEdge["contract_role"]) => flowEdge({
    src, dst, relation: "references", contract_role: role, effect: null, modality: null,
  });

  it("request 按 handler_ports dto_id 显示真实 binding；response/error/reference 带 DTO label；无法关联时回退 DTO 或基础角色", () => {
    const loginSignature = "pub async fn login(Query(query): Query<LoginQuery>, Json(payload): Json<LoginRequest>, Path(path): Path<PostId>) -> Result<Json<AuthResponse>, AppError>";
    const card = makeEndpoint(loginSignature, [handlerPortFixture({
      signature: loginSignature,
      handler_name: "login",
      inputs: [
        { binding: "query", source: "query", type_text: "LoginQuery", raw_type: "Query<LoginQuery>", dto_id: "dto:login-query" },
        { binding: "payload", source: "json", type_text: "LoginRequest", raw_type: "Json<LoginRequest>", dto_id: "dto:login-req" },
        { binding: "path", source: "path", type_text: "PostId", raw_type: "Path<PostId>", dto_id: "dto:post-id" },
      ],
      outputs: [{ binding: null, source: "json", type_text: "AuthResponse", raw_type: "Json<AuthResponse>", dto_id: "dto:resp" }],
      errors: [{ binding: null, source: "error", type_text: "AppError", raw_type: "AppError", dto_id: "dto:err" }],
    })]);
    const request = (dst: string) => contractDefinitionEdgePresentation(roleEdge("ep", dst, "request"), card, nodes);
    expect(request("dto:login-query")).toMatchObject({ label: "入参 · query", kind: "request", bindingName: "query", dtoLabel: "LoginQuery" });
    expect(request("dto:login-req")).toMatchObject({ label: "入参 · payload", bindingName: "payload", dtoLabel: "LoginRequest" });
    expect(request("dto:post-id")).toMatchObject({ label: "入参 · path", bindingName: "path", dtoLabel: "PostId" });
    // handler_ports 中没有 dto_id 匹配该 DTO 的端口 → 无法关联 binding，回退 `入参 · DTO label`。
    expect(request("dto:mystery")).toMatchObject({ label: "入参 · MysteryDto", bindingName: null, dtoLabel: "MysteryDto" });
    const noNode = contractDefinitionEdgePresentation(roleEdge("ep", "dto:none", "request"), card, nodes);
    expect(noNode).toMatchObject({ label: "入参", bindingName: null, dtoLabel: null });

    expect(contractDefinitionEdgePresentation(roleEdge("ep", "dto:resp", "response"), card, nodes))
      .toMatchObject({ label: "返回 · AuthResponse", kind: "response", dtoLabel: "AuthResponse" });
    expect(contractDefinitionEdgePresentation(roleEdge("ep", "dto:err", "error"), card, nodes))
      .toMatchObject({ label: "错误 · AppError", kind: "error", dtoLabel: "AppError" });
    expect(contractDefinitionEdgePresentation(roleEdge("ep", "dto:ref", "reference"), card, nodes))
      .toMatchObject({ label: "引用 · AuditMeta", kind: "reference", dtoLabel: "AuditMeta" });

    // Json<Vec<Post>> 的返回标签使用真实 DTO label Post（不是 transport 名）。
    const listSignature = "pub async fn list_posts() -> Json<Vec<Post>>";
    const listCard = makeEndpoint(listSignature, [handlerPortFixture({
      signature: listSignature,
      handler_name: "list_posts",
      outputs: [{ binding: null, source: "json", type_text: "Vec<Post>", raw_type: "Json<Vec<Post>>", dto_id: "dto:post" }],
    })]);
    const listNodes = [
      ...nodes,
      flowNode({ id: "ep", label: "GET /api/posts", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 20 }),
    ];
    expect(contractDefinitionEdgePresentation(roleEdge("ep", "dto:post", "response"), listCard, listNodes))
      .toMatchObject({ label: "返回 · Post", kind: "response", dtoLabel: "Post" });
    // modality 仍保留在标签尾部。
    const mustEdge = flowEdge({ src: "ep", dst: "dto:resp", relation: "references", contract_role: "response", effect: null, modality: "must" });
    expect(contractDefinitionEdgePresentation(mustEdge, card, nodes).label).toBe("返回 · AuthResponse · Must");
  });

  it("请求边 binding 只按 handler_ports.inputs.dto_id 与边 DTO node.id 精确相等，不按 typeText/label 猜端口", () => {
    const signature = "pub async fn batch(Json(a): Json<LoginRequest>, Query(b): Query<LoginQuery>) -> Json<AuthResponse>";
    const card = makeEndpoint(signature, [handlerPortFixture({
      signature,
      handler_name: "batch",
      inputs: [
        // 类型文本写着 LoginRequest，但 dto_id 指向 login-query：只信 dto_id。
        { binding: "bound-by-id", source: "json", type_text: "LoginRequest", raw_type: "Json<LoginRequest>", dto_id: "dto:login-query" },
        // 类型文本与 DTO label 不同，但 dto_id 精确命中 login-req。
        { binding: "real-payload", source: "param", type_text: "SomethingElse", raw_type: "SomethingElse", dto_id: "dto:login-req" },
        // type_text 恰好等于 LoginQuery 但没有 dto_id：不按名字猜。
        { binding: "never-guessed", source: "query", type_text: "LoginQuery", raw_type: "Query<LoginQuery>", dto_id: null },
        // dto_id 只差大小写/后缀，不精确相等。
        { binding: "near-miss", source: "path", type_text: "MysteryDto", raw_type: "Path<MysteryDto>", dto_id: "DTO:Mystery" },
      ],
    })]);
    const request = (dst: string) => contractDefinitionEdgePresentation(roleEdge("ep", dst, "request"), card, nodes);
    expect(request("dto:login-query")).toMatchObject({ label: "入参 · bound-by-id", bindingName: "bound-by-id" });
    expect(request("dto:login-req")).toMatchObject({ label: "入参 · real-payload", bindingName: "real-payload" });
    expect(request("dto:mystery")).toMatchObject({ label: "入参 · MysteryDto", bindingName: null, dtoLabel: "MysteryDto" });
    // 传入节点池时同样只按 dto_id 匹配。
    expect(contractDefinitionEdgePresentation(roleEdge("ep", "dto:login-req", "request"), card, nodes))
      .toMatchObject({ label: "入参 · real-payload", bindingName: "real-payload" });
  });

  it("HasField 标真实字段名（完整标识符匹配）；截断/未知回退中性「字段」；枚举 payload 可匹配", () => {
    const card = makeEndpoint("fn read() -> PostDetail");
    const field = (src: string, dst: string) => contractDefinitionEdgePresentation(
      flowEdge({ src, dst, relation: "has_field", effect: null, modality: null }),
      card,
      nodes,
    );
    expect(field("dto:parent", "dto:status")).toMatchObject({ label: "字段 · metadata", kind: "has_field", fieldName: "metadata", dtoLabel: "PostStatus" });
    expect(field("dto:parent", "dto:subject")).toMatchObject({ label: "字段 · tags", fieldName: "tags" });
    expect(field("dto:parent", "dto:spec")).toMatchObject({ label: "字段 · spec", fieldName: "spec" });
    // 摘要中没有出现子 label：不猜，保持中性「字段」。
    expect(field("dto:parent", "dto:unknown")).toMatchObject({ label: "字段", fieldName: null });
    // 父 summary 截断：已提取字段仍可确定；未命中则保持中性，绝不猜测。
    expect(field("dto:truncated-parent", "dto:status")).toMatchObject({ label: "字段 · metadata", fieldName: "metadata" });
    expect(field("dto:truncated-parent", "dto:subject")).toMatchObject({ label: "字段", fieldName: null });
    expect(field("dto:parent", "dto:missing")).toMatchObject({ label: "字段", fieldName: null });
    // 枚举 payload 命中也返回真实变体名。
    expect(field("enum:event", "dto:config")).toMatchObject({ label: "字段 · Custom", fieldName: "Custom" });
    expect(field("enum:event", "dto:status")).toMatchObject({ label: "字段", fieldName: null });
    // modality 与字段名并存；旧版 contractFlowEdgeLabel 保持兼容。
    const mustField = contractDefinitionEdgePresentation(
      flowEdge({ src: "dto:parent", dst: "dto:status", relation: "has_field", effect: null, modality: "must" }),
      card,
      nodes,
    );
    expect(mustField.label).toBe("字段 · metadata · Must");
    expect(contractFlowEdgeLabel(flowEdge({ src: "dto:parent", dst: "dto:status", relation: "has_field", effect: null, modality: null }))).toBe("字段");

    // 调用/效果/未知边沿用旧语义标签，真实 relation 未被改写。
    const calls = flowEdge({ src: "caller", dst: "ep", relation: "calls_endpoint", effect: null, modality: null, call_count: 3, occurrences: [{ file: "a.ts", line: 1 }, { file: "a.ts", line: 2 }, { file: "a.ts", line: 3 }] });
    expect(contractDefinitionEdgePresentation(calls, card, nodes)).toMatchObject({ label: "调用 ×3", kind: "calls" });
    const reads = flowEdge({ src: "handler", dst: "table:posts", relation: "reads_table", effect: "db_read", modality: "may" });
    expect(contractDefinitionEdgePresentation(reads, card, nodes)).toMatchObject({ label: "读库 · May", kind: "effect" });
  });
});

describe("L3 端口面板与 schema 表新尺寸估算", () => {
  const node = flowNode({ id: "ep", label: "DELETE /api/content/{path}", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 10 });
  const deleteSignature = "pub async fn delete_content(State(state): State<AppState>, user: AuthUser, Path(path): Path<ContentPath>) -> Result<StatusCode, AppError>";

  it("主卡 380–460 宽；端口/输出高度随端口数与长类型增长，框架注入不再占主卡高度", () => {
    const onePort = endpoint("ep", [node], [], {
      method: "DELETE",
      path: "/api/content/{path}",
      handler_signatures: ["pub async fn delete_content(user: AuthUser) -> StatusCode"],
      handler_ports: [handlerPortFixture({
        signature: "pub async fn delete_content(user: AuthUser) -> StatusCode",
        handler_name: "delete_content",
        inputs: [{ binding: "user", source: "param", type_text: "AuthUser", raw_type: "AuthUser", dto_id: null }],
        outputs: [{ binding: null, source: "response", type_text: "StatusCode", raw_type: "StatusCode", dto_id: null }],
      })],
    });
    const fullPorts = () => [handlerPortFixture({
      signature: deleteSignature,
      handler_name: "delete_content",
      inputs: [
        { binding: "user", source: "param", type_text: "AuthUser", raw_type: "AuthUser", dto_id: null },
        { binding: "path", source: "path", type_text: "ContentPath", raw_type: "Path<ContentPath>", dto_id: null },
      ],
      outputs: [{ binding: null, source: "response", type_text: "StatusCode", raw_type: "StatusCode", dto_id: null }],
      errors: [{ binding: null, source: "error", type_text: "AppError", raw_type: "AppError", dto_id: null }],
    })];
    const full = endpoint("ep", [node], [], {
      method: "DELETE",
      path: "/api/content/{path}",
      handler_signatures: [deleteSignature],
      handler_ports: fullPorts(),
    });
    const oneSize = contractFlowNodeSize(node, onePort);
    const fullSize = contractFlowNodeSize(node, full);
    expect(oneSize.width).toBeGreaterThanOrEqual(380);
    expect(fullSize.width).toBeGreaterThanOrEqual(380);
    expect(fullSize.width).toBeLessThanOrEqual(460);
    expect(fullSize.height).toBeGreaterThan(oneSize.height);
    // 2 个客户端端口 + 返回/错误输出区（主卡已移除 handler 头部/位置小字与框架注入 footer）：
    // CSS 口径 26 chrome + 40 header + 4 gap + (1 border + 8 pad + 75 入参区 + 6 gap + 51 输出区) + 6 safety = 217。
    expect(fullSize.height).toBeGreaterThanOrEqual(210);
    expect(fullSize.height).toBeLessThanOrEqual(225);
    expect(fullSize.height).toBe(217);
    // 框架注入由后端在 handler_ports 中排除，不占主卡高度/DOM；只有签名原文（含 State）不同，高度一致。
    const withoutInjected = endpoint("ep", [node], [], {
      method: "DELETE",
      path: "/api/content/{path}",
      handler_signatures: ["pub async fn delete_content(user: AuthUser, Path(path): Path<ContentPath>) -> Result<StatusCode, AppError>"],
      handler_ports: fullPorts(),
    });
    expect(contractFlowNodeSize(node, withoutInjected).height).toBe(fullSize.height);
    const fullBlock = contractEndpointDefinition(node, full).blocks[0]!;
    expect(fullBlock.structured).toBe(true);
    expect(fullBlock.inputs.map((port) => [port.bindingName, port.typeText]))
      .toEqual([["user", "AuthUser"], ["path", "ContentPath"]]);
    expect(fullBlock.inputs.some((port) => port.bindingName === "state" || port.typeText === "AppState")).toBe(false);

    const manyPorts = endpoint("ep", [node], [], {
      method: "POST",
      path: "/api/orders/{order_id}/approve",
      doc: "Approve a pending order and record the approver.",
      handler_signatures: [
        "pub async fn approve_order(State(state): State<AppState>, Extension(actor): Extension<Actor>, Path(order_id): Path<u64>, Json(payload): Json<ApproveOrderReq>, Query(flags): Query<HashMap<String, Vec<OrderTag>>>) -> Result<Json<Vec<OrderResp>>, OrderError>",
        "fn approve_order_audit(State(state): State<AppState>, Json(payload): Json<AuditPayload>) -> Result<(), AuditError>",
      ],
      handler_ports: [
        handlerPortFixture({
          signature: "pub async fn approve_order(State(state): State<AppState>, Extension(actor): Extension<Actor>, Path(order_id): Path<u64>, Json(payload): Json<ApproveOrderReq>, Query(flags): Query<HashMap<String, Vec<OrderTag>>>) -> Result<Json<Vec<OrderResp>>, OrderError>",
          handler_name: "approve_order",
          inputs: [
            { binding: "order_id", source: "path", type_text: "u64", raw_type: "Path<u64>", dto_id: null },
            { binding: "payload", source: "json", type_text: "ApproveOrderReq", raw_type: "Json<ApproveOrderReq>", dto_id: null },
            { binding: "flags", source: "query", type_text: "HashMap<String, Vec<OrderTag>>", raw_type: "Query<HashMap<String, Vec<OrderTag>>>", dto_id: null },
          ],
          outputs: [{ binding: null, source: "json", type_text: "Vec<OrderResp>", raw_type: "Json<Vec<OrderResp>>", dto_id: null }],
          errors: [{ binding: null, source: "error", type_text: "OrderError", raw_type: "OrderError", dto_id: null }],
        }),
        handlerPortFixture({
          signature: "fn approve_order_audit(State(state): State<AppState>, Json(payload): Json<AuditPayload>) -> Result<(), AuditError>",
          handler_name: "approve_order_audit",
          inputs: [{ binding: "payload", source: "json", type_text: "AuditPayload", raw_type: "Json<AuditPayload>", dto_id: null }],
          errors: [{ binding: null, source: "error", type_text: "AuditError", raw_type: "AuditError", dto_id: null }],
        }),
      ],
    });
    const manySize = contractFlowNodeSize(node, manyPorts);
    expect(manySize.height).toBeGreaterThan(fullSize.height);
    expect(manySize.width).toBeLessThanOrEqual(460);

    // 缺省 handler_ports 的旧夹具：只诚实展示 raw 签名块。
    const raw = endpoint("ep", [node], [], {
      method: "POST",
      path: "/api/legacy",
      handler_signatures: ["function legacyApprove(req, res) { return ok; }"],
    });
    const rawSize = contractFlowNodeSize(node, raw);
    expect(rawSize.height).toBeGreaterThan(120);
    expect(contractEndpointDefinition(node, raw).blocks[0]!.structured).toBe(false);

    // 极长路径/长签名仍被宽度上限约束，折行计入高度。
    const hugeSignature = `pub async fn huge(${Array.from({ length: 12 }, (_, index) => `payload_${index}: PayloadTypeWithLongName${index}`).join(", ")}) -> Result<Json<VeryLongResponseTypeName>, HugeError>`;
    const hugeInputs = Array.from({ length: 12 }, (_, index) => ({
      binding: `payload_${index}`,
      source: "param" as const,
      type_text: `PayloadTypeWithLongName${index}`,
      raw_type: `PayloadTypeWithLongName${index}`,
      dto_id: null,
    }));
    const huge = endpoint("ep", [node], [], {
      method: "DELETE",
      path: "/api/" + "very-long-path-segment/".repeat(8),
      doc: "Long documentation text that must wrap rather than overflow the main contract blueprint card.",
      handler_signatures: [hugeSignature],
      handler_ports: [handlerPortFixture({
        signature: hugeSignature,
        handler_name: "huge",
        inputs: hugeInputs,
        outputs: [{ binding: null, source: "json", type_text: "VeryLongResponseTypeName", raw_type: "Json<VeryLongResponseTypeName>", dto_id: null }],
        errors: [{ binding: null, source: "error", type_text: "HugeError", raw_type: "HugeError", dto_id: null }],
      })],
    });
    const hugeSize = contractFlowNodeSize(node, huge);
    expect(hugeSize.width).toBeLessThanOrEqual(460);
    expect(hugeSize.height).toBeGreaterThan(manySize.height);
  });

  it("DTO schema 表/枚举胶囊/截断字段行高计入尺寸；角色嵌套徽标不溢出估算", () => {
    const one = flowNode({ id: "dto:one", label: "Small", role: "dto", kind: "struct", signature: "id: u64" });
    const three = flowNode({ id: "dto:three", label: "PostResp", role: "dto", kind: "struct", signature: "id: u64, status: Option<PostStatus>, metadata: HashMap<String, Vec<OrderTag>>" });
    const empty = flowNode({ id: "dto:empty", label: "Empty", role: "dto", kind: "struct", signature: null });
    const oneSize = contractFlowNodeSize(one);
    const threeSize = contractFlowNodeSize(three);
    expect(oneSize.width).toBeGreaterThanOrEqual(284);
    expect(oneSize.width).toBeLessThanOrEqual(340);
    expect(threeSize.width).toBeGreaterThanOrEqual(284);
    expect(threeSize.width).toBeLessThanOrEqual(340);
    expect(oneSize.height).toBeGreaterThanOrEqual(92);
    expect(threeSize.height).toBeGreaterThan(oneSize.height);
    expect(contractFlowNodeSize(empty).height).toBeGreaterThanOrEqual(88);

    const wrapped = flowNode({
      id: "dto:wrapped",
      label: "WrappedReq",
      role: "dto",
      kind: "struct",
      signature: "very_long_field_name_that_wraps_across_columns: Option<std::collections::BTreeMap<String, Vec<OrderTag>>>, short: u8",
    });
    expect(contractFlowNodeSize(wrapped).height).toBeGreaterThan(threeSize.height);
    expect(contractFlowNodeSize(wrapped).width).toBeLessThanOrEqual(340);

    const enumFew = flowNode({ id: "e1", label: "Status", role: "dto", kind: "enum", signature: "ACTIVE, INACTIVE" });
    const enumMany = flowNode({ id: "e2", label: "Event", role: "dto", kind: "enum", signature: "A, B, Custom(Config, u32), Named { config: Config, retries: Option<u8> }, VeryLongVariantName(WithAVeryLongPayloadTypeThatWrapsAcrossLines, AnotherLongPayloadType)" });
    expect(contractFlowNodeSize(enumMany).height).toBeGreaterThan(contractFlowNodeSize(enumFew).height);

    const truncated = flowNode({
      id: "dto:tr",
      label: "BigTruncated",
      role: "dto",
      kind: "struct",
      signature: `${Array.from({ length: 32 }, (_, index) => `field_${index}: Option<VeryLongTypeName${index}>`).join(", ")}, ...`,
    });
    const truncSize = contractFlowNodeSize(truncated);
    expect(truncSize.height).toBeGreaterThan(threeSize.height);
    expect(truncSize.width).toBeLessThanOrEqual(340);

    // 表卡：专用列宽与行高，长列类型折行不挤出卡外，PK/FK 不丢。
    const tableEmpty = flowNode({ id: "t0", label: "empty", role: "table", kind: "db_table", signature: null });
    const table = flowNode({ id: "t1", label: "orders", role: "table", kind: "db_table", signature: "id: bigint PK, approved_at: timestamp, amount: numeric(12, 2), approver_id: bigint FK" });
    expect(contractFlowNodeSize(table).width).toBeGreaterThanOrEqual(256);
    expect(contractFlowNodeSize(table).height).toBeGreaterThan(contractFlowNodeSize(tableEmpty).height);
    expect(contractFlowNodeSize(table).height).toBeGreaterThanOrEqual(88);
    expect(contractFlowDigestView(table).items.map((item) => item.detail)).toEqual([
      "bigint PK", "timestamp", "numeric(12, 2)", "bigint FK",
    ]);
  });
});

// ---------------------------------------------------------------------------
// L3 展示模型（统一保留独立处理方 / 入参反向）、四段分区与真实 ELK 布局
// ---------------------------------------------------------------------------

function svcNode(id: string, label: string, line = 20): ContractFlowNode {
  return flowNode({ id, label, role: "service", kind: "function", file: "src/services.rs", line });
}

function postsCallerNode(id: string, label: string, line = 8): ContractFlowNode {
  return flowNode({ id, label, role: "caller", kind: "function", file: "web/src/api.ts", line, is_test: false });
}

/**
 * 混合 L3 夹具：caller（生产/测试）+ 入参根/嵌套 + 单 handler + 返回根/嵌套 + 错误枚举
 * + 右区下层 服务 → 表 的真实调用链，以及独立的事件/外调汇点；节点数组故意乱序。
 */
function mixedOrderFixture() {
  const ep = flowNode({ id: "ep", label: "POST /api/order", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 5 });
  const caller = postsCallerNode("caller:prod", "submitOrder");
  const testCaller = flowNode({ id: "caller:test", label: "test_submit", role: "caller", kind: "function", file: "tests/order_test.rs", line: 9, is_test: true });
  const service = flowNode({ id: "svc:core", label: "OrderCore::run", role: "service", kind: "function", file: "src/services.rs", line: 20 });
  const table = flowNode({ id: "table:orders", label: "orders", role: "table", kind: "db_table", file: "db/schema.sql", line: 2, signature: "id: bigint PK, status: varchar, created_at: timestamp" });
  const event = flowNode({ id: "event:order.created", label: "order.created", role: "event", kind: "event_channel", file: "src/routes.rs", line: 30 });
  const external = flowNode({ id: "external:pay", label: "pay.charge", role: "external", kind: "unknown", file: "src/routes.rs", line: 31 });
  const reqRoot = flowNode({ id: "dto:CreateOrderReq", label: "CreateOrderReq", role: "dto", kind: "struct", file: "src/dto.rs", line: 10, signature: "item: ItemReq, coupon: Option<CouponReq>, note: String" });
  const reqChild = flowNode({ id: "dto:ItemReq", label: "ItemReq", role: "dto", kind: "struct", file: "src/dto.rs", line: 20, signature: "sku: String, count: u32" });
  const respRoot = flowNode({ id: "dto:OrderResp", label: "OrderResp", role: "dto", kind: "struct", file: "src/dto.rs", line: 30, signature: "id: u64, item: ItemReq, status: OrderStatus" });
  const respChild = flowNode({ id: "dto:OrderItem", label: "OrderItem", role: "dto", kind: "struct", file: "src/dto.rs", line: 40, signature: "sku: String, price: u64" });
  const errorEnum = flowNode({ id: "dto:OrderError", label: "OrderError", role: "dto", kind: "enum", file: "src/dto.rs", line: 50, signature: "NotFound, Conflict(String), Internal(String)" });
  const handler = flowNode({ id: "h", label: "create_order", role: "handler", kind: "function", file: "src/routes.rs", line: 6 });
  // 故意打乱后端返回顺序：下游 → 嵌套 → 根 → 主卡 → caller。
  const nodes = [service, table, respChild, event, reqChild, external, errorEnum, caller, respRoot, reqRoot, testCaller, ep, handler];
  const edges: ContractFlowEdge[] = [
    flowEdge({ src: caller.id, dst: ep.id, relation: "calls_endpoint", line: 10 }),
    flowEdge({ src: testCaller.id, dst: handler.id, relation: "calls", line: 12 }),
    flowEdge({ src: ep.id, dst: handler.id, relation: "handled_by", line: 5 }),
    flowEdge({ src: handler.id, dst: service.id, relation: "calls", line: 15 }),
    flowEdge({ src: handler.id, dst: table.id, relation: "reads_table", effect: "db_read", modality: "must", line: 16 }),
    flowEdge({ src: service.id, dst: table.id, relation: "calls", line: 21 }),
    flowEdge({ src: handler.id, dst: event.id, relation: "publishes_event", effect: "event_emit", modality: "may", line: 17 }),
    flowEdge({ src: handler.id, dst: external.id, relation: "calls_endpoint", effect: "external_write", modality: "must", line: 18 }),
    flowEdge({ src: ep.id, dst: reqRoot.id, relation: "references", contract_role: "request", line: 5 }),
    flowEdge({ src: reqRoot.id, dst: reqChild.id, relation: "has_field", confidence: "INFERRED", line: 11 }),
    flowEdge({ src: ep.id, dst: respRoot.id, relation: "references", contract_role: "response", line: 5 }),
    flowEdge({ src: ep.id, dst: errorEnum.id, relation: "references", contract_role: "error", line: 5 }),
    flowEdge({ src: respRoot.id, dst: respChild.id, relation: "has_field", confidence: "INFERRED", line: 31 }),
  ];
  const card = endpoint("ep", nodes, edges, {
    method: "POST",
    path: "/api/order",
    handler_signatures: ["pub async fn create_order(State(state): State<AppState>, user: AuthUser, Json(payload): Json<CreateOrderReq>) -> Result<Json<OrderResp>, OrderError>"],
  });
  return { card, ep, caller, testCaller, service, table, event, external, reqRoot, reqChild, respRoot, respChild, errorEnum, handler };
}

describe("L3 展示模型 buildContractDefinitionDisplay：统一保留独立处理方与入参 DTO 反向", () => {
  it("真实 Halo GET /apis/console/posts：13 节点/12 边全部保留为展示模型，单 handler 独立可见；仅 request 反向，其余真实边/方向/证据不变", () => {
    const endpointCard = haloPostsEndpoint;
    const model = buildContractDefinitionModel(endpointCard);
    expect(model.flow.nodes).toHaveLength(13);
    expect(model.flow.edges).toHaveLength(12);
    expect(model.nodes).toHaveLength(13);
    expect(model.edges).toHaveLength(12);
    const rawHandler = model.flow.nodes.find((node) => node.role === "handler")!;
    expect(rawHandler.label).toBe("list_posts");
    expect(model.flow.edges.filter((edge) => edge.relation === "handled_by")).toEqual([
      expect.objectContaining({ src: endpointCard.id, dst: rawHandler.id }),
    ]);

    const display = model.display;
    // 单处理方不再约简：不存在任何 merged* 字段；handler 节点与 handled_by 均保留。
    expect(display).not.toHaveProperty("merged");
    expect(display).not.toHaveProperty("mergedHandler");
    expect(display).not.toHaveProperty("mergedHandlerId");
    expect(display.handlerCount).toBe(1);
    expect(display.handlerIds).toEqual([rawHandler.id]);
    expect(display.endpointNode?.id).toBe(endpointCard.id);
    expect(display.nodes.map((node) => node.id)).toEqual(model.flow.nodes.map((node) => node.id));
    expect(display.nodes).toHaveLength(13);
    expect(display.nodes.find((node) => node.id === rawHandler.id)).toMatchObject({
      role: "handler",
      label: "list_posts",
      file: "crates/halo-app/src/routes/console/posts.rs",
      line: 127,
    });
    expect(display.nodes.find((node) => node.id === endpointCard.id)?.role).toBe("endpoint");
    expect(display.edges).toHaveLength(12);
    const handledBy = display.edges.filter((edge) => edge.relation === "handled_by");
    expect(handledBy).toHaveLength(1);
    expect(handledBy[0]).toMatchObject({ src: endpointCard.id, dst: rawHandler.id });

    // 真实 handler → require_admin calls：src 仍是 handler.id，绝不改编成 endpoint→service。
    const serviceId = display.nodes.find((node) => node.role === "service")!.id;
    const serviceEdges = display.edges.filter((edge) => edge.dst === serviceId);
    expect(serviceEdges).toHaveLength(1);
    expect(serviceEdges[0]).toMatchObject({
      src: rawHandler.id,
      dst: serviceId,
      relation: "calls",
      contract_role: null,
      call_count: 1,
      confidence: "EXTRACTED",
    });
    expect(serviceEdges[0]!.occurrences).toEqual([{
      file: "crates/halo-app/src/routes/console/posts.rs",
      line: 132,
    }]);
    expect(display.edges.some((edge) => edge.src === endpointCard.id && edge.dst === serviceId)).toBe(false);
    expect(display.edges.some((edge) => edge.src === endpointCard.id && edge.relation === "calls")).toBe(false);
    // 所有涉及 handler 的真实边都保持原 src/dst（除 handled_by 保留外，没有边被改写）。
    for (const edge of model.flow.edges) {
      expect(display.edges).toContainEqual(edge.relation === "references" && edge.contract_role === "request"
        ? { ...edge, src: edge.dst, dst: edge.src }
        : edge);
    }

    // 入参 DTO 边翻转为 dto → 主卡（AuthUser + PostFilter），真实证据字段/role 保留。
    const requestEdges = display.edges.filter((edge) => edge.contract_role === "request");
    expect(requestEdges).toHaveLength(2);
    expect(requestEdges.map((edge) => display.nodes.find((node) => node.id === edge.src)?.label).sort()).toEqual([
      "AuthUser",
      "PostFilter",
    ]);
    for (const edge of requestEdges) {
      expect(edge.relation).toBe("references");
      expect(edge.dst).toBe(endpointCard.id);
      expect(edge.src).not.toBe(endpointCard.id);
      expect(display.dtoSemantics.get(edge.src)?.role).toBe("request");
      expect(edge.occurrences).toHaveLength(1);
      expect(edge.occurrences[0]!.line).toBe(127);
      expect(edge.confidence).toBe("EXTRACTED");
    }
    // response / error 保持 endpoint → DTO；has_field 保持 parent → child。
    const responseEdges = display.edges.filter((edge) => edge.contract_role === "response");
    const errorEdges = display.edges.filter((edge) => edge.contract_role === "error");
    expect(responseEdges).toHaveLength(1);
    expect(responseEdges[0]).toMatchObject({ src: endpointCard.id, relation: "references", contract_role: "response" });
    expect(display.nodes.find((node) => node.id === responseEdges[0]!.dst)?.label).toBe("Post");
    expect(errorEdges).toHaveLength(1);
    expect(errorEdges[0]).toMatchObject({ src: endpointCard.id, relation: "references", contract_role: "error" });
    expect(display.nodes.find((node) => node.id === errorEdges[0]!.dst)?.label).toBe("AppError");
    const fieldEdges = display.edges.filter((edge) => edge.relation === "has_field");
    expect(fieldEdges).toHaveLength(6);
    for (const edge of fieldEdges) {
      expect(edge.src).not.toBe(endpointCard.id);
      expect(edge.dst).not.toBe(endpointCard.id);
      expect(display.nodes.find((node) => node.id === edge.src)?.role).toBe("dto");
      expect(display.nodes.find((node) => node.id === edge.dst)?.role).toBe("dto");
      expect(display.dtoSemantics.get(edge.dst)?.role).toBe("response");
      expect(edge.contract_role).toBeNull();
    }
  });

  it("聚合只发生在真实同 (src,dst,relation)：handler 多次调用聚成一条 ×N 且 src=handler；不会制造 endpoint→service 合成边", () => {
    const ep = flowNode({ id: "ep", label: "POST /api/x", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 5 });
    const handler = flowNode({ id: "h", label: "handle_x", role: "handler", kind: "function", file: "src/routes.rs", line: 6 });
    const caller = postsCallerNode("caller", "callX");
    const dto = flowNode({ id: "dto:Req", label: "Req", role: "dto", kind: "struct", file: "src/dto.rs", line: 3, signature: "id: u64" });
    const svc = svcNode("svc", "run");
    const svc2 = svcNode("svc2", "audit");
    const nodes = [caller, ep, handler, dto, svc, svc2];
    const edges: ContractFlowEdge[] = [
      flowEdge({ src: caller.id, dst: ep.id, relation: "calls_endpoint", file: "web/src/api.ts", line: 8 }),
      flowEdge({ src: ep.id, dst: handler.id, relation: "handled_by", file: "src/routes.rs", line: 5 }),
      // handler 连续三次真实调用 svc：只有同一 src 的两次 INFERRED 聚合成 ×2，另一条 EXTRACTED 又合并 → ×3。
      flowEdge({ src: handler.id, dst: svc.id, relation: "calls", file: "src/routes.rs", line: 110 }),
      flowEdge({
        src: handler.id,
        dst: svc.id,
        relation: "calls",
        file: "src/routes.rs",
        line: 111,
        occurrences: [{ file: "src/routes.rs", line: 111 }, { file: "src/routes.rs", line: 112 }],
        call_count: 2,
        effect: "external_write",
        modality: "must",
        confidence: "INFERRED",
      }),
      // 原始数据本身另有一条 ep→svc2 直接边时保持真实，不伪造、不并入 handler 调用。
      flowEdge({ src: ep.id, dst: svc2.id, relation: "calls", file: "src/routes.rs", line: 7 }),
      flowEdge({ src: ep.id, dst: dto.id, relation: "references", contract_role: "request", file: "src/routes.rs", line: 7 }),
    ];
    const card = endpoint("ep", nodes, edges);
    const model = buildContractDefinitionModel(card);
    const display = model.display;
    expect(display.nodes).toHaveLength(6);
    // 6 条原始边：caller→ep、ep→handler、handler→svc 三条真实调用聚合成一条、ep→svc2、
    // request 引用边展示反向 dto→ep；没有任何合成边需要为 handler 约简补位。
    expect(display.edges).toHaveLength(5);
    const handlerCalls = display.edges.filter((edge) => edge.src === handler.id && edge.dst === svc.id);
    expect(handlerCalls).toHaveLength(1);
    expect(handlerCalls[0]).toMatchObject({
      src: handler.id,
      dst: svc.id,
      relation: "calls",
      call_count: 3,
      confidence: "EXTRACTED",
      effect: "external_write",
      modality: "must",
    });
    expect(handlerCalls[0]!.occurrences.map((item) => item.line)).toEqual([110, 111, 112]);
    // ep→svc2 是原始真实边，与 handler 调用互不混合；不存在 ep→svc 的伪造合并边。
    const direct = display.edges.filter((edge) => edge.src === ep.id && edge.dst === svc2.id);
    expect(direct).toHaveLength(1);
    expect(direct[0]).toMatchObject({ relation: "calls", call_count: 1 });
    expect(display.edges.some((edge) => edge.src === ep.id && edge.dst === svc.id)).toBe(false);
    expect(display.edges.some((edge) => edge.relation === "calls" && edge.dst === svc.id && edge.src !== handler.id)).toBe(false);
    expect(display.edges.find((edge) => edge.relation === "handled_by")).toMatchObject({ src: "ep", dst: "h" });
    expect(display.edges.find((edge) => edge.contract_role === "request")).toMatchObject({ src: "dto:Req", dst: "ep" });
  });

  it("单/多/零处理方与端点缺失同一逻辑：全部真实节点与边保留，无合并字段；仅入参 request 在有 endpoint 时反向", () => {
    const ep = flowNode({ id: "ep", label: "POST /api/multi", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 5 });
    const req = flowNode({ id: "dto:Req", label: "Req", role: "dto", kind: "struct", file: "src/dto.rs", line: 3 });
    const h1 = flowNode({ id: "h1", label: "handle_a", role: "handler", file: "src/a.rs", line: 10 });
    const h2 = flowNode({ id: "h2", label: "handle_b", role: "handler", file: "src/b.rs", line: 20 });
    const svc = svcNode("svc", "run");
    const multiNodes = [ep, req, h1, h2, svc];
    const multiEdges: ContractFlowEdge[] = [
      flowEdge({ src: ep.id, dst: h1.id, relation: "handled_by", line: 5 }),
      flowEdge({ src: ep.id, dst: h2.id, relation: "handled_by", line: 6 }),
      flowEdge({ src: h1.id, dst: svc.id, relation: "calls", line: 11 }),
      flowEdge({ src: h2.id, dst: svc.id, relation: "calls", line: 12 }),
      flowEdge({ src: ep.id, dst: req.id, relation: "references", contract_role: "request", line: 7 }),
    ];
    const multi = buildContractDefinitionDisplay({ nodes: multiNodes, edges: multiEdges }, ep.id);
    expect(multi).not.toHaveProperty("merged");
    expect(multi).not.toHaveProperty("mergedHandler");
    expect(multi).not.toHaveProperty("mergedHandlerId");
    expect(multi.handlerCount).toBe(2);
    expect(multi.handlerIds).toEqual(["h1", "h2"]);
    expect(multi.nodes.map((node) => node.id)).toEqual(["ep", "dto:Req", "h1", "h2", "svc"]);
    expect(multi.edges).toHaveLength(5);
    expect(multi.edges.filter((edge) => edge.relation === "handled_by")).toHaveLength(2);
    expect(multi.edges.find((edge) => edge.src === "h1")).toMatchObject({ dst: "svc", relation: "calls" });
    expect(multi.edges.find((edge) => edge.src === "h2")).toMatchObject({ dst: "svc", relation: "calls" });
    expect(multi.edges.some((edge) => edge.src === ep.id && edge.dst === svc.id)).toBe(false);
    expect(multi.edges.find((edge) => edge.contract_role === "request")).toMatchObject({ src: "dto:Req", dst: "ep" });

    // 单 handler：与多 handler 完全相同地保留 handler 与全部边。
    const singleNodes = [ep, h1, svc, req];
    const singleEdges: ContractFlowEdge[] = [
      flowEdge({ src: ep.id, dst: h1.id, relation: "handled_by", line: 5 }),
      flowEdge({ src: h1.id, dst: svc.id, relation: "calls", line: 11 }),
      flowEdge({ src: ep.id, dst: req.id, relation: "references", contract_role: "request", line: 7 }),
    ];
    const single = buildContractDefinitionDisplay({ nodes: singleNodes, edges: singleEdges }, ep.id);
    expect(single.handlerCount).toBe(1);
    expect(single.handlerIds).toEqual(["h1"]);
    expect(single.nodes.map((node) => node.id)).toEqual(["ep", "h1", "svc", "dto:Req"]);
    expect(single.edges.map((edge) => `${edge.src}->${edge.dst}:${edge.relation}`).sort()).toEqual([
      "dto:Req->ep:references",
      "ep->h1:handled_by",
      "h1->svc:calls",
    ]);

    // 0 handler：不造节点/边。
    const zeroNodes = [postsCallerNode("caller", "callX"), flowNode({ id: "ep0", label: "GET /api/zero", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 9 })];
    const zeroEdges: ContractFlowEdge[] = [flowEdge({ src: "caller", dst: "ep0", relation: "calls_endpoint", line: 10 })];
    const zero = buildContractDefinitionDisplay({ nodes: zeroNodes, edges: zeroEdges }, "ep0");
    expect(zero.handlerCount).toBe(0);
    expect(zero.handlerIds).toEqual([]);
    expect(zero.nodes.map((node) => node.id)).toEqual(["caller", "ep0"]);
    expect(zero.edges).toHaveLength(1);

    // 端点节点缺失：仍保留真实节点/边（不合并、不重定向、不反向）。
    const noEndpointNodes = [req, h1, svc];
    const noEndpointEdges: ContractFlowEdge[] = [
      flowEdge({ src: h1.id, dst: svc.id, relation: "calls", line: 11 }),
      flowEdge({ src: h1.id, dst: req.id, relation: "references", contract_role: "request", line: 12 }),
    ];
    const noEndpoint = buildContractDefinitionDisplay({ nodes: noEndpointNodes, edges: noEndpointEdges }, "missing-ep");
    expect(noEndpoint.endpointNode).toBeNull();
    expect(noEndpoint.handlerCount).toBe(1);
    expect(noEndpoint.handlerIds).toEqual(["h1"]);
    expect(noEndpoint.nodes.map((node) => node.id)).toEqual(["dto:Req", "h1", "svc"]);
    expect(noEndpoint.edges.map((edge) => [edge.src, edge.dst])).toEqual([[h1.id, svc.id], [h1.id, req.id]]);
    expect(buildContractDefinitionDisplay({ nodes: [], edges: [] }).nodes).toEqual([]);
  });

  it("展示标签/证据：反向 request 绑定名正确，handled_by=处理，handler 的 ×N 调用与悬空红唯一", () => {
    const card = haloPostsEndpoint;
    const model = buildContractDefinitionModel(card);
    const display = model.display;
    const handlerId = display.nodes.find((node) => node.role === "handler")!.id;
    const requestEdge = display.edges.find((edge) => edge.contract_role === "request"
      && display.nodes.find((node) => node.id === edge.src)?.label === "PostFilter")!;
    expect(requestEdge.src).toBe(display.nodes.find((node) => node.label === "PostFilter")!.id);
    expect(requestEdge.dst).toBe(card.id);
    expect(contractDefinitionEdgePresentation(requestEdge, card, display.nodes)).toMatchObject({
      label: "入参 · filter",
      kind: "request",
      contractRole: "request",
      dtoLabel: "PostFilter",
      bindingName: "filter",
    });
    const authEdge = display.edges.find((edge) => edge.contract_role === "request"
      && display.nodes.find((node) => node.id === edge.src)?.label === "AuthUser")!;
    expect(contractDefinitionEdgePresentation(authEdge, card, display.nodes)).toMatchObject({
      label: "入参 · user",
      bindingName: "user",
      dtoLabel: "AuthUser",
    });
    expect(contractDefinitionEdgePresentation(authEdge, card)).toMatchObject({ label: "入参 · user", bindingName: "user" });

    const responseEdge = display.edges.find((edge) => edge.contract_role === "response")!;
    expect(contractDefinitionEdgePresentation(responseEdge, card, display.nodes)).toMatchObject({
      label: "返回 · Post",
      kind: "response",
      dtoLabel: "Post",
    });
    const errorEdge = display.edges.find((edge) => edge.contract_role === "error")!;
    expect(contractDefinitionEdgePresentation(errorEdge, card, display.nodes)).toMatchObject({ label: "错误 · AppError", kind: "error" });
    const hasFieldEdge = display.edges.find((edge) => edge.relation === "has_field"
      && display.nodes.find((node) => node.id === edge.dst)?.label === "Metadata")!;
    expect(contractDefinitionEdgePresentation(hasFieldEdge, card, display.nodes)).toMatchObject({
      label: "字段 · metadata",
      kind: "has_field",
      fieldName: "metadata",
    });
    // handled_by 主卡 → 处理方仍展示为「处理」；calls 从 handler 连向 service，不再由主卡伪造。
    const handledBy = display.edges.find((edge) => edge.relation === "handled_by")!;
    expect(handledBy).toMatchObject({ src: card.id, dst: handlerId });
    expect(contractDefinitionEdgePresentation(handledBy, card, display.nodes)).toMatchObject({ label: "处理", kind: "calls" });
    const serviceEdge = display.edges.find((edge) => edge.dst === display.nodes.find((node) => node.role === "service")!.id)!;
    expect(serviceEdge.src).toBe(handlerId);
    expect(contractFlowEdgeLabel(serviceEdge)).toBe("调用");
    expect(contractDefinitionEdgePresentation(serviceEdge, card, display.nodes)).toMatchObject({ label: "调用", kind: "calls" });
    expect(contractFlowEdgeStyle(serviceEdge, false).stroke).toBe("var(--sem-fn)");
    expect(contractFlowEdgeStyle(serviceEdge, false).stroke).not.toBe("var(--sem-risk)");

    // handler 多次调用聚合 ×3 保留（src 始终是 handler）；错误边不红。
    const ep = flowNode({ id: "ep", label: "GET /api/agg", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 5 });
    const handler = flowNode({ id: "h", label: "aggregate", role: "handler", file: "src/routes.rs", line: 6 });
    const svc = svcNode("svc", "run");
    const dtoErr = flowNode({ id: "dto:Err", label: "AggError", role: "dto", kind: "enum", file: "src/dto.rs", line: 3, signature: "Fail" });
    const aggCard = endpoint("ep", [ep, handler, svc, dtoErr], [
      flowEdge({ src: ep.id, dst: handler.id, relation: "handled_by", line: 5 }),
      flowEdge({
        src: handler.id,
        dst: svc.id,
        relation: "calls",
        file: "src/routes.rs",
        line: 10,
        occurrences: [{ file: "src/routes.rs", line: 10 }, { file: "src/routes.rs", line: 11 }, { file: "src/routes.rs", line: 12 }],
        call_count: 3,
      }),
      flowEdge({ src: ep.id, dst: dtoErr.id, relation: "references", contract_role: "error", line: 5 }),
    ]);
    const aggDisplay = buildContractDefinitionModel(aggCard).display;
    const aggCall = aggDisplay.edges.find((edge) => edge.relation === "calls")!;
    expect(aggCall).toMatchObject({ src: "h", dst: "svc", call_count: 3 });
    expect(contractFlowEdgeLabel(aggCall)).toBe("调用 ×3");
    expect(contractDefinitionEdgePresentation(aggCall, aggCard, aggDisplay.nodes)).toMatchObject({
      label: "调用 ×3",
      kind: "calls",
      contractRole: null,
    });
    expect(aggDisplay.edges.some((edge) => edge.src === ep.id && edge.relation === "calls")).toBe(false);
    expect(contractFlowEdgeStyle(aggCall, false).stroke).toBe("var(--sem-fn)");
    expect(aggDisplay.edges.find((edge) => edge.contract_role === "error")).toMatchObject({ src: "ep", dst: "dto:Err" });
    expect(contractFlowEdgeStyle(aggDisplay.edges.find((edge) => edge.contract_role === "error")!, false).stroke).not.toBe("var(--sem-risk)");
    // 只有悬空端点 calls_endpoint 是告警红。
    const danglingDisplay = buildContractDefinitionDisplay({
      nodes: [dtoErr, ep, svc],
      edges: [flowEdge({ src: ep.id, dst: svc.id, relation: "calls_endpoint", line: 9 })],
    }, "ep");
    const danglingEdge = danglingDisplay.edges[0]!;
    expect(danglingEdge).toMatchObject({ src: "ep", dst: "svc", relation: "calls_endpoint" });
    expect(contractFlowEdgeStyle(danglingEdge, true).stroke).toBe("var(--sem-risk)");
    expect(contractFlowEdgeStyle(danglingEdge, false).stroke).not.toBe("var(--sem-risk)");
  });
});

describe("L3 四段分区 ELK 布局：左入参 → 中主卡 → 右1（上 DTO / 下独立处理方）→ 右2 下游与真实 elkjs 几何", () => {
  it("契约布局 options：保留 84 层距/32 节点距/正交/分区/模型顺序；移除 LAST 层约束；DOWN 用 LONGEST_PATH 使 handler 落在右1最后子层", () => {
    for (const direction of ["RIGHT", "DOWN"] as const) {
      const options = contractFlowLayoutOptions(direction);
      expect(options["elk.direction"]).toBe(direction);
      expect(options["elk.algorithm"]).toBe("elk.layered");
      expect(options["elk.partitioning.activate"]).toBe("true");
      expect(options["elk.separateConnectedComponents"]).toBe("false");
      expect(options["elk.layered.considerModelOrder.strategy"]).toBe("PREFER_NODES");
      expect(options["elk.layered.considerModelOrder.components"]).toBe("MODEL_ORDER");
      // 同层内强制模型顺序，保证右1上区 DTO 始终排在独立 handler 之前。
      expect(options["elk.layered.crossingMinimization.forceNodeModelOrder"]).toBe("true");
      expect(options["elk.edgeRouting"]).toBe("ORTHOGONAL");
      expect(Number(options["elk.layered.spacing.nodeNodeBetweenLayers"])).toBe(84);
      expect(Number(options["elk.spacing.nodeNode"])).toBe(32);
      expect(options["elk.layered.cycleBreaking.strategy"]).not.toBe("MODEL_ORDER");
      // 不再使用任何节点 layerConstraint：真实 handler 有出边时 LAST/LAST_SEPARATE 会让 ELK 抛配置异常。
      expect(options["elk.layered.layering.layerConstraint"]).toBeUndefined();
      if (direction === "RIGHT") {
        expect(options["elk.layered.layering.strategy"]).toBeUndefined();
      } else {
        expect(options["elk.layered.layering.strategy"]).toBe("LONGEST_PATH");
      }
    }
    expect(CONTRACT_FLOW_LAYOUT_OPTIONS["elk.layered.spacing.nodeNodeBetweenLayers"]).toBe("84");
    expect(CONTRACT_FLOW_LAYOUT_OPTIONS["elk.spacing.nodeNode"]).toBe("32");
    expect(CONTRACT_FLOW_LAYOUT_OPTIONS["elk.partitioning.activate"]).toBe("true");
    expect(CONTRACT_FLOW_LAYOUT_OPTIONS["elk.separateConnectedComponents"]).toBe("false");
    expect(CONTRACT_FLOW_LAYOUT_OPTIONS["elk.layered.considerModelOrder.strategy"]).toBe("PREFER_NODES");
    expect(CONTRACT_FLOW_LAYOUT_OPTIONS["elk.layered.considerModelOrder.components"]).toBe("MODEL_ORDER");
    expect(CONTRACT_FLOW_LAYOUT_OPTIONS["elk.layered.crossingMinimization.forceNodeModelOrder"]).toBe("true");
    expect(CONTRACT_FLOW_LAYOUT_OPTIONS["elk.layered.layering.layerConstraint"]).toBeUndefined();
  });

  it("真实 Halo posts：children = 13 个真实节点（含独立 handler），紧凑分区 request=0/main=1/right1=2/right2=3，稳定排序无 LAST、尺寸取自 contractFlowNodeSize", () => {
    const card = haloPostsEndpoint;
    const model = buildContractDefinitionModel(card);
    const display = model.display;
    const graph = contractFlowLayoutGraph(card.flow, card)!;
    expect(display.nodes).toHaveLength(13);
    expect(graph.children).toHaveLength(display.nodes.length);
    expect(graph.children).toHaveLength(13);
    expect(new Set(graph.children!.map((child) => child.id))).toEqual(new Set(display.nodes.map((node) => node.id)));
    const children = graph.children!;
    const labels = (ids: readonly string[]) => ids.map((id) => display.nodes.find((node) => node.id === id)!.label);
    const byLabel = (label: string) => children.find((child) => display.nodes.find((node) => node.id === child.id)?.label === label)!;
    // 左：入参 DTO（无 caller 不占空列）→ 中：主卡 → 右1：上非 request DTO（根→嵌套）再下独立 handler → 右2：服务。
    expect(labels(children.map((child) => child.id))).toEqual([
      "AuthUser",
      "PostFilter",
      "GET /apis/console/posts",
      "AppError",
      "Post",
      "Excerpt",
      "Metadata",
      "PostPhase",
      "PostSpec",
      "PostStatus",
      "VisibleEnum",
      "list_posts",
      "require_admin",
    ]);
    expect(children.map((child) => child.layoutOptions?.["elk.partitioning.partition"])).toEqual([
      "0", "0", "1", "2", "2", "2", "2", "2", "2", "2", "2", "2", "3",
    ]);
    for (const child of children) {
      const node = display.nodes.find((candidate) => candidate.id === child.id)!;
      const size = contractFlowNodeSize(node, card);
      expect({ id: child.id, width: child.width, height: child.height }).toEqual({ id: child.id, ...size });
      // 每个 child 仅带分区 rank，不再携带 LAST/其它层约束。
      expect(child.layoutOptions).toEqual({ "elk.partitioning.partition": child.layoutOptions?.["elk.partitioning.partition"] });
    }
    // handler 与 upper DTO 同在 right1 分区（partition=2），但排在所有 upper 之后；right2 服务 partition=3。
    expect(byLabel("list_posts").layoutOptions?.["elk.partitioning.partition"]).toBe("2");
    expect(byLabel("AppError").layoutOptions?.["elk.partitioning.partition"]).toBe("2");
    expect(byLabel("require_admin").layoutOptions?.["elk.partitioning.partition"]).toBe("3");
    expect(byLabel("list_posts").width).toBe(216);
    expect(byLabel("list_posts").height).toBe(81);
    // 与直接对 model.flow 重新布局同源。
    expect(contractFlowLayoutGraph(model.flow, card)).toEqual(graph);
  });

  it("children 排序不依赖后端节点返回顺序；多/单 handler 统一保留；无 caller/无 request/仅 main+right1/仅 main 紧凑赋 rank 不新增空列", () => {
    const { card, ep, caller, testCaller, service, table, event, external, reqRoot, reqChild, respRoot, handler } = mixedOrderFixture();
    const display = buildContractDefinitionModel(card).display;
    expect(display).not.toHaveProperty("merged");
    expect(display.nodes.filter((node) => node.role === "handler").map((node) => node.id)).toEqual(["h"]);
    const graph = contractFlowLayoutGraph(card.flow, card)!;
    const labels = (ids: readonly string[]) => ids.map((id) => display.nodes.find((node) => node.id === id)!.label);
    // 乱序后端数组仍按 caller → request 根/嵌套 → main → right1 upper DTO 根/嵌套 → right1 handler → right2 service/table/event/external 输出。
    expect(labels(graph.children!.map((child) => child.id))).toEqual([
      "submitOrder",
      "test_submit",
      "CreateOrderReq",
      "ItemReq",
      "POST /api/order",
      "OrderError",
      "OrderResp",
      "OrderItem",
      "create_order",
      "OrderCore::run",
      "orders",
      "order.created",
      "pay.charge",
    ]);
    expect(graph.children!.map((child) => child.layoutOptions?.["elk.partitioning.partition"])).toEqual([
      "0", "0", "1", "1", "2", "3", "3", "3", "3", "4", "4", "4", "4",
    ]);
    for (const child of graph.children ?? []) {
      expect(Object.keys(child.layoutOptions ?? {})).toEqual(["elk.partitioning.partition"]);
    }
    // 真实边全部保留真实 src/dst：caller→handler 仍是 testCaller→handler；主卡→handler=handled_by；handler→下游；无 ep→service 伪造。
    const pairs = graph.edges!.map((edge) => [edge.sources?.[0], edge.targets?.[0]]);
    expect(graph.edges).toHaveLength(13);
    expect(pairs).toContainEqual([testCaller.id, handler.id]);
    expect(pairs).toContainEqual([ep.id, handler.id]);
    expect(pairs).toContainEqual([handler.id, service.id]);
    expect(pairs).toContainEqual([handler.id, table.id]);
    expect(pairs).toContainEqual([handler.id, event.id]);
    expect(pairs).toContainEqual([handler.id, external.id]);
    expect(pairs).toContainEqual([service.id, table.id]);
    expect(pairs).toContainEqual([reqRoot.id, ep.id]);
    expect(pairs).toContainEqual([ep.id, respRoot.id]);
    expect(pairs).toContainEqual([reqRoot.id, reqChild.id]);
    expect(pairs).not.toContainEqual([ep.id, service.id]);
    expect(pairs).not.toContainEqual([ep.id, table.id]);
    expect(pairs).not.toContainEqual([ep.id, event.id]);
    expect(pairs).not.toContainEqual([ep.id, external.id]);
    // handler 下游副作用保留真实 relation/effect/modality/occurrences，src 全部是 handler.id。
    for (const [role, relation, effect, modality, line] of [
      [service, "calls", null, null, 15],
      [table, "reads_table", "db_read", "must", 16],
      [event, "publishes_event", "event_emit", "may", 17],
      [external, "calls_endpoint", "external_write", "must", 18],
    ] as const) {
      const edge = display.edges.find((candidate) => candidate.dst === role.id && candidate.relation === relation)!;
      expect(edge).toMatchObject({ src: handler.id, dst: role.id, relation, effect, modality, call_count: 1 });
      expect(edge.occurrences.map((occurrence) => occurrence.line)).toEqual([line]);
    }
    expect(display.edges.find((edge) => edge.src === service.id && edge.dst === table.id)).toMatchObject({ relation: "calls", call_count: 1 });
    expect(display.edges.find((edge) => edge.relation === "handled_by")).toMatchObject({ src: ep.id, dst: handler.id });
    // handled_by 仍在；handler 属于 right1（与 upper DTO 相同 partition），服务与表属于 right2。
    const partitionOf = (id: string) => graph.children!.find((child) => child.id === id)!.layoutOptions!["elk.partitioning.partition"];
    expect(partitionOf(respRoot.id)).toBe("3");
    expect(partitionOf(handler.id)).toBe("3");
    expect(partitionOf(service.id)).toBe("4");
    expect(partitionOf(table.id)).toBe("4");
    const callerPartition = partitionOf(caller.id);
    const requestPartition = partitionOf(reqRoot.id);
    const mainPartition = partitionOf(ep.id);
    expect(Number(callerPartition)).toBeLessThan(Number(requestPartition));
    expect(Number(requestPartition)).toBeLessThan(Number(mainPartition));
    expect(Number(mainPartition)).toBeLessThan(Number(partitionOf(handler.id)));
    expect(Number(partitionOf(handler.id))).toBeLessThan(Number(partitionOf(service.id)));

    // 多处理方统一保留：h1/h2 都作为独立 right1 handler 节点，原始顺序 h1→h2，全部下游仍真实从 handler 连出。
    const req2 = flowNode({ id: "dto:Req2", label: "Req2", role: "dto", kind: "struct", file: "src/dto.rs", line: 3 });
    const resp2 = flowNode({ id: "dto:Resp2", label: "Resp2", role: "dto", kind: "struct", file: "src/dto.rs", line: 4 });
    const h1 = flowNode({ id: "h1", label: "handle_a", role: "handler", file: "src/a.rs", line: 10 });
    const h2 = flowNode({ id: "h2", label: "handle_b", role: "handler", file: "src/b.rs", line: 20 });
    const svc = svcNode("svc", "run");
    const multiNodes = [svc, resp2, h2, h1, req2, ep];
    const multiEdges: ContractFlowEdge[] = [
      flowEdge({ src: ep.id, dst: h2.id, relation: "handled_by", line: 6 }),
      flowEdge({ src: ep.id, dst: h1.id, relation: "handled_by", line: 5 }),
      flowEdge({ src: h1.id, dst: svc.id, relation: "calls", line: 11 }),
      flowEdge({ src: h2.id, dst: svc.id, relation: "calls", line: 12 }),
      flowEdge({ src: ep.id, dst: req2.id, relation: "references", contract_role: "request", line: 7 }),
      flowEdge({ src: ep.id, dst: resp2.id, relation: "references", contract_role: "response", line: 7 }),
    ];
    const multiCard = endpoint("ep", multiNodes, multiEdges);
    const multiDisplay = buildContractDefinitionModel(multiCard).display;
    expect(multiDisplay.handlerCount).toBe(2);
    expect(multiDisplay.handlerIds).toEqual(["h2", "h1"]); // 原始节点顺序事实
    expect(multiDisplay.nodes.filter((node) => node.role === "handler").map((node) => node.id)).toEqual(["h2", "h1"]);
    const multiGraph = contractFlowLayoutGraph(multiCard.flow, multiCard)!;
    // 原始顺序 h2→h1 保留在 right1 handlers 中；注意原始节点数组 h2 在前，所以 handler 顺序 h2,h1。
    expect(labelsFrom(multiDisplay, multiGraph.children!.map((child) => child.id))).toEqual([
      "Req2",
      "POST /api/order",
      "Resp2",
      "handle_b",
      "handle_a",
      "run",
    ]);
    expect(multiGraph.children!.map((child) => child.layoutOptions?.["elk.partitioning.partition"])).toEqual(["0", "1", "2", "2", "2", "3"]);
    expect(multiGraph.edges!.map((edge) => [edge.sources?.[0], edge.targets?.[0]])).toEqual(expect.arrayContaining([
      [ep.id, "h1"],
      [ep.id, "h2"],
      ["h1", "svc"],
      ["h2", "svc"],
      ["dto:Req2", ep.id],
      [ep.id, "dto:Resp2"],
    ]));
    expect(multiGraph.edges!.some((edge) => edge.sources?.[0] === ep.id && edge.targets?.[0] === "svc")).toBe(false);

    // 无 request：caller=0/main=1/right2=2；没有 right1 时不留空 rank。
    const noRequest = contractFlowLayoutGraph({
      nodes: [postsCallerNode("caller", "callX"), ep, flowNode({ id: "svc", label: "run", role: "service", file: "src/services.rs", line: 3 })],
      edges: [
        flowEdge({ src: "caller", dst: ep.id, relation: "calls_endpoint", line: 10 }),
        flowEdge({ src: ep.id, dst: "svc", relation: "calls", line: 5 }),
      ],
    });
    expect(noRequest!.children!.map((child) => child.id)).toEqual(["caller", ep.id, "svc"]);
    expect(noRequest!.children!.map((child) => child.layoutOptions?.["elk.partitioning.partition"])).toEqual(["0", "1", "2"]);

    // 仅 main + right1(upper) + right2：main=0/right1=1/right2=2。
    const mainRight = contractFlowLayoutGraph({
      nodes: [ep, respRoot, flowNode({ id: "svc", label: "run", role: "service", file: "src/services.rs", line: 3 })],
      edges: [
        flowEdge({ src: ep.id, dst: respRoot.id, relation: "references", contract_role: "response", line: 5 }),
        flowEdge({ src: ep.id, dst: "svc", relation: "calls", line: 5 }),
      ],
    });
    expect(mainRight!.children!.map((child) => child.id)).toEqual([ep.id, respRoot.id, "svc"]);
    expect(mainRight!.children!.map((child) => child.layoutOptions?.["elk.partitioning.partition"])).toEqual(["0", "1", "2"]);

    // 仅主卡：单列 rank 0。
    const onlyMain = contractFlowLayoutGraph({ nodes: [ep], edges: [] });
    expect(onlyMain!.children!.map((child) => child.layoutOptions?.["elk.partitioning.partition"])).toEqual(["0"]);
  });

  function labelsFrom(model: { nodes: ContractFlowNode[] }, ids: readonly string[]): string[] {
    return ids.map((id) => model.nodes.find((node) => node.id === id)!.label);
  }

  it("真实 elkjs 混合夹具（DTO 嵌套 + 单 handler + 服务→表链 + 事件/外调）：RIGHT/DOWN 无 LAST 无异常；左入参→主卡→右1上 DTO/下 handler→右2 下游严格有序、零重叠", async () => {
    const { card, ep, handler, caller, testCaller, service, table, event, external, reqRoot, reqChild, respRoot, respChild, errorEnum } = mixedOrderFixture();
    for (const direction of ["RIGHT", "DOWN"] as const) {
      const display = buildContractDefinitionModel(card).display;
      const graph = contractFlowLayoutGraph(card.flow, card)!;
      for (const child of graph.children ?? []) {
        expect(child.layoutOptions?.["elk.layered.layering.layerConstraint"]).toBeUndefined();
      }
      expect(display.nodes.some((node) => node.id === handler.id && node.role === "handler")).toBe(true);
      expect(display.edges.find((edge) => edge.relation === "handled_by")).toMatchObject({ src: ep.id, dst: handler.id });
      expect(display.edges.filter((edge) => edge.src === handler.id && edge.dst !== ep.id)).toHaveLength(4); // service / table / event / external
      const laidOut = await new ELK().layout(JSON.parse(JSON.stringify(graph)) as typeof graph, {
        layoutOptions: contractFlowLayoutOptions(direction),
      });
      const { positions } = extractElkLayout(laidOut);
      const all = display.nodes.map((node) => ({ node, pos: positions[node.id]! }));
      expect(all).toHaveLength(13);
      for (const { node, pos } of all) {
        expect(pos, `${node.label} 应有位置`).toBeDefined();
        expect(Number.isFinite(pos.x) && Number.isFinite(pos.y)).toBe(true);
      }
      const posOf = (node: ContractFlowNode) => positions[node.id]!;
      const main = posOf(ep);
      const request = [reqRoot, reqChild].map(posOf);
      const upper = [respRoot, respChild, errorEnum].map(posOf);
      const handlerPos = posOf(handler);
      const lower = [service, table, event, external].map(posOf);
      const right1 = [...upper, handlerPos];
      if (direction === "RIGHT") {
        for (const pos of request) expect(pos.x + pos.width).toBeLessThan(main.x);
        for (const pos of [...right1, ...lower]) expect(main.x + main.width).toBeLessThan(pos.x);
        // 右1：所有 upper DTO 顶边在 handler 之前；同列（x 相交）upper 底边不超过 handler 顶边；handler 在右1 最右列/下区。
        expect(Math.max(...upper.map((pos) => pos.y))).toBeLessThan(handlerPos.y);
        expect(Math.max(...upper.map((pos) => pos.y + pos.height))).toBeLessThanOrEqual(handlerPos.y + 0.001);
        for (const u of upper) {
          const overlapX = u.x < handlerPos.x + handlerPos.width && handlerPos.x < u.x + u.width;
          if (overlapX) expect(u.y + u.height).toBeLessThanOrEqual(handlerPos.y + 0.001);
        }
        // handler 在右 2 左侧；右 2 节点整体更右，且 service→table 真实链沿主轴继续向右展开。
        for (const pos of lower) expect(handlerPos.x + handlerPos.width).toBeLessThan(pos.x);
        expect(Math.max(...right1.map((pos) => pos.x + pos.width))).toBeLessThan(Math.min(...lower.map((pos) => pos.x)));
        const servicePos = posOf(service);
        const tablePos = posOf(table);
        expect(servicePos.x + servicePos.width).toBeLessThan(tablePos.x);
      } else {
        for (const pos of request) expect(pos.y + pos.height).toBeLessThan(main.y);
        for (const pos of [...right1, ...lower]) expect(main.y + main.height).toBeLessThan(pos.y);
        // 右1：upper 全部在 handler 之前（y 优先）；同行（y 相交）upper 右边不超过 handler 左边。右2 整体更下。
        expect(Math.max(...upper.map((pos) => pos.y))).toBeLessThan(handlerPos.y);
        for (const u of upper) {
          const overlapY = u.y < handlerPos.y + handlerPos.height && handlerPos.y < u.y + u.height;
          if (overlapY) expect(u.x + u.width).toBeLessThanOrEqual(handlerPos.x + 0.001);
        }
        for (const pos of lower) expect(handlerPos.y + handlerPos.height).toBeLessThan(pos.y);
        expect(Math.max(...upper.map((pos) => pos.x + pos.width))).toBeLessThan(handlerPos.x);
      }
      // caller 永远是最外/最上输入列；test caller→handler 真实边保留（不是 →ep）。
      const callerPos = posOf(caller);
      const testCallerPos = posOf(testCaller);
      if (direction === "RIGHT") {
        expect(Math.max(callerPos.x + callerPos.width, testCallerPos.x + testCallerPos.width)).toBeLessThan(request[0]!.x);
      } else {
        expect(Math.max(callerPos.y + callerPos.height, testCallerPos.y + testCallerPos.height)).toBeLessThan(request[0]!.y);
      }
      // 全图两两无几何重叠。
      for (let i = 0; i < all.length; i += 1) {
        for (let j = i + 1; j < all.length; j += 1) {
          const a = all[i]!.pos;
          const b = all[j]!.pos;
          const overlap = a.x < b.x + b.width - 0.01 && b.x < a.x + a.width - 0.01
            && a.y < b.y + b.height - 0.01 && b.y < a.y + a.height - 0.01;
          expect(overlap, `${direction}: ${all[i]!.node.label} 与 ${all[j]!.node.label} 不应重叠`).toBe(false);
        }
      }
    }
  });

  it("真实 elkjs 多处理方夹具：h1/h2 独立保留在右1 handler 区、原始顺序稳定；各自下游真实连出且右2 更靠后，不抛异常", async () => {
    const ep = flowNode({ id: "ep", label: "POST /api/multi", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 5 });
    const req = flowNode({ id: "dto:Req", label: "Req", role: "dto", kind: "struct", file: "src/dto.rs", line: 3, signature: "id: u64, name: String" });
    const resp = flowNode({ id: "dto:Resp", label: "Resp", role: "dto", kind: "struct", file: "src/dto.rs", line: 4, signature: "ok: bool, msg: String" });
    const h1 = flowNode({ id: "h1", label: "handle_a", role: "handler", file: "src/a.rs", line: 10 });
    const h2 = flowNode({ id: "h2", label: "handle_b", role: "handler", file: "src/b.rs", line: 20 });
    const svc = svcNode("svc", "run");
    const table = flowNode({ id: "table:audit", label: "audit_log", role: "table", kind: "db_table", file: "db/schema.sql", line: 2, signature: "id: bigint PK, action: varchar(32), created_at: timestamp" });
    const nodes = [ep, req, resp, h1, h2, svc, table];
    const edges: ContractFlowEdge[] = [
      flowEdge({ src: ep.id, dst: h1.id, relation: "handled_by", line: 5 }),
      flowEdge({ src: ep.id, dst: h2.id, relation: "handled_by", line: 6 }),
      flowEdge({ src: h1.id, dst: svc.id, relation: "calls", line: 11 }),
      flowEdge({ src: h2.id, dst: svc.id, relation: "calls", line: 12 }),
      flowEdge({ src: svc.id, dst: table.id, relation: "writes_table", effect: "db_write", modality: "must", line: 21 }),
      flowEdge({ src: ep.id, dst: req.id, relation: "references", contract_role: "request", line: 7 }),
      flowEdge({ src: ep.id, dst: resp.id, relation: "references", contract_role: "response", line: 7 }),
    ];
    const card = endpoint("ep", nodes, edges, {
      method: "POST",
      path: "/api/multi",
      handler_count: 2,
      handler_signatures: [
        "pub async fn handle_a(State(state): State<AppState>, user: AuthUser) -> Result<Json<Resp>, AppError>",
        "pub async fn handle_b(Json(body): Json<Req>) -> Result<StatusCode, AppError>",
      ],
    });
    const model = buildContractDefinitionModel(card);
    expect(model.display.nodes.filter((node) => node.role === "handler").map((node) => node.id)).toEqual(["h1", "h2"]);
    const graph = contractFlowLayoutGraph(card.flow, card)!;
    for (const direction of ["RIGHT", "DOWN"] as const) {
      for (const child of graph.children ?? []) {
        expect(child.layoutOptions?.["elk.layered.layering.layerConstraint"]).toBeUndefined();
      }
      const laidOut = await new ELK().layout(JSON.parse(JSON.stringify(graph)) as typeof graph, {
        layoutOptions: contractFlowLayoutOptions(direction),
      });
      const { positions } = extractElkLayout(laidOut);
      const posOf = (id: string) => positions[id]!;
      const main = posOf(ep.id);
      const request = posOf(req.id);
      const upper = posOf(resp.id);
      const hp1 = posOf("h1");
      const hp2 = posOf("h2");
      const service = posOf(svc.id);
      const tablePos = posOf(table.id);
      expect(posOf(ep.id)).toBeDefined();
      if (direction === "RIGHT") {
        expect(request.x + request.width).toBeLessThan(main.x);
        expect(main.x + main.width).toBeLessThan(hp1.x);
        expect(main.x + main.width).toBeLessThan(hp2.x);
        expect(upper.y + upper.height).toBeLessThanOrEqual(Math.min(hp1.y, hp2.y) + 0.001);
        expect(Math.max(hp1.x + hp1.width, hp2.x + hp2.width)).toBeLessThan(service.x);
        expect(hp1.y).toBeLessThan(hp2.y); // 原始顺序 h1 在 h2 上
        expect(service.x + service.width).toBeLessThan(tablePos.x);
      } else {
        expect(request.y + request.height).toBeLessThan(main.y);
        expect(main.y + main.height).toBeLessThan(Math.min(hp1.y, hp2.y));
        expect(upper.y).toBeLessThan(Math.min(hp1.y, hp2.y));
        expect(Math.max(hp1.y + hp1.height, hp2.y + hp2.height)).toBeLessThan(service.y);
        expect(hp1.x).toBeLessThan(hp2.x); // DOWN 下同层按原始顺序从左到右
        expect(service.y + service.height).toBeLessThan(tablePos.y);
      }
      const all = model.display.nodes.map((node) => positions[node.id]!);
      for (let i = 0; i < all.length; i += 1) {
        for (let j = i + 1; j < all.length; j += 1) {
          const a = all[i]!;
          const b = all[j]!;
          const overlap = a.x < b.x + b.width - 0.01 && b.x < a.x + a.width - 0.01
            && a.y < b.y + b.height - 0.01 && b.y < a.y + a.height - 0.01;
          expect(overlap, `${direction}: ${model.display.nodes[i]!.label} 与 ${model.display.nodes[j]!.label} 不应重叠`).toBe(false);
        }
      }
    }
  });

  it("真实 Halo upload attachment（6 节点）：独立 handler/Multipart 文本/无 DTO 嵌套；RIGHT/DOWN 左入参→主卡→右1→右2 有序、零重叠", async () => {
    const card = uploadAttachmentEndpoint;
    const display = buildContractDefinitionModel(card).display;
    expect(display.nodes).toHaveLength(6);
    expect(display.handlerCount).toBe(1);
    expect(display.nodes.filter((node) => node.role === "handler").map((node) => node.label)).toEqual(["upload_attachment"]);
    const graph = contractFlowLayoutGraph(card.flow, card)!;
    const labels = (ids: readonly string[]) => ids.map((id) => display.nodes.find((node) => node.id === id)!.label);
    // 有 2 个 request DTO（AuthUser/UploadQuery），无 response DTO；右1 上区只有 AppError。
    expect(labels(graph.children!.map((child) => child.id))).toEqual([
      "AuthUser",
      "UploadQuery",
      "POST /apis/console/attachments/upload",
      "AppError",
      "upload_attachment",
      "require_role",
    ]);
    expect(graph.children!.map((child) => child.layoutOptions?.["elk.partitioning.partition"])).toEqual(["0", "0", "1", "2", "2", "3"]);
    const requestIds = display.nodes.filter((node) => display.dtoSemantics.get(node.id)?.role === "request").map((node) => node.id);
    expect(requestIds.sort()).toEqual([display.nodes.find((node) => node.label === "AuthUser")!.id, display.nodes.find((node) => node.label === "UploadQuery")!.id].sort());
    const upper = display.nodes.filter((node) => node.role === "dto" && display.dtoSemantics.get(node.id)?.role !== "request");
    expect(upper.map((node) => node.label)).toEqual(["AppError"]);
    const handler = display.nodes.find((node) => node.role === "handler")!;
    const service = display.nodes.find((node) => node.role === "service")!;
    expect(display.edges.find((edge) => edge.relation === "handled_by")).toMatchObject({ src: card.id, dst: handler.id });
    expect(display.edges.find((edge) => edge.dst === service.id)).toMatchObject({ src: handler.id, dst: service.id, relation: "calls" });
    expect(display.edges.some((edge) => edge.src === card.id && edge.dst === service.id)).toBe(false);
    for (const direction of ["RIGHT", "DOWN"] as const) {
      const laidOut = await new ELK().layout(JSON.parse(JSON.stringify(graph)) as typeof graph, {
        layoutOptions: contractFlowLayoutOptions(direction),
      });
      const { positions } = extractElkLayout(laidOut);
      const main = positions[card.id]!;
      const reqPositions = requestIds.map((id) => positions[id]!);
      const upperPos = positions[upper[0]!.id]!;
      const handlerPos = positions[handler.id]!;
      const servicePos = positions[service.id]!;
      if (direction === "RIGHT") {
        for (const pos of reqPositions) expect(pos.x + pos.width).toBeLessThan(main.x);
        expect(main.x + main.width).toBeLessThan(upperPos.x);
        expect(main.x + main.width).toBeLessThan(handlerPos.x);
        // 右1 上区 DTO 在 handler 之前：upper 顶边在 handler 之前；同列（x 相交）严格底≤顶，零重叠。
        expect(upperPos.y).toBeLessThan(handlerPos.y);
        const overlapX = upperPos.x < handlerPos.x + handlerPos.width && handlerPos.x < upperPos.x + upperPos.width;
        if (overlapX) {
          expect(upperPos.y + upperPos.height).toBeLessThanOrEqual(handlerPos.y + 0.001);
        }
        expect(handlerPos.x + handlerPos.width).toBeLessThan(servicePos.x);
      } else {
        for (const pos of reqPositions) expect(pos.y + pos.height).toBeLessThan(main.y);
        expect(main.y + main.height).toBeLessThan(upperPos.y);
        expect(main.y + main.height).toBeLessThan(handlerPos.y);
        expect(handlerPos.y).toBeGreaterThan(main.y + main.height);
        // DOWN：右1 上区 DTO 在 handler 之前（y 优先），同行（y 相交）严格 x 不相交；右2 在下。
        expect(upperPos.y).toBeLessThan(handlerPos.y);
        const overlapY = upperPos.y < handlerPos.y + handlerPos.height && handlerPos.y < upperPos.y + upperPos.height;
        if (overlapY) expect(upperPos.x + upperPos.width).toBeLessThanOrEqual(handlerPos.x + 0.001);
        expect(handlerPos.y).toBeLessThanOrEqual(servicePos.y);
      }
      const all = display.nodes.map((node) => positions[node.id]!);
      for (let i = 0; i < all.length; i += 1) {
        for (let j = i + 1; j < all.length; j += 1) {
          const a = all[i]!;
          const b = all[j]!;
          const overlap = a.x < b.x + b.width - 0.01 && b.x < a.x + a.width - 0.01
            && a.y < b.y + b.height - 0.01 && b.y < a.y + a.height - 0.01;
          expect(overlap, `${direction}: ${display.nodes[i]!.label} 与 ${display.nodes[j]!.label} 不应重叠`).toBe(false);
        }
      }
    }
  });

  it("真实 elkjs RIGHT：真实 Halo posts 13 节点——左 request < 主卡 < 右1 upper DTO / 独立 handler < 右2 服务；upper 顶均在 handler 前、同列底≤顶、零重叠；bounds 锁定 fit 口径", async () => {
    const card = haloPostsEndpoint;
    const display = buildContractDefinitionModel(card).display;
    const graph = contractFlowLayoutGraph(card.flow, card)!;
    const laidOut = await new ELK().layout(JSON.parse(JSON.stringify(graph)) as typeof graph, {
      layoutOptions: contractFlowLayoutOptions("RIGHT"),
    });
    const { positions } = extractElkLayout(laidOut);
    const nodes = display.nodes.map((node) => ({ node, pos: positions[node.id]! }));
    expect(nodes).toHaveLength(13);
    for (const { node, pos } of nodes) {
      expect(pos, `${node.label} 应有位置`).toBeDefined();
      expect(Number.isFinite(pos.x) && Number.isFinite(pos.y)).toBe(true);
      expect(pos.width).toBeGreaterThan(0);
      expect(pos.height).toBeGreaterThan(0);
    }
    const main = nodes.find(({ node }) => node.role === "endpoint")!.pos;
    const handler = nodes.find(({ node }) => node.role === "handler")!.pos;
    const request = nodes.filter(({ node }) => display.dtoSemantics.get(node.id)?.role === "request");
    const upper = nodes.filter(({ node }) => node.role === "dto" && display.dtoSemantics.get(node.id)?.role !== "request");
    const right2 = nodes.filter(({ node }) => node.role === "service");
    expect(request.map(({ node }) => node.label).sort()).toEqual(["AuthUser", "PostFilter"]);
    expect(upper).toHaveLength(8);
    expect(right2.map(({ node }) => node.label)).toEqual(["require_admin"]);
    const service = right2[0]!.pos;
    for (const { pos } of request) expect(pos.x + pos.width).toBeLessThan(main.x);
    for (const pos of [...upper.map(({ pos }) => pos), handler, ...right2.map(({ pos }) => pos)]) expect(main.x + main.width).toBeLessThan(pos.x);
    // 右 1：all upper tops < handler top；同列（x 范围相交）upper 底 ≤ handler 顶。
    expect(Math.max(...upper.map(({ pos }) => pos.y))).toBeLessThan(handler.y);
    for (const u of upper.map(({ pos }) => pos)) {
      const xOverlap = u.x < handler.x + handler.width && handler.x < u.x + u.width;
      if (xOverlap) expect(u.y + u.height).toBeLessThanOrEqual(handler.y + 0.001);
    }
    // handler 在右 1，右 2 全部更右（服务在 handler 右侧）；不再与 DTO 或 handler 混在同一列。
    expect(handler.x + handler.width).toBeLessThan(service.x);
    expect(Math.max(...upper.map(({ pos }) => pos.x + pos.width), handler.x + handler.width)).toBeLessThan(service.x);
    // 两两无几何重叠。
    for (let i = 0; i < nodes.length; i += 1) {
      for (let j = i + 1; j < nodes.length; j += 1) {
        const a = nodes[i]!.pos;
        const b = nodes[j]!.pos;
        const overlap = a.x < b.x + b.width - 0.01 && b.x < a.x + a.width - 0.01
          && a.y < b.y + b.height - 0.01 && b.y < a.y + a.height - 0.01;
        expect(overlap, `${nodes[i]!.node.label} 与 ${nodes[j]!.node.label} 不应重叠`).toBe(false);
      }
    }
    // 真实布局 bounds：完整 17 字段 PostSpec 与 8 字段 Metadata 使右侧更宽更高；右1 upper 宽 1941，整图 2209×1303。
    const minX = Math.min(...nodes.map(({ pos }) => pos.x));
    const maxUpperRight = Math.max(...upper.map(({ pos }) => pos.x + pos.width));
    const maxRight = Math.max(...nodes.map(({ pos }) => pos.x + pos.width));
    const minY = Math.min(...nodes.map(({ pos }) => pos.y));
    const maxBottom = Math.max(...nodes.map(({ pos }) => pos.y + pos.height));
    expect(Math.round(maxUpperRight - minX)).toBe(1941);
    expect(Math.round(maxRight - minX)).toBe(2209);
    expect(Math.round(maxBottom - minY)).toBe(1303);
    // 1440×900（中栏 776×816、fitPadding 0.08）下完整适配缩放约 0.295：高于 fit 下限，宽高均不溢出。
    const fitZoom = Math.min((776 * 0.84) / (maxRight - minX), (816 * 0.84) / (maxBottom - minY));
    expect(fitZoom).toBeGreaterThan(0.28);
    expect(fitZoom).toBeLessThan(0.4);
    expect(fitZoom * (maxRight - minX)).toBeLessThanOrEqual(776);
    expect(fitZoom * (maxBottom - minY)).toBeLessThanOrEqual(816);
  });

  it("真实 elkjs DOWN：真实 Halo posts——request 在主卡上、右1/右2 在主卡下；upper DTO 在独立 handler 之前（y 优先），右2 服务在 handler 之下、零重叠", async () => {
    const card = haloPostsEndpoint;
    const display = buildContractDefinitionModel(card).display;
    const graph = contractFlowLayoutGraph(card.flow, card)!;
    const laidOut = await new ELK().layout(JSON.parse(JSON.stringify(graph)) as typeof graph, {
      layoutOptions: contractFlowLayoutOptions("DOWN"),
    });
    const { positions } = extractElkLayout(laidOut);
    const nodes = display.nodes.map((node) => ({ node, pos: positions[node.id]! }));
    expect(nodes).toHaveLength(13);
    for (const { node, pos } of nodes) {
      expect(pos, `${node.label} 应有位置`).toBeDefined();
      expect(Number.isFinite(pos.x) && Number.isFinite(pos.y)).toBe(true);
    }
    const main = nodes.find(({ node }) => node.role === "endpoint")!.pos;
    const handler = nodes.find(({ node }) => node.role === "handler")!.pos;
    const request = nodes.filter(({ node }) => display.dtoSemantics.get(node.id)?.role === "request");
    const upper = nodes.filter(({ node }) => node.role === "dto" && display.dtoSemantics.get(node.id)?.role !== "request");
    const service = nodes.find(({ node }) => node.role === "service")!.pos;
    for (const { pos } of request) expect(pos.y + pos.height).toBeLessThan(main.y);
    for (const { pos } of [...upper, { pos: handler }, { pos: service }]) expect(main.y + main.height).toBeLessThan(pos.y);
    // DOWN 下 LONGEST_PATH 将 handler 放到右1 最后子层：所有 upper top 在 handler 之前（y 优先）；
    // 同行（y 范围相交）upper 右边不超过 handler 左边，且全部 upper 在 handler 左侧。
    expect(Math.max(...upper.map(({ pos }) => pos.y))).toBeLessThan(handler.y);
    for (const u of upper.map(({ pos }) => pos)) {
      const yOverlap = u.y < handler.y + handler.height && handler.y < u.y + u.height;
      if (yOverlap) expect(u.x + u.width).toBeLessThanOrEqual(handler.x + 0.001);
    }
    expect(Math.max(...upper.map(({ pos }) => pos.x + pos.width))).toBeLessThan(handler.x);
    // 右2 服务整体在 handler 之下（更下），且无重叠。
    expect(handler.y + handler.height).toBeLessThan(service.y);
    for (let i = 0; i < nodes.length; i += 1) {
      for (let j = i + 1; j < nodes.length; j += 1) {
        const a = nodes[i]!.pos;
        const b = nodes[j]!.pos;
        const overlap = a.x < b.x + b.width - 0.01 && b.x < a.x + a.width - 0.01
          && a.y < b.y + b.height - 0.01 && b.y < a.y + a.height - 0.01;
        expect(overlap, `${nodes[i]!.node.label} 与 ${nodes[j]!.node.label} 不应重叠`).toBe(false);
      }
    }
  });

  it("主卡尺寸只聚焦路由契约：不再为 handler 头/位置小字/注入预留高度；独立 handler 紧凑卡随长名/长路径折行且可点击定位", () => {
    const longFile = "crates/very-long-service-name/src/handlers/deeply/nested/orders_handler.rs";
    const signature = "pub async fn handle_long_request(user: AuthUser) -> Result<Json<OrderResp>, AppError>";
    const nodes = [
      flowNode({ id: "ep", label: "GET /api/long", role: "endpoint", kind: "api_endpoint", file: "src/routes.rs", line: 5 }),
      flowNode({ id: "h", label: "handle_long_request", role: "handler", kind: "function", file: longFile, line: 12345 }),
    ];
    const edges = [flowEdge({ src: "ep", dst: "h", relation: "handled_by", line: 5 })];
    const ports = () => [handlerPortFixture({
      signature,
      handler_name: "handle_long_request",
      inputs: [{ binding: "user", source: "param", type_text: "AuthUser", raw_type: "AuthUser", dto_id: null }],
      outputs: [{ binding: null, source: "json", type_text: "OrderResp", raw_type: "Json<OrderResp>", dto_id: null }],
      errors: [{ binding: null, source: "error", type_text: "AppError", raw_type: "AppError", dto_id: null }],
    })];
    const card = endpoint("ep", nodes, edges, { method: "GET", path: "/api/long", handler_signatures: [signature], handler_ports: ports() });
    const endpointNode = nodes[0]!;
    const handlerNode = nodes[1]!;
    const size = contractFlowNodeSize(endpointNode, card);
    // 主卡不再因 handler 名称/文件位置/注入 State 增重：同一 handler_ports 下与无 handler 流程时尺寸完全一致。
    const bareCard = endpoint("ep", [endpointNode], [], { method: "GET", path: "/api/long", handler_signatures: [signature], handler_ports: ports() });
    expect(size).toEqual(contractFlowNodeSize(endpointNode, bareCard));
    const injectedCard = endpoint("ep", [endpointNode], [], {
      method: "GET",
      path: "/api/long",
      handler_signatures: ["pub async fn handle_long_request(State(state): State<AppState>, user: AuthUser) -> Result<Json<OrderResp>, AppError>"],
      handler_ports: ports(),
    });
    expect(contractFlowNodeSize(endpointNode, injectedCard)).toEqual(size);
    const injectedBlock = contractEndpointDefinition(endpointNode, injectedCard).blocks[0]!;
    expect(injectedBlock.structured).toBe(true);
    expect(injectedBlock.inputs.map((port) => [port.bindingName, port.typeText])).toEqual([["user", "AuthUser"]]);
    // 独立 handler 紧凑卡：宽 216；长路径位置在 192px 内容宽度内折成 2 行（行高 15），
    // 高度 = chrome 18 + role 20 + title 18 + sub 2×15 + gap 4 + safety 6 = 96，与 DOM 折行一致。
    expect(contractFlowNodeSize(handlerNode, card)).toEqual({ width: 216, height: 96 });
    const shortHandler = flowNode({ id: "h-short", label: "list_posts", role: "handler", kind: "function", file: "src/routes.rs", line: 42 });
    expect(contractFlowNodeSize(shortHandler, card)).toEqual({ width: 216, height: 81 });
    const wrappedHandlerSize = contractFlowNodeSize(handlerNode, card);
    expect(wrappedHandlerSize.height).toBeGreaterThan(contractFlowNodeSize(shortHandler, card).height);
    expect(contractFlowNodeLocationText(card, handlerNode)).toContain("…");
    expect(contractFlowNodeLocationText(card, handlerNode)).toContain("orders_handler.rs:12345");
    expect(contractFlowNodeLocationText(card, shortHandler)).toBe("src/routes.rs:42");
    // 无签名时主卡仅诚实空态一行，不再多出 handler 头部行；raw fallback 只计签名原文代码块高度。
    // 短 raw 与空态都落在主卡 156px 最小高度内，均无溢出；更长的 raw 原文按折行增长超过空态与短 raw。
    const emptyCard = endpoint("ep", [endpointNode], [], { method: "GET", path: "/api/long", handler_signatures: [] });
    const emptyH = contractFlowNodeSize(endpointNode, emptyCard).height;
    expect(size.height).toBeGreaterThan(emptyH);
    const rawSignature = "func (h *Handler) Upload(w http.ResponseWriter, r *http.Request) { /* raw */ }";
    const rawCard = endpoint("ep", [endpointNode], [], { method: "GET", path: "/api/long", handler_signatures: [rawSignature] });
    const rawH = contractFlowNodeSize(endpointNode, rawCard).height;
    expect(rawH).toBeGreaterThanOrEqual(emptyH);
    expect(rawH).toBeLessThan(size.height);
    const longRawSignature = `func (h *Handler) Upload(w http.ResponseWriter, r *http.Request) { ${"handleMultipartPayload(); ".repeat(12)} }`;
    const longRawCard = endpoint("ep", [endpointNode], [], { method: "GET", path: "/api/long", handler_signatures: [longRawSignature] });
    const longRawH = contractFlowNodeSize(endpointNode, longRawCard).height;
    expect(longRawH).toBeGreaterThan(rawH);
    expect(longRawH).toBeGreaterThan(emptyH);
  });
});
