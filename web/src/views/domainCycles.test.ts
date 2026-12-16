import { describe, expect, it } from "vitest";
import { analyzeDomainCycles } from "./domainCycles";

const domains = [{ id: "a" }, { id: "b" }, { id: "c" }, { id: "d" }];

describe("业务域间依赖查环（§1.6：逻辑域查环归业务领域与治理）", () => {
  it("无环 DAG 返回空结果", () => {
    const result = analyzeDomainCycles(domains, [
      { src: "a", dst: "b" },
      { src: "b", dst: "c" },
      { src: "a", dst: "c" },
    ]);
    expect(result.cycles).toEqual([]);
    expect(result.nodeCycle).toEqual({});
    expect(result.edgeCycle).toEqual({});
  });

  it("识别二元环与三元 SCC，并只标记环内边", () => {
    const edges = [
      { src: "a", dst: "b" },
      { src: "b", dst: "a" }, // 环 1：a ↔ b
      { src: "a", dst: "c" }, // 跨环尾边，不属于任何环
      { src: "b", dst: "d" },
      { src: "c", dst: "d" },
      { src: "c", dst: "d" }, // 重复依赖不改变 SCC
    ];
    const result = analyzeDomainCycles(domains, edges);
    expect(result.cycles).toEqual([{ index: 1, nodes: ["a", "b"] }]);
    expect(result.nodeCycle).toEqual({ a: 1, b: 1 });
    expect(result.edgeCycle).toEqual({ 0: 1, 1: 1 });
  });

  it("多组环按最小域 ID 稳定编号，环内节点字典序输出", () => {
    const result = analyzeDomainCycles(
      [{ id: "z" }, { id: "y" }, { id: "b" }, { id: "c" }, { id: "a" }],
      [
        { src: "z", dst: "y" },
        { src: "y", dst: "z" },
        { src: "c", dst: "b" },
        { src: "b", dst: "c" },
        { src: "y", dst: "b" },
      ],
    );
    expect(result.cycles).toEqual([
      { index: 1, nodes: ["b", "c"] },
      { index: 2, nodes: ["y", "z"] },
    ]);
    expect(result.edgeCycle).toEqual({ 0: 2, 1: 2, 2: 1, 3: 1 });
  });

  it("自环算环；缺端点的边不参与、不补边", () => {
    const result = analyzeDomainCycles(domains, [
      { src: "d", dst: "d" },
      { src: "a", dst: "ghost" },
      { src: "ghost", dst: "a" },
    ]);
    expect(result.cycles).toEqual([{ index: 1, nodes: ["d"] }]);
    expect(result.nodeCycle).toEqual({ d: 1 });
    expect(result.edgeCycle).toEqual({ 0: 1 });
  });
});
