import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { archParams } from "./params";
import { VIEW_CATEGORIES, categoryOfView, viewsOfCategory } from "./navCategories";
import { defaultRecipe } from "./recipe";

const read = (path: string) => readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");

describe("§1.6 物理架构与业务域架构边界：解耦双树", () => {
  it("分层架构只绑定物理工程结构：配方类型与运行时都没有包含树字段，参数恒为 physical", () => {
    const recipe = defaultRecipe();
    expect("archTreeMode" in recipe).toBe(false);
    expect(archParams(recipe)).toMatchObject({ tree_mode: "physical" });
    const stateSource = read("./recipe.ts");
    const urlSource = read("./recipeUrl.ts");
    expect(stateSource).not.toContain("archTreeMode");
    expect(stateSource).not.toContain("logical_domain");
    expect(urlSource).not.toContain("arch_tree_mode");
    expect(urlSource).not.toContain("archTreeMode");
  });

  it("分层架构默认看生产架构：隐藏测试默认开", () => {
    const recipe = defaultRecipe();
    expect(recipe.filters.hide_tests).toBe(true);
    expect(archParams(recipe).hide_tests).toBe(true);
  });

  it("左栏不再渲染「包含树」下拉框，分层架构没有逻辑域投影选项", () => {
    const sidebar = read("../components/shell/LeftSidebar.tsx");
    expect(sidebar).not.toContain('label="包含树"');
    expect(sidebar).not.toContain("业务域包含树");
    expect(sidebar).not.toContain("archTreeMode");
    expect(sidebar).toContain("逻辑业务域树不再混进这里");
  });

  it("架构边证据与 DSM 证据树都固定物理口径，不读取旧 archTreeMode", () => {
    const app = read("../App.tsx");
    const dsm = read("../views/dsm/DsmView.tsx");
    expect(app).not.toContain("recipe.archTreeMode");
    expect(dsm).not.toContain("recipe.archTreeMode");
    expect(app).toContain('tree_mode: "physical"');
    expect(dsm).toContain('tree_mode: "physical"');
  });

  it("逻辑业务域视角全部收归「业务领域与治理」，依赖全景不含任何逻辑域视图", () => {
    const logicalDomainViews = [
      "domain_governance",
      "treemap",
      "alignment",
    ] as const;
    for (const view of logicalDomainViews) {
      expect(categoryOfView(view)).toBe("domains");
    }
    // 业务领域与治理只有三形态；旧「域聚类与反射」不再有平行入口。
    expect(viewsOfCategory("domains")).toEqual(["domain_governance", "treemap", "alignment"]);
    expect(viewsOfCategory("domains")).not.toContain("domain");
    const dependencyViews = [...viewsOfCategory("dependencies")];
    for (const view of logicalDomainViews) {
      expect(dependencyViews).not.toContain(view);
    }
    // 三个工作台主菜单保持 6 / 3 / 1；路径查询已并入符号关系，隐藏的 domain 不再作为独立入口。
    expect(VIEW_CATEGORIES.map((category) => category.views.length)).toEqual([6, 3, 1]);
  });
});
