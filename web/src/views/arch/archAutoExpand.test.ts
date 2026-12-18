import { describe, expect, it } from "vitest";
import type { ArchNode, ArchitectureView } from "../../api/types";
import { pickAutoExpandGroup } from "./archAutoExpand";

function group(path: string, fileCount: number, overrides: Partial<ArchNode> = {}): ArchNode {
  return {
    id: `group:${path}`,
    label: path.split("/").at(-1) ?? path,
    path,
    kind: "group",
    unit_kind: "package",
    instability: 0,
    expanded: false,
    file_count: fileCount,
    directory_count: 2,
    direct_child_count: 2,
    scope_path: path,
    symbol_count: 0,
    loc: 0,
    scc_id: null,
    topo_layer: 0,
    has_cycle: false,
    in_degree: 0,
    out_degree: 0,
    is_test: false,
    ...overrides,
  };
}

function view(nodes: ArchNode[], isolated: ArchNode[] = []): ArchitectureView {
  return {
    nodes,
    edges: [],
    isolated_groups: isolated,
    expanded_containers: [],
    metrics: { ccd: 0, acd: 0, nccd: 0 },
    scc_attributions: [],
    mfas_edges: [],
  };
}

/** 用一个真文件节点把 nodes.length 撑到目标值，模拟「估算超护栏」。 */
function padding(count: number): ArchNode[] {
  return Array.from({ length: count }, (_, index) => group(`pad${index}`, 0, {
    id: `file:pad${index}.rs`,
    kind: "file",
    path: `pad${index}.rs`,
  }));
}

describe("首屏单根自动展开", () => {
  it("只有一个顶层分组时直接展开它", () => {
    const data = view([...padding(3), group("src", 40), group("scripts", 2)]);
    expect(pickAutoExpandGroup(data, [])).toBe("src");
  });

  it("用户已展开过任意分组就不再自动介入", () => {
    const data = view([group("src", 40)]);
    expect(pickAutoExpandGroup(data, ["crates"])).toBeNull();
  });

  it("多个对等分组（占比不足 80%）时宁可不展开", () => {
    const data = view([group("crates", 60), group("web", 40)]);
    expect(pickAutoExpandGroup(data, [])).toBeNull();
  });

  it("422 个文件但只有 12 个直接子项时仍自动展开（按直接子项数估算）", () => {
    const data = view([...padding(20), group("src", 422, { direct_child_count: 12 })]);
    expect(pickAutoExpandGroup(data, [])).toBe("src");
  });

  it("直接子项过多时放弃自动展开", () => {
    const data = view([...padding(20), group("src", 300, { direct_child_count: 400 })]);
    expect(pickAutoExpandGroup(data, [])).toBeNull();
    // 同一份数据在更宽护栏下就应当展开。
    expect(pickAutoExpandGroup(data, [], 600)).toBe("src");
  });

  it("已经展开的分组与空仓库都不是候选", () => {
    expect(pickAutoExpandGroup(view([group("src", 40, { expanded: true })]), [])).toBeNull();
    expect(pickAutoExpandGroup(view([]), [])).toBeNull();
  });
});