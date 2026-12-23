/**
 * 顶栏三大核心工作台、「工作台最近访问形态」记忆与锚定浮层的键盘语义。
 *
 * 本文件包含:
 * - [`ViewCategory`]/[`VIEW_CATEGORIES`]/[`VIEW_LABELS`] —3 个工作台与 10 个平级一等视图的纯数据映射;
 * - [`VIEW_DESCRIPTIONS`]/[`subviewDescription`] —浮层里每个子视图的一句话说明;
 * - [`categoryOfView`]/[`isViewKind`]/[`viewsOfCategory`]/[`targetViewForCategory`] —纯函数派生，
 *   不改 URL 中扁平 `v=` 的语义;
 * - [`menuKeyCommand`] —浮层按键语义（Escape/Tab 关闭，↑↓←→/Home/End 组内移动）;
 * - [`createCategoryMemory`] —最近视图记忆;`localStorage` 不可用或写入失败时退化为内存记忆。
 *
 * 约束（`docs/workbench-layout-spec.md` L0.2）:
 * - 顶栏只有 3 个工作台：结构与依赖 / 业务领域与治理 / 业务流程与状态；
 * - 10 个平级一等视图顺序即浮层顺序，首项是该工作台的默认视图；
 * - URL 的 `#v=` 取值为**平级视图 ID**（`architecture` … `flow`）；工作台由
 *   [`categoryOfView`] 纯函数派生，URL 里不出现工作台 ID，也不存在别名或平行入口。
 */

import type { ViewKind } from "../api/types";

/**
 * 三大核心工作台 ID。
 *
 * 这是**稳定的 UI 分组标识**，不出现在 URL 里：URL 只保存子形态 ID，两者通过
 * [`categoryOfView`] 纯函数关联，不存第二份分类表。
 */
export type ViewCategory = "dependencies" | "domains" | "flow";

export interface ViewCategoryMeta {
  id: ViewCategory;
  /** 顶栏主按钮文案（工作台名）。 */
  label: string;
  /** 工作台承载的核心问题；顶栏 tooltip 与浮层说明共用，避免两处文案漂移。 */
  summary: string;
  /** 该工作台下的子视图（形态），顺序即浮层顺序；首项是「无记忆时」的默认形态。 */
  views: readonly ViewKind[];
}

export const VIEW_CATEGORIES: readonly ViewCategoryMeta[] = [
  {
    id: "dependencies",
    label: "结构与依赖",
    summary: "物理分层、依赖矩阵、接口契约、数据模型、异步事件与符号上下游关系",
    views: ["architecture", "dsm", "contracts", "data_model", "events", "butterfly"],
  },
  {
    id: "domains",
    label: "业务领域与治理",
    summary: "四角色域边界、双视角 Treemap、物理-逻辑对齐与审计回写",
    // 图 2：默认角色分区边界，Treemap / Alluvial 并列；规则缺失边与只看违规收进主视图。
    views: ["domain_governance", "treemap", "alignment"],
  },
  {
    id: "flow",
    label: "业务流程与状态",
    summary: "从业务入口展开的请求生命周期：横泳道 + Outcome Matrix、时序、决策树与副作用切片四形态同源",
    // 图 3：四种形态读同一份 BusinessFlowView（不是四条平行通道）；状态变更/事务与副作用就是其中两屏。
    views: ["flow"],
  },
];

export const VIEW_LABELS: Record<ViewKind, string> = {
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
};

/** 浮层条目的一句话说明；纯展示数据，与十个一等视图的职责一一对应。 */
export const VIEW_DESCRIPTIONS: Record<ViewKind, string> = {
  architecture: "物理目录与包的依赖分层、循环依赖与模块边界",
  dsm: "模块或文件依赖矩阵、双向耦合与上三角环路",
  contracts: "HTTP / RPC / MCP 接口、处理方、数据与事件副作用",
  data_model: "数据库表读写所有权、多模块共写风险与外键 ERD",
  events: "异步消息通道、发布方与消费方及孤立通道",
  butterfly: "单符号上下游邻域扇面与两点最短依赖路径",
  domain_governance: "业务域四角色分层、规则越界与治理审计",
  treemap: "按代码体积对比物理目录与业务域的占比和耦合热点",
  alignment: "物理目录与逻辑业务域的对齐度与错位文件流带",
  flow: "从业务入口展开的调用步骤、分支终态与副作用",
};

export function subviewDescription(view: ViewKind): string {
  return VIEW_DESCRIPTIONS[view];
}

const ALL_VIEWS: readonly ViewKind[] = VIEW_CATEGORIES.flatMap((category) => [...category.views]);
const viewSet = new Set<string>(ALL_VIEWS);

/** 扁平 `v=` 值的合法集合：10 个平级一等视图 ID。 */
export function isViewKind(value: string | null | undefined): value is ViewKind {
  return value !== null && value !== undefined && viewSet.has(value);
}

/**
 * 视图 → 工作台（10 个平级视图全覆盖）。
 *
 * - `dependencies`：architecture / dsm / contracts / data_model / events / butterfly；
 * - `domains`：domain_governance / treemap / alignment；
 * - `flow`：flow。
 *
 * 用 `switch` 而非查表：新增形态时 TypeScript 的穷尽检查会让这里编译失败，
 * 不会漏掉任何一个形态而导致顶栏「无激活工作台」。
 */
