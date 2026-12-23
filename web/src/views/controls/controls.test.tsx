import { isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import type { ArchNode, ArchitectureView, DataClient, EntryCandidate, SymbolHit, ViewFilters } from "../../api/types";
import { kindIcon, shortPath } from "../../shared/ui";
import { defaultRecipe } from "../../state/recipe";
import { AlignmentControls } from "./AlignmentControls";
import { ArchitectureControls } from "./ArchitectureControls";
import { ButterflyControls, searchableFocusHit } from "./ButterflyControls";
import { DomainControls } from "./DomainControls";
import { DsmControls } from "./DsmControls";
import { FilterOptions, toggleRelationSelection } from "./FilterOptions";
import { FlowControls } from "./FlowControls";
import { endpointFallback, PathEndpointFields } from "./PathEndpointFields";
import { TreemapControls } from "./TreemapControls";

const bfHooks = vi.hoisted(() => {
  interface HookSlot { value?: unknown; deps: readonly unknown[] | null; cleanup?: (() => void) | undefined }
  const slots: HookSlot[] = [];
  let cursor = 0;
  let active = false;
  let dirty = false;
  let pending: Array<{ index: number; run: () => void | (() => void) }> = [];
  const state = <T,>(initial: T | (() => T)): [T, (next: unknown) => void] => {
    const index = cursor++;
    if (!slots[index]) {
      slots[index] = { value: typeof initial === "function" ? (initial as () => T)() : initial, deps: null };
    }
    const setValue = (next: unknown): void => {
      const slot = slots[index]!;
      const value = typeof next === "function" ? (next as (prev: unknown) => unknown)(slot.value) : next;
      if (!Object.is(slot.value, value)) {
        slot.value = value;
        dirty = true;
      }
    };
    return [slots[index]!.value as T, setValue];
  };
  const effect = (run: () => void | (() => void), deps: readonly unknown[]): void => {
    const index = cursor++;
    const prev = slots[index];
    const changed = !prev || prev.deps === null || prev.deps.length !== deps.length
      || deps.some((value, i) => !Object.is(value, prev.deps![i]));
    slots[index] = { value: prev?.value, deps: [...deps], ...(prev?.cleanup ? { cleanup: prev.cleanup } : {}) };
    if (changed) pending.push({ index, run });
  };
  return {
    state,
    effect,
    isActive: () => active,
    setActive: (value: boolean) => { active = value; },
    beginRender() { cursor = 0; pending = []; },
    flush() {
      const batch = pending.splice(0);
      for (const item of batch) {
        const slot = slots[item.index]!;
        slot.cleanup?.();
        slot.cleanup = undefined;
        const cleanup = item.run();
        if (typeof cleanup === "function") slot.cleanup = cleanup;
      }
    },
    takeDirty() { const value = dirty; dirty = false; return value; },
    reset() {
      for (const slot of slots) slot?.cleanup?.();
      slots.length = 0;
      pending = [];
      cursor = 0;
      active = false;
      dirty = false;
    },
  };
});

vi.mock("react", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react")>();
  return {
    ...actual,
    useState: ((initial: unknown) => (
      bfHooks.isActive() ? bfHooks.state(initial) : actual.useState(initial as never)
    )) as typeof actual.useState,
    useEffect: ((run: () => void | (() => void), deps?: readonly unknown[]) => {
      if (bfHooks.isActive()) bfHooks.effect(run, deps ?? []);
      else actual.useEffect(run, deps as unknown[]);
    }) as typeof actual.useEffect,
  };
});

function renderButterflyControlled(props: Parameters<typeof ButterflyControls>[0]): ReactElement {
  bfHooks.setActive(true);
  try {
    let tree: ReactElement | null = null;
    for (let pass = 0; pass < 8; pass++) {
      bfHooks.takeDirty();
      bfHooks.beginRender();
      tree = ButterflyControls(props) as ReactElement;
      bfHooks.flush();
      if (!bfHooks.takeDirty()) break;
    }
    return tree!;
  } finally {
    bfHooks.setActive(false);
  }
}

