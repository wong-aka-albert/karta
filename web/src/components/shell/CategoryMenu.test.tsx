import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { ViewKind } from "../../api/types";
import { VIEW_CATEGORIES, type ViewCategory } from "../../state/navCategories";
import { CategoryMenu, NAV_MENU_WIDTH, navMenuId } from "./CategoryMenu";

const noop = () => {};

function markup(category: ViewCategory, current: ViewKind, assetCounts?: Partial<Record<ViewKind, number>>): string {
  return renderToStaticMarkup(
    <CategoryMenu
      category={category}
      current={current}
      top={48}
      left={12}
      {...(assetCounts ? { assetCounts } : {})}
      onPick={noop}
      onClose={noop}
    />,
  );
}

function items(html: string): string[] {
  return html.split('role="menuitemradio"').slice(1);
}

describe("工作台锚定浮层", () => {
  it("业务领域与治理列出三个平级视图，浮层不占文档流", () => {
    const html = markup("domains", "alignment");
    expect(html).toContain('role="menu"');
    expect(html).toContain(`id="${navMenuId("domains")}"`);
    expect(items(html)).toHaveLength(3);
    expect((html.match(/aria-checked="true"/g) ?? []).length).toBe(1);
    for (const label of ["业务域边界", "代码体量图", "物理-逻辑对齐"]) expect(html).toContain(label);
    expect(html).toContain(`width:${NAV_MENU_WIDTH}px`);
    expect(html).toContain("top:48px");
    expect(html).toContain("left:12px");
  });

  it("结构与依赖只列纯静态三视图：分层架构 / 依赖矩阵 / 符号关系", () => {
    const html = markup("dependencies", "dsm");
    const entries = items(html);
    expect(entries).toHaveLength(3);
    expect(entries.map((entry) => entry.includes('aria-checked="true"'))).toEqual([false, true, false]);
    for (const label of ["分层架构", "依赖矩阵", "符号关系"]) {
      expect(html).toContain(label);
    }
    for (const moved of ["接口契约", "数据模型", "异步事件"]) {
      expect(html).not.toContain(moved);
    }
    expect(html).not.toContain("跨边界");
    expect((html.match(/tabindex="0"/g) ?? []).length).toBe(1);
    expect((html.match(/tabindex="-1"/g) ?? []).length).toBe(2);
  });

  it("只有真实扫描为零的资产标灰并显示 (0)，未知资产不标记，条目仍可进入", () => {
    const html = markup("flow", "flow", { data_model: 0, flow: 2 });
    expect(html).toContain("数据模型 (0)");
    expect(html).not.toContain("业务流程 (0)");
    const emptyEntries = items(html).filter((entry) => entry.includes("is-empty"));
    expect(emptyEntries).toHaveLength(1);
    for (const entry of emptyEntries) {
      expect(entry).not.toContain("disabled");
      expect(entry).toContain("仍可打开查看提取范围与空态说明");
    }
  });

  it("业务与数据工作台列出统一业务流程与数据模型，并保持正确焦点", () => {
    const html = markup("flow", "data_model");
    expect(items(html)).toHaveLength(2);
    expect(items(html)[0]).not.toContain('aria-checked="true"');
    expect(items(html)[1]).toContain('aria-checked="true"');
    expect(html).toContain("业务流程");
    expect(html).toContain("数据模型");
    expect((html.match(/tabindex="0"/g) ?? []).length).toBe(1);
  });

  it("三个工作台的浮层 id 唯一", () => {
    const ids = VIEW_CATEGORIES.map((category) => navMenuId(category.id));
    expect(new Set(ids).size).toBe(3);
    expect(ids).toEqual(["nav-menu-dependencies", "nav-menu-flow", "nav-menu-domains"]);
  });
});
