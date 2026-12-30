import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { ContractTypeRef, EventsView, FlowEffect } from "../../api/types";
import { contractEndpointFixture, contractsFixture } from "../../api/contractFixture";
import { sampleBusinessFlowView } from "../../api/flowFixture";
import { defaultRecipe } from "../../state/recipe";
import { FlowOverviewGrid } from "./FlowOverviewGrid";
import { outcomeStatusText, FlowRightPanel } from "./FlowRightPanel";
import { InlineDtoFields, flowEntryTitle, flowExitTone, flowStepDisplayTitle, stepExceptionTexts } from "./FlowExecutionCanvas";
import { dtoPathKey } from "../../shared/flowPortStructures";
import { resetFlowPortExpansionAll, setFlowPortExpansionAll } from "../../shared/flowPortExpansion";

const noop = () => undefined;

const emptyEvents: EventsView = {
  summary: {
    total_channels: 0,
    connected_count: 0,
    unconsumed_count: 0,
    orphan_consumer_count: 0,
    publisher_count: 0,
    consumer_count: 0,
  },
  publisher_groups: [],
  consumer_groups: [],
  channels: [],
  parties: [],
  edges: [],
  truncated: false,
  total_count: 0,
  hints: [],
};

function entryFlow() {
  const flow = sampleBusinessFlowView();
  const entry = flow.entry!;
  const contracts = {
    ...contractsFixture,
    endpoints: [{ ...contractEndpointFixture, id: entry.id, path: "/api/users/{param}", method: "GET" }],
  };
  return { flow, entry, contracts };
}

describe("统一 Flow v2 L1 卡片联动", () => {
  it("仓库没有异步事件数据时，L1 事件通道整段隐藏", () => {
    const flow = sampleBusinessFlowView();
    const overview = renderToStaticMarkup(
      <FlowOverviewGrid
        contracts={contractsFixture}
        events={emptyEvents}
        flow={flow}
        query=""
        signal={null}
        onOpenGroup={noop}
        onOpenEvents={noop}
        onOpenEntry={noop}
      />,
    );
    expect(overview).not.toContain('aria-label="异步事件通道"');
    expect(overview).toContain('aria-label="对外接口分组"');
    expect(overview).not.toContain("CORE TASKS");
    expect(overview).not.toContain("CONTRACTS");
    expect(overview).not.toContain("EVENTS");
  });

  it("L1 卡片跟随搜索词过滤；无匹配时给出筛选空态而不是隐藏整个大类", () => {
    const flow = sampleBusinessFlowView();
    const matching = renderToStaticMarkup(
      <FlowOverviewGrid
        contracts={contractsFixture}
        events={emptyEvents}
        flow={flow}
        query="orders"
        signal={null}
        onOpenGroup={noop}
        onOpenEvents={noop}
        onOpenEntry={noop}
      />,
    );
    expect(matching).toContain('aria-label="对外接口分组"');
    expect(matching).not.toContain("当前筛选下没有匹配的对外接口");
    const none = renderToStaticMarkup(
      <FlowOverviewGrid
        contracts={contractsFixture}
        events={emptyEvents}
        flow={flow}
        query="definitely-no-such-endpoint"
        signal={null}
        onOpenGroup={noop}
        onOpenEvents={noop}
        onOpenEntry={noop}
      />,
    );
    expect(none).toContain("当前筛选下没有匹配的对外接口");
  });
});

