import { describe, expect, it } from "vitest";
import type { ArchNode } from "../api/types";
import {
  HARD_NODE_BUDGET,
  SOFT_NODE_BUDGET,
  assessExpansion,
  collapseWithDescendants,
  projectedExpandedCount,
} from "./expansion";

/** 一个 422 文件、但只有 15 个直接子项的大目录。 */
function container(overrides: Partial<ArchNode> = {}): ArchNode {
  return {
    id: "group:src",
    label: "src",
    path: "src",
    kind: "group",
    unit_kind: "package",
    instability: 0,
    expanded: false,
    file_count: 422,
    directory_count: 15,
    direct_child_count: 15,
    scope_path: "src",
    symbol_count: 320,
    loc: 42_000,
    scc_id: null,
    topo_layer: 0,
    has_cycle: false,
    in_degree: 0,
    out_degree: 0,
    is_test: false,
    ...overrides,
  };
}

describe("逐级展开的柔性护栏", () => {
  it("按直接子项数估算：422 个文件但只有 15 个直接子项时直接放行", () => {
    expect(projectedExpandedCount(100, container())).toBe(115);
    expect(assessExpansion(100, container())).toEqual({ status: "allow", projected: 115 });
  });

  it("250 以下放行，250–1199 只提示但允许强制展开", () => {
    const node = container({ direct_child_count: 150 });
    expect(assessExpansion(99, node)).toEqual({ status: "allow", projected: 249 });
    expect(assessExpansion(100, node)).toEqual({ status: "warn", projected: 250 });
    expect(assessExpansion(1_000, node)).toEqual({ status: "warn", projected: 1_150 });
  });

  it("硬护栏 1,200 起直接拦停", () => {
    const empty = container({ direct_child_count: 0 });
    expect(assessExpansion(HARD_NODE_BUDGET - 1, empty)).toEqual({
      status: "warn",
      projected: HARD_NODE_BUDGET - 1,
    });
    expect(assessExpansion(HARD_NODE_BUDGET, empty).status).toBe("block");
    expect(assessExpansion(1_100, container({ direct_child_count: 150 })).status).toBe("block");
    expect(SOFT_NODE_BUDGET).toBe(250);
    expect(HARD_NODE_BUDGET).toBe(1_200);
  });

  it("收起容器时级联剔除后代目录，避免孤立路径残留在 URL 里", () => {
    expect(collapseWithDescendants(["src", "src/api", "src/b", "crates/core"], "src"))
      .toEqual(["crates/core"]);
    expect(collapseWithDescendants(["src/api", "src/api/v2"], "src/api")).toEqual([]);
    // 前缀相同的兄弟目录不能被误删。
    expect(collapseWithDescendants(["src", "srcx"], "src")).toEqual(["srcx"]);
  });
});