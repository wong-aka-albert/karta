import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { VIEW_CATEGORIES, type ViewCategory } from "../../state/navCategories";
import type { ViewKind } from "../../api/types";
import { CategoryMenu, NAV_MENU_WIDTH, navMenuId } from "./CategoryMenu";

const noop = () => {};

function markup(category: ViewCategory, current: ViewKind): string {
  return renderToStaticMarkup(
    <CategoryMenu
      category={category}
      current={current}
      top={48}
      left={12}
      onPick={noop}
      onClose={noop}
    />,
  );
}

function items(html: string): string[] {
  return html.split('role="menuitemradio"').slice(1);
}

describe("工作台锚定浮层", () => {
  it("业务领域与治理列出该组 3 个形态（域聚类与反射已并入主视图），自身是 overlay 不占文档流", () => {
    const html = markup("domains", "alignment");
    expect(html).toContain('role="menu"');
    expect(html).toContain(`id="${navMenuId("domains")}"`);
    expect(html).toContain('aria-label="业务领域与治理形态"');
    expect((html.match(/role="menuitemradio"/g) ?? []).length).toBe(3);
    expect((html.match(/aria-checked="true"/g) ?? []).length).toBe(1);
    expect(html).toContain("业务域边界");
    expect(html).toContain("Treemap");
    expect(html).toContain("物理-逻辑 Alluvial");
    expect(html).not.toContain("域聚类与反射");
    // 领域类型模型不再作为独立主菜单入口：它是业务域边界的 L3 下钻。
    expect(html).not.toContain("领域类型下钻");
    // 每个条目都带一句纯函数提供的说明。
    expect(html).toContain("Entrypoint / ExportedApi / Internal / DataAccess 四角色分区与 Shared Dock");
    expect(html).toContain("按代码体积铺排并着色依赖");
    expect(html).toContain("物理目录到逻辑域的流带、错位文件与 V-measure / DoS / DoF");
    expect(html).not.toContain("确定性业务域聚类");
    // 定位与宽度由 TopBar 以 fixed 坐标传入，浮层不撑开布局。
    expect(html).toContain(`width:${NAV_MENU_WIDTH}px`);
    expect(html).toContain("top:48px");
    expect(html).toContain("left:12px");
  });

  it("依赖全景收束 6 个形态，当前形态标为选中，其余条目仍是单 Tab 停留的 roving 焦点", () => {
    const html = markup("dependencies", "contracts");
    const entries = items(html);
    expect(entries).toHaveLength(6);
    // 顺序即 `views`：architecture / dsm / contracts / data_model / events / butterfly。
    expect(entries.map((entry) => entry.includes('aria-checked="true"'))).toEqual([
      false,
      false,
      true,
      false,
      false,
      false,
    ]);
    expect((html.match(/tabindex="0"/g) ?? []).length).toBe(1);
    expect((html.match(/tabindex="-1"/g) ?? []).length).toBe(5);
    expect(entries[2]).toContain("nav-menu-check");
    for (const label of ["分层架构", "DSM", "接口契约", "数据模型", "异步事件流", "符号关系"]) {
      expect(html).toContain(label);
    }
    expect(html).not.toContain("路径追踪");
  });

  it("流程工作台只有一个形态也不崩：菜单开着也能正确高亮", () => {
    const html = markup("flow", "flow");
    const entries = items(html);
    expect(entries).toHaveLength(1);
    expect(entries[0]).toContain('aria-checked="true"');
    // 形态名与工作台同名不冲突：子形态叫「业务流程」，工作台叫「业务流程与状态」。
    expect(entries[0]).toContain("业务流程");
    expect(entries[0]).toContain("四形态");
    expect((html.match(/tabindex="0"/g) ?? []).length).toBe(1);
    expect((html.match(/tabindex="-1"/g) ?? []).length).toBe(0);
  });

  it("不在该工作台的形态（理论上不会发生）也不会让浮层崩溃", () => {
    const html = markup("dependencies", "flow");
    expect((html.match(/aria-checked="true"/g) ?? []).length).toBe(0);
    expect(items(html)).toHaveLength(6);
  });

  it("3 个工作台的浮层 id 都唯一可寻址", () => {
    const ids = VIEW_CATEGORIES.map((category) => navMenuId(category.id));
    expect(new Set(ids).size).toBe(3);
    expect(ids).toEqual(["nav-menu-dependencies", "nav-menu-domains", "nav-menu-flow"]);
  });
});