export function categoryOfView(view: ViewKind): ViewCategory {
  switch (view) {
    case "architecture":
    case "dsm":
    case "contracts":
    case "data_model":
    case "events":
    case "butterfly":
      return "dependencies";
    case "domain_governance":
    case "alignment":
    case "treemap":
      return "domains";
    case "flow":
      return "flow";
  }
}

export function categoryLabel(category: ViewCategory): string {
  return VIEW_CATEGORIES.find((item) => item.id === category)?.label ?? category;
}

export function categorySummary(category: ViewCategory): string {
  return VIEW_CATEGORIES.find((item) => item.id === category)?.summary ?? "";
}

export function viewsOfCategory(category: ViewCategory): readonly ViewKind[] {
  return VIEW_CATEGORIES.find((item) => item.id === category)?.views ?? [];
}

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

/**
 * 最近形态记忆键。
 *
 * 直接存工作台 → 形态的映射；读回时逐条按 [`categoryOfView`] 校验，
 * 不属于该工作台的脏值一律丢弃（不做任何跨版本迁移）。
 */
export const CATEGORY_STORAGE_KEY = "karta.view-category.v1";

export interface CategoryMemory {
  /** 该工作台最近访问的子视图;没有有效记忆时返回 `null`。 */
  get(category: ViewCategory): ViewKind | null;
  /** 记录一次访问;只保留每个工作台最近的一个子视图。 */
  remember(view: ViewKind): void;
}

type CategoryMap = Partial<Record<ViewCategory, ViewKind>>;

function parseCategoryMap(raw: string): CategoryMap {
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object") return {};
    const result: CategoryMap = {};
    for (const category of VIEW_CATEGORIES) {
      const candidate = (parsed as Record<string, unknown>)[category.id];
      if (typeof candidate !== "string" || !isViewKind(candidate)) continue;
      if (categoryOfView(candidate) !== category.id) continue;
      // 记忆只接受该工作台主菜单里存在的形态。
      if (!category.views.includes(candidate)) continue;
      result[category.id] = candidate;
    }
    return result;
  } catch {
    return {};
  }
}

/**
 * 创建最近视图记忆。
 *
 * `storage` 为 `null` 或读写抛错（隐私模式、配额、跨域沙箱）时，本次会话仍保留内存记忆，
 * 只是刷新后回到该工作台的默认形态。
 */
export function createCategoryMemory(
  storage: StorageLike | null,
  key = CATEGORY_STORAGE_KEY,
): CategoryMemory {
  let memory: CategoryMap = {};
  if (storage) {
    try {
      const raw = storage.getItem(key);
      if (raw) memory = parseCategoryMap(raw);
    } catch {
      memory = {};
    }
  }
  return {
    get(category) {
      const view = memory[category];
      if (!view) return null;
      return categoryOfView(view) === category ? view : null;
    },
    remember(view) {
      const category = categoryOfView(view);
      // 只记住能在主菜单直达的形态。
      const meta = VIEW_CATEGORIES.find((item) => item.id === category);
      if (!meta || !meta.views.includes(view)) return;
      memory = { ...memory, [category]: view };
      if (!storage) return;
      try {
        storage.setItem(key, JSON.stringify(memory));
      } catch {
        // 写入被禁用时保留内存记忆，UI 行为不退化。
      }
    },
  };
}

/** 浏览器存储访问本身也可能抛错，因此在这里统一兜底。 */
export function browserCategoryStorage(): StorageLike | null {
  if (typeof window === "undefined") return null;
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

/**
 * 点击工作台时应该切换到哪个子视图:
 * - 已在该工作台 → 保持当前视图（重复点击不跳走）;
 * - 否则恢复该工作台最近访问视图;
 * - 没有记忆 → 该工作台第一个子视图（结构与依赖=分层架构、业务领域=业务域边界、流程=业务流程）。
 */
export function targetViewForCategory(
  category: ViewCategory,
  current: ViewKind,
  memory: Pick<CategoryMemory, "get">,
): ViewKind {
  if (categoryOfView(current) === category) return current;
  const remembered = memory.get(category);
  if (remembered && categoryOfView(remembered) === category) return remembered;
  return viewsOfCategory(category)[0] ?? current;
}

export type MenuMove = "next" | "prev" | "first" | "last";

/** 浮层按键语义：Escape/Tab 关闭，↑/→ 下一个、↑/← 上一个，Home/End 首尾，其余不拦截。 */
export type MenuKeyCommand =
  | { type: "close" }
  | { type: "focus"; index: number }
  | null;

function menuMoveFor(key: string): MenuMove | null {
  switch (key) {
    case "ArrowDown":
    case "ArrowRight":
      return "next";
    case "ArrowUp":
    case "ArrowLeft":
      return "prev";
    case "Home":
      return "first";
    case "End":
      return "last";
    default:
      return null;
  }
}

/** 计算移动后的焦点下标；首尾循环，`count<=0` 时回到 0。 */
function menuIndexAfter(move: MenuMove, index: number, count: number): number {
  if (count <= 0) return 0;
  const safe = ((index % count) + count) % count;
  switch (move) {
    case "next":
      return (safe + 1) % count;
    case "prev":
      return (safe - 1 + count) % count;
    case "first":
      return 0;
    case "last":
      return count - 1;
  }
}

export function menuKeyCommand(key: string, index: number, count: number): MenuKeyCommand {
  if (key === "Escape" || key === "Tab") return { type: "close" };
  const move = menuMoveFor(key);
  if (!move) return null;
  return { type: "focus", index: menuIndexAfter(move, index, count) };
}