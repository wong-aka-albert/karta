import { describe, expect, it } from "vitest";
import type { TreemapNode } from "../../api/types";
import { findDirAncestors, hitTest, layoutTreemap, metricColor } from "./treemapLayout";

function file(path: string, loc: number): TreemapNode {
  return {
    id: `file:${path}`,
    label: path.split("/").pop() ?? path,
    path,
    kind: "file",
    children: [],
    loc,
    symbol_count: 0,
    cross_coupling: 0,
    unresolved_count: 0,
    isolated_symbol_count: 0,
    file: path,
  };
}

describe("Canvas Treemap squarify", () => {
  it("同层面积严格按 LOC 比例分配", () => {
    const nodes = [file("a.rs", 1), file("b.rs", 2), file("c.rs", 3), file("d.rs", 4)];
    const layout = layoutTreemap(nodes, { x: 0, y: 0, width: 1_000, height: 500 }, "loc");
    const totalArea = 1_000 * 500;
    for (const item of layout) {
      expect(item.width * item.height).toBeCloseTo(totalArea * item.node.loc / 10, 3);
    }
  });

  it("1000 节点无 NaN、无越界且无文件遗漏", () => {
    const nodes = Array.from({ length: 1_000 }, (_, index) => file(`src/f${index}.rs`, index + 1));
    const layout = layoutTreemap(nodes, { x: 0, y: 0, width: 1_280, height: 800 }, "loc");
    expect(layout).toHaveLength(1_000);
    for (const item of layout) {
      expect(Number.isFinite(item.x + item.y + item.width + item.height)).toBe(true);
      expect(item.width).toBeGreaterThanOrEqual(0);
      expect(item.height).toBeGreaterThanOrEqual(0);
      expect(item.x).toBeGreaterThanOrEqual(-0.001);
      expect(item.y).toBeGreaterThanOrEqual(-0.001);
      expect(item.x + item.width).toBeLessThanOrEqual(1_280.01);
      expect(item.y + item.height).toBeLessThanOrEqual(800.01);
    }
  });

  it("5000 文件布局与命中检测低于 30ms", () => {
    const nodes = Array.from({ length: 5_000 }, (_, index) => file(`src/f${index}.rs`, index + 1));
    const started = performance.now();
    const layout = layoutTreemap(nodes, { x: 0, y: 0, width: 1_280, height: 800 }, "loc");
    const hit = hitTest(layout, 640, 400);
    const elapsed = performance.now() - started;
    expect(layout).toHaveLength(5_000);
    expect(hit).not.toBeNull();
    expect(elapsed).toBeLessThan(30);
  });

  it("命中测试选择最深层文件，色阶为连续 RGB", () => {
    const child = file("src/a.rs", 4);
    const directory: TreemapNode = {
      id: "dir:src",
      label: "src",
      path: "src",
      kind: "directory",
      children: [child],
      loc: 4,
      symbol_count: 0,
      cross_coupling: 0,
      unresolved_count: 0,
      isolated_symbol_count: 0,
    };
    const layout = layoutTreemap([directory], { x: 0, y: 0, width: 200, height: 100 }, "loc");
    expect(hitTest(layout, 20, 50)?.node.id).toBe(child.id);
    expect(metricColor(1, 10)).toMatch(/^rgb\(/);
    expect(metricColor(1, 10)).not.toBe(metricColor(9, 10));
  });

  it("目录祖先链查询支持多层目录与折叠目录", () => {
    const leaf = file("crates/karta-mcp/src/tools.rs", 20);
    const collapsedSrc: TreemapNode = {
      id: "dir:crates/karta-mcp/src",
      label: "karta-mcp/src",
      path: "crates/karta-mcp/src",
      kind: "directory",
      children: [leaf],
      loc: 20,
      symbol_count: 2,
      cross_coupling: 0,
      unresolved_count: 0,
      isolated_symbol_count: 0,
    };
    const cratesDir: TreemapNode = {
      id: "dir:crates",
      label: "crates",
      path: "crates",
      kind: "directory",
      children: [collapsedSrc],
      loc: 20,
      symbol_count: 2,
      cross_coupling: 0,
      unresolved_count: 0,
      isolated_symbol_count: 0,
    };
    expect(findDirAncestors([cratesDir], "crates/karta-mcp/src").map((n) => n.path)).toEqual([
      "crates",
      "crates/karta-mcp/src",
    ]);
    expect(findDirAncestors([cratesDir], "crates").map((n) => n.path)).toEqual(["crates"]);
    expect(findDirAncestors([cratesDir], "missing/dir")).toEqual([]);
  });
});

/** Phase 2 双视角 Treemap：域色板确定性与修订数面积口径。 */
describe("双视角 Treemap 口径", () => {
  it("同一逻辑域永远同色，未归属走中性灰", async () => {
    const { domainColor, hashDomainId } = await import("./treemapLayout");
    expect(domainColor("order", "light")).toBe(domainColor("order", "light"));
    expect(domainColor(null, "light")).not.toBe(domainColor("order", "light"));
    expect(domainColor("order", "dark")).not.toBe(domainColor("order", "light"));
    expect(hashDomainId("order")).toBe(hashDomainId("order"));
  });

  it("同一快照内域色互不相同，且与域名枚举顺序无关", async () => {
    const { domainColorMap } = await import("./treemapLayout");
    const domains = ["order", "billing", "inventory", "payment", "shared_kernel", "infra", null];
    const forward = domainColorMap(domains, "light");
    const backward = domainColorMap([...domains].reverse(), "light");
    expect([...forward.entries()].sort()).toEqual([...backward.entries()].sort());
    const values = [...forward.values()];
    expect(new Set(values).size).toBe(values.length);
    // 未归属（空串键）固定中性灰，不参与业务域色板轮转。
    expect(forward.get("")).not.toBe(forward.get("order"));
    expect(forward.get("")).not.toBe(forward.get("billing"));
  });

  it("revision_count 可作为面积口径；缺失字段按 0 计，不产生 NaN", async () => {
    const { metricValue } = await import("./treemapLayout");
    const withRevisions: TreemapNode = { ...file("a.rs", 10), revision_count: 7 };
    const without: TreemapNode = file("b.rs", 10);
    expect(metricValue(withRevisions, "revision_count")).toBe(7);
    expect(metricValue(without, "revision_count")).toBe(0);
    const layout = layoutTreemap(
      [withRevisions, without],
      { x: 0, y: 0, width: 100, height: 100 },
      "revision_count",
    );
    // 0 修订的文件不占面积（squarify 丢弃零面积块），但仍可从文件下拉里选中。
    expect(layout).toHaveLength(1);
    expect(layout[0]!.node.file).toBe("a.rs");
    for (const item of layout) {
      expect(Number.isFinite(item.x + item.y + item.width + item.height)).toBe(true);
    }
  });
});
