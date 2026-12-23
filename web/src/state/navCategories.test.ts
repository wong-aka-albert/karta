import { describe, expect, it } from "vitest";
import type { ViewKind } from "../api/types";
import {
  CATEGORY_STORAGE_KEY,
  VIEW_CATEGORIES,
  VIEW_DESCRIPTIONS,
  VIEW_LABELS,
  categoryLabel,
  categoryOfView,
  categorySummary,
  createCategoryMemory,
  isViewKind,
  menuKeyCommand,
  subviewDescription,
  targetViewForCategory,
  viewsOfCategory,
  type StorageLike,
  type ViewCategory,
} from "./navCategories";

/** 布局规范 L0.2 的 3 个工作台与 10 个平级视图权威映射。 */
const WORKBENCH_OF_VIEW: Record<ViewKind, ViewCategory> = {
  architecture: "dependencies",
  dsm: "dependencies",
  contracts: "dependencies",
  data_model: "dependencies",
  events: "dependencies",
  butterfly: "dependencies",
  domain_governance: "domains",
  alignment: "domains",
  treemap: "domains",
  flow: "flow",
};

const VIEW_KINDS: readonly ViewKind[] = [
  "architecture",
  "dsm",
  "contracts",
  "data_model",
  "events",
  "butterfly",
  "domain_governance",
  "alignment",
  "treemap",
  "flow",
];

function memoryStorage(initial: Record<string, string> = {}): StorageLike & { data: Record<string, string> } {
  const data = { ...initial };
  return {
    data,
    getItem: (key) => data[key] ?? null,
    setItem: (key, value) => {
      data[key] = value;
    },
  };
}

