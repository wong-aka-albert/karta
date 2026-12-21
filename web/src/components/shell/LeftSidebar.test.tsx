import { renderToStaticMarkup } from "react-dom/server";
import type { ReactNode } from "react";
import { describe, expect, it } from "vitest";
import { defaultRecipe } from "../../state/recipe";
import { LeftSidebar, type SidebarPanel } from "./LeftSidebar";

const noop = () => {};

function markup(options: {
  view: "contracts" | "data_model" | "architecture" | "dsm" | "butterfly" | "flow" | "treemap" | "domain_governance";
  recipe?: Partial<ReturnType<typeof defaultRecipe>>;
  businessEmpty?: boolean;
  activePanel?: SidebarPanel;
  impactCount?: number;
  impactPanel?: ReactNode;
  healthPanel?: ReactNode;
  stale?: { changed: number; removed: number; sample: string[] } | null;
}): string {
  const recipe = { ...defaultRecipe(), view: options.view, ...options.recipe };
  return renderToStaticMarkup(
    <LeftSidebar
      architecture={null}
      recipe={recipe}
      filters={recipe.filters}
      businessEmpty={options.businessEmpty ?? false}
      {...(options.activePanel ? { activePanel: options.activePanel } : {})}
      {...(options.impactCount !== undefined ? { impactCount: options.impactCount } : {})}
      {...(options.impactPanel !== undefined ? { impactPanel: options.impactPanel } : {})}
      {...(options.healthPanel !== undefined ? { healthPanel: options.healthPanel } : {})}
      {...(options.stale !== undefined ? { stale: options.stale } : {})}
      onRecipe={noop}
      reduce={recipe.reduce}
      expandCross={recipe.expandCross}
      onFilters={noop}
      onReduce={noop}
      onExpandCross={noop}
      onSelect={noop}
      onToggleExpand={noop}
      onClose={noop}
    />,
  );
}

