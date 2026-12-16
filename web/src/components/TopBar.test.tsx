import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { defaultRecipe } from "../state/recipe";
import { categoryOfView, type ViewCategory } from "../state/navCategories";
import type { DataClient, ViewKind } from "../api/types";
import { TopBar } from "./TopBar";

const noop = () => {};
const client = { mode: "http" } as unknown as DataClient;

function markup(options: {
  view?: ViewKind;
  theme?: "dark" | "light";
} = {}): string {
  const recipe = defaultRecipe();
  recipe.view = options.view ?? "architecture";
  return renderToStaticMarkup(
    <TopBar
      client={client}
      recipe={recipe}
      activeCategory={categoryOfView(recipe.view)}
      theme={options.theme ?? "light"}
      leftOpen
      rightOpen={false}
      onToggleLeft={noop}
      onToggleRight={noop}
      onToggleTheme={noop}
      onView={noop}
      onCategory={noop}
      onSearch={noop}
    />,
  );
}

/** 顶栏里 3 个 split 按钮的 HTML 片段（顺序与 `VIEW_CATEGORIES` 一致）。 */
function splits(html: string): string[] {
  const chunks = html.split('<div class="nav-split').slice(1);
  expect(chunks).toHaveLength(3);
  return chunks;
}

/** 当前激活的 split 下标；没有激活项时返回 -1。 */
function activeSplitIndex(html: string): number {
  return splits(html).findIndex((chunk) => chunk.startsWith(' active'));
}

