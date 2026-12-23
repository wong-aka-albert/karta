import { isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { HttpBridgeClient, contractQuery } from "../../api/client";
import type {
  ContractEndpointCard,
  ContractGroupCard,
  ContractSignalFilter,
  ContractsView,
  ViewFilters,
} from "../../api/types";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { contractParams } from "../../state/params";
import {
  ContractsControls,
  contractParseOptionsDirty,
  resetContractParseOptions,
  stableContractProtocolOptions,
} from "./ContractsControls";
import { readContractSignalInventory, stableContractSignalOptions } from "./contractsDiagnostic";

interface OutlineMockProps {
  view: ContractsView | null;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  children?: ReactNode;
}

const harness = vi.hoisted(() => ({
  outlineChildren: null as ReactNode,
}));

vi.mock("./contractsDiagnostic", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./contractsDiagnostic")>();
  const CapturingOutline = (props: OutlineMockProps): ReactNode => {
    harness.outlineChildren = props.children ?? null;
    return (
      <actual.ContractsOutline view={props.view} recipe={props.recipe} onRecipe={props.onRecipe}>
        {props.children}
      </actual.ContractsOutline>
    );
  };
  return { ...actual, ContractsOutline: CapturingOutline };
});

const noop = () => {};

function endpointFixture(
  id: string,
  path: string,
  protocol: "http" | "mcp" = "http",
  groupId = "group-orders",
): ContractEndpointCard {
  return {
    id: `${protocol}:${id}`,
    protocol,
    ...(protocol === "http" ? { method: "GET" } : {}),
    path,
    label: `${protocol === "http" ? "GET " : ""}${path}`,
    health: "connected",
    file: "src/routes/orders.rs",
    line: 8,
    caller_count: 1,
    handler_count: 1,
    domain_id: null,
    handler_signatures: [],
    referenced_types: [],
    test_caller_count: 0,
    effects: {
      reads_tables: [],
      writes_tables: [],
      emits_events: [],
      external_calls: [],
      is_pure_utility: false,
    },
    signals: {
      dangling_client: false,
      zero_in_repo_callers: false,
      zero_test_refs: false,
      no_downstream_effects: false,
      read_method_has_write_effect: null,
      cross_domain_drift: [],
      similar_endpoints: [],
    },
    deprecated: false,
    doc: null,
    group_ids: [groupId],
    flow: { nodes: [], edges: [] },
  };
}

function groupFixture(id: string, label: string): ContractGroupCard {
  return {
    id,
    label,
    protocol: null,
    prefix: "",
    domain_id: null,
    route_files: [label],
    tables: [],
    signal_counts: { dangling: 0, read_write: 0, overlap: 0, cross_domain: 0, deprecated: 0 },
    summary: { total_endpoints: 0, connected_count: 0, dangling_client_count: 0, orphan_server_count: 0 },
  };
}

function minimalView(): ContractsView {
  const group = groupFixture("group-orders", "src/routes/orders.rs");
  const endpoint = endpointFixture("endpoint:http:GET:/api/orders", "/api/orders");
  group.summary = { total_endpoints: 1, connected_count: 1, dangling_client_count: 0, orphan_server_count: 0 };
  return {
    summary: { total_endpoints: 1, connected_count: 1, dangling_client_count: 0, orphan_server_count: 0 },
    client_groups: [],
    server_groups: [],
    groups: [group],
    group_edges: [],
    endpoints: [endpoint],
    parties: [],
    edges: [],
    truncated: false,
    total_count: 1,
  };
}

