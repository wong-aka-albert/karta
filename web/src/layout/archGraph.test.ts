import { describe, expect, it } from "vitest";
import ELK from "elkjs/lib/elk.bundled.js";
import type { ElkNode } from "elkjs/lib/elk-api";
import type { ArchChannelCounts, ArchEdge, ArchNode, ArchitectureView } from "../api/types";
import {
  ARCH_LAYOUT_OPTIONS,
  archEdgeVisual,
  archLayoutOptions,
  architectureLayoutGraph,
  channelBadges,
  multiChannelBadge,
} from "./archGraph";
import { extractElkLayout } from "./routes";
import {
  distanceToRect,
  labelRectAt,
  overlapArea,
  type GeomRect,
} from "./geometry";
import type { LayoutPosition } from "./types";

const NO_CHANNELS: ArchChannelCounts = {
  code: 0,
  type_only: 0,
  manifest: 0,
  http_rpc: 0,
  event: 0,
  shared_table: 0,
};

function channels(overrides: Partial<ArchChannelCounts>): ArchChannelCounts {
  return { ...NO_CHANNELS, ...overrides };
}

/** `file:`/`dir:`/`group:` 前缀后的语义路径。 */
function pathOf(id: string): string {
  return id.replace(/^(file|dir|group):/, "");
}

function node(id: string, kind: ArchNode["kind"], parent?: string): ArchNode {
  const unit = kind === "file" ? "file" : kind === "directory" ? "directory" : "package";
  return {
    id,
    label: id.split("/").pop() ?? id,
    path: pathOf(id),
    kind,
    unit_kind: unit,
    instability: 0,
    ...(parent ? { parent } : {}),
    expanded: kind !== "file",
    file_count: kind === "file" ? 1 : 0,
    directory_count: 0,
    direct_child_count: 0,
    scope_path: kind === "file" ? "" : pathOf(id),
    symbol_count: 0,
    loc: 0,
    scc_id: null,
    topo_layer: 0,
    has_cycle: false,
    in_degree: 0,
    out_degree: 0,
    is_test: false,
  };
}

function edge(
  src: string,
  dst: string,
  overrides: Partial<ArchEdge> = {},
): ArchEdge {
  return {
    src,
    dst,
    ref_count: 1,
    unique_file_pairs: 1,
    raw_ref_count: 1,
    src_file_ratio: 1,
    dst_file_ratio: 1,
    channel_counts: channels({ code: 1 }),
    max_provenance: "static_normalized",
    mfas_break_recommended: false,
    relation_counts: {},
    sample_callsites: [],
    is_feedback_cycle: false,
    is_transitive_redundant: false,
    ...overrides,
  };
}

function flatten(graph: ElkNode): ElkNode[] {
  return [graph, ...(graph.children ?? []).flatMap(flatten)];
}

/** 复合图：A(groups→dir→files) / B / C，含内部边与跨组边。 */
function compositeView(collapsed: boolean): Pick<ArchitectureView, "nodes" | "edges"> {
  const nodes = collapsed
    ? [
      node("group:crates/a", "group"),
      node("group:crates/b", "group"),
      node("group:crates/c", "group"),
    ]
    : [
      node("group:crates/a", "group"),
      node("dir:crates/a/src", "directory", "group:crates/a"),
      node("file:crates/a/src/a1.rs", "file", "dir:crates/a/src"),
      node("file:crates/a/src/a2.rs", "file", "dir:crates/a/src"),
      node("file:crates/a/src/a3.rs", "file", "dir:crates/a/src"),
      node("group:crates/b", "group"),
      node("group:crates/c", "group"),
    ];
  const edges = collapsed
    ? [edge("group:crates/a", "group:crates/b")]
    : [
      edge("file:crates/a/src/a1.rs", "file:crates/a/src/a2.rs", {
        channel_counts: channels({ code: 3, http_rpc: 1 }),
      }),
      edge("file:crates/a/src/a2.rs", "file:crates/a/src/a3.rs"),
      edge("file:crates/a/src/a3.rs", "file:crates/a/src/a1.rs", { is_feedback_cycle: true }),
      edge("file:crates/a/src/a1.rs", "group:crates/b"),
    ];
  return { nodes, edges };
}

