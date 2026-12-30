import { describe, expect, it } from "vitest";
import type { ActiveViewKind } from "../api/types";
import {
  CATEGORY_STORAGE_KEY,
  VIEW_CATEGORIES,
  VIEW_DESCRIPTIONS,
  VIEW_LABELS,
  categoryLabel,
  categoryOfView,
  createCategoryMemory,
  isViewKind,
  subviewDescription,
  targetViewForCategory,
  viewsOfCategory,
  type StorageLike,
  type ViewCategory,
} from "./navCategories";

const ACTIVE_VIEWS: ActiveViewKind[] = [
  "architecture", "dsm", "butterfly",
  "domain_governance", "treemap", "alignment",
  "flow", "data_model",
];

const CATEGORY_OF: Record<ActiveViewKind, ViewCategory> = {
  architecture: "dependencies",
  dsm: "dependencies",
  butterfly: "dependencies",
  domain_governance: "domains",
  treemap: "domains",
  alignment: "domains",
  flow: "flow",
  data_model: "flow",
};

function memoryStorage(initial?: string): StorageLike & { writes: string[] } {
  let value = initial ?? null;
  return {
    writes: [],
    getItem() { return value; },
    setItem(_key, next) { value = next; this.writes.push(next); },
  };
}

describe("顶栏三大工作台与八个活动视图", () => {
  it("顶栏 3 个工作台按规范顺序承载 3 / 2 / 3 共 8 个视图", () => {
    expect(VIEW_CATEGORIES.map((category) => [category.label, [...category.views]])).toEqual([
      ["结构与依赖", ["architecture", "dsm", "butterfly"]],
      ["业务与数据", ["flow", "data_model"]],
      ["领域与治理", ["domain_governance", "treemap", "alignment"]],
    ]);
    expect(VIEW_CATEGORIES.map((category) => category.views.length)).toEqual([3, 2, 3]);
    for (const view of ACTIVE_VIEWS) {
      expect(categoryOfView(view)).toBe(CATEGORY_OF[view]);
      expect(viewsOfCategory(categoryOfView(view))).toContain(view);
    }
  });

  it("文案与说明齐全唯一，旧 contracts/events 不再合法", () => {
    for (const view of ACTIVE_VIEWS) {
      expect(isViewKind(view)).toBe(true);
      expect(VIEW_LABELS[view].trim()).not.toBe("");
      expect(subviewDescription(view).trim()).not.toBe("");
      expect(VIEW_DESCRIPTIONS[view]).toBe(subviewDescription(view));
    }
    expect(new Set(ACTIVE_VIEWS.map((view) => VIEW_LABELS[view])).size).toBe(ACTIVE_VIEWS.length);
    expect(new Set(ACTIVE_VIEWS.map((view) => subviewDescription(view))).size).toBe(ACTIVE_VIEWS.length);
    for (const rejected of ["contracts", "events", "boundaries", "flow_mode", "dependencies", "domains", "flow", "unknown", ""]) {
      if (rejected === "flow") continue;
      expect(isViewKind(rejected)).toBe(false);
    }
    expect(categoryLabel("dependencies")).toBe("结构与依赖");
    expect(categoryLabel("domains")).toBe("领域与治理");
    expect(categoryLabel("flow")).toBe("业务与数据");
  });

  it("工作台记忆只接受活动视图，旧值/错类事件被丢弃，读写抛错退化为内存", () => {
    const storage = memoryStorage(JSON.stringify({
      dependencies: "contracts",
      domains: "treemap",
      flow: "flow",
    }));
    const memory = createCategoryMemory(storage);
    expect(memory.get("dependencies")).toBeNull();
    expect(memory.get("domains")).toBe("treemap");
    (memory.remember as (view: string) => void)("events");
    memory.remember("dsm");
    expect(memory.get("dependencies")).toBe("dsm");
    expect(JSON.parse(storage.writes.at(-1)!).dependencies).toBe("dsm");

    expect(targetViewForCategory("dependencies", "flow", memory)).toBe("dsm");
    expect(targetViewForCategory("domains", "architecture", memory)).toBe("treemap");
    expect(targetViewForCategory("flow", "dsm", memory)).toBe("flow");
    expect(targetViewForCategory("flow", "flow", memory)).toBe("flow");
    expect(targetViewForCategory("dependencies", "treemap", memory)).toBe("dsm");
    memory.remember("data_model");
    expect(targetViewForCategory("flow", "architecture", memory)).toBe("data_model");

    const broken: StorageLike = {
      getItem() { throw new Error("denied"); },
      setItem() { throw new Error("denied"); },
    };
    const fallback = createCategoryMemory(broken);
    expect(fallback.get("flow")).toBeNull();
    expect(() => fallback.remember("flow")).not.toThrow();
    expect(fallback.get("flow")).toBe("flow");
    expect(CATEGORY_STORAGE_KEY).toContain("karta.view-category");
  });
});
