import { describe, expect, it } from "vitest";
import type { ClusterNode, ClusterView, ReflexionView } from "../api/types";
import { defaultRecipe } from "../state/recipe";
import {
  CLUSTER_NODE_BUDGET,
  clusterBudgetError,
  clusterEdgeTitle,
  clusterSummaryLine,
  clusterTitle,
  cohesionPercent,
  hasReflexionFilters,
  inspectorFromCluster,
  inspectorFromClusterFile,
  heterogeneousLabel,
  inspectorFromUnmapped,
  misplacedLabel,
  moduleNodeId,
  reflexionEdgeTitle,
  reflexionModuleVerdict,
  divergentClass,
  misplacedDetail,
} from "./reflexionShared";

function cluster(overrides: Partial<ClusterNode> = {}): ClusterNode {
  return {
    id: "cluster:0",
    label: "orders · api.rs",
    file_count: 4,
    files_shown: 2,
    files: [
      { file: "crates/a/src/orders/api.rs", group: "crates/a", weight: 3.2, loc: 120 },
      { file: "crates/a/src/orders/repo.rs", group: "crates/a", weight: 2.1, loc: 90 },
    ],
    groups: [{ group: "crates/a", file_count: 4 }],
    cohesion: 0.834,
    coupling: 3,
    dominant_group: "crates/a",
    dominant_ratio: 1,
    heterogeneous: false,
    misplaced_count: 0,
    misplaced_files: [],
    top_file: "crates/a/src/orders/api.rs",
    loc: 210,
    symbol_count: 12,
    ...overrides,
  };
}

const view: ReflexionView = {
  modules: [
    {
      id: "core",
      label: "核心",
      file_count: 10,
      symbol_count: 42,
      loc: 900,
      files: [],
      include: ["crates/core/**"],
    },
    {
      id: "web",
      label: "工作台",
      file_count: 6,
      symbol_count: 18,
      loc: 400,
      files: [],
      include: ["web/src/**"],
    },
  ],
  edges: [
    {
      src: "web",
      dst: "core",
      state: "convergent",
      ref_count: 2,
      relation_counts: { imports: 2 },
      sample_callsites: [],
    },
    {
      src: "core",
      dst: "web",
      state: "divergent",
      ref_count: 1,
      relation_counts: { calls: 1 },
      sample_callsites: [],
      reason: "core 不得依赖宿主",
    },
  ],
  absent_rules: [{ from: "core", to: "web", relations: [] }],
  unmapped_files: [{ file: "docs/tool.rs", group: "docs", link_count: 3 }],
  summary: {
    module_count: 2,
    file_count: 16,
    mapped_files: 15,
    unmapped_files: 1,
    convergent_count: 1,
    divergent_count: 1,
    forbidden_count: 1,
    absent_count: 1,
    allow_rules: 1,
    forbid_rules: 1,
  },
  warnings: [],
  truncated: false,
};

