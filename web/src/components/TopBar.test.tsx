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
  scope?: string | null;
  stale?: { changed: number; removed: number; sample: string[] } | null;
} = {}): string {
  const recipe = defaultRecipe();
  recipe.view = options.view ?? "architecture";
  recipe.contractScope = options.scope ?? null;
  return renderToStaticMarkup(
    <TopBar
      client={client}
      recipe={recipe}
      activeCategory={categoryOfView(recipe.view)}
      theme="light"
      leftOpen
      rightOpen={false}
      canBack={false}
      canForward={false}
      onToggleLeft={noop}
      onToggleRight={noop}
      onToggleTheme={noop}
      onBack={noop}
      onForward={noop}
      onView={noop}
      onCategory={noop}
      onSearch={noop}
      onAudit={noop}
      onImpact={noop}
      onCopyRecipe={noop}
      onImportRecipe={noop}
      stale={options.stale ?? null}
      onDismissStale={noop}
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

describe("顶栏：单行 44px + 3 大核心工作台 split 按钮", () => {
  it("只渲染一行：没有二级形态条、没有 tablist、没有第二行占位", () => {
    const html = markup({ view: "flow" });
    expect(html.startsWith('<header class="topbar"')).toBe(true);
    expect(html.endsWith("</header>")).toBe(true);
    expect((html.match(/<header/g) ?? []).length).toBe(1);
    expect(html).not.toContain("subview");
    expect(html).not.toContain('role="tab"');
    // 浮层是 overlay，未展开时完全不在文档里。
    expect(html).not.toContain('role="menu"');
    expect(html).not.toContain('class="nav-menu');
  });

  it("顶栏只有 3 个核心工作台：依赖全景 / 业务领域与治理 / 业务流程与状态", () => {
    const html = markup({ view: "flow" });
    expect((html.match(/class="nav-main"/g) ?? []).length).toBe(3);
    expect((html.match(/class="nav-chevron"/g) ?? []).length).toBe(3);
    expect(html).toContain('aria-label="核心工作台"');
    expect(html).toContain("依赖全景");
    expect(html).toContain("业务领域与治理");
    expect(html).toContain("业务流程与状态");
    // 13 个形态不再平铺在顶栏：浮层未展开时一个形态条目都不在文档里。
    expect(html).not.toContain("nav-menu-item");
    expect((html.match(/class="nav-main-label"/g) ?? []).length).toBe(3);
    // 主按钮仍是一键进入该组最近形态：只有当前工作台 aria-pressed。
    expect((html.match(/aria-pressed="true"/g) ?? []).length).toBe(1);
    // chevron 独立开合：初始都是收起的，并声明 aria-controls / aria-haspopup。
    // 第四处 aria-expanded 是「导出 ▾」浮层（同样默认收起）。
    expect((html.match(/aria-expanded="false"/g) ?? []).length).toBe(4);
    expect((html.match(/aria-haspopup="menu"/g) ?? []).length).toBe(4);
    expect(html).toContain('aria-controls="nav-menu-dependencies"');
    expect(html).toContain('aria-controls="nav-menu-domains"');
    expect(html).toContain('aria-controls="nav-menu-flow"');
  });

  it("激活工作台在同一按钮内显示当前形态名，其余工作台保持紧凑", () => {
    const html = markup({ view: "contracts" });
    expect((html.match(/class="nav-main-view"/g) ?? []).length).toBe(1);
    expect(html).toContain("当前形态：接口契约");
    expect(html).toContain("· 接口契约");
    // 只有第一个（依赖全景）带形态名。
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
      ["reflexion", 1, "domains"],
      ["domain", 1, "domains"],
      ["treemap", 1, "domains"],
      ["flow", 2, "flow"],
    ];
    for (const [view, index, category] of expected) {
      const html = markup({ view });
      expect(categoryOfView(view)).toBe(category);
      expect(activeSplitIndex(html)).toBe(index);
      expect((html.match(/aria-pressed="true"/g) ?? []).length).toBe(1);
      // 激活工作台的 chevron 仍指向自己的工作台浮层。
      expect(splits(html)[index]).toContain(`aria-controls="nav-menu-${category}"`);
    }
  });

  it("其他顶栏功能与面包屑 scope 保持完整", () => {
    const html = markup({
      view: "contracts",
      scope: "web",
      stale: { changed: 2, removed: 1, sample: [] },
    });
    expect(html).toContain("工作区");
    expect(html).toContain("web");
    expect(html).toContain("索引过期");
    expect(html).toContain("Audit");
    expect(html).toContain("Blast");
    expect(html).toContain("Ctrl K");
    expect(html).toContain("复制");
    expect(html).toContain("导入");
    expect(html).toContain("切换主题");
    expect(html).toContain("切换左侧导览栏");
    expect(html).toContain("切换右侧检视器");
  });

  it("工作台主按钮的 title 列出该组全部形态（含 7 个依赖全景形态），供窄宽下的无障碍提示", () => {
    const html = markup({ view: "treemap" });
    expect(html).toContain(
      "依赖全景：分层架构 / DSM / 接口契约 / 数据模型 / 异步事件流 / 蝴蝶流 / 路径追踪",
    );
    expect(html).toContain("业务领域与治理：业务域边界 / Treemap / 物理-逻辑 Alluvial / 域聚类与反射 / 领域类型下钻");
    expect(html).toContain("业务流程与状态：业务流程");
  });

  it("激活工作台的主按钮提示改为开合浮层，未激活工作台仍是直达最近形态", () => {
    const html = markup({ view: "treemap" });
    const chunks = splits(html);
    expect(chunks[0]).toContain("点击进入该工作台最近访问的形态");
    expect(chunks[1]).toContain("点击展开/收起形态浮层");
    expect(chunks[2]).toContain("点击进入该工作台最近访问的形态");
  });

  it("面包屑只留视图内定位信息，不再重复工作台与形态名", () => {
    const crumbsOf = (html: string) =>
      html.match(/<div class="breadcrumbs[^>]*>[\s\S]*?<\/div>/)?.[0] ?? "";

    const plain = crumbsOf(markup({ view: "architecture" }));
    expect(plain).toContain("工作区");
    expect(plain).not.toContain("›");
    expect(plain).not.toContain("分层架构");

    const scoped = crumbsOf(markup({ view: "contracts", scope: "web" }));
    expect(scoped).toContain("工作区");
    expect(scoped).toContain("web");
    expect(scoped).not.toContain("接口契约");
    expect(scoped).not.toContain("依赖全景");
  });

  it("索引过期是只读浮层按钮：声明 dialog 语义、默认收起、不提供写盘动作", () => {
    const html = markup({
      view: "contracts",
      stale: { changed: 2, removed: 1, sample: ["crates/karta-core/src/lib.rs"] },
    });
    const button = html.match(/<button[^>]*class="stale-status[^"]*"[^>]*>/)?.[0] ?? "";
    expect(button).toContain('aria-haspopup="dialog"');
    expect(button).toContain('aria-expanded="false"');
    expect(html).toContain("索引过期 · 3");
    // 未展开时面板不在文档里；界面没有任何「重建索引」的写盘入口。
    expect(html).not.toContain("stale-popover");
    expect(html).not.toContain("重建索引");
  });
});