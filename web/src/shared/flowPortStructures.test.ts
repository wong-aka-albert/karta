import { describe, expect, it } from "vitest";
import type {
  BusinessFlowView,
  ContractEndpointCard,
  ContractHandlerPorts,
  ContractTypeRef,
} from "../api/types";
import { contractEndpointFixture } from "../api/contractFixture";
import { sampleBusinessFlowView } from "../api/flowFixture";
import {
  FLOW_STRUCTURE_BUDGET,
  contractTypeKindLabel,
  dtoFieldsFor,
  expandableContractRowKeysFor,
  inlineContractRowsFor,
  portStructuresFor,
  referencedTypesById,
} from "./flowPortStructures";
import {
  flowPortExpansionAll,
  getFlowPortExpansionVersion,
  resetFlowPortExpansionAll,
  setFlowPortExpansionAll,
  subscribeFlowPortExpansion,
} from "./flowPortExpansion";

function typeRef(
  id: string,
  label: string,
  kind: ContractTypeRef["kind"],
  summary: string | null,
): ContractTypeRef {
  return { id, label, kind, file: "src/types.rs", line: 1, role: "reference", summary };
}

const dtoTypes: ContractTypeRef[] = [
  typeRef("dto:CreateOrderReq", "CreateOrderReq", "struct", "customer: Customer, remark: String"),
  typeRef("dto:Customer", "Customer", "struct", "id: String, contact: Contact"),
  typeRef("dto:Contact", "Contact", "struct", "email: String"),
  typeRef("dto:OrderResp", "OrderResp", "struct", "id: String"),
  typeRef("dto:OrderError", "OrderError", "enum", "NotFound, Invalid(String)"),
];

function handler(name: string, inputs: ContractHandlerPorts["inputs"] = []): ContractHandlerPorts {
  return {
    signature: `fn ${name}()`,
    handler_name: name,
    structured: true,
    inputs,
    outputs: [{
      binding: null,
      source: "response",
      type_text: "OrderResp",
      raw_type: "Json<OrderResp>",
      dto_id: "dto:OrderResp",
    }],
    errors: [{
      binding: null,
      source: "error",
      type_text: "OrderError",
      raw_type: "OrderError",
      dto_id: "dto:OrderError",
    }],
  };
}

function endpointWith(ports: ContractHandlerPorts[]): ContractEndpointCard {
  return {
    ...contractEndpointFixture,
    handler_count: ports.length,
    handler_ports: ports,
    referenced_types: dtoTypes,
  };
}

const flow = sampleBusinessFlowView();

