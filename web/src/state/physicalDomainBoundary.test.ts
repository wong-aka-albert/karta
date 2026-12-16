import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { archParams } from "../api/params";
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
    const sidebar = read("../components/LeftSidebar.tsx");
    expect(sidebar).not.toContain('label="包含树"');
    expect(sidebar).not.toContain("业务域包含树");
    expect(sidebar).not.toContain("archTreeMode");
    expect(sidebar).toContain("逻辑业务域树不再混进这里");
  });

  it("架构边证据与 DSM 证据树都固定物理口径，不读取旧 archTreeMode", () => {
    const app = read("../App.tsx");
    const dsm = read("../views/DsmView.tsx");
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
      "reflexion",
      "domain",
    ] as const;
    for (const view of logicalDomainViews) {
      expect(categoryOfView(view)).toBe("domains");
    }
    // domain（领域类型模型）是业务域边界 L2 的 L3 下钻：保留深链，但不在主菜单单列。
    expect(viewsOfCategory("domains")).toContain("domain_governance");
    expect(viewsOfCategory("domains")).toContain("treemap");
    expect(viewsOfCategory("domains")).toContain("alignment");
    expect(viewsOfCategory("domains")).toContain("reflexion");
    expect(viewsOfCategory("domains")).not.toContain("domain");
    const dependencyViews = [...viewsOfCategory("dependencies")];
    for (const view of logicalDomainViews) {
      expect(dependencyViews).not.toContain(view);
    }
    // 三个工作台主菜单保持 7 / 4 / 1；隐藏的 domain 仅通过业务域边界或目录节点进入。
    expect(VIEW_CATEGORIES.map((category) => category.views.length)).toEqual([7, 4, 1]);
  });
});
