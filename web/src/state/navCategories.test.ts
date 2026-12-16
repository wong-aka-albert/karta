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

/** ADR-2 的 3 大核心工作台与 13 个子形态的权威映射（测试里独立写一份，防止两处同时写错）。 */
const WORKBENCH_OF_VIEW: Record<ViewKind, ViewCategory> = {
  architecture: "dependencies",
  dsm: "dependencies",
  contracts: "dependencies",
  data_model: "dependencies",
  events: "dependencies",
  butterfly: "dependencies",
  path: "dependencies",
  reflexion: "domains",
  domain: "domains",
  domain_governance: "domains",
  alignment: "domains",
  treemap: "domains",
  flow: "flow",
};

/** 全部 13 个子形态 ID（URL 的 `v=` 取值集合）。 */
const VIEW_KINDS: readonly ViewKind[] = [
  "architecture",
  "dsm",
  "contracts",
  "data_model",
  "events",
  "butterfly",
  "path",
  "reflexion",
  "domain",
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

describe("顶栏三大核心工作台映射", () => {
  it("13 个扁平形态恰好分到 3 个工作台（依赖全景 7、业务领域 4、流程 1；domain 仅作 L3 深链）", () => {
    for (const view of VIEW_KINDS) {
      expect(categoryOfView(view)).toBe(WORKBENCH_OF_VIEW[view]);
    }
    for (const view of VIEW_KINDS) {
      if (view === "domain") {
        // 领域类型模型仍是合法子形态，但不再列为任何工作台主菜单入口。
        expect(viewsOfCategory(categoryOfView(view))).not.toContain(view);
      } else {
        expect(viewsOfCategory(categoryOfView(view))).toContain(view);
      }
    }
    expect(VIEW_CATEGORIES.map((category) => category.id)).toEqual([
      "dependencies",
      "domains",
      "flow",
    ]);
    expect(VIEW_CATEGORIES.map((category) => category.views.length)).toEqual([7, 4, 1]);
    const all = VIEW_CATEGORIES.flatMap((category) => [...category.views]);
    expect(all).toHaveLength(12);
    expect(new Set(all).size).toBe(12);
    expect(all).not.toContain("domain");
    // 文案/说明表仍覆盖全部 13 个子形态（深链与工具提示可用）。
    expect(Object.keys(VIEW_LABELS).sort()).toEqual([...VIEW_KINDS].sort());
  });

  it("顶栏文案是 3 大核心工作台，ID/文案/说明都唯一且非空", () => {
    expect(VIEW_CATEGORIES.map((category) => category.label)).toEqual([
      "依赖全景",
      "业务领域与治理",
      "业务流程与状态",
    ]);
    const labels = VIEW_CATEGORIES.map((category) => category.label);
    expect(new Set(labels).size).toBe(3);
    for (const category of VIEW_CATEGORIES) {
      expect(categoryLabel(category.id)).toBe(category.label);
      expect(categorySummary(category.id)).toBe(category.summary);
      expect(category.summary.length).toBeGreaterThan(0);
    }
    expect(new Set(VIEW_CATEGORIES.map((category) => category.summary)).size).toBe(3);
    // 默认形态 = 浮层首项：依赖全景→分层架构、业务领域→四角色边界、流程→执行流。
    expect(VIEW_CATEGORIES.map((category) => category.views[0])).toEqual([
      "architecture",
      "domain_governance",
      "flow",
    ]);
  });

  it("13 个子形态 ID 全部合法，工作台 ID 与未知值一律拒绝", () => {
    for (const view of VIEW_KINDS) {
      expect(isViewKind(view)).toBe(true);
    }
    expect(isViewKind("unknown")).toBe(false);
    // 工作台 ID 不是合法的 `v=`：URL 只保存子形态。
    expect(isViewKind("dependencies")).toBe(false);
    expect(isViewKind("domains")).toBe(false);
    expect(isViewKind("")).toBe(false);
    expect(isViewKind(null)).toBe(false);
    expect(isViewKind(undefined)).toBe(false);
  });

  it("13 个子形态派生出的工作台与 ADR-2 逐条一致", () => {
    const cases: Array<[ViewKind, ViewCategory]> = [
      ["architecture", "dependencies"],
      ["dsm", "dependencies"],
      ["contracts", "dependencies"],
      ["data_model", "dependencies"],
      ["events", "dependencies"],
      ["butterfly", "dependencies"],
      ["path", "dependencies"],
      ["domain_governance", "domains"],
      ["treemap", "domains"],
      ["alignment", "domains"],
      ["reflexion", "domains"],
      ["domain", "domains"],
      ["flow", "flow"],
    ];
    for (const [view, workbench] of cases) {
      expect(isViewKind(view)).toBe(true);
      expect(categoryOfView(view)).toBe(workbench);
      expect(categoryLabel(categoryOfView(view))).toBe(
        workbench === "dependencies"
          ? "依赖全景"
          : workbench === "domains"
            ? "业务领域与治理"
            : "业务流程与状态",
      );
    }
  });

  it("点击工作台恢复最近访问形态；已在同类时保持当前形态；无记忆回退首形态", () => {
    const memory = createCategoryMemory(memoryStorage());
    memory.remember("dsm");
    memory.remember("contracts");
    memory.remember("treemap");
    memory.remember("flow");

    expect(targetViewForCategory("dependencies", "flow", memory)).toBe("contracts");
    expect(targetViewForCategory("domains", "architecture", memory)).toBe("treemap");
    expect(targetViewForCategory("flow", "dsm", memory)).toBe("flow");
    // 已在该工作台：重复点击不跳回最近形态之外。
    expect(targetViewForCategory("domains", "domain", memory)).toBe("domain");

    const empty = createCategoryMemory(null);
    expect(targetViewForCategory("dependencies", "flow", empty)).toBe("architecture");
    expect(targetViewForCategory("domains", "path", empty)).toBe("domain_governance");
    expect(targetViewForCategory("flow", "architecture", empty)).toBe("flow");
  });

  it("最近形态按工作台持久化，非法/跨工作台/下钻层值被丢弃", () => {
    const storage = memoryStorage();
    const first = createCategoryMemory(storage);
    first.remember("dsm");
    first.remember("butterfly");
    first.remember("domain");
    // domain 是业务域边界的 L3 下钻，不覆盖工作台最近入口，也不能成为工作台记忆。
    expect(JSON.parse(storage.data[CATEGORY_STORAGE_KEY] ?? "{}")).toEqual({
      dependencies: "butterfly",
    });

    const reloaded = createCategoryMemory(storage);
    expect(reloaded.get("dependencies")).toBe("butterfly");
    expect(reloaded.get("domains")).toBeNull();
    expect(reloaded.get("flow")).toBeNull();

    const corrupted = createCategoryMemory(memoryStorage({
      [CATEGORY_STORAGE_KEY]: JSON.stringify({
        dependencies: "domain",
        domains: "flow",
        flow: "butterfly",
      }),
    }));
    // 三条跨工作台/不可直达的记忆全部丢弃，不会让顶栏落到「无激活工作台」。
    expect(corrupted.get("dependencies")).toBeNull();
    expect(corrupted.get("domains")).toBeNull();
    expect(corrupted.get("flow")).toBeNull();
    expect(corrupted.get("domains")).not.toBe("flow");
  });

  it("记忆按工作台逐条校验：跨工作台的值一律丢弃", () => {
    // `flow: "butterfly"` 属于依赖全景，必须丢弃；合法值保留。
    const mixed = createCategoryMemory(memoryStorage({
      [CATEGORY_STORAGE_KEY]: JSON.stringify({ flow: "butterfly", domains: "treemap" }),
    }));
    expect(mixed.get("flow")).toBeNull();
    expect(mixed.get("domains")).toBe("treemap");
  });

  it("浮层说明对 13 个形态齐全且互不相同", () => {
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
    // 其他按键不拦截：Tab 之外的回车/空格仍交给按钮自身的激活行为。
    expect(menuKeyCommand("Enter", 0, 3)).toBeNull();
    expect(menuKeyCommand(" ", 0, 3)).toBeNull();
    expect(menuKeyCommand("a", 0, 3)).toBeNull();
    // 空列表不会产生越界下标。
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
    expect(() => memory.remember("contracts")).not.toThrow();
    expect(writes).toBe(1);
    expect(memory.get("dependencies")).toBe("contracts");
    expect(targetViewForCategory("dependencies", "domain", memory)).toBe("contracts");
  });
});