describe("顶栏三大工作台与十个平级视图映射", () => {
  it("10 个 ViewKind 恰好分到 3 个工作台（结构与依赖 6、业务领域 3、流程 1）", () => {
    for (const view of VIEW_KINDS) {
      expect(categoryOfView(view)).toBe(WORKBENCH_OF_VIEW[view]);
      expect(viewsOfCategory(categoryOfView(view))).toContain(view);
    }
    expect(VIEW_CATEGORIES.map((category) => category.id)).toEqual([
      "dependencies",
      "domains",
      "flow",
    ]);
    expect(VIEW_CATEGORIES.map((category) => category.views.length)).toEqual([6, 3, 1]);
    const all = VIEW_CATEGORIES.flatMap((category) => [...category.views]);
    expect(all).toHaveLength(10);
    expect(new Set(all).size).toBe(10);
    expect(all).not.toContain("boundaries");
    expect(all).not.toContain("domain");
    expect(all).not.toContain("path");
    expect(viewsOfCategory("dependencies")).toEqual([
      "architecture",
      "dsm",
      "contracts",
      "data_model",
      "events",
      "butterfly",
    ]);
    expect(viewsOfCategory("domains")).toEqual(["domain_governance", "treemap", "alignment"]);
    expect(viewsOfCategory("flow")).toEqual(["flow"]);
    expect(Object.keys(VIEW_LABELS).sort()).toEqual([...VIEW_KINDS].sort());
  });

  it("工作台与子视图文案按布局规范同步，ID/文案/说明唯一且非空", () => {
    expect(VIEW_CATEGORIES.map((category) => category.label)).toEqual([
      "结构与依赖",
      "业务领域与治理",
      "业务流程与状态",
    ]);
    expect(VIEW_LABELS).toEqual({
      architecture: "分层架构",
      dsm: "依赖矩阵",
      contracts: "接口契约",
      data_model: "数据模型",
      events: "异步事件",
      butterfly: "符号关系",
      domain_governance: "业务域边界",
      treemap: "代码体量图",
      alignment: "物理-逻辑对齐",
      flow: "业务流程",
    });
    const labels = VIEW_CATEGORIES.map((category) => category.label);
    expect(new Set(labels).size).toBe(3);
    for (const category of VIEW_CATEGORIES) {
      expect(categoryLabel(category.id)).toBe(category.label);
      expect(categorySummary(category.id)).toBe(category.summary);
      expect(category.summary.length).toBeGreaterThan(0);
    }
    expect(new Set(VIEW_CATEGORIES.map((category) => category.summary)).size).toBe(3);
    expect(VIEW_CATEGORIES.map((category) => category.views[0])).toEqual([
      "architecture",
      "domain_governance",
      "flow",
    ]);
  });

  it("10 个平级视图 ID 全部合法；boundaries、旧下线形态、工作台 ID 与未知值一律拒绝", () => {
    for (const view of VIEW_KINDS) {
      expect(isViewKind(view)).toBe(true);
    }
    for (const retired of ["boundaries", "domain", "reflexion", "path", "unknown"]) {
      expect(isViewKind(retired)).toBe(false);
    }
    expect(isViewKind("dependencies")).toBe(false);
    expect(isViewKind("domains")).toBe(false);
    expect(isViewKind("")).toBe(false);
    expect(isViewKind(null)).toBe(false);
    expect(isViewKind(undefined)).toBe(false);
  });

  it("10 个视图派生出的工作台逐条一致", () => {
    for (const [view, workbench] of Object.entries(WORKBENCH_OF_VIEW) as Array<[ViewKind, ViewCategory]>) {
      expect(isViewKind(view)).toBe(true);
      expect(categoryOfView(view)).toBe(workbench);
      expect(categoryLabel(categoryOfView(view))).toBe(
        workbench === "dependencies"
          ? "结构与依赖"
          : workbench === "domains"
            ? "业务领域与治理"
            : "业务流程与状态",
      );
    }
  });

  it("点击工作台恢复最近访问视图；已在同类时保持当前视图；无记忆回退首视图", () => {
    const memory = createCategoryMemory(memoryStorage());
    memory.remember("dsm");
    memory.remember("data_model");
    memory.remember("treemap");
    memory.remember("flow");

    expect(targetViewForCategory("dependencies", "flow", memory)).toBe("data_model");
    expect(targetViewForCategory("domains", "architecture", memory)).toBe("treemap");
    expect(targetViewForCategory("flow", "dsm", memory)).toBe("flow");
    expect(targetViewForCategory("domains", "domain_governance", memory)).toBe("domain_governance");

    const empty = createCategoryMemory(null);
    expect(targetViewForCategory("dependencies", "flow", empty)).toBe("architecture");
    expect(targetViewForCategory("domains", "butterfly", empty)).toBe("domain_governance");
    expect(targetViewForCategory("flow", "architecture", empty)).toBe("flow");
  });

  it("最近视图按工作台持久化，boundaries 等脏值与跨工作台的值被丢弃", () => {
    const storage = memoryStorage();
    const first = createCategoryMemory(storage);
    first.remember("dsm");
    first.remember("butterfly");
    expect(JSON.parse(storage.data[CATEGORY_STORAGE_KEY] ?? "{}")).toEqual({
      dependencies: "butterfly",
    });

    const reloaded = createCategoryMemory(storage);
    expect(reloaded.get("dependencies")).toBe("butterfly");
    expect(reloaded.get("domains")).toBeNull();
    expect(reloaded.get("flow")).toBeNull();

    const corrupted = createCategoryMemory(memoryStorage({
      [CATEGORY_STORAGE_KEY]: JSON.stringify({
        dependencies: "boundaries",
        domains: "flow",
        flow: "butterfly",
      }),
    }));
    expect(corrupted.get("dependencies")).toBeNull();
    expect(corrupted.get("domains")).toBeNull();
    expect(corrupted.get("flow")).toBeNull();
  });

  it("记忆按工作台逐条校验：跨工作台的值一律丢弃", () => {
    const mixed = createCategoryMemory(memoryStorage({
      [CATEGORY_STORAGE_KEY]: JSON.stringify({ flow: "butterfly", domains: "treemap" }),
    }));
    expect(mixed.get("flow")).toBeNull();
    expect(mixed.get("domains")).toBe("treemap");
  });

  it("浮层说明对 10 个视图齐全且互不相同", () => {
    const kinds = Object.keys(VIEW_DESCRIPTIONS) as ViewKind[];
    expect(kinds.sort()).toEqual(Object.keys(VIEW_LABELS).sort());
    for (const view of kinds) {
      const text = subviewDescription(view);
      expect(text.length).toBeGreaterThan(0);
      expect(text).not.toContain("undefined");
    }
    expect(new Set(kinds.map(subviewDescription)).size).toBe(kinds.length);
  });

  it("浮层键盘语义：Escape/Tab 关闭，方向键与 Home/End 组内循环", () => {
    expect(menuKeyCommand("Escape", 0, 3)).toEqual({ type: "close" });
    expect(menuKeyCommand("Tab", 1, 3)).toEqual({ type: "close" });
    expect(menuKeyCommand("ArrowDown", 0, 3)).toEqual({ type: "focus", index: 1 });
    expect(menuKeyCommand("ArrowRight", 2, 3)).toEqual({ type: "focus", index: 0 });
    expect(menuKeyCommand("ArrowUp", 0, 3)).toEqual({ type: "focus", index: 2 });
    expect(menuKeyCommand("ArrowLeft", 1, 3)).toEqual({ type: "focus", index: 0 });
    expect(menuKeyCommand("Home", 2, 3)).toEqual({ type: "focus", index: 0 });
    expect(menuKeyCommand("End", 0, 3)).toEqual({ type: "focus", index: 2 });
    expect(menuKeyCommand("Enter", 0, 3)).toBeNull();
    expect(menuKeyCommand(" ", 0, 3)).toBeNull();
    expect(menuKeyCommand("a", 0, 3)).toBeNull();
    expect(menuKeyCommand("ArrowDown", 0, 0)).toEqual({ type: "focus", index: 0 });
  });

  it("localStorage 读写抛错时退化为内存记忆而不是崩溃", () => {
    let writes = 0;
    const broken: StorageLike = {
      getItem: () => {
        throw new Error("private mode");
      },
      setItem: () => {
        writes += 1;
        throw new Error("quota exceeded");
      },
    };
    const memory = createCategoryMemory(broken);
    expect(memory.get("flow")).toBeNull();
    expect(() => memory.remember("events")).not.toThrow();
    expect(writes).toBe(1);
    expect(memory.get("dependencies")).toBe("events");
    expect(targetViewForCategory("dependencies", "treemap", memory)).toBe("events");
  });
});
