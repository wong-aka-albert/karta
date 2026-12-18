import { describe, expect, it } from "vitest";
import type { ArchEdge, ContributingView } from "../../api/types";
import {
  buildDependencyTooltip,
  buildDomainEdgeTooltip,
  buildFileEdgeTooltip,
  DEPENDENCY_TOOLTIP_WIDTH,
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
import { RELATION_HINTS, relationHint } from "../../shared/ui";
import { DependencyEdgeTooltip } from "./DependencyEdgeTooltip";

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

  it("右下缩略图与右栏不会被 tooltip 盖住：避开固定浮件并夹在画布内", () => {
    const bounds = { left: 304, top: 84, right: 1900, bottom: 900 };
    const minimap = { left: 1680, top: 730, right: 1888, bottom: 888 };
    const position = placeDependencyTooltip(1500, 800, 1920, 911, 200, {
      bounds,
      avoid: [minimap],
    });
    const rect = {
      left: position.left,
      top: position.top,
      right: position.left + DEPENDENCY_TOOLTIP_WIDTH,
      bottom: position.top + 200,
    };
    // 首选位置会压到缩略图：必须让位，且仍在画布内。
    expect(rect.right <= minimap.left || rect.bottom <= minimap.top || rect.left >= minimap.right || rect.top >= minimap.bottom).toBe(true);
    expect(rect.left).toBeGreaterThanOrEqual(bounds.left + 8);
    expect(rect.top).toBeGreaterThanOrEqual(bounds.top + 8);
    expect(rect.right).toBeLessThanOrEqual(bounds.right - 8);
    expect(rect.bottom).toBeLessThanOrEqual(bounds.bottom - 8);
    // 工具栏/控制岛等其他障碍同理；没有障碍时保持旧行为。
    expect(placeDependencyTooltip(1500, 800, 1920, 911, 200, { bounds, avoid: [] }))
      .toEqual(placeDependencyTooltip(1500, 800, 1920, 911, 200));
    // 右栏打开后画布右边界变窄：tooltip 翻到左侧，不伸进右栏。
    const narrower = placeDependencyTooltip(1350, 120, 1920, 911, 200, {
      bounds: { left: 304, top: 84, right: 1400, bottom: 900 },
    });
    expect(narrower.left + DEPENDENCY_TOOLTIP_WIDTH).toBeLessThanOrEqual(1400 - 8);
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

describe("业务域统一边 Tooltip（domain-view-unification §5）", () => {
  const domainEdge = {
    src: "order",
    dst: "billing",
    state: "divergent" as const,
    ref_count: 7,
    unique_file_pairs: 3,
    relation_counts: { imports: 2, calls: 5 },
    inferred_ref_count: 0,
    test_ref_count: 0,
    sample_callsites: [],
  };

  it("域间边给出源域→目标域、规则态、环号、文件组/引用数、关系分布与定性结论", () => {
    const tip = buildDomainEdgeTooltip(domainEdge, {
      srcLabel: "订单",
      dstLabel: "计费",
      cycleIndex: 2,
      cycleLabels: ["订单", "计费"],
    });
    expect(tip.src).toBe("订单");
    expect(tip.dst).toBe("计费");
    expect(tip.srcTitle).toContain("业务域 订单（order）");
    expect(tip.groups).toBe(3);
    expect(tip.references).toBe(7);
    expect(tip.relations.map((item) => `${item.label}:${item.count}`)).toEqual(["调用:5", "导入:2"]);
    expect(tip.state?.label).toBe("⚠ 越界");
    expect(tip.state?.tone).toBe("risk");
    expect(tip.cycle).toEqual({ index: 2, title: "↺ 域间循环 #2：订单 ↔ 计费" });
    expect(tip.hint?.text).toContain("参与域间循环依赖 #2");
    expect(tip.hint?.tone).toBe("amber");
    expect(tip.showConfidence).toBe(false);
  });

  it("四种规则态都有固定中文徽章；无环时给规则定性结论", () => {
    const expected = {
      convergent: "✓ 一致",
      divergent: "⚠ 越界",
      absent: "○ 缺失",
      unmapped: "？未覆盖",
    } as const;
    for (const [state, label] of Object.entries(expected)) {
      const tip = buildDomainEdgeTooltip({ ...domainEdge, state: state as keyof typeof expected });
      expect(tip.state?.label).toBe(label);
      expect(tip.cycle).toBeUndefined();
      expect(tip.hint).not.toBeNull();
    }
    expect(buildDomainEdgeTooltip(domainEdge).hint?.tone).toBe("red");
    expect(buildDomainEdgeTooltip({ ...domainEdge, state: "convergent" }).hint?.tone).toBe("good");
  });

  it("测试/推断引用优先于规则态给出事实提示，并保留高置信计算", () => {
    const tip = buildDomainEdgeTooltip({
      ...domainEdge,
      state: "convergent",
      test_ref_count: 2,
      inferred_ref_count: 1,
    });
    expect(tip.highConfidence).toBe(false);
    expect(tip.hint?.text).toContain("含 2 处测试依赖");
  });

  it("域内文件越界边高亮红色并说明逆向/跳层；正常边按关系/置信度给提示", () => {
    const bad = buildFileEdgeTooltip({
      src: "src/order/controller.rs",
      dst: "src/order/repository.rs",
      ref_count: 4,
      relations: { calls: 4 },
      boundary_violation: true,
      inferred_ref_count: 0,
      test_ref_count: 0,
    });
    expect(bad.state?.label).toBe("⚠ 跨角色越界");
    expect(bad.state?.tone).toBe("risk");
    expect(bad.hint?.tone).toBe("red");
    expect(bad.hint?.text).toContain("Entrypoint");
    expect(bad.groups).toBe(1);
    expect(bad.references).toBe(4);
    expect(bad.relations.map((item) => item.label)).toEqual(["调用"]);

    const good = buildFileEdgeTooltip({
      src: "src/order/service.rs",
      dst: "src/order/repository.rs",
      ref_count: 4,
      relations: { calls: 3, imports: 1 },
      boundary_violation: false,
      inferred_ref_count: 0,
      test_ref_count: 0,
    });
    expect(good.state).toBeUndefined();
    expect(good.showConfidence).toBe(true);
    expect(good.highConfidence).toBe(true);
    expect(good.hint?.text).toContain("包清单");
  });

  it("渲染层展示规则态与环徽章，而普通架构边仍展示高置信/推断徽章", () => {
    const markup = (data: ReturnType<typeof buildDomainEdgeTooltip>) => {
      // 直接调用纯函数组件，避免引入 DOM。
      return JSON.stringify(DependencyEdgeTooltip({ data, pointerX: 0, pointerY: 0 }));
    };
    const domain = buildDomainEdgeTooltip(domainEdge, { srcLabel: "订单", dstLabel: "计费", cycleIndex: 1 });
    const rendered = markup(domain);
    expect(rendered).toContain("⚠ 越界");
    expect(rendered).toContain("域间循环 #1");
    expect(rendered).not.toContain("高置信");
    const arch = buildDependencyTooltip(archEdge({ inferred_ref_count: 0 }));
    expect(markup(arch)).toContain("高置信");
    expect(markup(arch)).not.toContain("域间循环");
  });
});