describe("顶栏：44px 单行 + 左侧品牌与 3 个工作台 split", () => {
  it("只渲染一行：没有二级形态条、tablist 或默认展开的浮层", () => {
    const html = markup({ view: "flow" });
    expect(html.startsWith('<header class="topbar"')).toBe(true);
    expect(html.endsWith("</header>")).toBe(true);
    expect((html.match(/<header/g) ?? []).length).toBe(1);
    expect(html).not.toContain("subview");
    expect(html).not.toContain('role="tab"');
    expect(html).not.toContain('role="menu"');
    expect(html).not.toContain('role="dialog"');
    expect(html).not.toContain('class="nav-menu');
    expect(html).not.toContain("topbar-export-menu");
    expect(html).not.toContain("Mermaid");
  });

  it("右侧严格只有 4 组：Ctrl K、导出 ▾、独立主题按钮、纯图标 ◧ ◨", () => {
    const html = markup({ view: "flow" });
    const leftAt = html.indexOf('class="topbar-left"');
    const rightAt = html.indexOf('class="topbar-right"');
    expect(leftAt).toBeGreaterThan(-1);
    expect(rightAt).toBeGreaterThan(leftAt);
    const right = html.slice(rightAt);
    const commandAt = right.indexOf("command-button");
    const exportAt = right.indexOf("topbar-export-toggle");
    const themeAt = right.indexOf("theme-toggle");
    const togglesAt = right.indexOf("panel-toggles");
    expect(commandAt).toBeGreaterThan(-1);
    expect(exportAt).toBeGreaterThan(commandAt);
    expect(themeAt).toBeGreaterThan(exportAt);
    expect(togglesAt).toBeGreaterThan(themeAt);
    expect(right).toContain("<kbd>Ctrl K</kbd>");
    expect(right).toContain("导出 ▾");
    expect(right).toContain('aria-label="切换主题"');
    expect(right).not.toContain("切换暗色/亮色主题");
  });

  it("右侧旧元素已全部移除：无图健康、无更多菜单、无改动影响/复制/导入", () => {
    const html = markup({ view: "contracts" });
    for (const old of [
      "graph-health", "health-toggle", "● 图健康", "more-toggle", ">⋯<", "更多操作",
      "改动影响", "git diff", "复制视图链接", "导入视图配方", "more-menu",
      "history-buttons", "breadcrumbs", "stale-status", "overlay-toggles", "recipe-actions",
      "工作区", "索引过期", "Audit", "Blast",
    ]) {
      expect(html).not.toContain(old);
    }
  });

  it("导出是带 aria-haspopup 的下拉按钮；菜单默认收起，组件 DOM 不再挂导出选项", () => {
    const html = markup();
    expect(html).toContain('class="topbar-export-toggle"');
    expect(html).toContain('aria-haspopup="menu"');
    expect(html).toContain('title="导出当前视图为图表"');
    expect((html.match(/aria-haspopup="menu"/g) ?? []).length).toBe(4);
    expect((html.match(/aria-expanded="false"/g) ?? []).length).toBe(4);
    expect(html).not.toContain('aria-haspopup="dialog"');
  });

  it("主题按钮独立放在顶栏：亮色显示 ☾、暗色显示 ☀，title 提示当前状态", () => {
    const light = markup({ theme: "light" });
    expect(light).toContain('title="当前亮色主题，点击切换为暗色"');
    expect(light).toMatch(/class="theme-toggle"[^>]*>☾<\/button>/);
    const dark = markup({ theme: "dark" });
    expect(dark).toContain('title="当前暗色主题，点击切换为亮色"');
    expect(dark).toMatch(/class="theme-toggle"[^>]*>☀<\/button>/);
  });

  it("左右栏开关为纯图标 28×28：只用 title 与 aria-label 标注，不显示文字", () => {
    const html = markup();
    expect(html).toContain('title="折叠/展开左侧导览栏 (快捷键 [)"');
    expect(html).toContain('aria-label="切换左侧导览栏"');
    expect(html).toContain('title="展开/收起右侧检视器 (快捷键 ])"');
    expect(html).toContain('aria-label="切换右侧检视器"');
    expect(html).toMatch(/aria-label="切换左侧导览栏"[^>]*>◧<\/button>/);
    expect(html).toMatch(/aria-label="切换右侧检视器"[^>]*>◨<\/button>/);
    expect(html).not.toContain("◧ 左栏");
    expect(html).not.toContain("◨ 右栏");
    expect(html).not.toContain(">左栏<");
    expect(html).not.toContain(">右栏<");
  });

  it("激活工作台在同一按钮内显示当前形态名，其余工作台保持紧凑", () => {
    const html = markup({ view: "contracts" });
    expect((html.match(/class="nav-main-view"/g) ?? []).length).toBe(1);
    expect(html).toContain("当前形态：接口契约");
    expect(html).toContain("· 接口契约");
    expect(splits(html).map((chunk) => chunk.includes("nav-main-view"))).toEqual([true, false, false]);
  });

  it("13 个子形态各自激活唯一的工作台", () => {
    const expected: Array<[ViewKind, number, ViewCategory]> = [
      ["architecture", 0, "dependencies"],
      ["dsm", 0, "dependencies"],
      ["contracts", 0, "dependencies"],
      ["data_model", 0, "dependencies"],
      ["events", 0, "dependencies"],
      ["butterfly", 0, "dependencies"],
      ["path", 0, "dependencies"],
      ["domain_governance", 1, "domains"],
      ["treemap", 1, "domains"],
      ["alignment", 1, "domains"],
      ["reflexion", 1, "domains"],
      ["domain", 1, "domains"],
      ["flow", 2, "flow"],
    ];
    for (const [view, index, category] of expected) {
      const html = markup({ view });
      expect(categoryOfView(view)).toBe(category);
      expect(activeSplitIndex(html)).toBe(index);
      expect((html.match(/aria-pressed="true"/g) ?? []).length).toBe(1);
      expect(splits(html)[index]).toContain(`aria-controls="nav-menu-${category}"`);
    }
  });

  it("工作台主按钮的 title 列出该组全部形态，供窄宽下的无障碍提示", () => {
    const html = markup({ view: "treemap" });
    expect(html).toContain(
      "依赖全景：分层架构 / DSM / 接口契约 / 数据模型 / 异步事件流 / 蝴蝶流 / 路径追踪",
    );
    expect(html).toContain("业务领域与治理：业务域边界 / Treemap / 物理-逻辑 Alluvial / 域聚类与反射｜点击展开/收起形态浮层");
    expect(html).toContain("业务流程与状态：业务流程");
  });

  it("激活工作台的主按钮提示改为开合浮层，未激活工作台仍是直达最近形态", () => {
    const html = markup({ view: "treemap" });
    const chunks = splits(html);
    expect(chunks[0]).toContain("点击进入该工作台最近访问的形态");
    expect(chunks[1]).toContain("点击展开/收起形态浮层");
    expect(chunks[2]).toContain("点击进入该工作台最近访问的形态");
  });
});
