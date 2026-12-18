import { describe, expect, it } from "vitest";
import type { PathEdge } from "../../api/types";
import type { InspectorNode } from "../../shared/ui";
import {
  MAX_REFERENCES_PER_SIDE,
  canImpactNode,
  canImpactTargetId,
  canQuerySymbolContext,
  isExecutableSymbol,
  splitNodeReferences,
} from "./inspectorContext";

function node(id: string, kind = "function"): InspectorNode {
  return { id, label: id, kind, file: "src/lib.rs", line: 1, end_line: 2 };
}

function link(overrides: Partial<PathEdge> & Pick<PathEdge, "src" | "dst">): PathEdge {
  const base: PathEdge = { src: "a.rs::caller", dst: "b.rs::callee", relation: "calls", confidence: "EXTRACTED", file: "src/lib.rs", line: 1 };
  return { ...base, ...overrides };
}

describe("影响面震源资格", () => {
  it("虚拟容器 / 合成路径 / 非图节点 ID 绝不送进 /api/impact", () => {
    for (const id of [
      "group:crates", "dir:src/views", "cluster:c1", "module:core", "pipeline:flow", "client:fetch",
      "lane:domain", "domain:orders", "ribbon:r1", "alignment:r2", "dock:d1", "unmapped",
      "#7", "crates/a.rs::run#n17", "", "  ",
    ]) {
      expect(canImpactTargetId(id), id).toBe(false);
    }
    expect(canImpactTargetId("crates/karta-core/src/view/arch.rs::architecture_view")).toBe(true);
    expect(canImpactTargetId("table:orders")).toBe(true);
  });

  it("节点 kind 是分组/目录/域/模块/聚类时禁用影响面，其余真实符号/表/文件可用", () => {
    for (const kind of ["group", "directory", "domain", "module", "cluster"]) {
      expect(canImpactNode(node("crates/a.rs::real", kind)), kind).toBe(false);
    }
    expect(canImpactNode(node("crates/a.rs::run", "function"))).toBe(true);
    expect(canImpactNode(node("table:orders", "db_table"))).toBe(true);
    expect(canImpactNode(node("group:crates", "function"))).toBe(false);
  });
});

describe("检视器派生判据", () => {
  it("容器、虚拟分组与合成 ICFG 节点不查询符号上下文", () => {
    expect(canQuerySymbolContext(node("group:src"))).toBe(false);
    expect(canQuerySymbolContext(node("dir:src/views"))).toBe(false);
    expect(canQuerySymbolContext(node("cluster:c1"))).toBe(false);
    expect(canQuerySymbolContext(node("module:core"))).toBe(false);
    expect(canQuerySymbolContext(node("lane:domain"))).toBe(false);
    expect(canQuerySymbolContext(node("pipeline:endpoint:http:GET:/api/export:RouteMatch"))).toBe(false);
    expect(canQuerySymbolContext(node("client:post:endpoint:http:GET:/api/export:fetch:0"))).toBe(false);
    expect(canQuerySymbolContext(node("domain:orders"))).toBe(false);
    expect(canQuerySymbolContext(node("ribbon:r1"))).toBe(false);
    expect(canQuerySymbolContext(node("alignment:file:web/src/App.tsx"))).toBe(false);
    expect(canQuerySymbolContext(node("dock:shared_kernel"))).toBe(false);
    expect(canQuerySymbolContext(node("crates/karta-cli/src/flow_cmd.rs::run#n17"))).toBe(false);
    expect(canQuerySymbolContext(node("crates/karta-viz-server/src/api.rs::Bridge::api#entry"))).toBe(false);
    expect(canQuerySymbolContext(node("unmapped"))).toBe(false);
    expect(canQuerySymbolContext(node("src/lib.rs::run"))).toBe(true);
    expect(canQuerySymbolContext(node("endpoint:http:GET:/api/export", "api_endpoint"))).toBe(true);
  });

  it("只有函数与方法可以追踪执行流", () => {
    expect(isExecutableSymbol("function")).toBe(true);
    expect(isExecutableSymbol("method")).toBe(true);
    expect(isExecutableSymbol("struct")).toBe(false);
    expect(isExecutableSymbol("file")).toBe(false);
  });

  it("按方向切分上下游并稳定排序：非测试 > 关系 > 文件 > 行号", () => {
    const self = "src/a.rs::run";
    const edges: PathEdge[] = [
      link({ src: self, dst: "src/z.rs::callee", file: "src/z.rs", line: 9 }),
      link({ src: self, dst: "tests/a_test.rs::callee", file: "tests/a_test.rs", line: 2 }),
      link({ src: self, dst: "src/b.rs::callee", relation: "imports", file: "src/b.rs", line: 5 }),
      link({ src: "src/c.rs::caller", dst: self, file: "src/c.rs", line: 7 }),
      link({ src: "src/d.rs::caller", dst: self, file: "src/d.rs", line: 3 }),
      link({ src: "x.rs::other", dst: "y.rs::other", file: "x.rs", line: 1 }),
    ];

    const { inbound, outbound } = splitNodeReferences(self, edges);
    // 上游：非测试文件按文件字典序，c 在 d 之前。
    expect(inbound.map((edge) => edge.src)).toEqual(["src/c.rs::caller", "src/d.rs::caller"]);
    // 下游：非测试文件优先；同为非测试时按关系中文名码位「导入」<「调用」，
    // 测试文件无论行号多小都排最后。
    expect(outbound.map((edge) => edge.dst)).toEqual([
      "src/b.rs::callee",
      "src/z.rs::callee",
      "tests/a_test.rs::callee",
    ]);
  });

  it("每个方向最多保留固定条数，避免侧栏被几千条引用刷屏", () => {
    const self = "src/a.rs::run";
    const edges = Array.from({ length: MAX_REFERENCES_PER_SIDE + 12 }, (_, index) =>
      link({ src: `src/f${index}.rs::caller`, dst: self, file: `src/f${index}.rs`, line: index + 1 }));
    const { inbound } = splitNodeReferences(self, edges);
    expect(inbound).toHaveLength(MAX_REFERENCES_PER_SIDE);
  });
});