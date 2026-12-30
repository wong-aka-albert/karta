import { describe, expect, it } from "vitest";
import type { ElkNode } from "elkjs/lib/elk-api";
import { layoutInputKey } from "./useElkLayout";

describe("useElkLayout 结构布局身份", () => {
  it("等价的新建图/选项对象复用同一布局身份，不因父级重渲染重新布局", () => {
    const options = { "elk.direction": "DOWN", "elk.spacing.nodeNodeBetweenLayers": "84" };
    const makeGraph = (): ElkNode => ({
      id: "flow-entry:test",
      children: [
        { id: "a", width: 268, height: 92 },
        { id: "b", width: 268, height: 92 },
      ],
      edges: [{ id: "e1", sources: ["a"], targets: ["b"] }],
    });
    const first = layoutInputKey(makeGraph(), { ...options });
    const recreated = layoutInputKey(makeGraph(), { ...options });
    expect(first).not.toBeNull();
    expect(recreated).toBe(first);
    expect(layoutInputKey(null, options)).toBeNull();
  });

  it("真实拓扑、尺寸、边或布局选项变化时身份必须变化", () => {
    const options = { "elk.direction": "DOWN" };
    const base: ElkNode = { id: "g", children: [{ id: "a", width: 100, height: 40 }], edges: [] };
    const key = layoutInputKey(base, options);
    expect(layoutInputKey({ ...base, children: [{ id: "a", width: 120, height: 40 }] }, options)).not.toBe(key);
    expect(layoutInputKey({ ...base, edges: [{ id: "loop", sources: ["a"], targets: ["a"] }] }, options)).not.toBe(key);
    expect(layoutInputKey(base, { "elk.direction": "RIGHT" })).not.toBe(key);
    const withChild = { ...base, children: [...(base.children ?? []), { id: "b", width: 100, height: 40 }] };
    expect(layoutInputKey(withChild, options)).not.toBe(key);
  });
});