function signalView() {
  const group = groupFixture("group-orders", "src/routes/orders.rs");
  const dangling = endpointFixture("dangling", "/api/ghost");
  dangling.health = "dangling_client";
  dangling.signals.dangling_client = true;
  const readWrite = endpointFixture("rw", "/api/rw");
  readWrite.signals.read_method_has_write_effect = "may";
  const overlapA = endpointFixture("over-a", "/api/over-a");
  const overlapB = endpointFixture("over-b", "/api/over-b");
  for (const ep of [overlapA, overlapB]) {
    ep.signals.similar_endpoints = [{
      endpoint_id: "other",
      label: "GET /other",
      shared_tables: [],
      shared_calls: ["src/svc.rs::shared"],
      shared_types: [],
      jaccard_bps: 6000,
    }];
  }
  group.signal_counts = { dangling: 1, read_write: 1, overlap: 2, cross_domain: 0, deprecated: 0 };
  group.summary = { total_endpoints: 4, connected_count: 3, dangling_client_count: 1, orphan_server_count: 0 };
  const full: ContractsView = {
    ...minimalView(),
    summary: { total_endpoints: 4, connected_count: 3, dangling_client_count: 1, orphan_server_count: 0 },
    groups: [group],
    endpoints: [dangling, readWrite, overlapA, overlapB],
    total_count: 4,
  };
  const narrowedGroup: ContractGroupCard = {
    ...group,
    signal_counts: { dangling: 0, read_write: 0, overlap: 2, cross_domain: 0, deprecated: 0 },
    summary: { total_endpoints: 2, connected_count: 2, dangling_client_count: 0, orphan_server_count: 0 },
  };
  const narrowed: ContractsView = {
    ...full,
    summary: { total_endpoints: 2, connected_count: 2, dangling_client_count: 0, orphan_server_count: 0 },
    groups: [narrowedGroup],
    endpoints: [overlapA, overlapB],
    total_count: 2,
  };
  return { full, narrowed };
}

function multiProtocolView(): ContractsView {
  const base = minimalView();
  const mcp = endpointFixture("mcp:tools", "/mcp/tools", "mcp");
  return {
    ...base,
    groups: [{ ...base.groups[0]!, protocol: null, summary: { total_endpoints: 2, connected_count: 2, dangling_client_count: 0, orphan_server_count: 0 } }],
    endpoints: [base.endpoints[0]!, mcp],
    summary: { total_endpoints: 2, connected_count: 2, dangling_client_count: 0, orphan_server_count: 0 },
    total_count: 2,
  };
}

function controlsRecipe(overrides: Partial<ViewRecipe> = {}): ViewRecipe {
  return { ...defaultRecipe(), view: "contracts", ...overrides };
}

interface HostElement extends ReactElement {
  props: Record<string, unknown> & { children?: ReactNode };
}

function hostElements(node: ReactNode): HostElement[] {
  if (Array.isArray(node)) return node.flatMap(hostElements);
  if (!isValidElement(node)) return [];
  const element = node as HostElement;
  if (typeof element.type !== "string") return [];
  return [element, ...hostElements(element.props.children)];
}

function textOf(node: ReactNode): string {
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(textOf).join("");
  if (!isValidElement(node)) return "";
  return textOf((node as HostElement).props.children);
}

function parseButtons(): HostElement[] {
  return hostElements(harness.outlineChildren).filter((node) => node.type === "button");
}

function clickParseButton(label: string): void {
  const button = parseButtons().find((node) => textOf(node) === label);
  expect(button, `找不到解析按钮 ${label}`).toBeDefined();
  (button!.props.onClick as () => void)();
}

function renderControls(options: {
  view?: ContractsView | null;
  recipe?: ViewRecipe;
  filters?: ViewFilters;
  contractProtocolsAvailable?: readonly ("http" | "rpc" | "mcp")[];
  onRecipe?: (recipe: ViewRecipe) => void;
  onFilters?: (filters: ViewFilters) => void;
} = {}) {
  return renderToStaticMarkup(
    <ContractsControls
      view={options.view === undefined ? minimalView() : options.view}
      recipe={options.recipe ?? controlsRecipe()}
      onRecipe={options.onRecipe ?? noop}
      filters={options.filters ?? defaultRecipe().filters}
      onFilters={options.onFilters ?? noop}
      {...(options.contractProtocolsAvailable !== undefined
        ? { contractProtocolsAvailable: options.contractProtocolsAvailable }
        : {})}
    />,
  );
}

