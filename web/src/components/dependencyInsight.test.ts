import { describe, expect, it } from "vitest";
import type { ArchEdge, ContributingView } from "../api/types";
import {
  buildDependencyTooltip,
  displayUnitName,
  displayUnitPath,
  edgeRelationCounts,
  estimateDependencyTooltipHeight,
  evidenceFilePairCount,
  evidenceQualitativeHint,
  evidenceRelationCounts,
  placeDependencyTooltip,
  qualitativeHint,
} from "./dependencyInsight";
import { RELATION_HINTS, relationHint } from "./ui";

function archEdge(overrides: Partial<ArchEdge> = {}): ArchEdge {
  return {
    src: "group:crates/karta-cli",
    dst: "group:crates/karta-mcp",
    ref_count: 27,
    unique_file_pairs: 6,
    raw_ref_count: 27,
    src_file_ratio: 1,
    dst_file_ratio: 1,
    channel_counts: { code: 17, type_only: 0, manifest: 1, http_rpc: 0, event: 0, shared_table: 0 },
    max_provenance: "static_normalized",
    mfas_break_recommended: false,
    evidence_ids: [1, 2],
    relation_counts: {
      references: 11,
      calls: 8,
      has_field: 3,
      imports: 2,
      manifest_dep: 1,
      implements: 1,
    },
    sample_callsites: [],
    is_feedback_cycle: false,
    is_transitive_redundant: false,
    ...overrides,
  };
}

describe("§5.1 术语去晦涩：内部 ID → 模块名", () => {
  it("group: / domain: 前缀与目录在正文隐藏，完整路径留给 title", () => {
    expect(displayUnitName("group:crates/karta-cli")).toBe("karta-cli");
    expect(displayUnitPath("group:crates/karta-cli")).toBe("crates/karta-cli");
    expect(displayUnitName("domain:billing")).toBe("billing");
    expect(displayUnitName("karta-core")).toBe("karta-core");
  });
});

describe("§5.2 关系类型基础概念解释", () => {
  it("每个关系枚举都有人话解释，不裸露后端枚举", () => {
    for (const [relation, hint] of Object.entries(RELATION_HINTS)) {
      expect(relationHint(relation as keyof typeof RELATION_HINTS)).toBe(hint);
      expect(hint.length).toBeGreaterThan(4);
      expect(hint).not.toContain("_");
    }
    expect(relationHint("calls")).toBe("A 的函数或方法里调用了 B 的函数或方法");
    expect(relationHint("imports")).toContain("import / use / require");
    expect(relationHint("references")).toContain("不一定直接调用");
    expect(relationHint("has_field")).toContain("A 拥有一个 B");
    expect(relationHint("manifest_dep")).toContain("Cargo.toml");
    expect(relationHint("calls_endpoint")).toContain("后端接口");
    expect(relationHint("handled_by")).toContain("处理函数");
    expect(relationHint("reads_table")).toContain("读取了数据库表 B");
    expect(relationHint("writes_table")).toContain("修改了数据库表 B");
    expect(relationHint("foreign_key")).toContain("外键关联指向父表 B");
    expect(relationHint("publishes_event")).toContain("异步事件");
    expect(relationHint("subscribes_event")).toContain("异步事件");
  });
});

describe("§5.3 定性提示：只按事实优先级给一行", () => {
  const clean = {
    mfasBreak: false,
    isCycle: false,
    testCount: 0,
    inferredCount: 0,
    hasManifest: true,
    hasBoundaryChannel: false,
    highConfidence: true,
  };

  it("MFAS 拆环建议优先于环、测试与推断", () => {
    expect(qualitativeHint({ ...clean, mfasBreak: true, isCycle: true, testCount: 3 })).toEqual({
      text: "建议优先评估解耦此边（断开后可打破环路）",
      tone: "amber",
    });
  });

  it("非 MFAS 环边提示查看橙色 ✂ 标记", () => {
    expect(qualitativeHint({ ...clean, isCycle: true, testCount: 2 })).toEqual({
      text: "参与循环依赖，可优先查看橙色 ✂ 标记的边",
      tone: "red",
    });
  });

  it("测试/构建开发依赖带精确处数，优先于推断", () => {
    expect(qualitativeHint({ ...clean, testCount: 4, inferredCount: 2 })).toEqual({
      text: "含 4 处测试依赖；查看生产架构可开启「隐藏测试」",
      tone: "amber",
    });
  });

  it("推断依赖给出处数并提示核对源码行", () => {
    expect(qualitativeHint({ ...clean, inferredCount: 2 })).toEqual({
      text: "含 2 处推断依赖，建议点开核对对应源码行",
      tone: "amber",
    });
  });

  it("无清单且无跨端通道的纯源码引用提示确认预期耦合", () => {
    expect(qualitativeHint({ ...clean, hasManifest: false, hasBoundaryChannel: false })).toEqual({
      text: "未见包清单声明，确认是否为预期耦合",
      tone: "neutral",
    });
  });

  it("纯生产、高置信、无环、有清单才给「常规生产依赖」；事实不足直接隐藏", () => {
    expect(qualitativeHint(clean)).toEqual({ text: "常规生产依赖", tone: "good" });
    expect(qualitativeHint({ ...clean, highConfidence: false })).toBeNull();
  });

  it("跨端通道（HTTP/事件/共享表）也算有跨边界通道，不误报缺清单", () => {
    expect(qualitativeHint({ ...clean, hasManifest: false, hasBoundaryChannel: true })).toEqual({
      text: "常规生产依赖",
      tone: "good",
    });
  });
});