/** 把父相对坐标累加为画布绝对矩形。 */
function absoluteRects(positions: Record<string, LayoutPosition>): Record<string, GeomRect> {
  const cache = new Map<string, GeomRect>();
  const resolve = (id: string): GeomRect => {
    const cached = cache.get(id);
    if (cached) return cached;
    const position = positions[id];
    if (!position) throw new Error(`缺少布局位置:${id}`);
    const parent = position.parent ? resolve(position.parent) : undefined;
    const rect: GeomRect = {
      x: position.x + (parent?.x ?? 0),
      y: position.y + (parent?.y ?? 0),
      width: position.width,
      height: position.height,
    };
    cache.set(id, rect);
    return rect;
  };
  return Object.fromEntries(Object.keys(positions).map((id) => [id, resolve(id)]));
}

/** 只比较叶子卡片：容器矩形天然包含子节点，不能参与「互不重叠」。 */
function leafIds(graph: ElkNode): string[] {
  const leaves: string[] = [];
  const walk = (current: ElkNode) => {
    const children = current.children ?? [];
    if (children.length === 0 && current.id !== "root") leaves.push(current.id);
    for (const child of children) walk(child);
  };
  walk(graph);
  return leaves;
}

describe("架构复合图 ELK：ROOT 边坐标 + PARENT 形状坐标", () => {
  it("真实布局成功，形状保持父相对坐标、边为绝对坐标（容器原点不重复叠加）", async () => {
    const graph = architectureLayoutGraph(compositeView(false));
    const laidOut = await new ELK().layout(graph, { layoutOptions: ARCH_LAYOUT_OPTIONS });
    const extracted = extractElkLayout(laidOut);

    // 子节点仍在父容器内（PARENT 语义）。
    expect(extracted.positions["file:crates/a/src/a1.rs"]).toMatchObject({ parent: "dir:crates/a/src" });
    expect(extracted.positions["dir:crates/a/src"]).toMatchObject({ parent: "group:crates/a" });

    // ROOT 模式下 ELK 不再给边标注 container：extractElkLayout 因此不会二次偏移。
    const collectContainers = (current: ElkNode): Array<string | undefined> =>
      [
        ...(current.edges ?? []).map((item) => item.container),
        ...(current.children ?? []).flatMap(collectContainers),
      ];
    expect(collectContainers(laidOut).every((container) => container === undefined)).toBe(true);

    // 跨组边的起点落在 a1 的绝对坐标附近，而不是容器内的相对坐标。
    const rects = absoluteRects(extracted.positions);
    const crossRoute = extracted.edges.e3;
    expect(crossRoute).toBeDefined();
    expect(crossRoute!.points[0]!.y).toBeGreaterThan(rects["file:crates/a/src/a1.rs"]!.y);

    // 对照：默认选项（不带 ROOT）会让边带上 container，extractElkLayout 依赖这一点做偏移。
    const defaultLayout = await new ELK().layout(architectureLayoutGraph(compositeView(false)), {
      layoutOptions: archLayoutOptions("DOWN"),
    });
    const withDefaults = { ...archLayoutOptions("DOWN") };
    delete withDefaults["org.eclipse.elk.json.edgeCoords"];
    delete withDefaults["org.eclipse.elk.json.shapeCoords"];
    const parentCoords = await new ELK().layout(architectureLayoutGraph(compositeView(false)), {
      layoutOptions: withDefaults,
    });
    const nestedContainers = (current: ElkNode): Array<string | undefined> => [
      ...(current.edges ?? []).map((item) => item.container),
      ...(current.children ?? []).flatMap(nestedContainers),
    ];
    expect(nestedContainers(parentCoords).some((container) => container !== undefined)).toBe(true);
    expect(defaultLayout.id).toBe("root");
  });

  it("绝不开启 considerModelOrder：0.11.1 在嵌套复合图上会直接抛错", async () => {
    for (const key of Object.keys(ARCH_LAYOUT_OPTIONS)) {
      expect(key).not.toContain("considerModelOrder");
      expect(key).not.toContain("forceNodeModelOrder");
    }
    // 同一份选项能在嵌套复合图上稳定跑通（若有人打开上述选项，这里会失败）。
    const graph = architectureLayoutGraph(compositeView(false));
    const laidOut = await new ELK().layout(graph, { layoutOptions: ARCH_LAYOUT_OPTIONS });
    expect(flatten(laidOut).length).toBeGreaterThan(5);
  });
});

