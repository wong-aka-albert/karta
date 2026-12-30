import { describe, expect, it } from "vitest";
import type { BusinessFlowEdge, BusinessFlowNode } from "../api/types";
import { projectVisibleFlowEdges } from "./flowVisibleEdges";

function node(id: string, patch: Partial<BusinessFlowNode> = {}): BusinessFlowNode {
  return {
    id,
    label: id,
    kind: "call_site",
    lane: "domain",
    fn_id: null,
    file: "src/handler.rs",
    line: 1,
    predicate: null,
    http_status: null,
    effects: [],
    is_back_edge: false,
    folded_pure: false,
    dispatch_provenance: null,
    ...patch,
  };
}

function edge(
  src: string,
  dst: string,
  kind = "next",
  patch: Partial<BusinessFlowEdge> = {},
): BusinessFlowEdge {
  return {
    src,
    dst,
    kind,
    label: null,
    is_back_edge: false,
    converges_to: null,
    ...patch,
  };
}

function pairs(edges: ReturnType<typeof projectVisibleFlowEdges>["edges"]): string[] {
  return edges.map((item) => `${item.source}->${item.target}:${item.kind}:${item.label ?? ""}`);
}

describe("隐藏 folded_pure 的主干边收缩", () => {
  it("A → folded_pure_1 → folded_pure_2 → B 穿透桥接为 A → B", () => {
    const nodes = [
      node("A", { kind: "entry" }),
      node("h1", { folded_pure: true }),
      node("h2", { folded_pure: true }),
      node("B", { kind: "normal_exit" }),
    ];
    const edges = [
      edge("A", "h1", "call"),
      edge("h1", "h2", "next"),
      edge("h2", "B", "return"),
    ];
    const projected = projectVisibleFlowEdges(nodes, edges, new Set(["A", "B"]));
    expect(pairs(projected.edges)).toEqual(["A->B:next:"]);
  });

  it("桥接优先保留分支/异常语义，禁自环，隐藏环不会死循环", () => {
    const nodes = [
      node("A"),
      node("h1", { folded_pure: true }),
      node("h2", { folded_pure: true }),
      node("B", { kind: "branch_head" }),
    ];
    const branch = projectVisibleFlowEdges(nodes, [
      edge("A", "h1", "next"),
      edge("h1", "h2", "false"),
      edge("h2", "B", "false"),
    ], new Set(["A", "B"]));
    expect(pairs(branch.edges)).toEqual(["A->B:false:"]);

    const exceptional = projectVisibleFlowEdges(nodes, [
      edge("A", "h1", "next"),
      edge("h1", "B", "exception"),
    ], new Set(["A", "B"]));
    expect(pairs(exceptional.edges)).toEqual(["A->B:exception:"]);

    const cyclic = projectVisibleFlowEdges(nodes, [
      edge("A", "h1", "next"),
      edge("h1", "h2", "next"),
      edge("h2", "h1", "next"),
      edge("h2", "B", "next"),
      edge("h1", "A", "next"),
    ], new Set(["A", "B"]));
    expect(pairs(cyclic.edges)).toEqual(["A->B:next:"]);

    const selfOnly = projectVisibleFlowEdges(nodes, [
      edge("A", "h1", "next"),
      edge("h1", "A", "next"),
    ], new Set(["A", "B"]));
    expect(selfOnly.edges).toEqual([]);
  });

  it("共享 folded_pure 返回摘要按 converges_to 归属调用点，不串接其他调用后继", () => {
    const nodes = [
      node("A"),
      node("C"),
      node("folded", { folded_pure: true }),
      node("A_next"),
      node("C_next"),
    ];
    const edges = [
      edge("A", "folded", "call"),
      edge("C", "folded", "call"),
      edge("folded", "A_next", "return", { converges_to: "A" }),
      edge("folded", "C_next", "return", { converges_to: "C" }),
    ];
    const projected = projectVisibleFlowEdges(nodes, edges, new Set(["A", "C", "A_next", "C_next"]));
    expect(pairs(projected.edges).sort()).toEqual([
      "A->A_next:next:",
      "C->C_next:next:",
    ]);
  });

  it("紧邻同行 ErrorCheck 的纯 CallSite 并入分支卡，分支出边标签保留失败/正常", () => {
    const nodes = [
      node("P"),
      node("call", { label: 'query.usize("max_modules", defaults.max_modules)', line: 107 }),
      node("branch", {
        kind: "branch_head",
        label: 'query.usize("max_modules", defaults.max_modules)?',
        predicate: 'query.usize("max_modules", defaults.max_modules)?',
        line: 107,
      }),
      node("early", { kind: "early_exit", line: 107, http_status: 500 }),
      node("next"),
    ];
    const edges = [
      edge("P", "call", "next"),
      edge("call", "branch", "next"),
      edge("branch", "early", "true", { label: "失败" }),
      edge("branch", "next", "false", { label: "正常" }),
    ];
    const projected = projectVisibleFlowEdges(nodes, edges, new Set(nodes.map((item) => item.id)));
    expect([...projected.collapsedCallSiteIds]).toEqual(["call"]);
    expect(pairs(projected.edges).sort()).toEqual([
      "P->branch:next:",
      "branch->early:true:失败",
      "branch->next:false:正常",
    ]);
  });

  it("同行但有副作用或额外分叉的 CallSite 不折叠", () => {
    const branchNode = node("branch", {
      kind: "branch_head",
      label: "query.usize()?",
      predicate: "query.usize()?",
      line: 9,
    });
    const baseEdges = [
      edge("P", "call", "next"),
      edge("call", "branch", "next"),
      edge("branch", "early", "true"),
      edge("branch", "next", "false"),
    ];
    const visible = new Set(["P", "call", "branch", "early", "next", "other"]);
    const impure = projectVisibleFlowEdges([
      node("P"),
      node("call", { label: "query.usize()", line: 9, effects: [{
        kind: "db_write", resource: "orders", modality: "must", status: "committed",
        tx_escaped: false, transactional_outbox: false, idempotent: false, consistency_risk: null,
      }] }),
      branchNode,
      node("early", { kind: "early_exit", line: 9, http_status: 500 }),
      node("next"),
    ], baseEdges, visible);
    expect(impure.collapsedCallSiteIds.size).toBe(0);

    const forked = projectVisibleFlowEdges([
      node("P"),
      node("call", { label: "query.usize()", line: 9 }),
      branchNode,
      node("early", { kind: "early_exit", line: 9, http_status: 500 }),
      node("next"),
      node("other"),
    ], [...baseEdges, edge("call", "other", "next")], visible);
    expect(forked.collapsedCallSiteIds.size).toBe(0);

    const otherLine = projectVisibleFlowEdges([
      node("P"),
      node("call", { label: "query.usize()", line: 8 }),
      branchNode,
      node("early", { kind: "early_exit", line: 9, http_status: 500 }),
      node("next"),
    ], baseEdges, visible);
    expect(otherLine.collapsedCallSiteIds.size).toBe(0);
  });

  it("GET /api/arch/draft 形状：隐藏 folded_pure + 折叠同行纯 CallSite 后主干单链连通无浮空分支", () => {
    const nodes = [
      node("entry", { kind: "entry" }),
      node("n1", { label: "ArchInitOptions::default()", line: 104 }),
      node("default#folded", { folded_pure: true, line: 49 }),
      node("n2", { label: 'query.flag_or("hide_tests", defaults.hide_tests)', line: 106 }),
      node("flag_or#folded", { folded_pure: true, line: 66 }),
      node("n3", { label: 'query.usize("max_modules", defaults.max_modules)', line: 107 }),
      node("usize#folded", { folded_pure: true, line: 50 }),
      node("n4", {
        kind: "branch_head",
        label: 'query.usize("max_modules", defaults.max_modules)?',
        predicate: 'query.usize("max_modules", defaults.max_modules)?',
        line: 107,
      }),
      node("n5", { kind: "early_exit", line: 107, http_status: 500 }),
      node("n6", { label: 'query.usize("max_rules", defaults.max_rules)', line: 108 }),
      node("n7", {
        kind: "branch_head",
        label: 'query.usize("max_rules", defaults.max_rules)?',
        predicate: 'query.usize("max_rules", defaults.max_rules)?',
        line: 108,
      }),
      node("n8", { kind: "early_exit", line: 108, http_status: 500 }),
      node("n9", { label: "arch_init_draft", line: 110 }),
      node("arch_init#folded", { line: 65 }),
      node("n10", { kind: "opaque_step", line: 113 }),
      node("n11", { line: 111 }),
      node("json#folded", { folded_pure: true, line: 35 }),
      node("n12", { line: 111 }),
      node("exit", { kind: "normal_exit", line: 119 }),
    ];
    const edges = [
      edge("entry", "n1"),
      edge("n1", "default#folded", "call"),
      edge("default#folded", "n2", "return", { converges_to: "n1" }),
      edge("n2", "flag_or#folded", "call"),
      edge("flag_or#folded", "n3", "return", { converges_to: "n2" }),
      edge("n3", "usize#folded", "call"),
      edge("usize#folded", "n4", "return", { converges_to: "n3" }),
      edge("usize#folded", "n7", "return", { converges_to: "n6" }),
      edge("n4", "n5", "true", { label: "失败" }),
      edge("n4", "n6", "false", { label: "正常" }),
      edge("n6", "usize#folded", "call"),
      edge("n7", "n8", "true", { label: "失败" }),
      edge("n7", "n9", "false", { label: "正常" }),
      edge("n9", "arch_init#folded", "call"),
      edge("arch_init#folded", "n10", "return", { converges_to: "n9" }),
      edge("n10", "n11"),
      edge("n11", "json#folded", "call"),
      edge("json#folded", "n12", "return", { converges_to: "n11" }),
      edge("n12", "exit"),
    ];
    const visible = new Set(nodes.filter((item) => !item.folded_pure).map((item) => item.id));
    const projected = projectVisibleFlowEdges(nodes, edges, visible);
    expect([...projected.collapsedCallSiteIds].sort()).toEqual(["n3", "n6"]);
    const adjacency = new Map<string, string[]>();
    for (const item of projected.edges) {
      adjacency.set(item.source, [...(adjacency.get(item.source) ?? []), item.target]);
    }
    const reached = new Set<string>();
    const queue = ["entry"];
    while (queue.length > 0) {
      const current = queue.shift()!;
      if (reached.has(current)) continue;
      reached.add(current);
      queue.push(...(adjacency.get(current) ?? []));
    }
    const expectedReachable = nodes
      .filter((item) => !item.folded_pure && item.id !== "n3" && item.id !== "n6")
      .map((item) => item.id);
    expect([...reached].sort()).toEqual([...expectedReachable].sort());
    // 每个非入口节点都有入边（早退 n5/n8 是分支终点，不是浮空岛）。
    const targets = new Set(projected.edges.map((item) => item.target));
    expect(expectedReachable.filter((id) => id !== "entry").every((id) => targets.has(id))).toBe(true);
    // 共享 usize 摘要不会把 n3 错接到 n6 的后继 n7。
    expect(projected.edges.some((item) => item.source === "n2" && item.target === "n7")).toBe(false);
    expect(projected.edges.find((item) => item.source === "n4" && item.target === "n5")?.label).toBe("失败");
    expect(projected.edges.find((item) => item.source === "n4" && item.target === "n7")?.label).toBe("正常");
  });
});
