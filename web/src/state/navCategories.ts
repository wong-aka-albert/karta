/**
 * 顶栏三大核心工作台、「工作台最近访问形态」记忆与锚定浮层的键盘语义。
 *
 * 本文件包含:
 * - [`ViewCategory`]/[`VIEW_CATEGORIES`]/[`VIEW_LABELS`] —3 个核心工作台与 13 个子视图的纯数据映射;
 * - [`VIEW_DESCRIPTIONS`]/[`subviewDescription`] —浮层里每个子视图的一句话说明;
 * - [`categoryOfView`]/[`isViewKind`]/[`viewsOfCategory`]/[`targetViewForCategory`] —纯函数派生，
 *   不改 URL 中扁平 `v=` 的语义;
 * - [`menuKeyCommand`] —浮层按键语义（Escape/Tab 关闭，↑↓←→/Home/End 组内移动）;
 * - [`createCategoryMemory`] —最近视图记忆;`localStorage` 不可用或写入失败时退化为内存记忆。
 *
 * 约束（ADR-2，`docs/three-core-views-design.md`）:
 * - 顶栏只有 3 个核心工作台：依赖全景 / 业务领域与治理 / 业务流程与状态；
 * - 13 个子形态全部内化为工作台里的「形态」，顺序即浮层顺序，首项是该工作台的默认形态；
 * - URL 的 `#v=` 取值为**子形态 ID**（`architecture` … `events`）；工作台由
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
    label: "依赖全景",
    summary: "多粒度复合拓扑、DSM 矩阵，以及契约/数据表/事件通道的跨边界下钻",
    // 图 1：复合拓扑 ↔ DSM ↔ 局部 Butterfly/Path 下钻 + 跨边界通道过滤。
    views: ["architecture", "dsm", "contracts", "data_model", "events", "butterfly", "path"],
  },
  {
    id: "domains",
    label: "业务领域与治理",
    summary: "四角色域边界、双视角 Treemap、物理-逻辑对齐与审计回写；旧版类型模型仅保留目录兜底，不再作为业务域下钻入口",
    // 图 2：默认角色分区边界，Treemap / Alluvial 并列；聚类反射保留。
    // 领域类型模型不再作为独立主菜单入口，只从业务域边界 L2 或目录节点进入（L3）。
    views: ["domain_governance", "treemap", "alignment", "reflexion"],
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
  dsm: "DSM",
  treemap: "Treemap",
  reflexion: "域聚类与反射",
  events: "异步事件流",
  flow: "业务流程",
  butterfly: "蝴蝶流",
  path: "路径追踪",
  domain: "域内类型模型",
  domain_governance: "业务域边界",
  alignment: "物理-逻辑 Alluvial",
  contracts: "接口契约",
  data_model: "数据模型",
};

/** 浮层条目的一句话说明；纯展示数据，不新增任何分类语义。 */
export const VIEW_DESCRIPTIONS: Record<ViewKind, string> = {
  architecture: "分层与依赖推断出的模块层级（依赖全景默认形态）",
  dsm: "模块 × 模块依赖矩阵与环路",
  treemap: "按代码体积铺排并着色依赖",
  reflexion: "确定性业务域聚类与 arch.toml 四态校验",
  events: "发布方 → 事件通道 → 消费方的异步消息链路",
  flow: "从业务入口展开的请求管道、分支终态与副作用（四形态）",
  butterfly: "选中符号的上下游调用扇面",
  path: "两个符号之间的最短依赖链",
  domain: "旧版领域类型模型兜底（仅无业务域配置的仓库从目录节点进入；不在主菜单列出，也不再有业务域下钻入口）",
  domain_governance: "Entrypoint / ExportedApi / Internal / DataAccess 四角色分区与 Shared Dock（默认）",
  alignment: "物理目录到逻辑域的流带、错位文件与 V-measure / DoS / DoF",
  contracts: "HTTP / RPC / MCP 端点与处理方",
  data_model: "数据表读写所有权与 1–2 跳局部 ERD",
};

export function subviewDescription(view: ViewKind): string {
  return VIEW_DESCRIPTIONS[view];
}

/**
 * 旧版领域类型模型仅作为「无 karta.arch.toml 仓库」的 ArchView 目录兜底：
 * 不是工作台形态、不在任何菜单/记忆中列出；只保留 `#v=domain&domain_scope=...` 兜底深链解析。
 */
const LEGACY_FALLBACK_VIEWS: readonly ViewKind[] = ["domain"];

const ALL_VIEWS: readonly ViewKind[] = [
  ...VIEW_CATEGORIES.flatMap((category) => [...category.views]),
  ...LEGACY_FALLBACK_VIEWS,
];
const viewSet = new Set<string>(ALL_VIEWS);

/** 扁平 `v=` 值的合法集合：13 个子形态 ID。 */
export function isViewKind(value: string | null | undefined): value is ViewKind {
  return value !== null && value !== undefined && viewSet.has(value);
}

/**
 * 形态 → 工作台（13 个子形态全覆盖）。
 *
 * - `dependencies`：architecture / dsm / contracts / data_model / events / butterfly / path；
 * - `domains`：domain_governance / treemap / alignment / reflexion / domain；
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
    case "path":
      return "dependencies";
    case "reflexion":
    case "domain":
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
      // 记忆只接受该工作台主菜单里存在的形态：下钻层（domain）不能成为工作台入口。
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
      // 只记住能在主菜单直达的形态；进入 L3 类型模型不覆盖工作台最近入口。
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
 * - 没有记忆 → 该工作台第一个子视图（依赖全景=分层架构、业务领域=域聚类、流程=执行流）。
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