describe("架构复合图几何回归：无重叠 / 正交端点 < 1px / 兄弟相对序", () => {
  it("叶子卡片两两重叠面积为 0（展开与折叠两种输入）", async () => {
    for (const collapsed of [false, true]) {
      const graph = architectureLayoutGraph(compositeView(collapsed));
      const laidOut = await new ELK().layout(graph, { layoutOptions: ARCH_LAYOUT_OPTIONS });
      const rects = absoluteRects(extractElkLayout(laidOut).positions);
      const leaves = leafIds(graph);
      expect(leaves.length).toBeGreaterThanOrEqual(3);
      for (let left = 0; left < leaves.length; left += 1) {
        for (let right = left + 1; right < leaves.length; right += 1) {
          expect(overlapArea(rects[leaves[left]!]!, rects[leaves[right]!]!)).toBe(0);
        }
      }
    }
  });

  it("节点标签互不重叠，也不压到别的卡片（近似标签盒）", async () => {
    const graph = architectureLayoutGraph(compositeView(false));
    const laidOut = await new ELK().layout(graph, { layoutOptions: ARCH_LAYOUT_OPTIONS });
    const rects = absoluteRects(extractElkLayout(laidOut).positions);
    const leaves = leafIds(graph);
    // 卡片标题在卡片左上角：用 12px 字号估一个盒子（真实测量只有浏览器能做）。
    const labels = leaves.map((id) => ({
      id,
      rect: labelRectAt({ x: rects[id]!.x + 12, y: rects[id]!.y + 18 }, id.split("/").pop() ?? id, 12),
    }));
    for (let left = 0; left < labels.length; left += 1) {
      for (let right = left + 1; right < labels.length; right += 1) {
        expect(overlapArea(labels[left]!.rect, labels[right]!.rect)).toBe(0);
      }
      for (const id of leaves) {
        if (id === labels[left]!.id) continue;
        expect(overlapArea(labels[left]!.rect, rects[id]!)).toBe(0);
      }
    }
  });

  it("边标签（50% 弧长锚点）不压叶子卡片，且标签之间不重叠", async () => {
    const graph = architectureLayoutGraph(compositeView(false));
    const laidOut = await new ELK().layout(graph, { layoutOptions: ARCH_LAYOUT_OPTIONS });
    const extracted = extractElkLayout(laidOut);
    const rects = absoluteRects(extracted.positions);
    const leaves = leafIds(graph);
    const view = compositeView(false);
    const labels = Object.entries(extracted.edges).map(([id, route]) => {
      const index = Number(id.replace(/^e/, ""));
      const visual = archEdgeVisual(view.edges[index]!);
      return labelRectAt(route.labelPos, visual.label, 11);
    });
    for (const label of labels) {
      for (const id of leaves) {
        expect(overlapArea(label, rects[id]!)).toBe(0);
      }
    }
    for (let left = 0; left < labels.length; left += 1) {
      for (let right = left + 1; right < labels.length; right += 1) {
        expect(overlapArea(labels[left]!, labels[right]!)).toBe(0);
      }
    }
  });

  it("每条正交边的起点/终点都贴在源/目标卡片边框 1px 以内", async () => {
    const graph = architectureLayoutGraph(compositeView(false));
    const laidOut = await new ELK().layout(graph, { layoutOptions: ARCH_LAYOUT_OPTIONS });
    const extracted = extractElkLayout(laidOut);
    const rects = absoluteRects(extracted.positions);
    const view = compositeView(false);
    for (const [id, route] of Object.entries(extracted.edges)) {
      const index = Number(id.replace(/^e/, ""));
      const spec = view.edges[index]!;
      const source = rects[spec.src]!;
      const target = rects[spec.dst]!;
      const start = route.points[0]!;
      const end = route.points.at(-1)!;
      expect(distanceToRect(source, start)).toBeLessThan(1);
      expect(distanceToRect(target, end)).toBeLessThan(1);
    }
  });

  it("展开一个容器后，未受影响兄弟的相对顺序保持不变", async () => {
    const collapsed = await new ELK().layout(architectureLayoutGraph(compositeView(true)), {
      layoutOptions: ARCH_LAYOUT_OPTIONS,
    });
    const expanded = await new ELK().layout(architectureLayoutGraph(compositeView(false)), {
      layoutOptions: ARCH_LAYOUT_OPTIONS,
    });
    const order = (layout: ElkNode): string[] =>
      [...(layout.children ?? [])]
        .sort((left, right) => (left.x ?? 0) - (right.x ?? 0))
        .map((item) => item.id);
    expect(order(collapsed)).toEqual(order(expanded));
  });
});

