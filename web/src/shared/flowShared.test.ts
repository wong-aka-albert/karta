import { describe, expect, it } from "vitest";
import type { DomainModelView, FlowEffect, SequenceEvent } from "../api/types";
import { sampleBusinessFlowView, sampleOrderFlowView } from "../api/flowFixture";
import { DOMAIN_NODE_BUDGET, domainActiveNodeCount, domainBudgetAssessment } from "./budgetShared";
import { HARD_NODE_BUDGET } from "./expansion";
import {
  ENTRY_KIND_ORDER,
  SEQUENCE_ROW_HEIGHT,
  SEQUENCE_SELF_LOOP_HEIGHT,
  decisionTreeCount,
  decisionTreeDepth,
  effectTone,
  effectsSummary,
  entryKindLabel,
  firstExpansionIndex,
  flowBanners,
  flowEdgeKey,
  formatStepMainLabel,
  guardText,
  inspectorFromFlowNode,
  irreversibleEffects,
  outcomeHighlightEdges,
  outcomeHighlightNodes,
  sequenceEventLink,
  sequenceLaneX,
  sequenceParticipants,
  sequenceRowY,
  sequenceSelfSourceY,
  sequenceWidth,
  sortedOutcomes,
  transactionWindows,
  visibleDecisionRows,
} from "./flowShared";

function event(overrides: Partial<SequenceEvent> & Pick<SequenceEvent, "index">): SequenceEvent {
  return {
    src: "src/a.rs::a",
    dst: "src/b.rs::b",
    label: "call",
    lane: "domain",
    phase: "action",
    file: "src/a.rs",
    line: 17,
    tx_begin: false,
    tx_end: false,
    effects: [],
    ...overrides,
  };
}

function effect(overrides: Partial<FlowEffect> & Pick<FlowEffect, "kind" | "resource">): FlowEffect {
  return {
    modality: "must",
    status: "committed",
    tx_escaped: false,
    transactional_outbox: false,
    idempotent: false,
    consistency_risk: null,
    ...overrides,
  };
}

describe("业务流确定性布局与源码证据", () => {
  it("事件序严格映射到等距行，参与者列位置不依赖 ELK", () => {
    expect(sequenceRowY(0)).toBe(28);
    expect(sequenceRowY(399) - sequenceRowY(398)).toBe(SEQUENCE_ROW_HEIGHT);
    expect(sequenceLaneX(1)).toBeGreaterThan(sequenceLaneX(0));
    expect(sequenceWidth(20)).toBeGreaterThan(sequenceWidth(1));
  });

  it("同列回环、源码信息和下一条标题各占独立空间", () => {
    const loopBottom = sequenceRowY(0) + SEQUENCE_SELF_LOOP_HEIGHT;
    const sourceBaseline = sequenceSelfSourceY(0);
    const nextLabelBaseline = sequenceRowY(1) - 10;
    expect(sourceBaseline - loopBottom).toBeGreaterThanOrEqual(20);
    expect(nextLabelBaseline - sourceBaseline).toBeGreaterThanOrEqual(24);
  });

  it("参与者按首次出现顺序去重，点击证据保留真实调用位置", () => {
    const events = [event({ index: 1 }), event({ index: 2, dst: "src/c.rs::c" })];
    const participants = sequenceParticipants(events);
    expect(participants.map((participant) => participant.id)).toEqual([
      "src/a.rs::a",
      "src/b.rs::b",
      "src/c.rs::c",
    ]);
    expect(participants[0]?.label).toBe("a");
    expect(sequenceEventLink(events[0]!)).toMatchObject({
      relation: "calls",
      confidence: "EXTRACTED",
      file: "src/a.rs",
      line: 17,
    });
  });

  it("重复展开标记指向首次动作事件；事务窗口按事件序成区间", () => {
    const events = [
      event({ index: 1 }),
      event({ index: 2, tx_begin: true }),
      event({ index: 3, dst: "src/b.rs::b", phase: "post", tx_end: true }),
    ];
    expect(firstExpansionIndex(events).get("src/b.rs::b")).toBe(1);
    expect(transactionWindows(events)).toEqual([{ startIndex: 2, endIndex: 3 }]);
    // 未闭合的事务窗口延伸到最后一个事件，而不是被静默丢弃。
    expect(transactionWindows([event({ index: 1, tx_begin: true }), event({ index: 2 })])).toEqual([
      { startIndex: 1, endIndex: 2 },
    ]);
  });

  it("超长方法名只截中间，末尾的行号后缀永远完整", () => {
    const longName = "resolve_contributing_links_for_endpoints_and_rebuild_architecture_projection";
    const label = formatStepMainLabel(7, longName, 312, 30);
    expect(label.startsWith("#7 · ")).toBe(true);
    expect(label.endsWith("() :312")).toBe(true);
    expect(label).toContain("…");
    expect(label.length).toBeLessThanOrEqual(30);

    // 名字本来就不长时不做任何截断。
    expect(formatStepMainLabel(1, "run", 41, 30)).toBe("#1 · run() :41");
    // 极窄预算也不会把行号挤掉。
    expect(formatStepMainLabel(12, "x".repeat(80), 9, 12).endsWith("() :9")).toBe(true);
  });

  it("领域护栏同时计算类型卡片与复合容器", () => {
    const data: Pick<DomainModelView, "nodes" | "containers"> = {
      nodes: Array.from({ length: 200 }, (_, index) => ({ id: String(index) })) as DomainModelView["nodes"],
      containers: Array.from({ length: 51 }, (_, index) => ({ id: String(index) })) as DomainModelView["containers"],
    };
    expect(domainActiveNodeCount(data)).toBe(251);
  });

  it("领域预算两档：软 250 给确认、硬 1,200 才拒绝布局", () => {
    const build = (count: number): Pick<DomainModelView, "nodes" | "containers"> => ({
      nodes: Array.from({ length: count }, (_, index) => ({ id: String(index) })) as DomainModelView["nodes"],
      containers: [],
    });
    expect(domainBudgetAssessment(build(DOMAIN_NODE_BUDGET)).status).toBe("allow");
    const warned = domainBudgetAssessment(build(DOMAIN_NODE_BUDGET + 1));
    expect(warned.status).toBe("warn");
    expect(warned.message).toContain(`建议上限 ${DOMAIN_NODE_BUDGET}`);
    const blocked = domainBudgetAssessment(build(HARD_NODE_BUDGET + 1));
    expect(blocked.status).toBe("block");
    expect(blocked.message).toContain(`硬护栏 ${HARD_NODE_BUDGET}`);
  });
});