describe("FlowRightPanel 流程档案", () => {
  it("只显示中文口径、资源聚合与全部出入参按钮，并标出锁定/悬停态", () => {
    const { flow, entry, contracts } = entryFlow();
    const recipe = { ...defaultRecipe(), view: "flow" as const, flowLevel: "entry" as const, focus: entry.id };
    const locked = flow.outcomes[0]!.id;
    const hovered = flow.outcomes[1]?.id ?? locked;
    const html = renderToStaticMarkup(
      <FlowRightPanel
        recipe={recipe}
        contracts={contracts}
        events={emptyEvents}
        flow={flow}
        onRecipe={noop}
        activeOutcomeId={locked}
        lockedOutcomeId={locked}
        hoveredOutcomeId={hovered}
        onHoverOutcome={noop}
        onLockOutcome={noop}
      />,
    );
    expect(html).toContain("流程档案");
    expect(html).toContain("终态结果");
    expect(html).toContain("数据与外部变更");
    expect(html).toContain("展开全部出入参");
    expect(html).not.toContain("收起全部出入参");
    setFlowPortExpansionAll(true);
    try {
      const expanded = renderToStaticMarkup(
        <FlowRightPanel
          recipe={recipe}
          contracts={contracts}
          events={emptyEvents}
          flow={flow}
          onRecipe={noop}
          lockedOutcomeId={locked}
          hoveredOutcomeId={hovered}
        />,
      );
      expect(expanded).toContain("收起全部出入参");
    } finally {
      resetFlowPortExpansionAll();
    }
    expect(html).toContain("is-locked");
    expect(html).toContain("is-active");
    expect(html).toContain('aria-pressed="true"');
    expect(html).toContain("已锁定");
    expect(html).not.toContain("Outcome");
    expect(html).not.toContain("http_endpoint");
    expect(html).not.toContain("effect_signature");
    expect(html).not.toContain("consistency_risk");
  });
});

describe("FlowExecutionCanvas 终态标题", () => {
  it("CFG 合成正常出口不再裸露裸 return，并明确归属被调函数调用方还是整个入口流程", () => {
    const exit = { kind: "normal_exit" as const, label: "return", predicate: null };
    expect(flowStepDisplayTitle(exit, {
      expandedOwnerLabel: "mark_watch_dirs_dirty",
      isRootFunction: false,
      callerLabel: "run_cycle",
    })).toBe("返回调用方 run_cycle");
    expect(flowStepDisplayTitle(exit, {
      expandedOwnerLabel: "mark_watch_dirs_dirty",
      isRootFunction: false,
      callerLabel: null,
    })).toBe("返回调用方");
    expect(flowStepDisplayTitle(exit, {
      expandedOwnerLabel: null,
      isRootFunction: true,
      callerLabel: null,
    })).toBe("整个流程结束");
    expect(flowStepDisplayTitle(
      { ...exit, label: "return Ok(CycleOutcome::default())" },
      { expandedOwnerLabel: null, isRootFunction: true, callerLabel: null },
    )).toBe("return Ok(CycleOutcome::default())");
    expect(flowStepDisplayTitle(
      { ...exit, kind: "early_exit" as const, label: "return" },
      { expandedOwnerLabel: null, isRootFunction: true, callerLabel: null },
    )).toBe("return");
  });
});