describe("L3 结构卡片预算与端口", () => {
  it("从 handler_ports 生成入参/声明返回/声明错误，并按真实出口存在性挂接", () => {
    const endpoint = endpointWith([
      handler("create_order", [
        {
          binding: "body",
          source: "json",
          type_text: "CreateOrderReq",
          raw_type: "Json<CreateOrderReq>",
          dto_id: "dto:CreateOrderReq",
        },
      ]),
      handler("create_order_v2", [
        {
          binding: "body",
          source: "json",
          type_text: "CreateOrderReq",
          raw_type: "Json<CreateOrderReq>",
          dto_id: "dto:CreateOrderReq",
        },
      ]),
    ]);
    const structures = portStructuresFor(endpoint, flow);
    expect(structures.map((item) => item.kind)).toEqual([
      "inputs", "outputs", "errors",
      "inputs", "outputs", "errors",
    ]);
    expect(structures[0]?.handler.handler_name).toBe("create_order");
    expect(structures[3]?.handler.handler_name).toBe("create_order_v2");
    expect(structures[0]?.rows[0]).toEqual({
      binding: "body",
      typeText: "CreateOrderReq",
      dtoId: "dto:CreateOrderReq",
    });
    expect(structures[1]?.badge).toBe("声明返回");
    expect(structures[2]?.badge).toBe("声明错误");
  });

  it("没有正常返回/异常出口时对应声明结构不生成；无 handler_ports 不伪造结构", () => {
    const endpoint = endpointWith([handler("create_order")]);
    const normalOnly = {
      ...flow,
      icfg_nodes: flow.icfg_nodes.filter((node) => node.kind !== "exception_exit"),
    } as BusinessFlowView;
    expect(portStructuresFor(endpoint, normalOnly).some((item) => item.kind === "errors")).toBe(false);
    const early500 = {
      ...normalOnly,
      icfg_nodes: [
        ...normalOnly.icfg_nodes,
        { ...flow.icfg_nodes[0]!, kind: "early_exit" as const, http_status: 500 },
      ],
    } as BusinessFlowView;
    expect(portStructuresFor(endpoint, early500).some((item) => item.kind === "errors")).toBe(true);
    const noExits = {
      ...flow,
      icfg_nodes: flow.icfg_nodes.filter((node) => node.kind !== "normal_exit" && node.kind !== "exception_exit"),
    } as BusinessFlowView;
    expect(portStructuresFor(endpoint, noExits)).toEqual([]);
    const withoutPorts: Partial<ContractEndpointCard> = { ...endpoint };
    delete withoutPorts.handler_ports;
    expect(portStructuresFor(withoutPorts as ContractEndpointCard, flow)).toEqual([]);
  });

  it("所有 handler 的结构卡片合计受 64 预算限制，截断后 id 仍唯一", () => {
    const ports = Array.from({ length: 30 }, (_, index) => handler(`h${index}`, [{
      binding: "body",
      source: "json",
      type_text: "CreateOrderReq",
      raw_type: "Json<CreateOrderReq>",
      dto_id: "dto:CreateOrderReq",
    }]));
    const structures = portStructuresFor(endpointWith(ports), flow);
    expect(structures).toHaveLength(FLOW_STRUCTURE_BUDGET);
    expect(new Set(structures.map((item) => item.id)).size).toBe(structures.length);
  });
});