describe("ContractsControls 自治左栏", () => {
  it("组合唯一 ContractsOutline，解析选项经 children 位于搜索/芯片与完整目录之间且默认折叠", () => {
    const html = renderControls({
      view: signalView().full,
      recipe: controlsRecipe({ contractGroup: "group-orders" }),
      contractProtocolsAvailable: ["http"],
    });
    expect(html.match(/class="contracts-outline"/g)).toHaveLength(1);
    expect(harness.outlineChildren).toBeTruthy();
    const slotSection = hostElements(harness.outlineChildren)[0]!;
    expect(slotSection.props.className).toBe("contracts-filter-section contracts-parse-options");
    // children 插槽里没有另造一套目录或搜索。
    expect(hostElements(harness.outlineChildren).some((node) => node.props.role === "list")).toBe(false);
    expect(hostElements(harness.outlineChildren).some((node) => node.type === "input" && node.props.type === "text")).toBe(false);

    const searchAt = html.indexOf("contracts-search-input");
    const signalsAt = html.indexOf("contracts-signals");
    const parseAt = html.indexOf("contracts-parse-options");
    const treeAt = html.indexOf("contracts-outline-tree");
    expect(searchAt).toBeGreaterThan(-1);
    expect(signalsAt).toBeGreaterThan(searchAt);
    expect(parseAt).toBeGreaterThan(signalsAt);
    expect(treeAt).toBeGreaterThan(parseAt);
    expect(html).toContain("解析选项");
    expect(html).toContain("排除测试");
    expect(html).toContain("只看精确连线");
    expect(html).not.toContain("已调整");
    expect(html).not.toContain("恢复默认");
    expect(html).not.toContain('aria-label="协议筛选"');
    // contractGroup 是前端焦点，绝不裁切左栏完整目录，也不把内部状态挂到 data-*。
    expect(html).not.toContain("当前仅看单组");
    const extraGroup = groupFixture("group-invoices", "src/routes/invoices.rs");
    const extraEndpoint = endpointFixture("invoice", "/api/invoices", "http", extraGroup.id);
    const twoGroupView: ContractsView = {
      ...signalView().full,
      groups: [...signalView().full.groups, extraGroup],
      endpoints: [...signalView().full.endpoints, extraEndpoint],
      total_count: 5,
    };
    const focusedHtml = renderControls({
      view: twoGroupView,
      recipe: controlsRecipe({ contractGroup: "group-orders" }),
    });
    expect(focusedHtml.match(/<section class="contract-tree-group"/g)).toHaveLength(2);
    expect(focusedHtml).toContain("invoices.rs");
    for (const attr of ["data-group-id", "data-endpoint-id", "data-danger", "data-tone"]) {
      expect(focusedHtml).not.toContain(attr);
    }
  });

  it("协议选项来自真实全集基线：选中后其它初始协议仍在，未观测协议不出现，全部可清除", () => {
    const view = multiProtocolView();
    const initial = renderControls({ view, contractProtocolsAvailable: ["http", "mcp"] });
    expect(initial).toContain('aria-label="协议筛选"');
    expect(initial).toContain(">HTTP</button>");
    expect(initial).toContain(">MCP</button>");
    expect(initial).not.toContain(">RPC</button>");

    // 模拟请求协议过滤后 prop 收窄成 ["http"]，纯基线模型仍保留 HTTP+MCP。
    expect(stableContractProtocolOptions(["http", "mcp"], ["http"])).toEqual(["http", "mcp"]);
    expect(stableContractProtocolOptions(["http", "mcp"], ["mcp"])).toEqual(["http", "mcp"]);

    const single = renderControls({ contractProtocolsAvailable: ["http"] });
    expect(single).not.toContain('aria-label="协议筛选"');

    const recipes: ViewRecipe[] = [];
    const start = controlsRecipe({ contractSearch: "orders" });
    renderControls({ view, recipe: start, contractProtocolsAvailable: ["http", "mcp"], onRecipe: (next) => recipes.push(next) });
    clickParseButton("MCP");
    expect(recipes[0]!.contractProtocols).toEqual(["mcp"]);
    expect(recipes[0]!.contractSearch).toBe("orders");

    // 再次挂载时即使传入已收窄的 available，完整 view 端点基线仍让 HTTP 按钮可见可互切。
    renderControls({
      view,
      recipe: { ...start, contractProtocols: ["mcp"] },
      contractProtocolsAvailable: ["http"],
      onRecipe: (next) => recipes.push(next),
    });
    clickParseButton("HTTP");
    expect(recipes[1]!.contractProtocols).toEqual(["mcp", "http"].sort());
    expect(recipes[1]!.contractProtocols).toContain("http");
    expect(recipes[1]!.contractProtocols).toContain("mcp");
    expect(recipes[1]!.contractSearch).toBe("orders");

    clickParseButton("全部");
    expect(recipes.at(-1)!.contractProtocols).toEqual([]);
    expect(recipes.at(-1)!.contractSearch).toBe("orders");
  });

  it("协议按钮顺序固定且 toggle 支持多选、逐项取消与三选全归一为全部", () => {
    const available = ["http", "rpc", "mcp"] as const;
    const view: ContractsView = {
      ...multiProtocolView(),
      endpoints: [
        endpointFixture("h", "/http"),
        endpointFixture("r", "/rpc", "http"),
        endpointFixture("m", "/mcp", "mcp"),
      ],
    };
    view.endpoints[1]!.protocol = "rpc";
    view.endpoints[1]!.id = "rpc:/rpc";

    const submitted: ViewRecipe[] = [];
    const clickWith = (current: readonly ("http" | "rpc" | "mcp")[], label: string) => {
      renderControls({
        view,
        recipe: controlsRecipe({ contractProtocols: [...current] }),
        contractProtocolsAvailable: available,
        onRecipe: (next) => submitted.push(next),
      });
      clickParseButton(label);
      return submitted.at(-1)!.contractProtocols;
    };
    const first = clickWith([], "RPC");
    expect(first).toEqual(["rpc"]);
    const multi = clickWith(first, "HTTP");
    expect(multi).toEqual(["http", "rpc"]);
    const removeRpc = clickWith(multi, "RPC");
    expect(removeRpc).toEqual(["http"]);
    const allCleared = clickWith(removeRpc, "HTTP");
    expect(allCleared).toEqual([]);
    expect(clickWith(["http", "mcp"], "RPC")).toEqual([]); // 三项全选规范化为空数组=全部

    renderControls({ view, recipe: controlsRecipe(), contractProtocolsAvailable: available });
    const groupButtons = parseButtons().filter((node) => ["全部", "HTTP", "RPC", "MCP"].includes(textOf(node)));
    expect(groupButtons.map(textOf)).toEqual(["全部", "HTTP", "RPC", "MCP"]);
  });

  it("治理信号使用真实非零基线稳定可互切，原本零命中的信号不占屏", () => {
    const { full, narrowed } = signalView();
    const baseline = readContractSignalInventory(full);
    expect(baseline).toEqual({ dangling: 1, read_write: 1, overlap: 2, cross_domain: 0, deprecated: 0 });

    // 选中重合后后端投影收窄，baseline 仍提供悬空/GET写/重合，未选且零命中的越界/已废弃不加入。
    const activeOptions = stableContractSignalOptions(narrowed, "overlap", baseline);
    expect(activeOptions.map(({ chip, count }) => [chip.signal, count])).toEqual([
      ["dangling", 1],
      ["read_write", 1],
      ["overlap", 2],
    ]);
    const noneSelected = stableContractSignalOptions(narrowed, null, baseline);
    expect(noneSelected.map(({ chip }) => chip.signal)).toEqual(["dangling", "read_write", "overlap"]);
    // 只有显式处于激活态的零命中选项才用于提供取消入口；未激活零项隐藏。
    const activeZero = stableContractSignalOptions(narrowed, "deprecated", baseline);
    expect(activeZero.map(({ chip }) => chip.signal)).toContain("deprecated");
    expect(activeZero.map(({ chip }) => chip.signal)).not.toContain("cross_domain");

    const html = renderControls({ view: full, recipe: controlsRecipe({ contractSignal: "overlap" }) });
    expect(html).toContain('aria-label="异常与治理筛选"');
    for (const label of ["悬空", "GET 写", "重合"]) expect(html).toContain(`<span>${label}</span>`);
    expect(html).not.toContain("<span>越界</span>");
    expect(html).not.toContain("<span>已废弃</span>");
    const signalButtons = html.slice(html.indexOf('aria-label="异常与治理筛选"'), html.indexOf("contracts-outline-tree"));
    expect(signalButtons).toContain('aria-pressed="true"');
  });

  it("分组维度选项和当前选中值遵循 recipe；有业务域时才显示业务域", () => {
    const noDomainHtml = renderControls({ recipe: controlsRecipe({ contractGroupBy: "table" }) });
    const noDomainSelect = noDomainHtml.slice(
      noDomainHtml.indexOf('aria-label="分组方式"'),
      noDomainHtml.indexOf("</select>", noDomainHtml.indexOf('aria-label="分组方式"')),
    );
    expect(noDomainSelect).not.toContain("业务域");
    for (const label of ["路由文件", "路径前缀", "关联表"]) expect(noDomainSelect).toContain(label);
    expect(noDomainSelect).toMatch(/<option\b(?=[^>]*value="table")(?=[^>]*selected="")[^>]*>/);

    const domainGroup: ContractGroupCard = {
      ...groupFixture("group-sales", "sales"),
      domain_id: "sales",
      route_files: [],
    };
    const domainEndpoint = { ...minimalView().endpoints[0]!, domain_id: "sales", group_ids: ["group-sales"] };
    const domainView: ContractsView = {
      ...minimalView(),
      groups: [domainGroup],
      endpoints: [domainEndpoint],
    };
    for (const [groupBy, label] of [["domain", "业务域"], ["path", "路径前缀"], ["route_file", "路由文件"]] as const) {
      const html = renderControls({ view: domainView, recipe: controlsRecipe({ contractGroupBy: groupBy }) });
      const select = html.slice(html.indexOf('aria-label="分组方式"'), html.indexOf("</select>", html.indexOf('aria-label="分组方式"')));
      expect(select).toContain("业务域");
      expect(select).toMatch(new RegExp(`<option\\b(?=[^>]*>${label}</option>)`));
      expect(select).toContain(`value="${groupBy}"`);
      expect(select).toMatch(new RegExp(`<option\\b(?=[^>]*value="${groupBy}")(?=[^>]*selected="")[^>]*>`));
    }
  });

  it("不出现内部 ID、后端 limit、隐藏 scope/health/path_prefix 等机器参数；截断仅末尾继续加载", () => {
    const html = renderControls({ contractProtocolsAvailable: ["http", "rpc"] });
    const visibleText = html.replace(/<[^>]*>/g, " ").replace(/\s+/g, " ");
    for (const forbidden of [
      "contract-group:", "endpoint:http", "contractGroup", "contractScope", "path_prefix",
      "limit", "scope", "health", "作用域", "端点上限", "当前仅看单组",
    ]) {
      expect(visibleText).not.toContain(forbidden);
    }
    expect(html).not.toContain('type="number"');
    expect(html).not.toContain("继续加载");

    const truncatedView = { ...minimalView(), truncated: true, total_count: 50 };
    const truncatedHtml = renderControls({
      view: truncatedView,
      recipe: controlsRecipe({ contractLimit: 10 }),
    });
    expect(truncatedHtml).toContain("继续加载");
    expect(truncatedHtml.indexOf("继续加载")).toBeGreaterThan(truncatedHtml.indexOf("contracts-outline-tree"));
    expect(truncatedHtml).not.toContain('type="number"');
  });

  it("搜索词不算解析选项改动；恢复默认原子重置抽屉且保留搜索、分组焦点与接口选择", () => {
    const filters: ViewFilters = {
      ...defaultRecipe().filters,
      hide_tests: true,
      extracted_only: true,
    };
    const recipe = controlsRecipe({
      contractSearch: "console orders",
      contractHideTests: false,
      contractProtocols: ["mcp"],
      contractGroup: "group-orders",
      contractEndpoint: "endpoint:http:GET:/api/orders",
      contractDisplay: "endpoint",
      contractLimit: 50,
    });
    expect(contractParseOptionsDirty(controlsRecipe({ contractSearch: "console" }), defaultRecipe().filters)).toBe(false);
    expect(contractParseOptionsDirty(recipe, filters)).toBe(true);

    const adjustedHtml = renderControls({ recipe, filters, contractProtocolsAvailable: ["http", "mcp"] });
    expect(adjustedHtml).toContain("解析选项 · 已调整");
    expect(adjustedHtml.indexOf("只看精确连线")).toBeLessThan(adjustedHtml.indexOf("恢复默认"));

    let nextRecipe: ViewRecipe | null = null;
    renderControls({
      recipe,
      filters,
      contractProtocolsAvailable: ["http", "mcp"],
      onRecipe: (next) => { nextRecipe = next; },
    });
    clickParseButton("恢复默认");

    const submitted = nextRecipe as ViewRecipe | null;
    expect(submitted).not.toBeNull();
    expect(submitted!.contractSearch).toBe("console orders");
    expect(submitted!.contractGroup).toBe("group-orders");
    expect(submitted!.contractEndpoint).toBe("endpoint:http:GET:/api/orders");
    expect(submitted!.contractDisplay).toBe("endpoint");
    expect(submitted!.contractHideTests).toBe(true);
    expect(submitted!.contractProtocols).toEqual([]);
    expect(submitted!.filters.extracted_only).toBe(false);
    expect(submitted!.contractLimit).toBe(50);

    const pureReset = resetContractParseOptions(recipe, filters);
    expect(pureReset.recipe.contractSearch).toBe("console orders");
    expect(pureReset.recipe.contractGroup).toBe("group-orders");
    expect(pureReset.filters.extracted_only).toBe(false);
  });

  it("复选框和协议按钮只写回各自解析字段，不改动目录搜索、信号或前端分组焦点", () => {
    const recipe = controlsRecipe({
      contractSearch: "orders",
      contractSignal: "overlap",
      contractGroup: "group-orders",
    });
    const filters = defaultRecipe().filters;
    const recipes: ViewRecipe[] = [];
    const filterUpdates: ViewFilters[] = [];
    renderControls({
      view: multiProtocolView(),
      recipe,
      filters,
      onRecipe: (next) => recipes.push(next),
      onFilters: (next) => filterUpdates.push(next),
      contractProtocolsAvailable: ["http", "mcp"],
    });
    const inputs = hostElements(harness.outlineChildren).filter((node) => node.type === "input" && node.props.type === "checkbox");
    expect(inputs).toHaveLength(2);
    (inputs[0]!.props.onChange as (event: { target: { checked: boolean } }) => void)({ target: { checked: false } });
    (inputs[1]!.props.onChange as (event: { target: { checked: boolean } }) => void)({ target: { checked: true } });
    expect(recipes[0]).toMatchObject({ contractHideTests: false, contractSearch: "orders", contractSignal: "overlap" });
    expect(filterUpdates[0]).toMatchObject({ extracted_only: true });

    clickParseButton("MCP");
    expect(recipes[1]).toMatchObject({
      contractProtocols: ["mcp"],
      contractSearch: "orders",
      contractSignal: "overlap",
      contractGroup: "group-orders",
    });
  });

  it("请求参数与真实 HTTP 查询串均不含 group/scope/path_prefix/health，协议与信号只走真实筛选字段", async () => {
    const activeRecipe = controlsRecipe({
      contractGroup: "group-orders",
      contractGroupBy: "path",
      contractProtocols: ["http", "mcp"],
      contractSignal: "overlap" as ContractSignalFilter,
      contractSearch: "orders",
    });
    const params = contractParams(activeRecipe);
    expect(params.group).toBeNull();
    expect(params.scope).toBeNull();
    expect(params.path_prefix).toBeNull();
    expect(params.health).toEqual([]);
    expect(params.protocols).toEqual(["http", "mcp"]);
    expect(params.signal).toBe("overlap");

    const query = contractQuery(params);
    for (const hiddenKey of ["group", "scope", "path_prefix", "health"] as const) {
      expect(query[hiddenKey] === null || (Array.isArray(query[hiddenKey]) && query[hiddenKey].length === 0)).toBe(true);
    }

    const urls: string[] = [];
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      urls.push(String(input));
      return new Response(JSON.stringify(minimalView()), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });
    try {
      await new HttpBridgeClient().contracts(params);
      expect(urls).toHaveLength(1);
      const url = new URL(urls[0]!, "http://localhost");
      expect(url.pathname).toBe("/api/view/contracts");
      for (const hiddenKey of ["group", "scope", "path_prefix", "health"]) {
        expect(url.searchParams.has(hiddenKey)).toBe(false);
      }
      expect(url.searchParams.get("protocols")).toBe("http,mcp");
      expect(url.searchParams.get("signal")).toBe("overlap");
      expect(url.searchParams.get("group_by")).toBe("path");
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