describe("架构边视觉（v1：通道 / 精度 / MFAS）", () => {
  it("高置信源码边是实线，标签只给折叠后的文件对数", () => {
    const visual = archEdgeVisual(edge("a", "b", { unique_file_pairs: 12, channel_counts: channels({ code: 12 }) }));
    expect(visual.label).toBe("×12");
    expect(visual.solid).toBe(true);
    expect(visual.strokeDasharray).toBeUndefined();
    expect(visual.stroke).toBe("var(--edge-default)");
    expect(visual.channelBadges.map((badge) => badge.key)).toEqual(["code"]);
  });

  it("HTTP 运行时通道画虚线 + HTTP 语义色，并挂多通道微徽章", () => {
    const visual = archEdgeVisual(edge("a", "b", {
      unique_file_pairs: 4,
      channel_counts: channels({ code: 3, http_rpc: 16 }),
      max_provenance: "exact_compiler",
    }));
    expect(visual.label).toBe("×4 代码·HTTP");
    expect(visual.solid).toBe(false);
    expect(visual.strokeDasharray).toBe("6 4");
    expect(visual.stroke).toBe("var(--accent)");
    expect(visual.labelClass).toBe("edge-http");
    expect(visual.channelBadges.map((badge) => [badge.key, badge.count])).toEqual([
      ["code", 3],
      ["http_rpc", 16],
    ]);
  });

  it("纯表通道用 FK 语义色；事件通道同样算运行时虚线", () => {
    const table = archEdgeVisual(edge("a", "b", {
      channel_counts: channels({ shared_table: 2 }),
    }));
    expect(table.stroke).toBe("var(--data-fk)");
    expect(table.labelClass).toBe("edge-table");
    expect(table.label).toBe("×1");

    const event = archEdgeVisual(edge("a", "b", {
      channel_counts: channels({ event: 5, shared_table: 1 }),
    }));
    expect(event.stroke).toBe("var(--accent)");
    expect(event.label).toBe("×1 事件·表");
  });

  it("清单依赖走清单语义色；只有类型通道仍是虚线", () => {
    const manifest = archEdgeVisual(edge("a", "b", { channel_counts: channels({ manifest: 2 }) }));
    expect(manifest.solid).toBe(true);
    expect(manifest.stroke).toBe("var(--sem-manifest)");
    expect(manifest.labelClass).toBe("edge-manifest");

    const typeOnly = archEdgeVisual(edge("a", "b", { channel_counts: channels({ type_only: 3 }) }));
    // 仅类型通道属于高置信（static_normalized）但没有运行时通道：实线等宽，靠徽章说明来源。
    expect(typeOnly.solid).toBe(true);
    expect(typeOnly.channelBadges[0]?.label).toBe("类型");
  });

  it("启发式精度画虚线（不把猜测画成事实）", () => {
    const visual = archEdgeVisual(edge("a", "b", { max_provenance: "heuristic_ast" }));
    expect(visual.solid).toBe(false);
    expect(visual.strokeDasharray).toBe("6 4");
    expect(visual.className).toContain("heuristic-edge");
    expect(visual.labelClass).toBe("edge-heuristic");
  });

  it("MFAS 拆环建议优先：橙色虚线 + 剪刀；循环回边用红虚线 ↺", () => {
    const mfas = archEdgeVisual(edge("a", "b", {
      unique_file_pairs: 3,
      mfas_break_recommended: true,
      is_feedback_cycle: true,
      channel_counts: channels({ code: 3 }),
    }));
    expect(mfas.label).toBe("✂ ×3");
    expect(mfas.stroke).toBe("var(--mfas-break)");
    expect(mfas.strokeDasharray).toBe("8 4");
    expect(mfas.mfas).toBe(true);
    expect(mfas.labelClass).toBe("edge-mfas");

    const cycle = archEdgeVisual(edge("a", "b", {
      unique_file_pairs: 2,
      is_feedback_cycle: true,
      channel_counts: channels({ code: 2 }),
    }));
    expect(cycle.label).toBe("↺ ×2");
    expect(cycle.stroke).toBe("var(--sem-risk)");
    expect(cycle.strokeDasharray).toBe("7 5");
    expect(cycle.mfas).toBe(false);
  });

  it("通道徽章按固定顺序，单通道不出微徽章", () => {
    const counts = channels({ shared_table: 1, code: 2, manifest: 1, type_only: 1, event: 1, http_rpc: 1 });
    expect(channelBadges(counts).map((badge) => badge.label)).toEqual([
      "代码", "类型", "清单", "HTTP", "事件", "表",
    ]);
    expect(multiChannelBadge(channels({ code: 4 }))).toBe("");
    expect(multiChannelBadge(channels({ code: 4, event: 1 }))).toBe("代码·事件");
  });
});