describe("左栏：业务视图筛选的唯一入口", () => {
  it("接口契约：健康态/协议/scope/path 前缀/端点上限都在左栏", () => {
    const html = markup({ view: "contracts" });
    expect(html).toContain("接口契约筛选");
    expect(html).toContain("仅已联通");
    expect(html).toContain("仅漂移/孤立");
    expect(html).toContain("HTTP");
    expect(html).toContain("RPC");
    expect(html).toContain("MCP");
    expect(html).toContain("作用域");
    expect(html).toContain("路径前缀");
    expect(html).toContain("端点上限");
    // 后端枚举不再出现在界面上。
    expect(html).not.toContain("EXTRACTED");
    // 重置入口只留在工具栏，左栏不重复。
    expect(html).not.toContain("清除契约筛选");
  });

  it("数据模型：焦点表带内联 ×、scope、共写过滤与表上限都在左栏", () => {
    const html = markup({
      view: "data_model",
      recipe: { dataMode: "ownership", dataFocusTable: "table:orders" },
    });
    expect(html).toContain("数据模型筛选");
    expect(html).toContain("焦点表");
    expect(html).toContain("清除焦点表");
    expect(html).toContain("作用域");
    expect(html).toContain("只看多域共写");
    expect(html).toContain("表上限");
    // 所有权 / 局部 ERD 模式切换是改变构图口径的投影，统一放左栏「投影与分组」。
    expect(html).toMatch(/class="sidebar-section sidebar-projection"/);
    expect(html).toContain("所有权");
    expect(html).toContain("局部 ERD");
    // 高级参数默认折叠在 details 里，不铺成一整屏。
    expect(html).toContain('<details class="advanced-section"><summary>高级参数</summary>');
  });

  it("ERD 模式下左栏出现 1–2 跳选择", () => {
    const html = markup({
      view: "data_model",
      recipe: { dataMode: "erd", dataErdHops: 2 },
    });
    expect(html).toContain("外键跳数");
    expect(html).toContain("2 跳");
  });

  it("结构视图左栏给物理目录；业务视图默认「当前筛选」，目录大纲退为次级标签", () => {
    const arch = markup({ view: "architecture" });
    expect(arch).toContain('class="outline-tree sidebar-tree-outline"');
    expect(arch).toContain("目录大纲");
    expect(arch).not.toContain('class="sidebar-tabs"');

    const contracts = markup({ view: "contracts" });
    expect(contracts).toContain('class="sidebar-tabs"');
    expect(contracts).toContain('class="active" aria-pressed="true">当前筛选');
    expect(contracts).toContain("目录大纲");
    // 默认停在任务筛选：目录树不再把业务控件挤到折叠线以下。
    expect(contracts).not.toContain('class="outline-tree sidebar-tree-outline"');
    expect(contracts.indexOf("接口契约筛选")).toBeGreaterThan(-1);
    expect(contracts.indexOf("接口契约筛选")).toBeLessThan(contracts.indexOf("降噪与高级"));
    expect(contracts.indexOf("当前筛选")).toBeLessThan(contracts.indexOf("目录大纲"));
    expect(contracts).toContain('data-section="filter"');
    expect(contracts).toContain('data-section="advanced"');
    expect(contracts).not.toContain("降噪与投影");
  });

  it("投影与分组按视图按需出现：DSM 有粒度/排序，符号关系可切换邻域与路径查询", () => {
    const dsm = markup({ view: "dsm" });
    expect(dsm).toContain('data-section="projection"');
    expect(dsm).toContain("粒度");
    expect(dsm).toContain("排序");

    const neighborhood = markup({ view: "butterfly", recipe: { exploreMode: "neighborhood" } });
    expect(neighborhood).toContain("邻域");
    expect(neighborhood).toContain("路径");
    expect(neighborhood).toContain("入向深度");
    expect(neighborhood).toContain("Type / Trait 镜头");
    const hopRanges = neighborhood.match(/<input[^>]*type="range"[^>]*>/g) ?? [];
    expect(hopRanges).toHaveLength(2);
    for (const input of hopRanges) expect(input).toContain('min="0"');
    expect(neighborhood).not.toContain('class="sidebar-endpoint-picker"');

    const path = markup({ view: "butterfly", recipe: { exploreMode: "path" } });
    expect(path).toContain("起点");
    expect(path).toContain("终点");
    expect(path).not.toContain("路径深度");
    expect(path).toContain('class="sidebar-endpoint-picker" role="group" aria-label="路径端点选择"');
    expect(path).toContain('aria-label="选择起点 A"');
    expect(path).toContain('aria-label="选择终点 B"');
    expect(path).toContain('aria-haspopup="dialog"');
    expect(path).toContain("对调端点");
    expect(path.match(/>选择符号<\/strong>/g)).toHaveLength(2);
    expect(path).not.toContain("目录 → 文件 → 符号");
    expect(path).not.toContain("无需输入完整节点 ID");
    expect(path).not.toContain("先选起点 A");
    expect(path).not.toContain('placeholder="符号名或完整节点 ID"');
    expect(path).not.toContain('class="sidebar-endpoint-form"');
    expect(path).not.toContain('class="path-form"');
    expect(path).not.toContain("path-results-bar");

    // 模式是端点/焦点表单的上游控制：当前筛选页必须先选邻域或路径，再填写对应输入。
    for (const html of [neighborhood, path]) {
      const projectionIndex = html.indexOf('data-section="projection"');
      const filterIndex = html.indexOf('data-section="filter"');
      expect(projectionIndex).toBeGreaterThanOrEqual(0);
      expect(filterIndex).toBeGreaterThanOrEqual(0);
      expect(projectionIndex).toBeLessThan(filterIndex);
    }
    expect(path.indexOf("邻域")).toBeLessThan(path.indexOf("路径端点"));
  });

  it("路径端点以可读符号卡片呈现 URL 恢复值，并提供独立清空", () => {
    const path = markup({
      view: "butterfly",
      recipe: {
        exploreMode: "path",
        from: "src/a.rs::alpha",
        to: "src/b.rs::beta",
      },
    });
    expect(path).toContain(">alpha</strong>");
    expect(path).toContain(">beta</strong>");
    expect(path).toContain('aria-label="清除起点 A"');
    expect(path).toContain('aria-label="清除终点 B"');
    expect(path).not.toContain("路径已自动查询");
    expect(path).not.toContain("点击卡片可更改");
    expect(path).not.toContain(">追踪路径</button>");
  });

  it("业务流程四形态与开关住在左栏投影区，节点上限折叠在高级参数", () => {
    const html = markup({ view: "flow" });
    expect(html).toContain('data-section="projection"');
    for (const label of ["横泳道", "时序", "决策树", "副作用切片"]) expect(html).toContain(label);
    expect(html).toContain("串联前端触发端");
    expect(html).toContain("显示纯工具节点");
    expect(html).toContain('aria-pressed="true"');
    expect(html).toContain("节点上限");
    expect(html.indexOf("高级参数")).toBeLessThan(html.lastIndexOf("节点上限"));
    expect(html).toContain('<details class="advanced-section"><summary>高级参数</summary>');
  });

  it("Treemap 视角/面积/颜色/度量统一在投影区，筛选表单走统一栅格", () => {
    const html = markup({ view: "treemap" });
    expect(html).toContain('data-section="projection"');
    expect(html).toContain("视角 A · 物理目录");
    expect(html).toContain("视角 B · 逻辑域");
    expect(html).toContain("面积");
    expect(html).toContain("颜色");
    expect(html).toContain("度量");
    expect(html).toContain('class="contract-field filter-field"');
    expect(html).toContain('class="filter-label"');
    expect(html).toContain('class="field-control"');
  });

  it("业务域边界投影区：四态叠加 / 只看违规 / 共享 Dock 都是配方开关，隐藏测试与仅精确解析同区", () => {
    const html = markup({ view: "domain_governance" });
    expect(html).toContain('data-section="projection"');
    expect(html).toContain('data-section="filter"');
    expect(html).toContain("四态叠加");
    expect(html).toContain("只看违规");
    expect(html).toContain("共享 Dock");
    expect(html).toContain("隐藏测试");
    expect(html).toContain("仅精确解析");
    // 默认只看违规关闭：复选框不带 checked。
    expect(html).toMatch(/<input type="checkbox"\/>只看违规/);
    const violations = markup({ view: "domain_governance", recipe: { domainViolationsOnly: true } });
    expect(violations).toMatch(/<input type="checkbox" checked=""/);
    expect(violations).toMatch(/只看违规/);
    // 旧聚类与反射控件不再出现。
    expect(html).not.toContain("聚类参数");
    expect(html).not.toContain("分辨率");
    expect(html).not.toContain("逻辑反射");
    expect(html).not.toContain("反射范围");
    // 只看违规在投影区：位于业务域大纲之后、降噪与高级之前（结构视图不重复高级区）。
    expect(html.indexOf("四态叠加")).toBeGreaterThan(html.indexOf("业务域大纲"));
  });

  it("仓库没有该类资产时，左栏只留一句说明而不是整套无效筛选", () => {
    const contracts = markup({ view: "contracts", businessEmpty: true });
    expect(contracts).toContain("没有识别到任何接口契约");
    expect(contracts).not.toContain("仅已联通");
    expect(contracts).not.toContain("端点上限");

    const data = markup({ view: "data_model", businessEmpty: true });
    expect(data).toContain("没有扫描到数据库");
    expect(data).not.toContain("表上限");
    expect(data).not.toContain("只看多域共写");
  });
});

