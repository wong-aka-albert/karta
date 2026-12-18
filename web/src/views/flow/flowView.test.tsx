import { renderToStaticMarkup } from "react-dom/server";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import type { DataClient, SequenceEvent } from "../../api/types";
import { emptyBusinessFlowView, sampleBusinessFlowView, sampleOrderFlowView } from "../../api/flowFixture";
import { defaultRecipe } from "../../state/recipe";
import { FlowDecisionTree } from "./FlowDecisionTree";
import { FlowSequence } from "./FlowSequence";
import { FlowSideEffectSlice } from "./FlowSideEffectSlice";
import { FlowBanners, FlowEntryPicker, FlowView, activeOutcomeId, flowLegendPlacement } from "./FlowView";
import { visibleFlowSlice } from "./FlowSwimlane";
import {
  decisionTreeIds,
  expandedDecisionIds,
  httpStatusClass,
  sequenceTxWindowBounds,
  transactionWindows,
} from "../../shared/flowShared";

const noop = () => {};

function clientReturning(view: ReturnType<typeof sampleBusinessFlowView>): DataClient {
  return { flow: async () => view } as unknown as DataClient;
}

describe("业务流程视图（四形态工作台）", () => {
  it("未选入口时渲染入口选择页（且不渲染画布）", () => {
    const html = renderToStaticMarkup(
      <FlowView
        client={clientReturning(sampleBusinessFlowView())}
        recipe={{ ...defaultRecipe(), view: "flow" }}
        onRecipe={noop}
        onNode={noop}
        onEdge={noop}
      />,
    );
    expect(html).toContain("flow-entry-picker");
    expect(html).toContain("HTTP/RPC/MCP 端点 → 事件通道 → Handler → 主程序 → 公开 API");
    expect(html).toContain("正在发现业务入口");
    expect(html).not.toContain("react-flow");
    expect(html).not.toContain("outcome-matrix");
  });

  it("入口选择页按 7 类置顶分组，HTTP 端点排第一组", () => {
    const view = sampleBusinessFlowView();
    const html = renderToStaticMarkup(
      <FlowEntryPicker view={view} loading={false} error={null} recipe={defaultRecipe()} onRecipe={noop} />,
    );
    // 只读分组标题（`<h3>` 里的种类），避免被顶部说明文案里的「HTTP/RPC/MCP 端点」干扰。
    const headings = [...html.matchAll(/<h3><span class="entry-kind-icon">[^<]*<\/span>([^<]*)<span class="tabular">(\d+)<\/span><\/h3>/g)]
      .map((match) => `${match[1]}:${match[2]}`);
    expect(headings).toEqual([
      "HTTP 端点:1",
      "RPC 端点:1",
      "MCP 端点:1",
      "事件通道:1",
      "路由 / 事件处理:1",
      "主程序入口:1",
      "公开接口入口:1",
    ]);
    expect(html).toContain("GET /api/users/{id}");
  });

  it("入口页给出候选为空与失败两种诚实空态", () => {
    const empty = renderToStaticMarkup(
      <FlowEntryPicker
        view={emptyBusinessFlowView()}
        loading={false}
        error={null}
        recipe={defaultRecipe()}
        onRecipe={noop}
      />,
    );
    expect(empty).toContain("没有发现业务入口");
    const failed = renderToStaticMarkup(
      <FlowEntryPicker view={null} loading={false} error="bridge 404" recipe={defaultRecipe()} onRecipe={noop} />,
    );
    expect(failed).toContain("入口发现失败：bridge 404");
  });

  it("摘要降级与截断各出一条横幅，完整 ICFG 不出横幅", () => {
    expect(renderToStaticMarkup(<FlowBanners view={sampleBusinessFlowView("full_icfg")} />)).toBe("");
    const degraded = renderToStaticMarkup(<FlowBanners view={sampleBusinessFlowView("degraded_summary_only")} />);
    expect(degraded).toContain("当前为摘要降级模式");
    expect(degraded).toContain("tone-degraded");
    expect(degraded).toContain("预构 ICFG 快照");
    const truncated = renderToStaticMarkup(
      <FlowBanners
        view={{ ...sampleBusinessFlowView(), truncated: true, truncate_reason: "max_nodes", source_stale_warning: "磁盘更新" }}
      />,
    );
    expect(truncated).toContain("已按预算截断");
    expect(truncated).toContain("源码比索引新");
  });

  it("折叠纯工具节点会穿透收缩边（show_pure 的前端口径）", () => {
    const view = sampleBusinessFlowView();
    const withoutPure = visibleFlowSlice(view.icfg_nodes, view.icfg_edges, false);
    expect(withoutPure.hidden).toBe(1);
    expect(withoutPure.nodes.some((node) => node.folded_pure)).toBe(false);
    // 指向被折叠节点的边不能留下悬空端点。
    const ids = new Set(withoutPure.nodes.map((node) => node.id));
    expect(withoutPure.edges.every((edge) => ids.has(edge.src) && ids.has(edge.dst))).toBe(true);
    expect(withoutPure.edges.length).toBeLessThan(view.icfg_edges.length);
    expect(withoutPure.edges.some((edge) => edge.src === "util:normalize" || edge.dst === "util:normalize"))
      .toBe(false);
    // `d:get_user → util:normalize → dc:cache_get` 收缩成一条 A→B，且与已有的直连去重。
    expect(withoutPure.edges.filter((edge) => edge.src === "d:get_user" && edge.dst === "dc:cache_get"))
      .toHaveLength(1);

    const withPure = visibleFlowSlice(view.icfg_nodes, view.icfg_edges, true);
    expect(withPure.hidden).toBe(0);
    expect(withPure.edges).toHaveLength(view.icfg_edges.length);
  });

  it("连续两个纯工具节点也能穿透到真实主干，不会断链", () => {
    const base = sampleBusinessFlowView();
    const pureA = { ...base.icfg_nodes.find((node) => node.folded_pure)!, id: "pure:a" };
    const pureB = { ...pureA, id: "pure:b" };
    const nodes = [
      ...base.icfg_nodes.filter((node) => !node.folded_pure),
      pureA,
      pureB,
    ];
    const edge = (src: string, dst: string): (typeof base.icfg_edges)[number] => ({
      src, dst, kind: "call", label: null, is_back_edge: false, converges_to: null,
    });
    const edges = [
      edge("mw:auth", "pure:a"),
      edge("pure:a", "pure:b"),
      edge("pure:b", "d:ok_db"),
    ];
    const slice = visibleFlowSlice(nodes, edges, false);
    expect(slice.hidden).toBe(2);
    expect(slice.edges.map((item) => `${item.src}->${item.dst}`)).toEqual(["mw:auth->d:ok_db"]);
  });
});

