import { describe, expect, it } from "vitest";
import ELK from "elkjs/lib/elk.bundled.js";
import type { ElkNode } from "elkjs/lib/elk-api";
import type { ContributingCallSite, ContributingView, Relation } from "../api/types";
import {
  LOCAL_TOPOLOGY_OPTIONS,
  buildLocalTopology,
  localTopologyGraph,
} from "./dsmLocalGraph";

function site(
  file: string,
  line: number,
  relation: Relation = "calls",
  edgeId = 1,
): ContributingCallSite {
  return {
    edge_id: edgeId,
    src: `${file}::a`,
    dst: "b::c",
    relation,
    confidence: "EXTRACTED",
    file,
    line,
    scope: "production",
    provenance: "static_normalized",
  };
}

function view(overrides: Partial<ContributingView> = {}): ContributingView {
  return {
    src: "group:core",
    dst: "group:web",
    total: 3,
    truncated: false,
    links: [],
    packages: [
      {
        id: "core→web",
        src_package: "core",
        dst_package: "web",
        file_pairs: [
          {
            src_file: "core/a.rs",
            dst_file: "web/b.ts",
            callsites: [site("core/a.rs", 10), site("web/b.ts", 4)],
          },
          {
            src_file: "web/b.ts",
            dst_file: "core/a.rs",
            callsites: [site("web/b.ts", 9, "imports", 2)],
          },
        ],
      },
      {
        id: "core→cli",
        src_package: "core",
        dst_package: "cli",
        file_pairs: [
          { src_file: "core/c.rs", dst_file: "cli/main.rs", callsites: [site("core/c.rs", 3)] },
        ],
      },
    ],
    ...overrides,
  };
}

describe("DSM 局部拓扑：证据树 → 文件对子图", () => {
  it("节点=去重文件，边=文件对（权重=调用点），双向文件对标记局部循环", () => {
    const topology = buildLocalTopology(view());
    expect(topology.truncated).toBe(false);
    expect(topology.nodes.map((node) => node.id).sort()).toEqual([
      "cli/main.rs", "core/a.rs", "core/c.rs", "web/b.ts",
    ]);
    expect(topology.edges).toHaveLength(3);
    expect(topology.edges.map((edge) => [edge.source, edge.target, edge.count, edge.reciprocal])).toEqual([
      ["core/a.rs", "web/b.ts", 2, true],
      ["core/c.rs", "cli/main.rs", 1, false],
      ["web/b.ts", "core/a.rs", 1, true],
    ]);
    expect(topology.edges[0]!.label).toBe("×2");
    const a = topology.nodes.find((node) => node.id === "core/a.rs")!;
    expect(a).toMatchObject({ callsites: 3, reciprocal: true });
    expect(a.firstEvidence).toEqual({ file: "core/a.rs", line: 10 });
    const main = topology.nodes.find((node) => node.id === "cli/main.rs")!;
    expect(main.reciprocal).toBe(false);
  });

  it("缺文件位置的调用点不产生可跳转证据，但仍计入权重", () => {
    const topology = buildLocalTopology(view({
      packages: [{
        id: "pkg",
        src_package: "core",
        dst_package: "web",
        file_pairs: [{
          src_file: "core/a.rs",
          dst_file: "web/b.ts",
          callsites: [
            { ...site("core/a.rs", 1), file: null },
            site("core/a.rs", 7, "calls", 3),
          ],
        }],
      }],
    }));
    const a = topology.nodes.find((node) => node.id === "core/a.rs")!;
    expect(a.callsites).toBe(2);
    // 第一条有位置的调用点才是跳转目标，null 位置不会写成 "null:1"。
    expect(a.firstEvidence).toEqual({ file: "core/a.rs", line: 7 });
  });

  it("超过节点预算时按调用点降序保留，并显式标记 truncated", () => {
    const topology = buildLocalTopology(view(), 2);
    expect(topology.truncated).toBe(true);
    expect(topology.nodes).toHaveLength(2);
    // 只保留调用点最多的 core/a.rs（3 次）与其大权重伙伴 web/b.ts。
    expect(topology.nodes.map((node) => node.id).sort()).toEqual(["core/a.rs", "web/b.ts"]);
    expect(topology.edges).toHaveLength(2);
  });

  it("空证据给出空子图（不抛错，UI 显示空状态）", () => {
    const topology = buildLocalTopology(view({ packages: [] }));
    expect(topology).toEqual({ nodes: [], edges: [], truncated: false });
    const graph = localTopologyGraph(topology);
    expect(graph.children).toEqual([]);
    expect(graph.edges).toEqual([]);
  });
});

describe("局部拓扑 ELK：LR 分层 + ROOT 边坐标", () => {
  it("ELK 输入节点/边与拓扑一致，选项不含 considerModelOrder 且导出绝对边坐标", () => {
    const topology = buildLocalTopology(view());
    const graph = localTopologyGraph(topology);
    expect(graph.children?.map((child) => child.id)).toEqual(topology.nodes.map((node) => node.id));
    expect(graph.edges?.map((edge) => [edge.sources[0], edge.targets[0]])).toEqual(
      topology.edges.map((edge) => [edge.source, edge.target]),
    );
    expect(LOCAL_TOPOLOGY_OPTIONS["org.eclipse.elk.json.edgeCoords"]).toBe("ROOT");
    expect(LOCAL_TOPOLOGY_OPTIONS["org.eclipse.elk.json.shapeCoords"]).toBe("PARENT");
    for (const key of Object.keys(LOCAL_TOPOLOGY_OPTIONS)) {
      expect(key).not.toContain("considerModelOrder");
    }
  });

  it("真实布局能跑通，文件卡片互不重叠、边坐标是画布绝对坐标", async () => {
    const topology = buildLocalTopology(view());
    const graph = localTopologyGraph(topology);
    const laidOut: ElkNode = await new ELK().layout(graph, { layoutOptions: LOCAL_TOPOLOGY_OPTIONS });
    const boxes = (laidOut.children ?? []).map((child) => ({
      id: child.id,
      x: child.x ?? 0,
      y: child.y ?? 0,
      width: child.width ?? 0,
      height: child.height ?? 0,
    }));
    expect(boxes).toHaveLength(4);
    for (let left = 0; left < boxes.length; left += 1) {
      for (let right = left + 1; right < boxes.length; right += 1) {
        const a = boxes[left]!;
        const b = boxes[right]!;
        const overlapWidth = Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x);
        const overlapHeight = Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y);
        expect(Math.max(0, overlapWidth) * Math.max(0, overlapHeight), `${a.id}×${b.id}`).toBe(0);
      }
    }
    // ROOT 模式：局部图是平铺的，边不再携带 container 字段。
    const containers = (laidOut.edges ?? []).map((edge) => edge.container);
    expect(containers.every((container) => container === undefined)).toBe(true);
    const start = laidOut.edges?.[0]?.sections?.[0]?.startPoint;
    expect(start).toBeDefined();
    expect(start!.y).toBeGreaterThan(0);
  });
});