describe("§5.4 依赖边悬停模型与定位", () => {
  it("ArchEdge → 提示卡：去 group:、关系降序、精确计数与推断提示", () => {
    const data = buildDependencyTooltip(archEdge({ inferred_ref_count: 2, test_ref_count: 0 }));
    expect(data.src).toBe("karta-cli");
    expect(data.dst).toBe("karta-mcp");
    expect(data.srcTitle).toBe("crates/karta-cli");
    expect(data.groups).toBe(6);
    expect(data.references).toBe(27);
    expect(data.highConfidence).toBe(true);
    expect(data.relations[0]).toMatchObject({ relation: "references", label: "引用", count: 11 });
    expect(data.relations[1]).toMatchObject({ relation: "calls", label: "调用", count: 8 });
    expect(data.relations.map((item) => item.count)).toEqual([11, 8, 3, 2, 1, 1]);
    expect(data.relations.find((item) => item.relation === "calls")?.hint)
      .toBe("A 的函数或方法里调用了 B 的函数或方法");
    expect(data.hint).toEqual({
      text: "含 2 处推断依赖，建议点开核对对应源码行",
      tone: "amber",
    });
  });

  it("后端精确计数优先：测试作用域 > 推断；环边与 MFAS 仍用聚合事实", () => {
    const testy = buildDependencyTooltip(archEdge({ test_ref_count: 3, inferred_ref_count: 2 }));
    expect(testy.hint?.text).toBe("含 3 处测试依赖；查看生产架构可开启「隐藏测试」");
    const cycle = buildDependencyTooltip(archEdge({ is_feedback_cycle: true }));
    expect(cycle.hint?.tone).toBe("red");
    const mfas = buildDependencyTooltip(archEdge({ is_feedback_cycle: true, mfas_break_recommended: true }));
    expect(mfas.hint?.text).toContain("建议优先评估解耦此边");
  });

  it("关系计数排序稳定且过滤零值", () => {
    const counts = edgeRelationCounts({
      relation_counts: { calls: 0, imports: 2, references: 2, manifest_dep: 1 },
    });
    expect(counts.map((item) => `${item.relation}:${item.count}`)).toEqual([
      "imports:2",
      "references:2",
      "manifest_dep:1",
    ]);
  });

  it("贴指针偏移 12px；右侧放不下翻到左边，底部放不下翻到上边", () => {
    expect(placeDependencyTooltip(100, 100, 1280, 800, 200)).toEqual({ left: 112, top: 112 });
    expect(placeDependencyTooltip(1200, 100, 1280, 800, 200)).toEqual({ left: 908, top: 112 });
    expect(placeDependencyTooltip(100, 700, 1280, 800, 200)).toEqual({ left: 112, top: 488 });
    // 极小视口也不出界。
    expect(placeDependencyTooltip(20, 20, 200, 100, 80)).toEqual({ left: 8, top: 8 });
  });

  it("估算高度覆盖关系行与提示行，供提前翻转", () => {
    const base = buildDependencyTooltip(archEdge({ inferred_ref_count: 1 }));
    const noHint = { ...base, hint: null };
    expect(estimateDependencyTooltipHeight(base)).toBeGreaterThan(estimateDependencyTooltipHeight(noHint));
  });
});

describe("右栏证据视图：计数与提示复用同一套规则", () => {
  const view: ContributingView = {
    src: "group:core",
    dst: "group:web",
    total: 5,
    truncated: false,
    links: [],
    packages: [
      {
        id: "pkg",
        src_package: "karta-core",
        dst_package: "web",
        file_pairs: [
          {
            src_file: "core/a.rs",
            dst_file: "web/b.ts",
            callsites: [
              { edge_id: 1, src: "a", dst: "b", relation: "calls", confidence: "EXTRACTED", file: "core/a.rs", line: 10, scope: "production", provenance: "static_normalized" },
              { edge_id: 2, src: "a", dst: "b", relation: "calls", confidence: "INFERRED", file: "core/a.rs", line: 12, scope: "production", provenance: "heuristic_ast" },
              { edge_id: 3, src: "a", dst: "b", relation: "reads_table", confidence: "EXTRACTED", file: "core/a.rs", line: 14, scope: "production", provenance: "exact_compiler" },
              { edge_id: 4, src: "a", dst: "b", relation: "imports", confidence: "EXTRACTED", file: "core/a.rs", line: 16, scope: "test", provenance: "static_normalized" },
              { edge_id: 5, src: "a", dst: "b", relation: "calls", confidence: "EXTRACTED", file: "core/a.rs", line: 18, scope: "production", provenance: "static_normalized" },
            ],
          },
        ],
      },
    ],
  };

  it("组文件计数 = FilePair 数，关系计数从调用点汇总", () => {
    expect(evidenceFilePairCount(view)).toBe(1);
    expect(evidenceRelationCounts(view).map((item) => `${item.relation}:${item.count}`)).toEqual([
      "calls:3",
      "imports:1",
      "reads_table:1",
    ]);
  });

  it("无聚合边元数据时从调用点推导：测试依赖优先于推断依赖", () => {
    expect(evidenceQualitativeHint(view)).toEqual({
      text: "含 1 处测试依赖；查看生产架构可开启「隐藏测试」",
      tone: "amber",
    });
    // 有聚合边精确计数时直接用聚合元数据，不信残缺证据树。
    const edge = archEdge({ inferred_ref_count: 2, test_ref_count: 0 });
    expect(evidenceRelationCounts(view, edge)[0]).toMatchObject({ relation: "references", count: 11 });
    expect(evidenceQualitativeHint(view, edge)?.text).toContain("含 2 处推断依赖");
  });
});