function collectJsxElements(node: ReactNode, predicate: (el: ReactElement<Record<string, unknown>>) => boolean): ReactElement<Record<string, unknown>>[] {
  const out: ReactElement<Record<string, unknown>>[] = [];
  const visit = (value: ReactNode): void => {
    if (Array.isArray(value)) { value.forEach(visit); return; }
    if (!isValidElement<Record<string, unknown>>(value)) return;
    if (predicate(value)) out.push(value);
    if (value.props.children !== undefined) visit(value.props.children as ReactNode);
  };
  visit(node);
  return out;
}

function jsxText(node: ReactNode): string {
  if (node === null || node === undefined || typeof node === "boolean") return "";
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(jsxText).join("");
  if (isValidElement<{ children?: ReactNode }>(node)) return jsxText(node.props.children);
  return "";
}

function visibleAndAccessibleStrings(tree: ReactNode): string[] {
  const strings = [jsxText(tree)];
  for (const el of collectJsxElements(tree, () => true)) {
    for (const key of ["title", "aria-label"] as const) {
      const value = el.props[key];
      if (typeof value === "string") strings.push(value);
    }
  }
  return strings;
}

const noop = () => undefined;
const filters: ViewFilters = {
  hide_tests: true,
  extracted_only: false,
  relations: ["calls", "imports"],
};

function renderAll(): string {
  const recipe = defaultRecipe();
  return [
    renderToStaticMarkup(
      <ArchitectureControls
        architecture={null}
        recipe={recipe}
        filters={filters}
        reduce={recipe.reduce}
        expandCross={recipe.expandCross}
        onFilters={noop}
        onReduce={noop}
        onExpandCross={noop}
        onSelect={noop}
        onToggleExpand={noop}
      />,
    ),
    renderToStaticMarkup(<DsmControls recipe={recipe} filters={filters} onRecipe={noop} onFilters={noop} />),
    renderToStaticMarkup(<ButterflyControls recipe={recipe} onRecipe={noop} />),
    renderToStaticMarkup(
      <DomainControls
        domainOutline={<div data-testid="injected-domain-outline">注入大纲</div>}
        recipe={recipe}
        filters={filters}
        onRecipe={noop}
        onFilters={noop}
      />,
    ),
    renderToStaticMarkup(<TreemapControls recipe={recipe} filters={filters} onRecipe={noop} onFilters={noop} />),
    renderToStaticMarkup(<AlignmentControls recipe={recipe} onRecipe={noop} />),
    renderToStaticMarkup(<FlowControls recipe={recipe} onRecipe={noop} />),
  ].join("\n");
}

