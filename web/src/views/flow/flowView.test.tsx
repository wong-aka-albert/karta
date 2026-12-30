import { readFileSync } from "node:fs";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { DataClient } from "../../api/types";
import { sampleBusinessFlowView } from "../../api/flowFixture";
import { defaultRecipe } from "../../state/recipe";
import { FlowBanners, FlowView, activeOutcomeId, flowGenerationKey, flowProjectionCacheKey } from "./FlowView";
import { outcomeHighlightNodes } from "../../shared/flowShared";

const noop = () => {};
const client = {} as DataClient;

describe("统一业务流程视图（v2）", () => {
  it("默认是 L1 入口全景：画布头根为入口全景，不含旧形态切刀与独立契约/事件视图", () => {
    const html = renderToStaticMarkup(
      <FlowView
        client={client}
        recipe={{ ...defaultRecipe(), view: "flow" }}
        onRecipe={noop}
        onNode={noop}
        onEdge={noop}
      />,
    );
    expect(html).toContain("flow-v2-view");
    expect(html).toContain("level-overview");
    expect(html).toContain('aria-label="上下文路径"');
    expect(html).toContain("入口全景");
    expect(html).toContain("正在加载入口全景");
    expect(html).not.toContain("流图形态");
    expect(html).not.toContain("横泳道");
    expect(html).not.toContain("←");
  });

  it("L3 画布头保留入口全景 / 入口两级无箭头路径", () => {
    const html = renderToStaticMarkup(
      <FlowView
        client={client}
        recipe={{ ...defaultRecipe(), view: "flow", flowLevel: "entry", focus: "handler:orders.create" }}
        onRecipe={noop}
        onNode={noop}
        onEdge={noop}
      />,
    );
    expect(html).toContain("level-entry");
    expect(html).toContain("入口全景");
    expect(html).toContain("handler:orders.create");
    expect(html).toContain("view-context-link");
    expect(html).not.toContain("←");
    expect(html).toContain("正在构建请求管道与单入口全貌");
  });

  it("降级与截断横幅继续诚实显示", () => {
    expect(renderToStaticMarkup(<FlowBanners view={sampleBusinessFlowView("full_icfg")} />)).toBe("");
    const degraded = renderToStaticMarkup(<FlowBanners view={sampleBusinessFlowView("degraded_summary_only")} />);
    expect(degraded).toContain("当前为摘要降级模式");
    expect(degraded).toContain("预构控制流快照");
    expect(degraded).not.toContain("ICFG");
    expect(degraded).not.toContain("Native");
    const truncated = renderToStaticMarkup(
      <FlowBanners
        view={{ ...sampleBusinessFlowView(), truncated: true, truncate_reason: "max_nodes", source_stale_warning: "磁盘更新" }}
      />,
    );
    expect(truncated).toContain("已按预算截断");
    expect(truncated).toContain("源码比索引新");
  });

  it("终态单击锁定优先于悬停预览：锁定时悬停其它行不破锁，解锁后悬停才生效", () => {
    const outcomes = [{ id: "o_200" }, { id: "o_404" }, { id: "o_429" }];
    expect(activeOutcomeId(outcomes, null, null)).toBeNull();
    expect(activeOutcomeId(outcomes, null, "o_404")).toBe("o_404");
    expect(activeOutcomeId(outcomes, "o_404", "o_429")).toBe("o_404");
    expect(activeOutcomeId(outcomes, "o_404", null)).toBe("o_404");
    expect(activeOutcomeId(outcomes, "stale", "o_429")).toBe("o_429");
    expect(activeOutcomeId(outcomes, null, "missing")).toBeNull();
    expect(activeOutcomeId(outcomes, "stale", "missing")).toBeNull();
  });

  it("高亮只命中真实终态路径与提前返回锚点，隐藏节点不伪造命中", () => {
    const view = sampleBusinessFlowView();
    const outcome = view.outcomes.find((item) => item.path_node_ids.length > 0) ?? view.outcomes[0]!;
    const hit = outcomeHighlightNodes(outcome, view.icfg_nodes);
    for (const id of outcome.path_node_ids) {
      if (view.icfg_nodes.some((node) => node.id === id)) expect(hit.has(id)).toBe(true);
    }
    expect(hit.has("missing-node")).toBe(false);
  });

  it("图代次进入三投影缓存键：同代复用同键，换代后 contracts/events/flow 三键全部换新", () => {
    expect(flowGenerationKey(undefined)).toBe("static");
    expect(flowGenerationKey(null)).toBe("static");
    expect(flowGenerationKey(3)).toBe("3");
    const params = { hide_tests: false, limit: 200 };
    for (const kind of ["contracts", "events", "flow"] as const) {
      const gen3 = flowProjectionCacheKey(flowGenerationKey(3), kind, params);
      expect(gen3).toBe(flowProjectionCacheKey(flowGenerationKey(3), kind, { ...params }));
      expect(gen3).not.toBe(flowProjectionCacheKey(flowGenerationKey(4), kind, params));
    }
  });

  it("禁词守卫：统一 Flow 生产源码不渲染原始枚举、研发黑话或旧顶部工具条", () => {
    const files = [
      "FlowView.tsx", "FlowControls.tsx", "FlowOverviewGrid.tsx", "FlowGroupGraph.tsx",
      "FlowEventsGraph.tsx", "FlowExecutionCanvas.tsx", "FlowRightPanel.tsx",
    ];
    const stripped = (name: string): string => readFileSync(new URL(
      name === "FlowControls.tsx" ? `../controls/${name}` : `./${name}`,
      import.meta.url,
    ), "utf8").replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");
    const forbidden = [
      "HandlerPattern", "BinaryMain", "PublicApiRoot", "Outcome 投影",
      "续体", "动态汇点", "完整 ICFG", "预构 ICFG", "RequestPipelineIr", "EffectSummaryTable",
      "entry.entry_kind}", "flow-inline-toolbar", "flow-inline-toggle", "flowMode",
    ];
    for (const name of files) {
      const source = stripped(name);
      for (const token of forbidden) expect(source, `${name}: ${token}`).not.toContain(token);
    }
    const overview = stripped("FlowOverviewGrid.tsx");
    for (const raw of ["CONTRACTS", "EVENTS", "CORE TASKS"]) {
      expect(overview, `FlowOverviewGrid: ${raw}`).not.toContain(raw);
    }
    const right = stripped("FlowRightPanel.tsx");
    expect(right).toContain("终态结果");
    expect(right).toContain("数据与外部变更");
    expect(right).toContain("展开全部出入参");
    expect(right).toContain("收起全部出入参");
  });
});