describe("业务入口置顶与降级口径", () => {
  it("入口种类顺序固定为 HTTP → RPC → MCP → Event → Handler → 主程序 → 公开 API", () => {
    expect(ENTRY_KIND_ORDER).toEqual([
      "http_endpoint",
      "rpc_endpoint",
      "mcp_endpoint",
      "event_channel",
      "handler_pattern",
      "binary_main",
      "public_api_root",
    ]);
    expect(entryKindLabel("http_endpoint")).toBe("HTTP 端点");
    expect(entryKindLabel("event_channel")).toBe("事件通道");
  });

  it("摘要降级必须显式横幅，并给出升级提示；完整 ICFG 不出横幅", () => {
    const full = sampleBusinessFlowView("full_icfg");
    expect(flowBanners(full)).toEqual([]);

    const degraded = sampleBusinessFlowView("degraded_summary_only");
    const banners = flowBanners(degraded);
    expect(banners).toHaveLength(1);
    expect(banners[0]?.tone).toBe("degraded");
    expect(banners[0]?.detail).toContain("Native");
    expect(banners[0]?.title).toContain("降级");

    const truncated = { ...full, truncated: true, truncate_reason: "max_nodes", source_stale_warning: "索引比磁盘旧 2 个文件" };
    const truncatedBanners = flowBanners(truncated);
    expect(truncatedBanners.map((banner) => banner.tone)).toEqual(["warning", "warning"]);
    expect(truncatedBanners[0]?.detail).toContain("max_nodes");
    expect(truncatedBanners[1]?.detail).toContain("索引比磁盘旧");

    const snapshot = flowBanners({ ...full, analysis_mode: "cached_snapshot" });
    expect(snapshot.map((banner) => banner.tone)).toEqual(["info"]);
  });
});