describe("FLOW2 视觉返工守卫", () => {
  it("VIS-1 写表/外部写普通副作用不进入红色异常槽，只保留真实异常与一致性风险", () => {
    const flow = sampleBusinessFlowView();
    const rawNode = flow.icfg_nodes[0]!;
    const seed = flow.icfg_nodes.flatMap((node) => node.effects)[0]!;
    const write: FlowEffect = { ...seed, kind: "db_write", resource: "orders", consistency_risk: null };
    const external: FlowEffect = { ...seed, kind: "external_write", resource: "/api/orders", consistency_risk: null };
    expect(stepExceptionTexts({ ...rawNode, exception_type: null, effects: [write, external] })).toEqual([]);
    const risky: FlowEffect = {
      ...write,
      consistency_risk: "IrreversibleConsistencyRisk: effect survives database rollback",
    };
    expect(stepExceptionTexts({ ...rawNode, exception_type: "Error", effects: [write, risky] })).toEqual([
      "Error",
      "副作用在数据库回滚后仍会生效。",
    ]);
  });

  it("VIS-13 第 1 层字段原位平铺，仅引用子 DTO 的字段出现第 2 层 ▸ 按钮", () => {
    const type = (id: string, label: string, summary: string): ContractTypeRef => ({
      id, label, kind: "struct", file: "src/types.ts", line: 1, role: "reference", summary,
    });
    const types = new Map<string, ContractTypeRef>([
      ["dto:CreateOrderInput", type("dto:CreateOrderInput", "CreateOrderInput", "remark: String, lines: Vec<OrderLineInput>")],
      ["dto:OrderLineInput", type("dto:OrderLineInput", "OrderLineInput", "sku: String, quantity: u32")],
    ]);
    const rowKey = "flow-port:endpoint:http:POST:/api/orders:0:inputs:0";
    const nestedKey = `${rowKey}::${dtoPathKey(["dto:CreateOrderInput", "dto:OrderLineInput"])}`;
    const root = renderToStaticMarkup(
      <InlineDtoFields
        dtoId="dto:CreateOrderInput"
        path={["dto:CreateOrderInput"]}
        depth={1}
        types={types}
        expandedNestedKeys={new Set()}
        rootRowKey={rowKey}
        onToggleNested={noop}
      />,
    );
    expect(root).toContain("remark:");
    expect(root).toContain("lines:");
    expect(root).not.toContain("第 1 层字段");
    expect(root.match(/nested-btn/g)?.length).toBe(1);
    expect(root).toContain("▸ OrderLineInput");
    expect(root).not.toContain("sku:");
    const nested = renderToStaticMarkup(
      <InlineDtoFields
        dtoId="dto:CreateOrderInput"
        path={["dto:CreateOrderInput"]}
        depth={1}
        types={types}
        expandedNestedKeys={new Set([nestedKey])}
        rootRowKey={rowKey}
        onToggleNested={noop}
      />,
    );
    expect(nested).toContain("▾ OrderLineInput");
    expect(nested).toContain("第 2 层字段");
    expect(nested).toContain("sku:");
    expect(nested).toContain("quantity:");
    expect(nested.match(/nested-btn/g)?.length).toBe(1);
  });

  it("VIS-12 入口标题去裸 entry，区分路由标题与真实函数名，并过滤无语义运算符异常占位", () => {
    const flow = sampleBusinessFlowView();
    const seed = flow.icfg_nodes[0]!;
    expect(flowEntryTitle({
      ...seed,
      id: "endpoint:http:GET:/api/arch/draft",
      kind: "entry",
      label: "entry",
      fn_id: null,
    })).toBe("GET /api/arch/draft");
    expect(flowEntryTitle({
      ...seed,
      id: "endpoint:http:POST:/api/orders",
      kind: "entry",
      label: "POST /api/orders",
      fn_id: null,
    })).toBe("POST /api/orders");
    expect(flowEntryTitle({
      ...seed,
      id: "crates/app/src/handler.rs::OrderHandler::create#entry",
      kind: "entry",
      label: "entry",
      fn_id: "crates/app/src/handler.rs::OrderHandler::create",
    })).toBe("create");
    expect(flowEntryTitle({
      ...seed,
      id: "crates/app/src/handler.rs::handle_order#entry",
      kind: "entry",
      label: "entry",
      fn_id: null,
    })).toBe("handle_order");
    expect(flowEntryTitle({ ...seed, kind: "entry", label: "entry", fn_id: null })).not.toBe("entry");
    expect(stepExceptionTexts({ ...seed, exception_type: "?", effects: [] })).toEqual([]);
    expect(stepExceptionTexts({ ...seed, exception_type: " ?? ", effects: [] })).toEqual([]);
    expect(stepExceptionTexts({ ...seed, exception_type: "ApiError", effects: [] })).toEqual(["ApiError"]);
  });

  it("VIS-12 4xx 提前返回走琥珀语义，5xx/异常退出走风险语义，正常返回不混入", () => {
    const seed = sampleBusinessFlowView().icfg_nodes[0]!;
    expect(flowExitTone({ ...seed, kind: "early_exit", http_status: 404 })).toBe("4xx");
    expect(flowExitTone({ ...seed, kind: "early_exit", http_status: 429 })).toBe("4xx");
    expect(flowExitTone({ ...seed, kind: "early_exit", http_status: 500 })).toBe("risk");
    expect(flowExitTone({ ...seed, kind: "early_exit", http_status: null })).toBe("risk");
    expect(flowExitTone({ ...seed, kind: "exception_exit", http_status: 500 })).toBe("risk");
    expect(flowExitTone({ ...seed, kind: "normal_exit", http_status: 200 })).toBeNull();
  });

  it("VIS-2 非 HTTP 入口终态不伪造 HTTP 状态码，按真实终端种类显示中文结果", () => {
    const flow = sampleBusinessFlowView();
    const seed = flow.icfg_nodes[0]!;
    const withTerminals = {
      ...flow,
      icfg_nodes: [
        { ...seed, id: "term-normal", kind: "normal_exit" as const, label: "return", http_status: null },
        { ...seed, id: "term-early", kind: "early_exit" as const, label: "reject", http_status: null },
        { ...seed, id: "term-ex", kind: "exception_exit" as const, label: "throw", http_status: null },
      ],
    };
    const outcome = flow.outcomes[0]!;
    expect(outcomeStatusText("handler_pattern", { ...outcome, path_node_ids: ["term-normal"], is_early_exit: false }, withTerminals)).toBe("正常返回");
    expect(outcomeStatusText("handler_pattern", { ...outcome, path_node_ids: ["term-early"], is_early_exit: true }, withTerminals)).toBe("提前返回");
    expect(outcomeStatusText("handler_pattern", { ...outcome, path_node_ids: ["term-ex"], is_early_exit: true }, withTerminals)).toBe("异常退出");
    expect(outcomeStatusText("http_endpoint", { ...outcome, http_status: 500 }, withTerminals)).toBe("HTTP 500");

    const nonHttp = {
      ...withTerminals,
      entry: { ...flow.entry!, entry_kind: "handler_pattern" as const },
      outcomes: [{ ...outcome, http_status: 500, outcome_label: "500 Response", path_node_ids: ["term-ex"], is_early_exit: true }],
    };
    const html = renderToStaticMarkup(
      <FlowRightPanel
        recipe={{ ...defaultRecipe(), view: "flow", flowLevel: "entry", focus: flow.entry!.id }}
        contracts={contractsFixture}
        events={emptyEvents}
        flow={nonHttp}
        onRecipe={noop}
      />,
    );
    expect(html).toContain("异常退出");
    expect(html).not.toContain("HTTP 500");
    expect(html).not.toContain("HTTP 200");
  });

  it("VIS-4 右栏把 event:broker:topic 还原为 topic，并跳过空资源事件", () => {
    const { flow, entry, contracts } = entryFlow();
    const seed = flow.outcomes[0]!.effects[0] ?? {
      kind: "event_emit",
      resource: "",
      modality: "must",
      status: "committed",
      tx_escaped: false,
      transactional_outbox: false,
      idempotent: false,
      consistency_risk: null,
    };
    const event: FlowEffect = { ...seed, kind: "event_emit", resource: "event:bus:payment.captured", consistency_risk: null };
    const empty: FlowEffect = { ...seed, kind: "event_emit", resource: "", consistency_risk: null };
    const normalized = {
      ...flow,
      outcomes: flow.outcomes.map((outcome, index) => (
        index === 0 ? { ...outcome, effects: [...outcome.effects, event, empty] } : outcome
      )),
    };
    const html = renderToStaticMarkup(
      <FlowRightPanel
        recipe={{ ...defaultRecipe(), view: "flow", flowLevel: "entry", focus: entry.id }}
        contracts={contracts}
        events={emptyEvents}
        flow={normalized}
        onRecipe={noop}
      />,
    );
    expect(html).toContain("payment.captured");
    expect(html).not.toContain("event:bus:payment.captured");
    expect(html).not.toContain("发事件 ·");
  });
});