describe("形态 2/3/4 渲染", () => {
  it("时序：参与者生命线、阶段、事务窗口与源码行都在", () => {
    const view = sampleBusinessFlowView();
    const html = renderToStaticMarkup(<FlowSequence events={view.sequence_events} onEdge={noop} />);
    expect(html).toContain("sequence-svg");
    expect(html).toContain("事务窗口 BEGIN");
    expect(html).toContain("phase-pre");
    expect(html).toContain("phase-teardown");
    expect(html).toContain("backend/src/handlers/users.rs".slice(0, 0) + "#");
    expect(html).toContain("#1");
    expect(html).toContain("前置");
    expect(html).toContain("清理");
    // 空事件流是诚实空态，不渲染空白 SVG 网格。
    const empty = renderToStaticMarkup(<FlowSequence events={[]} onEdge={noop} />);
    expect(empty).toContain("没有派生出的时序事件");
  });

  it("决策树：全部节点可见、守卫与状态码成列、汇合点引用不复制子树", () => {
    const view = sampleBusinessFlowView();
    const html = renderToStaticMarkup(<FlowDecisionTree tree={view.decision_tree} onSelect={noop} />);
    expect(html).toContain("role=\"tree\"");
    expect(html).toContain("10 个节点");
    expect(html).toContain("最深 5 层");
    expect(html).toContain("◇ rate_limit_ok?");
    // 状态码只输出 2xx/4xx/5xx 语义档位（CSS 只为这三档定义颜色）。
    expect(html).toContain("decision-status tabular status-4xx");
    expect(html).not.toMatch(/status-\d{3}/);
    expect(html).toContain("⟵ exit:429");
    // 汇合点只以引用出现：`exit:429` 不会作为节点再被渲染一次。
    expect((html.match(/>429 Too Many Requests</g) ?? []).length).toBe(1);
    const empty = renderToStaticMarkup(<FlowDecisionTree tree={[]} onSelect={noop} />);
    expect(empty).toContain("0 个分支");
  });

  it("副作用切片：资源聚合、守卫列与回滚风险都显式呈现", () => {
    const order = sampleOrderFlowView();
    const html = renderToStaticMarkup(
      <FlowSideEffectSlice nodes={order.side_effect_slice.nodes} edges={order.side_effect_slice.edges} onNode={noop} />,
    );
    expect(html).toContain("副作用切片");
    expect(html).toContain("非 Outbox 事件在事务回滚后仍已发出");
    expect(html).toContain("订单".slice(0, 0) + "orders");
    expect(html).toContain("回滚");
    expect(html).toContain("决定变更的守卫 / 终态");
    // 守卫列的状态码走 4xx/5xx 语义档位，而不是精确数字 class（否则 CSS 永远匹配不到）。
    expect(html).toContain("side-effect-http tabular status-4xx");
    expect(html).not.toMatch(/side-effect-http[^"]*status-\d{3}/);
    const empty = renderToStaticMarkup(<FlowSideEffectSlice nodes={[]} edges={[]} onNode={noop} />);
    expect(empty).toContain("0 条状态变更");
  });
});

describe("UI 回归门禁（P1-UI-2/5、P2-1、P2-3）", () => {
  it("HTTP 状态码统一折算成 2xx/3xx/4xx/5xx 四档", () => {
    expect(httpStatusClass(200)).toBe("status-2xx");
    expect(httpStatusClass(204)).toBe("status-2xx");
    expect(httpStatusClass(304)).toBe("status-3xx");
    expect(httpStatusClass(404)).toBe("status-4xx");
    expect(httpStatusClass(409)).toBe("status-4xx");
    expect(httpStatusClass(500)).toBe("status-5xx");
    expect(httpStatusClass(503)).toBe("status-5xx");
    expect(httpStatusClass(null)).toBe("");
    expect(httpStatusClass(undefined)).toBe("");
  });

  it("切换入口后决策树仍是全展开：折叠集合只约束它自己的树", () => {
    const first = sampleBusinessFlowView().decision_tree;
    const second = sampleOrderFlowView().decision_tree;
    const firstIds = decisionTreeIds(first);
    const secondIds = decisionTreeIds(second);
    // 旧树里折叠过的 id 对新树毫无意义，不能把新树整片收起。
    const staleCollapsed = new Set(firstIds.slice(0, 3));
    expect(expandedDecisionIds(first, staleCollapsed).size).toBeLessThan(firstIds.length);
    const expanded = expandedDecisionIds(second, staleCollapsed);
    expect([...secondIds].every((id) => expanded.has(id))).toBe(true);
    // 折叠父节点会连带隐藏整棵子树（不是只隐藏父节点那一行）。
    const parent = first.find((node) => node.children.length > 0);
    expect(parent).toBeDefined();
    const collapsed = expandedDecisionIds(first, new Set([parent!.id]));
    expect(collapsed.has(parent!.id)).toBe(false);
    for (const child of parent!.children) expect(collapsed.has(child.id)).toBe(false);
  });

  it("悬停预览优先、移开后回到锁定行；失效 id 一律不生效（P1-UI-1）", () => {
    const outcomes = sampleBusinessFlowView().outcomes.map((row) => ({ id: row.id }));
    // 只有锁定：画布高亮锁定行。
    expect(activeOutcomeId(outcomes, "o_404", null)).toBe("o_404");
    // 锁定 + 悬停另一行：画布临时预览悬停行，锁定本身不被改写。
    expect(activeOutcomeId(outcomes, "o_404", "o_429")).toBe("o_429");
    // 移开鼠标（hover 为 null）：回到锁定行，而不是「什么都没高亮」。
    expect(activeOutcomeId(outcomes, "o_404", null)).toBe("o_404");
    // 只有悬停：预览该行。
    expect(activeOutcomeId(outcomes, null, "o_429")).toBe("o_429");
    // 换入口后旧 id 不在新载荷里：降级到锁定行/无高亮。
    expect(activeOutcomeId(outcomes, "o_500", "o_missing")).toBe("o_500");
    expect(activeOutcomeId(outcomes, "o_missing", "o_missing")).toBe(null);
  });

  it("图例只出现在横泳道画布上（时序/决策树/副作用切片不再被角标遮挡）", () => {
    expect(flowLegendPlacement("swimlane")).toBe("top-right");
    expect(flowLegendPlacement("sequence")).toBeNull();
    expect(flowLegendPlacement("decision_tree")).toBeNull();
    expect(flowLegendPlacement("side_effects")).toBeNull();
  });

  it("时序参与者表头粘在滚动容器顶部（长时序不丢列名）", () => {
    const css = readFileSync(fileURLToPath(new URL("../../styles/views-flow.css", import.meta.url)), "utf8")
      .replace(/\/\*[\s\S]*?\*\//g, "");
    const rule = /\.sequence-lane-headers\s*\{[^}]*\}/.exec(css);
    expect(rule, "CSS 缺少 .sequence-lane-headers 规则").not.toBeNull();
    expect(rule![0]).toContain("position: sticky");
    expect(rule![0]).toContain("top: 0");
    // 表头必须自带不透明背景，否则事件行会从它下面透出来。
    expect(rule![0]).toContain("background:");
  });

  it("首行事务的区间带不会被 SVG 顶边裁掉", () => {
    // 第 1 步就开启事务：`rowY(0) - 30 = -2`，旧实现直接画出负坐标矩形并被 viewBox 裁掉。
    const open: SequenceEvent = {
      index: 1,
      src: "handler:create",
      dst: "repo:insert",
      label: "INSERT orders",
      lane: "domain",
      phase: "action",
      file: "backend/src/handlers/orders.rs",
      line: 12,
      tx_begin: true,
      tx_end: false,
      effects: [],
    };
    const commit: SequenceEvent = {
      ...open,
      index: 2,
      label: "COMMIT",
      tx_begin: false,
      tx_end: true,
    };
    const bounds = sequenceTxWindowBounds({ startIndex: 1, endIndex: 2 });
    expect(bounds.top).toBe(0);
    expect(bounds.bottom).toBeGreaterThan(bounds.top);
    const html = renderToStaticMarkup(<FlowSequence events={[open, commit]} onEdge={noop} />);
    const rect = /<rect x="0" y="(-?\d+(?:\.\d+)?)" width="(\d+(?:\.\d+)?)" height="(-?\d+(?:\.\d+)?)"/.exec(html);
    expect(rect).not.toBeNull();
    expect(Number(rect![1])).toBeGreaterThanOrEqual(0);
    expect(Number(rect![3])).toBeGreaterThan(0);
    // 夹具里的真实事务区间同样不会出现负坐标。
    for (const window of transactionWindows(sampleBusinessFlowView().sequence_events)) {
      expect(sequenceTxWindowBounds(window).top).toBeGreaterThanOrEqual(0);
    }
  });
});
