import type { ReactElement, ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import type { ArchNode } from "../api/types";
import {
  ARCH_ACTIVE_NODE_BUDGET,
  ArchBreadcrumb,
  ArchGuardrailBanner,
  directoryTypeModelScope,
  overActiveNodeBudget,
  scopeSegments,
  type PendingExpansion,
} from "./archChrome";

/** 一个 422 文件、12 个直接子项的大目录。 */
function container(overrides: Partial<ArchNode> = {}): ArchNode {
  return {
    id: "group:src/api",
    label: "api",
    path: "src/api",
    kind: "directory",
    unit_kind: "directory",
    instability: 0,
    expanded: false,
    file_count: 422,
    directory_count: 12,
    direct_child_count: 12,
    scope_path: "web/src/api",
    symbol_count: 320,
    loc: 42_000,
    scc_id: null,
    topo_layer: 0,
    has_cycle: false,
    in_degree: 0,
    out_degree: 0,
    is_test: false,
    ...overrides,
  };
}

type ButtonElement = ReactElement<{ children?: ReactNode; onClick?: () => void }>;

/** 从组件返回的元素树里按顺序收集全部 `<button>`（组件无 hooks，可直接当纯函数调用）。 */
function buttonsOf(node: ReactNode, found: ButtonElement[] = []): ButtonElement[] {
  if (Array.isArray(node)) {
    for (const child of node) buttonsOf(child, found);
    return found;
  }
  if (node === null || typeof node !== "object" || !("props" in node)) return found;
  const element = node as ButtonElement;
  if (typeof element.type === "function") {
    const render = element.type as (props: Record<string, unknown>) => ReactNode;
    buttonsOf(render(element.props as Record<string, unknown>), found);
    return found;
  }
  if (element.type === "button") found.push(element);
  buttonsOf(element.props.children, found);
  return found;
}

function labelsOf(buttons: ButtonElement[]): string[] {
  return buttons.map((button) =>
    typeof button.props.children === "string" ? button.props.children : String(button.props.children));
}

describe("架构画布的柔性护栏横幅", () => {
  it("warn 档：给出 DSM / 进入目录 / 仍然展开 / 取消四条普通按钮", () => {
    // 夹具里 path = `src/api`（逻辑路径）, scope_path = `web/src/api`（真实目录）。
    const onOpenInDsm = vi.fn();
    const onEnterScope = vi.fn();
    const onForceExpand = vi.fn();
    const onDismiss = vi.fn();
    const pending: PendingExpansion = { node: container(), status: "warn", projected: 620 };
    const tree = ArchGuardrailBanner({ pending, onOpenInDsm, onEnterScope, onForceExpand, onDismiss });
    const buttons = buttonsOf(tree);
    expect(labelsOf(buttons)).toEqual([
      "转到该目录 DSM",
      "进入此目录单独看",
      "仍然展开",
      "取消",
    ]);
    // 文案里必须给出预计活跃节点数与建议上限，用户才知道为什么被拦。
    const text = JSON.stringify(tree);
    expect(text).toContain("节点较多");
    expect(text).toContain("620");
    expect(text).toContain("250");

    // 作用域用的是真实目录前缀（`path` 是省略了 `src/` 源码根的逻辑路径）。
    buttons[0]!.props.onClick!();
    expect(onOpenInDsm).toHaveBeenCalledWith("web/src/api", true);
    buttons[1]!.props.onClick!();
    expect(onEnterScope).toHaveBeenCalledWith("web/src/api");
    buttons[2]!.props.onClick!();
    expect(onForceExpand).toHaveBeenCalledWith(pending.node);
    buttons[3]!.props.onClick!();
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it("block 档：文案改成「节点过多」且不再提供「仍然展开」", () => {
    const onForceExpand = vi.fn();
    const tree = ArchGuardrailBanner({
      pending: { node: container({ kind: "group", path: "src" }), status: "block", projected: 1_300 },
      onOpenInDsm: vi.fn(),
      onEnterScope: vi.fn(),
      onForceExpand,
      onDismiss: vi.fn(),
    });
    expect(labelsOf(buttonsOf(tree))).toEqual(["转到该目录 DSM", "进入此目录单独看", "取消"]);
    const text = JSON.stringify(tree);
    expect(text).toContain("节点过多");
    expect(text).toContain("1,300".replace(",", ""));
    expect(onForceExpand).not.toHaveBeenCalled();
  });

  it("没有子目录的容器转到 DSM 时按文件矩阵下钻", () => {
    const onOpenInDsm = vi.fn();
    const tree = ArchGuardrailBanner({
      pending: { node: container({ directory_count: 0 }), status: "warn", projected: 300 },
      onOpenInDsm,
      onEnterScope: vi.fn(),
      onForceExpand: vi.fn(),
      onDismiss: vi.fn(),
    });
    buttonsOf(tree)[0]!.props.onClick!();
    expect(onOpenInDsm).toHaveBeenCalledWith("web/src/api", false);
  });
});

describe("架构作用域面包屑", () => {
  it("按 / 拆分作用域，任一级都能点回上层", () => {
    const onEnterScope = vi.fn();
    const onOpenInDsm = vi.fn();
    const tree = ArchBreadcrumb({ scope: "src/api", onEnterScope, onOpenInDsm });
    const buttons = buttonsOf(tree);
    // 当前段「api」是纯上下文（不可点），祖先段可点回上层；主动作拆成独立按钮。
    expect(labelsOf(buttons)).toEqual(["全局", "src", "在 DSM 查看此目录"]);
    const rendered = renderToStaticMarkup(tree);
    expect(rendered).toContain(">api<");
    expect(rendered).toContain("is-current");
    expect(rendered).not.toContain("arch-breadcrumb");
    buttons[0]!.props.onClick!();
    expect(onEnterScope).toHaveBeenLastCalledWith(null);
    buttons[1]!.props.onClick!();
    expect(onEnterScope).toHaveBeenLastCalledWith("src");
    buttons[2]!.props.onClick!();
    expect(onOpenInDsm).toHaveBeenCalledWith("src/api", true);
  });

  it("无作用域时不渲染面包屑，且分段结果稳定", () => {
    expect(ArchBreadcrumb({ scope: null, onEnterScope: vi.fn(), onOpenInDsm: vi.fn() })).toBeNull();
    expect(scopeSegments(null)).toEqual([]);
    expect(scopeSegments("/src/api/")).toEqual(["src", "api"]);
  });
});
describe("无 karta.arch.toml 兜底：目录级类型模型入口（§8）", () => {
  it("只有目录/包级节点可进入类型模型，作用域取真实磁盘目录", () => {
    expect(directoryTypeModelScope(container({ scope_path: "web/src/api", path: "src/api" }))).toBe("web/src/api");
    expect(directoryTypeModelScope(container({ scope_path: "", path: "src/api" }))).toBe("src/api");
    expect(directoryTypeModelScope(container({ kind: "group", scope_path: "crates/karta-core/", path: "karta-core" }))).toBe("crates/karta-core");
  });

  it("文件节点、空路径与根目录不给出误导入口", () => {
    expect(directoryTypeModelScope(container({ kind: "file", path: "src/main.rs", scope_path: "" }))).toBeNull();
    expect(directoryTypeModelScope(container({ scope_path: "", path: "" }))).toBeNull();
    expect(directoryTypeModelScope(container({ scope_path: ".", path: "." }))).toBeNull();
    expect(directoryTypeModelScope(null)).toBeNull();
    expect(directoryTypeModelScope(undefined)).toBeNull();
  });
});

describe("架构活跃节点预算：>500 提示并一键 DSM", () => {
  it("阈值是 500，等于上限仍可渲染，超出才提示", () => {
    expect(ARCH_ACTIVE_NODE_BUDGET).toBe(500);
    expect(overActiveNodeBudget(0)).toBe(false);
    expect(overActiveNodeBudget(ARCH_ACTIVE_NODE_BUDGET)).toBe(false);
    expect(overActiveNodeBudget(ARCH_ACTIVE_NODE_BUDGET + 1)).toBe(true);
    expect(overActiveNodeBudget(20_000)).toBe(true);
  });
});