describe("域聚类与逻辑反射的展示口径", () => {
  it("内聚度按百分比四舍五入，可能放错的角标为 0 时不渲染", () => {
    expect(cohesionPercent(cluster())).toBe("83%");
    expect(misplacedLabel(cluster())).toBe("");
    expect(misplacedLabel(cluster({ misplaced_count: 2 }))).toBe("⚠ 2 可能放错");
    expect(heterogeneousLabel(cluster())).toBe("");
    expect(heterogeneousLabel(cluster({ heterogeneous: true }))).toBe("跨组复合域");
    expect(clusterTitle(cluster())).toBe("orders · api.rs · 4 文件");
  });

  it("边标题与模块判决只统计真实边，不把 absent 当成依赖", () => {
    expect(clusterEdgeTitle({ src: "c1", dst: "c2", ref_count: 7 })).toBe("c1 → c2 · 7 条引用");
    expect(reflexionEdgeTitle({ src: "web", dst: "core", state: "convergent", ref_count: 2 }))
      .toBe("web → core · 一致 · 2 条引用");
    expect(reflexionModuleVerdict("core", view)).toEqual({ divergent: 1, convergent: 0 });
    expect(reflexionModuleVerdict("web", view)).toEqual({ divergent: 0, convergent: 1 });
    expect(reflexionModuleVerdict("ghost", view)).toEqual({ divergent: 0, convergent: 0 });
  });

  it("违规 0 降级为灰字，只有真的越界才用警示红", () => {
    expect(divergentClass(0)).toBe("divergent is-zero");
    expect(divergentClass(3)).toBe("divergent");
    expect(divergentClass(-1)).toBe("divergent is-zero");
  });

  it("「⚠ N 可能放错」点开是具体文件、现址与权重", () => {
    const clean = cluster({ misplaced_count: 0, misplaced_files: [] });
    expect(misplacedDetail(clean)).toBeNull();
    expect(inspectorFromCluster(clean).details).toBeUndefined();

    const detail = misplacedDetail(cluster({
      misplaced_count: 3,
      misplaced_files: [
        {
          file: "web/src/views/arch/ArchCanvas.tsx",
          group: "web",
          dominant_group: "web/src/views",
          to_cluster_weight: 6.5,
          to_group_weight: 0.5,
          evidence: [
            {
              src: "web/src/state/recipe.ts::write",
              dst: "web/src/views/arch/ArchCanvas.tsx::draw",
              relation: "calls",
              confidence: "EXTRACTED",
              file: "web/src/state/recipe.ts",
              line: 42,
            },
          ],
        },
      ],
    }));
    expect(detail?.title).toBe("可能放错目录的文件 · 3");
    expect(detail?.items).toHaveLength(1);
    expect(detail?.items[0]).toEqual({
      label: "web/src/views/arch/ArchCanvas.tsx",
      note: "现在在 web · 本域 6.5 / 本目录 0.5",
      file: "web/src/state/recipe.ts",
      line: 42,
    });
    expect(detail?.hint).toContain("另外 2 个没列");
    expect(inspectorFromCluster(cluster({ misplaced_count: 1, misplaced_files: [] })).details)
      .toHaveLength(1);
  });

  it("模块节点 ID 与聚类 ID 不冲突", () => {
    expect(moduleNodeId("core")).toBe("module:core");
  });

  it("筛选状态与汇总额度文案", () => {
    const base = { ...defaultRecipe(), view: "reflexion" as const };
    expect(hasReflexionFilters(base)).toBe(false);
    expect(hasReflexionFilters({ ...base, clusterResolution: 1.6 })).toBe(true);
    expect(hasReflexionFilters({ ...base, reflexionViolationsOnly: true })).toBe(true);
    expect(hasReflexionFilters({ ...base, clusterHideIsolated: false })).toBe(true);
    expect(clusterSummaryLine({
      file_count: 20,
      edge_count: 30,
      cluster_count: 3,
      modularity: 0.56123,
      isolated_count: 1,
      omitted_cluster_count: 0,
      omitted_file_count: 0,
      resolution: 1,
      iterations: 3,
    })).toContain("模块度 0.561");
  });

  it("节点数量预算给出可操作错误而不是拖死布局", () => {
    expect(clusterBudgetError({ clusters: [] })).toBeNull();
    const many = Array.from({ length: CLUSTER_NODE_BUDGET + 1 }, (_, index) =>
      cluster({ id: `cluster:${index}` }));
    expect(clusterBudgetError({ clusters: many })).toContain(String(CLUSTER_NODE_BUDGET));
  });

  it("检视器映射保留文件与证据入口", () => {
    const node = inspectorFromCluster(cluster());
    expect(node.id).toBe("cluster:0");
    expect(node.kind).toBe("domain");
    expect(node.file).toBeNull();
    expect(inspectorFromClusterFile("crates/a/src/orders/api.rs").file)
      .toBe("crates/a/src/orders/api.rs");
    expect(inspectorFromUnmapped({ file: "docs/tool.rs", group: "docs", link_count: 1 }).id)
      .toBe("file:docs/tool.rs");
  });
});

/** 只是为了让 `ClusterView` 类型参与编译：视图里没有用到它，但 guard 允许未来扩展。 */
const clusterViewFixture: ClusterView = {
  clusters: [cluster()],
  edges: [],
  isolated_files: [],
  omitted_files: [],
  summary: {
    file_count: 4,
    edge_count: 0,
    cluster_count: 1,
    modularity: 0,
    isolated_count: 0,
    omitted_cluster_count: 0,
    omitted_file_count: 0,
    resolution: 1,
    iterations: 1,
  },
  hints: [],
};
void clusterViewFixture;