describe("DTO 逐行字段表与嵌套预算", () => {
  it("按真实字段摘要拆行，并把字段类型文本里引用的真实子 DTO 关联为下一跳", () => {
    const types = referencedTypesById(endpointWith([]));
    const fields = dtoFieldsFor("dto:CreateOrderReq", types);
    expect(fields.rows.map((row) => row.name)).toEqual(["customer", "remark"]);
    expect(fields.rows[0]?.detail).toContain("Customer");
    expect(fields.rows[0]?.child?.id).toBe("dto:Customer");
    expect(fields.rows[1]?.child).toBeNull();
    expect(fields.truncated).toBe(false);

    const customer = dtoFieldsFor("dto:Customer", types);
    expect(customer.rows.map((row) => row.name)).toEqual(["id", "contact"]);
    expect(customer.rows[1]?.child?.id).toBe("dto:Contact");
    expect(dtoFieldsFor("missing", types)).toEqual({ rows: [], truncated: false });
  });

  it("契约类型种类标注元组结构/结构体/枚举/类型别名", () => {
    expect(contractTypeKindLabel(typeRef("t:q", "Query", "struct", "0: BTreeMap<String, Vec<String>>"))).toBe("元组结构");
    expect(contractTypeKindLabel(typeRef("t:s", "Order", "struct", "id: String"))).toBe("结构体");
    expect(contractTypeKindLabel(typeRef("t:e", "Err", "enum", "NotFound, Invalid(String)"))).toBe("枚举");
    expect(contractTypeKindLabel(typeRef("t:a", "OrderId", "type_alias", "String"))).toBe("类型别名");
  });

  it("逐行契约：基础类型无箭头，多参 DTO 各自可展开且 key 互不绑死", () => {
    const orderOpts = typeRef("dto:OrderOpts", "OrderOpts", "struct", "dryRun: boolean");
    const createOrder = typeRef("dto:CreateOrderReq", "CreateOrderReq", "struct", "customer: Customer, remark: String");
    const endpoint: ContractEndpointCard = {
      ...endpointWith([handler("create_order", [
        { binding: "tenantId", source: "query", type_text: "string", raw_type: "string", dto_id: null },
        { binding: "opts", source: "json", type_text: "OrderOpts", raw_type: "OrderOpts", dto_id: "dto:OrderOpts" },
        { binding: "body", source: "json", type_text: "CreateOrderReq", raw_type: "Json<CreateOrderReq>", dto_id: "dto:CreateOrderReq" },
      ])]),
      referenced_types: [...dtoTypes, orderOpts, createOrder],
    };
    const structures = portStructuresFor(endpoint, flow);
    const inputs = structures.filter((structure) => structure.kind === "inputs");
    const types = referencedTypesById(endpoint);
    const rows = inlineContractRowsFor(inputs, types);
    expect(rows.map((row) => row.signature)).toEqual([
      "tenantId: string",
      "opts: OrderOpts",
      "body: CreateOrderReq",
    ]);
    expect(rows[0]).toMatchObject({ expandable: false, typeKind: null, dtoId: null });
    expect(rows[1]).toMatchObject({ expandable: true, typeKind: "结构体", dtoId: "dto:OrderOpts" });
    expect(rows[2]).toMatchObject({ expandable: true, typeKind: "结构体", dtoId: "dto:CreateOrderReq" });
    expect(new Set(rows.map((row) => row.key)).size).toBe(3);
    expect(expandableContractRowKeysFor(inputs, types)).toEqual([rows[1]!.key, rows[2]!.key]);
    // 同一契约结构挂在不同卡片节点上时带节点作用域，展开态互不串卡。
    const scopedA = expandableContractRowKeysFor(inputs, types, "node-a");
    const scopedB = expandableContractRowKeysFor(inputs, types, "node-b");
    expect(scopedA).toEqual([`node-a::${rows[1]!.key}`, `node-a::${rows[2]!.key}`]);
    expect(scopedA).not.toEqual(scopedB);

    // 无字段摘要的 DTO 不画假箭头，基础类型保持纯文本。
    const noSummaryEndpoint: ContractEndpointCard = {
      ...endpoint,
      referenced_types: [
        ...dtoTypes,
        typeRef("dto:OrderOpts", "OrderOpts", "struct", null),
        createOrder,
      ],
    };
    const noSummaryRows = inlineContractRowsFor(
      portStructuresFor(noSummaryEndpoint, flow).filter((structure) => structure.kind === "inputs"),
      referencedTypesById(noSummaryEndpoint),
    );
    expect(noSummaryRows[1]).toMatchObject({ expandable: false, typeKind: null, dtoId: null });

    const outputs = inlineContractRowsFor(structures.filter((structure) => structure.kind === "outputs"), types);
    const errors = inlineContractRowsFor(structures.filter((structure) => structure.kind === "errors"), types);
    expect(outputs[0]).toMatchObject({ signature: "OrderResp", typeKind: "结构体", expandable: true });
    expect(errors[0]).toMatchObject({ signature: "OrderError", typeKind: "枚举", expandable: true });
  });
});

describe("全局结构展开非 URL 状态", () => {
  it("展开/收起通知订阅者且不持久化；重置回到收起态", () => {
    let notified = 0;
    const unsubscribe = subscribeFlowPortExpansion(() => { notified += 1; });
    const before = getFlowPortExpansionVersion();
    setFlowPortExpansionAll(true);
    expect(flowPortExpansionAll()).toBe(true);
    expect(getFlowPortExpansionVersion()).toBeGreaterThan(before);
    expect(notified).toBe(1);
    resetFlowPortExpansionAll();
    expect(flowPortExpansionAll()).toBe(false);
    expect(notified).toBe(2);
    unsubscribe();
  });
});