describe("自治左栏控件", () => {
  it("按 spec 使用中文文案，不泄露旧英文开关或 ICFG 缩写", () => {
    const html = renderAll();
    for (const text of [
      "解析降噪",
      "排除测试",
      "只看精确连线",
      "传递约简",
      "展开跨容器文件细线",
      "源码",
      "清单",
      "跨边界",
      "包含间接依赖",
      "邻域扇面",
      "最短路径",
      "仅类型与继承关系",
      "只看违规",
      "显示规则状态",
      "显示公共基础层",
      "物理目录",
      "逻辑业务域",
      "仅显示错位文件",
      "面积权重",
      "流图形态",
      "链路选项",
      "包含前端触发端",
      "调用展开深度",
    ]) {
      expect(html).toContain(text);
    }
    for (const forbidden of ["Direct / Indirect", "Type / Trait", "仅 calls", "ICFG", "四态叠加", "共享 Dock", "样本策略"]) {
      expect(html).not.toContain(forbidden);
    }
  });

  it("物理目录树同步画布展开状态并渲染无跨组连边分组", () => {
    const group = {
      id: "g1",
      label: "crates",
      kind: "group",
      parent: null,
      path: "crates",
      file_count: 3,
      symbol_count: 20,
      direct_child_count: 2,
      has_cycle: true,
    } as unknown as ArchNode;
    const architecture = { nodes: [group], isolated_groups: [group] } as unknown as ArchitectureView;
    const recipe = { ...defaultRecipe(), expanded: ["crates"] };
    const html = renderToStaticMarkup(
      <ArchitectureControls
        architecture={architecture}
        recipe={recipe}
        filters={filters}
        reduce
        expandCross={false}
        onFilters={noop}
        onReduce={noop}
        onExpandCross={noop}
        onSelect={noop}
        onToggleExpand={noop}
      />,
    );
    expect(html).toContain("cycle");
    expect(html).toContain("无跨组连边");
    expect(html).toContain("−");
    expect(html).toContain('aria-pressed="true"');
  });

  it("DSM 排除测试与精确连线位于底部默认折叠小节", () => {
    const html = renderToStaticMarkup(
      <DsmControls recipe={defaultRecipe()} filters={filters} onRecipe={noop} onFilters={noop} />,
    );
    const detailsIndex = html.indexOf("<details");
    expect(detailsIndex).toBeGreaterThan(html.indexOf("包含间接依赖"));
    expect(html.slice(0, detailsIndex)).not.toContain("只看精确连线");
    expect(html.match(/<details[^>]*open/g)).toBeNull();
  });

  it("符号关系焦点搜索接受类型/Trait/impl 候选并排除容器，点击写真实 ID 且界面不裸出内部 ID", async () => {
    const acceptedKinds = [
      "function", "method", "api_endpoint", "endpoint", "route",
      "struct", "enum", "trait", "impl", "type_alias",
    ];
    for (const kind of acceptedKinds) expect(searchableFocusHit({ kind })).toBe(true);
    for (const kind of ["file", "module", "directory", "group", "top_dir"]) {
      expect(searchableFocusHit({ kind })).toBe(false);
    }

    const typeHits: Array<{ kind: string; label: string }> = [
      { kind: "function", label: "load_orders" },
      { kind: "method", label: "OrderRepo::find" },
      { kind: "api_endpoint", label: "GET /api/orders" },
      { kind: "endpoint", label: "orders_route" },
      { kind: "route", label: "orders_route_file" },
      { kind: "struct", label: "OrderEntity" },
      { kind: "enum", label: "OrderStatus" },
      { kind: "trait", label: "OrderRepository" },
      { kind: "impl", label: "impl OrderRepository for SqlxRepo" },
      { kind: "type_alias", label: "OrderId" },
      { kind: "file", label: "目录容器文件不应入选.rs" },
      { kind: "module", label: "ModuleContainerExcluded" },
    ];
    const allHits: SymbolHit[] = typeHits.map((item, index) => ({
      id: `sym-raw-id-${item.kind}-${index}::opaque-token`,
      label: item.label,
      kind: item.kind,
      file: `src/domain/models/order_${index}.rs`,
      line: index + 10,
    } as unknown as SymbolHit));
    const fileHit = allHits.find((hit) => hit.kind === "file")!;
    const moduleHit = allHits.find((hit) => hit.kind === "module")!;

    vi.useFakeTimers();
    vi.stubGlobal("window", globalThis);
    bfHooks.reset();
    try {
      const search = vi.fn(async () => ({ hits: allHits }));
      const client = { search } as unknown as DataClient;
      const onRecipe = vi.fn();
      const initialFocus = "src/raw/focus.rs::Outer::InnerOrder";
      const baseRecipe = {
        ...defaultRecipe(),
        view: "butterfly" as const,
        exploreMode: "neighborhood" as const,
        typeOnly: true,
        focus: initialFocus,
      };
      let props = { client, recipe: baseRecipe, onRecipe };

      // 初始无本地选中缓存的焦点：显示人类 label 与短路径，不裸出完整 recipe.focus。
      const initialTree = renderButterflyControlled(props);
      expect(jsxText(initialTree)).toContain("InnerOrder");
      for (const str of visibleAndAccessibleStrings(initialTree)) expect(str).not.toContain(initialFocus);

      const searchInput = collectJsxElements(initialTree, (el) => el.type === "input" && el.props["aria-label"] === "搜索焦点符号")[0]!;
      (searchInput.props.onChange as (event: { target: { value: string } }) => void)({ target: { value: "Order" } });
      const searchingTree = renderButterflyControlled(props);
      expect(jsxText(searchingTree)).toContain("正在搜索符号…");

      await vi.advanceTimersByTimeAsync(120);
      const loadedTree = renderButterflyControlled(props);
      expect(search).toHaveBeenCalledWith("Order", undefined, 30);
      // typeOnly=true 只控制关系镜头，不能反过来过滤类型/Trait/impl 候选。
      const resultList = collectJsxElements(loadedTree, (el) => el.props["aria-label"] === "焦点符号搜索结果")[0]!;
      const optionButtons = collectJsxElements(resultList, (el) => el.type === "button");
      expect(optionButtons).toHaveLength(10);
      expect(jsxText(resultList)).not.toContain(fileHit.label);
      expect(jsxText(resultList)).not.toContain(moduleHit.label);
      for (const hit of allHits.filter((item) => item.kind !== "file" && item.kind !== "module")) {
        const row = optionButtons.find((button) => jsxText(button).includes(hit.label))!;
        expect(row, hit.kind).toBeDefined();
        expect(jsxText(row)).toContain(kindIcon(hit.kind));
        expect(jsxText(row)).toContain(shortPath(hit.file, 32));
      }

      // 点击 struct 候选写真实 hit.id 到 recipe.focus，清空搜索，并把焦点卡渲染成人类标签/短路径/kindIcon。
      const structHit = allHits.find((hit) => hit.kind === "struct")!;
      const structButton = optionButtons.find((button) => jsxText(button).includes(structHit.label))!;
      (structButton.props.onClick as () => void)();
      const nextRecipe = onRecipe.mock.calls.at(-1)![0] as typeof baseRecipe;
      expect(nextRecipe.focus).toBe(structHit.id);
      expect(nextRecipe.exploreMode).toBe("neighborhood");
      expect(nextRecipe.typeOnly).toBe(true);
      props = { ...props, recipe: nextRecipe };
      const selectedTree = renderButterflyControlled(props);
      const selectedInput = collectJsxElements(selectedTree, (el) => el.type === "input" && el.props["aria-label"] === "搜索焦点符号")[0]!;
      expect(selectedInput.props.value).toBe("");
      expect(collectJsxElements(selectedTree, (el) => el.props["aria-label"] === "焦点符号搜索结果")).toHaveLength(0);
      const focusTrigger = collectJsxElements(selectedTree, (el) => (
        typeof el.props.className === "string" && el.props.className.includes("path-endpoint-trigger")
      ))[0]!;
      expect(focusTrigger.props.title).toBe(structHit.label);
      expect(jsxText(focusTrigger)).toContain(structHit.label);
      expect(jsxText(focusTrigger)).toContain(shortPath(structHit.file, 38));
      expect(jsxText(focusTrigger)).toContain(kindIcon(structHit.kind));
      for (const str of visibleAndAccessibleStrings(selectedTree)) expect(str).not.toContain(structHit.id);

      // 无 :: 的不透明机器焦点 ID 也不原样回显；切到路径模式仍直接渲染 PathEndpointFields 并复用回调。
      const opaqueRecipe = { ...nextRecipe, focus: "endpoint:opaque-uuid-987654" };
      const opaqueTree = renderButterflyControlled({ ...props, recipe: opaqueRecipe });
      expect(jsxText(opaqueTree)).toContain("已选焦点符号");
      for (const str of visibleAndAccessibleStrings(opaqueTree)) expect(str).not.toContain(opaqueRecipe.focus);

      const pathRecipe = { ...opaqueRecipe, exploreMode: "path" as const };
      const pathTree = renderButterflyControlled({ ...props, recipe: pathRecipe });
      const pathFields = collectJsxElements(pathTree, (el) => el.type === PathEndpointFields);
      expect(pathFields).toHaveLength(1);
      expect(pathFields[0]!.props.recipe).toBe(pathRecipe);
      expect(pathFields[0]!.props.onRecipe).toBe(onRecipe);
      expect(collectJsxElements(pathTree, (el) => el.props["aria-label"] === "搜索焦点符号")).toHaveLength(0);

      // 搜索失败时原有 role=alert 提示不变。
      search.mockRejectedValueOnce(new Error("后端符号索引不可用"));
      bfHooks.reset();
      const retryProps = { client, recipe: baseRecipe, onRecipe };
      const cleanTree = renderButterflyControlled(retryProps);
      const cleanInput = collectJsxElements(cleanTree, (el) => el.type === "input" && el.props["aria-label"] === "搜索焦点符号")[0]!;
      (cleanInput.props.onChange as (event: { target: { value: string } }) => void)({ target: { value: "Broken" } });
      renderButterflyControlled(retryProps);
      await vi.advanceTimersByTimeAsync(120);
      const errorTree = renderButterflyControlled(retryProps);
      const alertNode = collectJsxElements(errorTree, (el) => el.props.role === "alert")[0]!;
      expect(jsxText(alertNode)).toContain("搜索失败：后端符号索引不可用");
    } finally {
      bfHooks.reset();
      vi.unstubAllGlobals();
      vi.useRealTimers();
    }
  });

  it("符号关系路径模式渲染树选择卡片与中文关系范围", () => {
    const recipe = {
      ...defaultRecipe(),
      exploreMode: "path" as const,
      from: "src/a.rs::alpha",
      to: "src/b.rs::beta",
    };
    const html = renderToStaticMarkup(<ButterflyControls recipe={recipe} onRecipe={noop} />);
    expect(html).toContain("起点 A");
    expect(html).toContain("终点 B");
    expect(html).toContain("alpha");
    expect(html).toContain("beta");
    expect(html).toContain("对调端点");
    expect(html).toContain("仅函数调用");
    expect(html).toContain("全部关系");
    expect(html).not.toContain("入向深度");
  });

  it("业务域大纲由外部注入并保留四个视图选项", () => {
    const html = renderToStaticMarkup(
      <DomainControls
        domainOutline={<div data-outline="domain">自定义业务域树</div>}
        recipe={defaultRecipe()}
        filters={filters}
        onRecipe={noop}
        onFilters={noop}
      />,
    );
    expect(html).toContain('data-outline="domain"');
    expect(html).toContain("自定义业务域树");
    expect(html).toContain("显示规则状态");
    expect(html).not.toContain("<details");
  });

  it("流程入口候选可模糊展示，调用展开深度常驻且彻底没有节点上限控件", () => {
    const candidate: EntryCandidate = {
      id: "endpoint:http:GET:/api/orders",
      label: "GET /api/orders",
      kind: "api_endpoint",
      entry_kind: "http_endpoint",
      file: "src/routes.rs",
      line: 18,
      group: "http",
      reachable_groups: 3,
      out_degree: 4,
    };
    const recipe = { ...defaultRecipe(), focus: candidate.id };
    const html = renderToStaticMarkup(
      <FlowControls recipe={recipe} onRecipe={noop} candidates={[candidate]} />,
    );
    expect(html).toContain("GET /api/orders");
    expect(html).toContain("← 返回入口候选（清除当前入口）");
    expect(html).toContain("横泳道");
    expect(html).toContain("时序");
    expect(html).toContain("决策树");
    expect(html).toContain("副作用切片");
    const depthIndex = html.indexOf("调用展开深度");
    expect(depthIndex).toBeGreaterThan(-1);
    expect(html).toContain('type="range"');
    expect(html).not.toContain("节点上限");
    expect(html).not.toContain('type="number"');
    expect(html).not.toContain("flowNodes");

    // 当前生产没有 <details>；若未来恢复高级折叠区，也只允许承载其它高级项且默认不展开，深度始终在外。
    expect(html.match(/<details\b[^>]*\bopen\b/g)).toBeNull();
    const detailsBlocks = html.match(/<details\b[^>]*>[\s\S]*?<\/details>/g) ?? [];
    for (const block of detailsBlocks) {
      expect(block).not.toContain("调用展开深度");
      expect(block).not.toContain("节点上限");
      expect(block).not.toContain("flowNodes");
      const blockStart = html.indexOf(block);
      expect(depthIndex < blockStart || depthIndex >= blockStart + block.length).toBe(true);
    }
  });

  it("路径端点纯辅助生成可读回退，关系切换保持固定顺序", () => {
    const html = renderToStaticMarkup(
      <PathEndpointFields recipe={{ ...defaultRecipe(), from: "src/a.rs::run" }} onRecipe={noop} />,
    );
    expect(html).toContain(">run</strong>");
    expect(endpointFallback("src/a.rs::impl::run")).toEqual({ label: "run", file: "src/a.rs" });
    expect(toggleRelationSelection(["imports"], "calls")).toEqual(["calls", "imports"]);
    expect(toggleRelationSelection(["calls", "imports"], "calls")).toEqual(["imports"]);
  });

  it("FilterOptions 仅在传入精确连线属性时渲染该开关", () => {
    const withoutExact = renderToStaticMarkup(
      <FilterOptions hideTests onHideTests={noop} />,
    );
    expect(withoutExact).toContain("排除测试");
    expect(withoutExact).not.toContain("只看精确连线");
  });
});
