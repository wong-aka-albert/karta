import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { CanvasLegend } from "../base/CanvasLegend";
import {
  CanvasControlIsland,
  ImpactStatusProvider,
  MetricsPopover,
  ViewContextChip,
  ViewContextPath,
  ViewHeader,
  ViewShell,
} from "./ViewShell";

const noop = () => {};

describe("ViewShell / ViewHeader：13 视图唯一骨架", () => {
  it("唯一根节点是 view-shell，保留旧 class 叠加；画布头固定一行 + 按需 banner 槽", () => {
    const html = renderToStaticMarkup(
      <ViewShell
        className="legacy-view"
        ariaLabel="测试视图"
        contextPath={(
          <ViewContextPath
            items={[
              { label: "全部", title: "回到全仓", onClick: noop },
              { label: "src/api", current: true },
            ]}
          />
        )}
        summaryPill={<MetricsPopover summary="5 节点 · 5 边 · 1 环" />}
        primaryAction={<button type="button" className="view-action">在 DSM 查看此目录</button>}
      >
        <div className="canvas-probe">画布</div>
      </ViewShell>,
    );
    expect(html.startsWith('<section class="view-shell legacy-view" aria-label="测试视图">')).toBe(true);
    expect((html.match(/<header class="view-header">/g) ?? []).length).toBe(1);
    expect((html.match(/class="view-header-row"/g) ?? []).length).toBe(1);
    expect(html).toContain('class="view-context-link"');
    expect(html).toContain("全部");
    expect(html).toContain("is-current");
    expect(html).toContain("5 节点 · 5 边 · 1 环");
    expect(html).toContain("view-header-summary");
    expect(html).toContain("view-header-primary");
    expect(html).toContain("在 DSM 查看此目录");
    expect(html).toContain('<div class="view-shell-body">');
    expect(html).toContain("画布");
    // 没有 banner 时槽位完全不渲染 → 0px。
    expect(html).not.toContain("view-banner-slot");
    // 上下文项可携带布局限制类；默认无额外类，保持其余视图路径原样。
    expect(renderToStaticMarkup(<ViewContextPath items={[{ label: "routes/attachments.rs", className: "contract-context-group", onClick: noop }]} />)).toContain('class="view-context-item contract-context-group"');
  });

  it("banner 有内容时才出现第二行槽位", () => {
    const html = renderToStaticMarkup(
      <ViewHeader banner={<div className="view-banner warning">已截断</div>} />,
    );
    expect(html).toContain('class="view-banner-slot"');
    expect(html).toContain("已截断");
    const global = renderToStaticMarkup(<ViewHeader banner={null} summaryPill={null} primaryAction={undefined} />);
    expect(global).not.toContain("view-banner-slot");
    expect(global).not.toContain("view-header-right");
    // 全局视图（无钻取/无焦点）也必须展示根面包屑「全局」，不再是空白左槽。
    expect(global).toContain('class="view-header-context"');
    expect(global).toContain('<nav class="view-context-path" aria-label="上下文路径">');
    expect(global).toContain('<span class="view-context-label is-current" title="全仓全局视图" aria-current="page">全局</span>');
    expect(global).not.toContain("view-context-link");
    const withScope = renderToStaticMarkup(
      <ViewHeader contextPath={<ViewContextPath items={["全局", { label: "src", current: true }]} />} />,
    );
    expect(withScope).toContain(">全局</span>");
    expect(withScope).toContain(">src</span>");
    expect(withScope).not.toContain("全仓全局视图");
  });

  it("影响面高亮开启时在画布头内展示紧凑状态胶囊与「退出影响面」按钮", () => {
    const active = renderToStaticMarkup(
      <ImpactStatusProvider status={{ active: true, targetCount: 64, onExit: noop }}>
        <ViewHeader contextPath={<ViewContextPath items={["全局"]} />} summaryPill={<span>摘要</span>} />
      </ImpactStatusProvider>,
    );
    expect(active).toContain('class="impact-status-chip" role="status"');
    expect(active).toContain("影响面高亮 · 64 源");
    expect(active).toContain('class="ui-icon-button is-circle is-sm impact-status-exit"');
    expect(active).toContain('aria-label="退出影响面高亮"');
    expect(active).toContain('<svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">');
    expect(active).toContain('M2 2l6 6M8 2L2 8');
    // 退出用紧凑关闭图标，不在胶囊里重复写一遍「退出影响面」长文案。
    expect(active).not.toContain(">退出影响面<");
    // 状态在单行画布头内，不再额外渲染第二条长条。
    expect(active).not.toContain("impact-status-banner");
    expect((active.match(/class="view-header-row"/g) ?? []).length).toBe(1);
    expect(active.indexOf("impact-status-chip")).toBeLessThan(active.indexOf("view-header-summary"));

    const empty = renderToStaticMarkup(
      <ImpactStatusProvider status={{ active: true, targetCount: 0, onExit: noop }}>
        <ViewHeader />
      </ImpactStatusProvider>,
    );
    expect(empty).toContain("影响面高亮 · 未选震源");
    expect(empty).toContain('aria-label="退出影响面高亮"');

    const loading = renderToStaticMarkup(
      <ImpactStatusProvider status={{ active: true, targetCount: 3, loading: true, onExit: noop }}>
        <ViewHeader />
      </ImpactStatusProvider>,
    );
    expect(loading).toContain("影响面 · 3 源计算中");

    const failed = renderToStaticMarkup(
      <ImpactStatusProvider status={{ active: true, targetCount: 3, error: "boom", onExit: noop }}>
        <ViewHeader />
      </ImpactStatusProvider>,
    );
    expect(failed).toContain("影响面 · 3 源查询失败");

    const off = renderToStaticMarkup(
      <ImpactStatusProvider status={{ active: false, targetCount: 64, onExit: noop }}>
        <ViewHeader />
      </ImpactStatusProvider>,
    );
    expect(off).not.toContain("impact-status-chip");
    expect(off).not.toContain("退出影响面高亮");
  });

  it("上下文筛选胶囊只表达值 + 清除，不是主动作", () => {
    const html = renderToStaticMarkup(
      <ViewContextChip label="焦点表" value="table:orders" clearLabel="清除焦点表" onClear={noop} />,
    );
    expect(html).toContain('class="view-context-chip"');
    expect(html).toContain("焦点表");
    expect(html).toContain("table:orders");
    expect(html).toContain('aria-label="清除焦点表"');
    expect(html).not.toContain("view-action");
  });
});