describe("副作用语义与矩阵联动", () => {
  it("副作用按读/写/事务/风险着色，摘要保留真实资源名", () => {
    expect(effectTone(effect({ kind: "db_read", resource: "users" }))).toBe("read");
    expect(effectTone(effect({ kind: "cache_write", resource: "user:{id}" }))).toBe("write");
    expect(effectTone(effect({ kind: "tx_begin", resource: "orders" }))).toBe("tx");
    expect(effectTone(effect({ kind: "db_write", resource: "orders", status: "rolled_back" }))).toBe("risk");
    expect(effectsSummary([
      effect({ kind: "db_read", resource: "users" }),
      effect({ kind: "event_emit", resource: "kafka:user.read" }),
      effect({ kind: "cache_write", resource: "user:{id}" }),
    ])).toBe("读表 users · 发事件 kafka:user.read +1");
  });

  it("回滚抵消只对同事务内未逃逸的写成立；逃逸/非 Outbox 事件算不可逆风险", () => {
    expect(irreversibleEffects([effect({ kind: "db_write", resource: "orders", status: "rolled_back" })])).toEqual([]);
    const escaped = effect({ kind: "db_write", resource: "orders", tx_escaped: true });
    expect(irreversibleEffects([escaped])).toEqual([escaped]);
    const outbox = effect({ kind: "event_emit", resource: "kafka:order.created", transactional_outbox: true });
    expect(irreversibleEffects([outbox])).toEqual([]);
    const plainEvent = effect({ kind: "event_emit", resource: "kafka:order.created" });
    expect(irreversibleEffects([plainEvent])).toEqual([plainEvent]);
    // 回滚路径上的非 Outbox 事件：core 给的 consistency_risk 直接透传。
    const risky = effect({
      kind: "cache_write",
      resource: "order:1001",
      consistency_risk: "非 Outbox 事件在事务回滚后仍已发出",
    });
    expect(irreversibleEffects([risky])[0]?.consistency_risk).toContain("事务回滚");
  });

  it("守卫 DNF 串与终态排序确定", () => {
    expect(guardText([])).toBe("无条件");
    expect(guardText([["A", "B"], ["C"]])).toBe("A ∧ B  ∨  C");
    const rows = sortedOutcomes(sampleBusinessFlowView().outcomes);
    expect(rows.map((row) => row.http_status)).toEqual([200, 200, 404, 429, 401, 500].slice(0, 6).sort((left, right) => left - right));
    expect(rows.map((row) => row.id)).toEqual(["o_200_cache", "o_200_db", "o_401", "o_404", "o_429", "o_500"]);
  });

  it("矩阵行高亮同时包含路径节点与早退锚点，边只取两端都命中的", () => {
    const view = sampleBusinessFlowView();
    const row = view.outcomes.find((outcome) => outcome.id === "o_404");
    expect(row).toBeDefined();
    const nodes = outcomeHighlightNodes(row!, view.icfg_nodes);
    expect(nodes.has("d:not_found")).toBe(true);
    expect(nodes.has("dc:db_find")).toBe(true);
    expect(nodes.has("d:ok_db")).toBe(false);
    const edges = outcomeHighlightEdges(view.icfg_edges, nodes);
    // 高亮集合是**端点身份**（`flowEdgeKey`），不是 `icfg_edges` 下标：
    // 画布隐藏纯工具节点后会重新编号边 id，下标口径会指到别的边上。
    const highlighted = view.icfg_edges
      .filter((edge) => edges.has(flowEdgeKey(edge)))
      .map((edge) => `${edge.src}->${edge.dst}`);
    expect(highlighted).toContain("dc:db_find->d:not_found");
    expect(highlighted).not.toContain("dc:db_find->dc:cache_set");
    // 缩边（`A → pure → B` 收成 `A → B`）之后身份依然成立，不需要重新编号。
    expect(edges.has(flowEdgeKey({ src: "dc:db_find", dst: "d:not_found" }))).toBe(true);
  });

  it("早退锚点即使不在 path_node_ids 里也一起高亮", () => {
    const view = sampleBusinessFlowView();
    const row = { ...view.outcomes[0]!, path_node_ids: ["d:get_user"], early_exit_anchor: { node_id: "mw:rate_limit", hops: 1, label: "rate_limit_ok?" } };
    const nodes = outcomeHighlightNodes(row, view.icfg_nodes);
    expect([...nodes].sort()).toEqual(["d:get_user", "mw:rate_limit"]);
  });
});

describe("检视器与决策树", () => {
  it("ICFG 节点带出谓词、终态、消歧等级与副作用（含回滚风险）", () => {
    const order = sampleOrderFlowView();
    const stock = order.icfg_nodes.find((node) => node.id === "o:stock");
    expect(stock).toBeDefined();
    const inspector = inspectorFromFlowNode(stock!);
    expect(inspector.flow?.lane).toContain("Domain");
    expect(inspector.flow?.predicate).toBe("stock_available?");
    expect(inspector.flow?.dispatchProvenance).toBe("RTA 实例化集合");
    expect(inspector.signature).toBe("stock_available?");

    const write = order.icfg_nodes.find((node) => node.id === "o:409");
    const facts = inspectorFromFlowNode(write!).flow;
    expect(facts?.httpStatus).toBe(409);
    expect(facts?.effects[0]?.tone).toBe("risk");
    expect(facts?.effects[0]?.status).toBe("rolled_back");
  });

  it("决策树计数与可见扁平序：折叠子树不占行，键序稳定", () => {
    const tree = sampleBusinessFlowView().decision_tree;
    expect(decisionTreeCount(tree)).toBe(10);
    expect(decisionTreeDepth(tree)).toBe(5);
    const all = visibleDecisionRows(tree, new Set(["root", "dt:rate_limit", "dt:auth", "dt:handler"]));
    expect(all).toHaveLength(10);
    const collapsed = visibleDecisionRows(tree, new Set(["root"]));
    expect(collapsed.map((row) => row.node.id)).toEqual(["root", "dt:rate_limit", "dt:500"]);
    // 折叠后子节点不再出现，键盘导览不会跳到看不见的行。
    expect(collapsed.every((row) => row.depth <= 1)).toBe(true);
  });
});
