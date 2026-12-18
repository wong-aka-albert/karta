import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { ArchEdge } from "../../api/types";
import { DependencyEdgeTooltip } from "./DependencyEdgeTooltip";
import { buildDependencyTooltip } from "./dependencyInsight";

function edge(overrides: Partial<ArchEdge> = {}): ArchEdge {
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
    evidence_ids: [],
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
    inferred_ref_count: 2,
    test_ref_count: 0,
    ...overrides,
  };
}

describe("§5.4 画布依赖边 Hover Tooltip 卡片", () => {
  it("按规范渲染方向、高置信徽章、组文件/处引用摘要、两列构成与推断提示", () => {
    const html = renderToStaticMarkup(
      <DependencyEdgeTooltip data={buildDependencyTooltip(edge())} pointerX={100} pointerY={100} />,
    );
    expect(html).toContain('class="dependency-tooltip" role="tooltip"');
    expect(html).toContain("width:280px");
    expect(html).toContain('class="dependency-tooltip-direction"');
    expect(html).toContain("karta-cli");
    expect(html).toContain("karta-mcp");
    expect(html).not.toContain("group:");
    expect(html).toContain("高置信");
    expect(html).toContain("涉及 6 组文件 · 共 27 处引用");
    expect(html).toContain("关系构成");
    expect(html).toContain("引用");
    expect(html).toContain("调用");
    expect(html).toContain('title="A 的函数或方法里调用了 B 的函数或方法"');
    expect(html).toContain('class="dependency-tooltip-hint tone-amber"');
    expect(html).toContain("含 2 处推断依赖，建议点开核对对应源码行");
    expect(html).toContain("点击在右侧查看源码明细");
  });

  it("低置信边显示推断；无事实支撑时不硬给提示", () => {
    const data = buildDependencyTooltip(edge({
      max_provenance: "heuristic_ast",
      inferred_ref_count: 0,
      // 没有清单也没有跨端通道会触发缺清单提示，这里只验证低置信徽章与无提示分支。
    }));
    expect(data.highConfidence).toBe(false);
    const html = renderToStaticMarkup(
      <DependencyEdgeTooltip
        data={{ ...data, hint: null }}
        pointerX={100}
        pointerY={100}
      />,
    );
    expect(html).toContain(">推断</span>");
    expect(html).not.toContain("dependency-tooltip-hint");
    expect(html).not.toContain("常规生产依赖");
  });
});
