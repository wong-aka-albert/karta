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

  it("架构自治左栏没有包含树或逻辑域投影选项", () => {
    const controls = read("../views/controls/ArchitectureControls.tsx");
    expect(controls).not.toContain('label="包含树"');
    expect(controls).not.toContain("业务域包含树");
    expect(controls).not.toContain("archTreeMode");
    expect(controls).not.toContain("archInlineSamples");
    expect(controls).not.toContain("样本策略");
  });

  it("架构边证据与 DSM 证据树都固定物理口径，不读取旧 archTreeMode", () => {
    const app = read("../App.tsx");
    const dsm = read("../views/dsm/DsmView.tsx");
    expect(app).not.toContain("recipe.archTreeMode");
    expect(dsm).not.toContain("recipe.archTreeMode");
    expect(app).toContain('tree_mode: "physical"');
    expect(dsm).toContain('tree_mode: "physical"');
  });

  it("逻辑业务域视角全部收归「业务领域与治理」，结构与依赖不含任何逻辑域视图", () => {
    const logicalDomainViews = [
      "domain_governance",
      "treemap",
      "alignment",
    ] as const;
    for (const view of logicalDomainViews) {
      expect(categoryOfView(view)).toBe("domains");
    }
    expect(viewsOfCategory("domains")).toEqual(["domain_governance", "treemap", "alignment"]);
    expect(viewsOfCategory("domains")).not.toContain("domain");
    const dependencyViews = [...viewsOfCategory("dependencies")];
    for (const view of logicalDomainViews) {
      expect(dependencyViews).not.toContain(view);
    }
    // 三个工作台主菜单保持 3 / 2 / 3（结构与依赖 / 业务与数据 / 领域与治理），共 8 个活动视图。
    expect(VIEW_CATEGORIES.map((category) => category.views.length)).toEqual([3, 2, 3]);
  });
});