describe("MetricsPopover：摘要胶囊 + 诊断指标浮层", () => {
  it("默认收起：只渲染核心摘要与 ▾，完整指标和补充内容不进 DOM", () => {
    const html = renderToStaticMarkup(
      <MetricsPopover
        title="架构摘要"
        summary="5 节点 · 5 边 · 1 环"
        metrics={[
          { label: "CCD", value: 0.42, hint: "累积循环密度" },
          { label: "ACD", value: 1.2, tone: "warn" },
        ]}
      >
        <p>截断口径说明</p>
      </MetricsPopover>,
    );
    expect(html).toContain('class="metrics-popover"');
    expect(html).toContain('aria-expanded="false"');
    expect(html).toContain('aria-haspopup="dialog"');
    expect((html.match(/5 节点 · 5 边 · 1 环/g) ?? []).length).toBe(1);
    expect(html).toContain("▾");
    expect(html).not.toContain("metrics-panel");
    expect(html).not.toContain("CCD");
    expect(html).not.toContain("截断口径说明");
  });

  it("defaultOpen 仅用于测试/静态展示：打开时浮层给出完整指标、口气色调与补充动作", () => {
    const html = renderToStaticMarkup(
      <MetricsPopover
        title="架构摘要"
        defaultOpen
        summary="5 节点 · 5 边 · 1 环"
        metrics={[
          { label: "NCCD", value: "0.18", hint: "归一化循环密度" },
          { label: "拆环建议", value: "2 条", tone: "risk" },
        ]}
      >
        <button type="button" className="summary-pill">在 DSM 查看下一循环</button>
      </MetricsPopover>,
    );
    expect(html).toContain('class="metrics-popover open"');
    expect(html).toContain('class="metrics-panel" role="dialog" aria-label="架构摘要"');
    expect(html).toContain("NCCD");
    expect(html).toContain("0.18");
    expect(html).toContain("归一化循环密度");
    expect(html).toContain("tone-risk");
    expect(html).toContain("在 DSM 查看下一循环");
    expect(html).toContain('aria-label="关闭诊断指标"');
  });
});

describe("CanvasControlIsland：左下角唯一控制岛", () => {
  it("缩放 + Fit + 分隔线 + 方向切换 + 重置布局在同一个 DOM 里", () => {
    const html = renderToStaticMarkup(
      <CanvasControlIsland
        onZoomIn={noop}
        onZoomOut={noop}
        zoomLabel="100%"
        onFit={noop}
        direction="RIGHT"
        onToggleDirection={noop}
        onReset={noop}
        canReset={false}
      />,
    );
    expect(html).toContain('class="canvas-control-island"');
    expect(html).toContain('aria-label="缩小"');
    expect(html).toContain('aria-label="放大"');
    expect(html).toContain("100%");
    expect(html).toContain("LR →");
    expect(html).toContain('class="canvas-control-divider"');
    expect(html).toContain("重置布局");
    expect(html).toMatch(/class="canvas-control-reset" disabled=""/);
  });

  it("通用仅 Fit 配置没有缩放或动作时不出现空分隔线", () => {
    const html = renderToStaticMarkup(
      <CanvasControlIsland showZoom={false} onFit={noop} fitLabel="⊡" fitTitle="适配视图 (Fit)" />,
    );
    expect(html).toContain("适配视图 (Fit)");
    expect(html).toContain("⊡");
    expect(html).not.toContain('aria-label="缩小"');
    expect(html).not.toContain('aria-label="放大"');
    expect(html).not.toContain("canvas-control-divider");
  });
});

describe("CanvasLegend：右下角统一图例，支持动态色阶/域色板 children", () => {
  const items = [{ swatch: "solid" as const, label: "同步调用", color: "var(--sem-fn)" }];

  it("默认收起且默认定位由 CSS 固定在右下角，不渲染面板", () => {
    const html = renderToStaticMarkup(<CanvasLegend title="Treemap" items={items} />);
    expect(html).toContain('class="canvas-legend"');
    expect(html).not.toContain("below-header");
    expect(html).toContain("? 图例");
    expect(html).toContain('aria-expanded="false"');
    expect(html).not.toContain("canvas-legend-panel");
  });

  it("打开时条目与动态 children 共用同一个浮层", () => {
    const html = renderToStaticMarkup(
      <CanvasLegend title="Treemap" items={items} defaultOpen>
        <div className="treemap-scale">冷 → 热</div>
        <div className="treemap-domains"><span className="treemap-domain-chip">orders</span></div>
      </CanvasLegend>,
    );
    expect(html).toContain('class="canvas-legend-panel" role="note" aria-label="Treemap"');
    expect(html).toContain("同步调用");
    expect(html).toContain('class="canvas-legend-extra"');
    expect(html).toContain("冷 → 热");
    expect(html).toContain("orders");
  });
});