describe("左栏 Activity Bar 与三面板互斥", () => {
  it("固定 3 个图标按钮：大纲 / 筛选、影响面、图健康；面板头只有标题与收起按钮", () => {
    const html = markup({ view: "contracts" });
    expect(html).toContain('<nav class="activity-bar" aria-label="左栏面板">');
    expect((html.match(/class="activity-item/g) ?? []).length).toBe(3);
    expect(html).toContain('data-panel="explorer"');
    expect(html).toContain('data-panel="impact"');
    expect(html).toContain('data-panel="health"');
    expect(html).toContain('aria-label="大纲 / 筛选"');
    expect(html).toContain('aria-label="影响面"');
    expect(html).toContain('aria-label="图健康"');
    expect(html).toMatch(/class="activity-item active" data-panel="explorer"/);
    expect(html).toContain('<strong class="sidebar-title">大纲 / 筛选</strong>');
    expect(html).toContain('aria-label="收起左侧导览栏"');
    // 默认 Explorer 面板：只有当前面板内容渲染。
    expect(html).toContain('class="sidebar-panel-content"');
    expect(html).toContain('data-section="filter"');
    expect(html).not.toContain("graph-health-content");
  });

  it("影响面面板：显示数字角标与左栏内容槽，不再渲染 Explorer 表单", () => {
    const html = markup({
      view: "contracts",
      activePanel: "impact",
      impactCount: 3,
      impactPanel: <div className="impact-panel">影响面左栏占位</div>,
    });
    expect(html).toMatch(/class="activity-item active" data-panel="impact"/);
    expect(html).toContain('<span class="activity-badge tabular" aria-label="3 个震源">3</span>');
    expect(html).toContain('<strong class="sidebar-title">影响面</strong>');
    expect(html).toContain("影响面左栏占位");
    expect(html).not.toContain('class="sidebar-tabs"');
    expect(html).not.toContain('data-section="filter"');
    const big = markup({
      view: "contracts",
      activePanel: "impact",
      impactCount: 120,
      impactPanel: <div className="impact-panel">占位</div>,
    });
    expect(big).toContain('aria-label="120 个震源">99+</span>');
  });

  it("图健康面板：过期或覆盖缺口亮圆点；stale 提醒直接进入面板内容", () => {
    const warning = markup({
      view: "architecture",
      activePanel: "health",
      stale: { changed: 2, removed: 1, sample: ["crates/a.rs"] },
    });
    expect(warning).toMatch(/class="activity-item active" data-panel="health"/);
    expect(warning).toContain('<strong class="sidebar-title">图健康</strong>');
    expect(warning).toContain('class="activity-dot tone-risk"');
    expect(warning).toContain('class="health-stale-bar"');
    expect(warning).toContain("3 文件已变动");
    expect(warning).toContain(">详情 ▾</button>");
    expect(warning).not.toContain('data-section="filter"');

    const healthy = markup({ view: "architecture", activePanel: "health", healthPanel: <div>健康检查占位</div> });
    expect(healthy).toContain("健康检查占位");
    expect(healthy).not.toContain("activity-dot");
  });

  it("健康面板允许由宿主注入内容；省略时由自身按需渲染 GraphHealthPanel", () => {
    const custom = markup({ view: "butterfly", activePanel: "health", healthPanel: <div className="custom-health">自定义健康</div> });
    expect(custom).toContain("自定义健康");
    expect(custom).not.toContain("graph-health-content");
    const fallback = markup({ view: "butterfly", activePanel: "health" });
    expect(fallback).toContain('class="graph-health-content"');
  });
});