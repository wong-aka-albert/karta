/**
 * 形态 1 布局的**真实 ELK**断言（不是桩布局）。
 *
 * 覆盖：
 * - `elk.partitioning.activate` 后四列 x 单调递增（`Entrypoint < ExportedApi`、`Internal < DataAccess`）；
 * - 同列/跨列节点零重叠（同一容器内用父相对坐标换算成绝对矩形再比较）；
 * - 复合容器（域容器 + Dock 容器）里 `extractElkLayout` 的边坐标已加祖先原点，
 *   即边端点落在节点的绝对矩形内，不会出现跨层错乱；
 * - 全景图丢弃缺端点边，且不把 `considerModelOrder` 写进选项（0.11.1 嵌套崩溃）。
 */

import { describe, expect, it } from "vitest";
import ELK from "elkjs/lib/elk.bundled.js";
import type { ElkNode } from "elkjs/lib/elk-api";
import type {
  DomainDockGroup,
  DomainEdge,
  DomainFile,
  DomainFileSymbol,
  DomainGovernanceDomain,
  DomainGovernanceEdge,
  DomainTypeNode,
} from "../api/types";
import {
  DOMAIN_CONTAINER_ID,
  DOMAIN_DOCK_ID,
  DOMAIN_ENTRY_ROW_SIZE,
  DOMAIN_EXPANDED_FILE_EMPTY_HEIGHT,
  DOMAIN_EXPANDED_FILE_WIDTH,
  DOMAIN_EXPANDED_FOOTER_HEIGHT,
  DOMAIN_EXPANDED_LAYOUT_OPTIONS,
  DOMAIN_EXPANDED_PADDING,
  DOMAIN_FILE_NODE_SIZE,
  domainSymbolEdgeLabel,
  domainSymbolEdgeLabelSize,
  DOMAIN_OVERVIEW_LAYOUT_OPTIONS,
  DOMAIN_PARTITION_LAYOUT_OPTIONS,
  DOMAIN_TYPE_ROW_SIZE,
  dockNodeId,
  domainNodeId,
  domainPartitionGraph,
  domainsOverviewGraph,
  droppedOverviewEdges,
  dockVisibleFiles,
  expansionLinks,
  type DomainFileExpansion,
  filesByPartition,
  fileNodeId,
  placeDock,
  PARTITION_DATA_ACCESS,
  PARTITION_ENTRYPOINT,
  PARTITION_EXPORTED_API,
  PARTITION_INTERNAL,
  PARTITION_OF_ROLE,
} from "./domainPartitionLayout";
import { extractElkLayout } from "./routes";
import type { LayoutPosition } from "./types";

const elk = new ELK();

function file(path: string, role: DomainFile["boundary_role"], overrides: Partial<DomainFile> = {}): DomainFile {
  return {
    file: path,
    domain_id: "order",
    domain_label: "订单",
    boundary_role: role,
    confidence: 0.9,
    entropy: 0.2,
    churn_score: 0.1,
    revision_count: 3,
    loc: 120,
    margin: 0.4,
    provenance_tier: "anchor_direct",
    conflict: false,
    signals: [],
    secondary_roles: [],
    encapsulation_leak: false,
    leak_evidence: [],
    mixed_direct_db_access: false,
    ...overrides,
  };
}

const FILES: DomainFile[] = [
  file("src/order/http.rs", "entrypoint"),
  file("src/order/main.rs", "entrypoint"),
  file("src/order/api.rs", "exported_api"),
  file("src/order/service.rs", "internal"),
  file("src/order/pricing.rs", "internal"),
  file("src/order/repo.rs", "data_access"),
];

const DOCK: DomainDockGroup[] = [
  {
    id: "shared_kernel",
    label: "SharedKernel",
    files: [
      file("src/core/money.rs", "internal", { domain_id: "shared_kernel" }),
      file("src/core/ids.rs", "internal", { domain_id: "shared_kernel" }),
    ],
  },
];

const DOMAIN: Pick<DomainGovernanceDomain, "id" | "label" | "files"> = {
  id: "order",
  label: "订单",
  files: FILES,
};

/** 绝对矩形：沿 parent 链累加父相对坐标（ELK 的节点坐标是父相对值）。 */
function absolute(
  positions: Record<string, LayoutPosition>,
  id: string,
): { x: number; y: number; width: number; height: number } {
  const position = positions[id];
  if (!position) throw new Error(`缺少布局结果:${id}`);
  let x = position.x;
  let y = position.y;
  let parent = position.parent;
  while (parent) {
    const owner = positions[parent];
    if (!owner) throw new Error(`缺少父节点布局:${parent}`);
    x += owner.x;
    y += owner.y;
    parent = owner.parent;
  }
  return { x, y, width: position.width, height: position.height };
}

function overlaps(
  left: { x: number; y: number; width: number; height: number },
  right: { x: number; y: number; width: number; height: number },
): boolean {
  return left.x < right.x + right.width
    && right.x < left.x + left.width
    && left.y < right.y + right.height
    && right.y < left.y + left.height;
}

async function layoutPartition(): Promise<ReturnType<typeof extractElkLayout>> {
  const graph: ElkNode = domainPartitionGraph({
    domain: DOMAIN,
    dock: DOCK,
    links: [
      { src: "src/order/http.rs", dst: "src/order/api.rs", ref_count: 2 },
      { src: "src/order/api.rs", dst: "src/order/service.rs", ref_count: 4 },
      { src: "src/order/service.rs", dst: "src/order/repo.rs", ref_count: 7 },
      // 端点不在本域：必须被丢弃，不能画成悬空线。
      { src: "src/order/service.rs", dst: "src/billing/invoice.rs", ref_count: 1 },
    ],
  });
  const result = await elk.layout(graph, { layoutOptions: DOMAIN_PARTITION_LAYOUT_OPTIONS });
  return extractElkLayout(result);
}

describe("四角色分区图（真实 ELK）", () => {
  it("分区列 x 单调递增：Entrypoint < ExportedApi < Internal < DataAccess", async () => {
    const { positions } = await layoutPartition();
    const entry = absolute(positions, fileNodeId("src/order/main.rs"));
    const api = absolute(positions, fileNodeId("src/order/api.rs"));
    const internal = absolute(positions, fileNodeId("src/order/service.rs"));
    const data = absolute(positions, fileNodeId("src/order/repo.rs"));
    expect(entry.x).toBeLessThan(api.x);
    expect(api.x).toBeLessThan(internal.x);
    expect(internal.x).toBeLessThan(data.x);
    // 同一分区内的两个文件共用一列（x 相同）。
    expect(absolute(positions, fileNodeId("src/order/http.rs")).x).toBe(entry.x);
    expect(absolute(positions, fileNodeId("src/order/pricing.rs")).x).toBe(internal.x);
  });

  it("direction=DOWN 时四角色分区切换为 TB 行序：Entrypoint → ExportedApi → Internal → DataAccess", async () => {
    const graph = domainPartitionGraph({
      domain: DOMAIN,
      dock: DOCK,
      links: [
        { src: "src/order/http.rs", dst: "src/order/api.rs", ref_count: 2 },
        { src: "src/order/api.rs", dst: "src/order/service.rs", ref_count: 4 },
      ],
      direction: "DOWN",
    });
    const result = await elk.layout(graph, {
      layoutOptions: { ...DOMAIN_PARTITION_LAYOUT_OPTIONS, "elk.direction": "DOWN" },
    });
    const { positions } = extractElkLayout(result);
    const entry = absolute(positions, fileNodeId("src/order/main.rs"));
    const api = absolute(positions, fileNodeId("src/order/api.rs"));
    const internal = absolute(positions, fileNodeId("src/order/service.rs"));
    const data = absolute(positions, fileNodeId("src/order/repo.rs"));
    expect(entry.y).toBeLessThan(api.y);
    expect(api.y).toBeLessThan(internal.y);
    expect(internal.y).toBeLessThan(data.y);
    // 同角色文件在同一 TB 行内展开，且所有文件卡片互不重叠。
    const sameRow = absolute(positions, fileNodeId("src/order/pricing.rs"));
    expect(Math.abs(sameRow.y - internal.y)).toBeLessThanOrEqual(1);
    const rects = [entry, api, internal, data, sameRow];
    for (const [index, left] of rects.entries()) {
      for (const right of rects.slice(index + 1)) {
        expect(overlaps(left, right)).toBe(false);
      }
    }
  });

  it("角色 → 分区列映射是权威口径，列号 1..4 连续", () => {
    expect(PARTITION_OF_ROLE.entrypoint).toBe(PARTITION_ENTRYPOINT);
    expect(PARTITION_OF_ROLE.exported_api).toBe(PARTITION_EXPORTED_API);
    expect(PARTITION_OF_ROLE.internal).toBe(PARTITION_INTERNAL);
    expect(PARTITION_OF_ROLE.data_access).toBe(PARTITION_DATA_ACCESS);
    expect([PARTITION_ENTRYPOINT, PARTITION_EXPORTED_API, PARTITION_INTERNAL, PARTITION_DATA_ACCESS])
      .toEqual([1, 2, 3, 4]);
  });

  it("任何两个文件卡片都不重叠，且都留在域容器里", async () => {
    const { positions } = await layoutPartition();
    const container = absolute(positions, DOMAIN_CONTAINER_ID);
    const rects = FILES.map((item) => ({ id: item.file, rect: absolute(positions, fileNodeId(item.file)) }));
    for (const [index, left] of rects.entries()) {
      for (const right of rects.slice(index + 1)) {
        expect(overlaps(left.rect, right.rect), `${left.id} 与 ${right.id} 重叠`).toBe(false);
      }
      const rect = left.rect;
      expect(rect.width).toBe(DOMAIN_FILE_NODE_SIZE.width);
      expect(rect.height).toBe(DOMAIN_FILE_NODE_SIZE.height);
      expect(rect.x).toBeGreaterThanOrEqual(container.x);
      expect(rect.y).toBeGreaterThanOrEqual(container.y);
      expect(rect.x + rect.width).toBeLessThanOrEqual(container.x + container.width + 0.5);
      expect(rect.y + rect.height).toBeLessThanOrEqual(container.y + container.height + 0.5);
    }
  });

  it("复合容器的边坐标已换算成绝对坐标，端点落在对应文件卡片内", async () => {
    const { positions, edges } = await layoutPartition();
    expect(Object.keys(edges).sort()).toEqual(["fl0", "fl1", "fl2"]);
    const pairs: Array<[string, string, string]> = [
      ["fl0", "src/order/http.rs", "src/order/api.rs"],
      ["fl1", "src/order/api.rs", "src/order/service.rs"],
      ["fl2", "src/order/service.rs", "src/order/repo.rs"],
    ];
    for (const [edgeId, source, target] of pairs) {
      const route = edges[edgeId]!;
      const first = route.points[0]!;
      const last = route.points.at(-1)!;
      const sourceRect = absolute(positions, fileNodeId(source));
      const targetRect = absolute(positions, fileNodeId(target));
      // 起点贴源卡片右边界，终点贴目标卡片左边界（绝对坐标）。
      expect(first.x).toBeCloseTo(sourceRect.x + sourceRect.width, 0);
      expect(first.y).toBeGreaterThanOrEqual(sourceRect.y - 1);
      expect(first.y).toBeLessThanOrEqual(sourceRect.y + sourceRect.height + 1);
      expect(last.x).toBeCloseTo(targetRect.x, 0);
      expect(last.y).toBeGreaterThanOrEqual(targetRect.y - 1);
      expect(last.y).toBeLessThanOrEqual(targetRect.y + targetRect.height + 1);
      // 从左到右：没有跨层倒流。
      expect(last.x).toBeGreaterThan(first.x);
    }
  });

  it("Dock 停靠在业务域下方，底座文件不参与四列分区", async () => {
    const { positions } = await layoutPartition();
    const domain = absolute(positions, DOMAIN_CONTAINER_ID);
    const placement = placeDock(positions, DOCK);
    expect(placement.y).toBeGreaterThanOrEqual(domain.y + domain.height);
    const [card] = placement.cards;
    expect(card).toBeDefined();
    expect(card!.id).toBe(dockNodeId("shared_kernel"));
    expect(card!.y).toBe(placement.y);
    expect(card!.height).toBe(placement.height);
    // 底座卡片水平排在域容器左侧起点，不压到业务列底部。
    expect(card!.x).toBe(domain.x);
    // 底座文件不进 ELK：域容器里没有它们的坐标，它们只出现在卡片自己的行里。
    expect(Object.keys(positions)).not.toContain(DOMAIN_DOCK_ID);
    for (const item of DOCK.flatMap((group) => group.files)) {
      expect(positions[fileNodeId(item.file)]).toBeUndefined();
    }
    // 同 LOC 时按路径字典序，确定性可复现。
    expect(card!.files.map((item) => item.file)).toEqual(["src/core/ids.rs", "src/core/money.rs"]);
  });

  it("多组 Dock 从左到右排开且互不重叠，顺序沿用后端分组顺序", () => {
    const many: DomainDockGroup[] = [
      ...DOCK,
      { id: "shared_contract", label: "SharedContract", files: [file("src/contracts/api.ts", "exported_api")] },
      { id: "infra", label: "Infra", files: [] },
    ];
    const placement = placeDock({
      [DOMAIN_CONTAINER_ID]: { x: 12, y: 8, width: 800, height: 300 },
    }, many, { expandFiles: false });
    expect(placement.cards.map((card) => card.group.id)).toEqual(["shared_kernel", "shared_contract"]);
    expect(placement.cards[1]!.x).toBeGreaterThan(placement.cards[0]!.x + placement.cards[0]!.width);
    for (const card of placement.cards) {
      expect(card.x).toBeGreaterThanOrEqual(12);
      expect(card.y).toBe(8 + 300 + 26);
      expect(card.files).toEqual([]);
    }
  });

  it("不启用 considerModelOrder（0.11.1 嵌套容器会崩），但打开 partitioning", () => {
    expect(DOMAIN_PARTITION_LAYOUT_OPTIONS["elk.partitioning.activate"]).toBe("true");
    for (const key of Object.keys(DOMAIN_PARTITION_LAYOUT_OPTIONS)) {
      expect(key.startsWith("elk.layered.considerModelOrder")).toBe(false);
    }
    expect(DOMAIN_PARTITION_LAYOUT_OPTIONS["elk.direction"]).toBe("RIGHT");
    // 不关掉分量打包，孤立文件会被当成独立分量码成网格，分区列失效。
    expect(DOMAIN_PARTITION_LAYOUT_OPTIONS["elk.separateConnectedComponents"]).toBe("false");
    expect(DOMAIN_OVERVIEW_LAYOUT_OPTIONS["elk.partitioning.activate"]).toBeUndefined();
  });
});

describe("域内分组与底座铺开", () => {
  it("filesByPartition 覆盖全部文件且保持列顺序", () => {
    const groups = filesByPartition(FILES);
    expect(groups.map((group) => group.role)).toEqual([
      "entrypoint",
      "exported_api",
      "internal",
      "data_access",
    ]);
    expect(groups.flatMap((group) => group.files.map((item) => item.file))).toEqual([
      "src/order/http.rs",
      "src/order/main.rs",
      "src/order/api.rs",
      "src/order/pricing.rs",
      "src/order/service.rs",
      "src/order/repo.rs",
    ]);
  });

  it("Dock 只铺开最大的 DOCK_FILE_ROWS 个文件，排序确定", () => {
    const many = Array.from({ length: 9 }, (_, index) => file(`src/core/f${index}.rs`, "internal", {
      loc: index * 10,
    }));
    const shown = dockVisibleFiles({ files: many });
    expect(shown).toHaveLength(6);
    expect(shown.map((item) => item.loc)).toEqual([80, 70, 60, 50, 40, 30]);
    expect(dockVisibleFiles({ files: many })).toEqual(shown);
  });
});

describe("全景图（域 + Dock）", () => {
  const domains: DomainGovernanceDomain[] = [
    {
      id: "order",
      label: "订单",
      kind: "closed",
      file_count: 6,
      loc: 720,
      files: FILES,
      smells: [],
    },
    {
      id: "billing",
      label: "账务",
      kind: "closed",
      file_count: 0,
      loc: 0,
      files: [],
      smells: [],
    },
  ];
  const edges: DomainGovernanceEdge[] = [
    { src: "order", dst: "billing", state: "divergent", ref_count: 4, sample_callsites: [] },
    // 端点缺席：必须被丢弃并计入 droppedOverviewEdges。
    { src: "order", dst: "ghost", state: "convergent", ref_count: 1, sample_callsites: [] },
  ];

  it("缺端点的边不进入布局，且被显式计数", async () => {
    const graph = domainsOverviewGraph({ domains, dock: DOCK, edges });
    expect(graph.edges).toHaveLength(1);
    expect(droppedOverviewEdges({ domains, dock: DOCK, edges })).toBe(1);
    const result = await elk.layout(graph, { layoutOptions: DOMAIN_OVERVIEW_LAYOUT_OPTIONS });
    const { positions, edges: routed } = extractElkLayout(result);
    expect(positions[domainNodeId("order")]).toBeDefined();
    expect(positions[domainNodeId("billing")]).toBeDefined();
    expect(positions[dockNodeId("shared_kernel")]).toBeDefined();
    expect(Object.keys(routed)).toEqual(["de0"]);
  });

  it("L1 原地展开单域：只把该域节点换成四角色容器尺寸，其余域卡片与域间边端点保持", async () => {
    const expanded = { id: "order", width: 660, height: 380 };
    const graph = domainsOverviewGraph({ domains, dock: DOCK, edges, expandedDomain: expanded });
    const orderNode = graph.children?.find((node) => node.id === domainNodeId("order"));
    const billingNode = graph.children?.find((node) => node.id === domainNodeId("billing"));
    expect(orderNode).toMatchObject({ width: 660, height: 380 });
    expect(billingNode).toMatchObject({ width: 248, height: 104 });
    // 域间边仍以同一个 domain:<id> 为端点，不因原地展开而丢失。
    expect(graph.edges).toEqual([{ id: "de0", sources: [domainNodeId("order")], targets: [domainNodeId("billing")] }]);
    const result = await elk.layout(graph, { layoutOptions: DOMAIN_OVERVIEW_LAYOUT_OPTIONS });
    const positions = extractElkLayout(result).positions;
    expect(positions[domainNodeId("order")]?.width).toBe(660);
    expect(positions[domainNodeId("order")]?.height).toBe(380);
    expect(positions[dockNodeId("shared_kernel")]).toBeDefined();
  });

  it("可见缺失规则与真实边一起路由（ab<index>），缺端点规则丢弃不画悬空虚线", async () => {
    const graph = domainsOverviewGraph({
      domains,
      dock: DOCK,
      edges,
      absentEdges: [
        { from: "order", to: "billing", relations: ["calls"] },
        // 端点是被隐藏的纯分组容器 core：不进入布局（渲染层已把它归入容器级列表）。
        { from: "order", to: "core", relations: ["calls"] },
        { from: "billing", to: "order", relations: ["uses"] },
      ],
    });
    expect(graph.edges).toEqual([
      { id: "de0", sources: [domainNodeId("order")], targets: [domainNodeId("billing")] },
      { id: "ab0", sources: [domainNodeId("order")], targets: [domainNodeId("billing")] },
      { id: "ab2", sources: [domainNodeId("billing")], targets: [domainNodeId("order")] },
    ]);
    const result = await elk.layout(graph, { layoutOptions: DOMAIN_OVERVIEW_LAYOUT_OPTIONS });
    const { edges: routed } = extractElkLayout(result);
    // 路由键携带规则下标：`ab<index>` 能一一对回 visibleAbsent 中的第 index 条规则。
    expect(Object.keys(routed).sort()).toEqual(["ab0", "ab2", "de0"]);
    expect(routed.ab0?.points.length).toBeGreaterThanOrEqual(2);
    // 缺失规则不混入「因端点缺席未绘制边」的既有真实边统计。
    expect(droppedOverviewEdges({ domains, dock: DOCK, edges })).toBe(1);
  });
});

describe("Step 4：ELK 复合子图展开与内部符号降噪", () => {
  const typeNode = (id: string, label: string, file = "src/order/service.rs"): DomainTypeNode => ({
    id,
    label,
    kind: "struct",
    role: "entity",
    container_id: file,
    file,
    line: 10,
    end_line: 20,
    group: "order",
    method_count: 0,
    sample_methods: [],
    field_out_count: 0,
    impl_count: 0,
    in_degree: 1,
    out_degree: 1,
    is_external_to_scope: false,
  });
  const symbol = (
    id: string,
    label: string,
    file = "src/order/service.rs",
    extra: Partial<DomainFileSymbol> = {},
  ): DomainFileSymbol => ({
    id,
    label,
    kind: "function",
    file,
    line: 100,
    end_line: 120,
    is_entry: false,
    ...extra,
  });
  const service = "src/order/service.rs";
  const repo = "src/order/repo.rs";
  const expansion: DomainFileExpansion = {
    file: service,
    types: [
      typeNode(`${service}::OrderService`, "OrderService"),
      typeNode(`${service}::OrderRepo`, "OrderRepo"),
      typeNode(`${service}::PricingPolicy`, "PricingPolicy"),
      typeNode(`${service}::Settlement`, "Settlement"),
    ],
    symbols: [
      symbol(`${service}::run`, "run", service, { is_entry: true }),
      symbol(`${service}::settle`, "settle", service, { is_cross_file: true }),
    ],
    hiddenSymbolCount: 4,
    symbolTotal: 2,
    typeTotal: 4,
  };
  const edge = (
    src: string,
    dst: string,
    kind: "implements" | "references" | "calls",
  ): DomainEdge => ({
    src,
    dst,
    kind,
    count: 1,
    confidence: "EXTRACTED",
    sample_locations: [],
  });

  it("展开文件作为 ELK 复合父容器进入输入图：子节点/同文件边在文件内，跨文件边在域容器", () => {
    const runId = `${service}::run`;
    const settleId = `${service}::settle`;
    const repoId = `${repo}::SqlRepo`;
    const repoExpansion: DomainFileExpansion = {
      file: repo,
      types: [typeNode(repoId, "SqlRepo", repo)],
      symbols: [],
    };
    const symbolLinks = expansionLinks(
      [expansion, repoExpansion],
      [
        edge(`${service}::OrderService`, `${service}::OrderRepo`, "implements"),
        edge(`${service}::OrderService`, runId, "references"),
        edge(runId, settleId, "calls"),
        edge(runId, repoId, "references"),
      ],
    );
    const graph = domainPartitionGraph({
      domain: { id: "order", label: "订单", files: FILES },
      links: [{ src: "src/order/http.rs", dst: service, ref_count: 2, sample_callsites: [] }],
      dock: [],
      expansions: [expansion, repoExpansion],
      symbolLinks,
    });
    const container = graph.children?.find((node) => node.id === DOMAIN_CONTAINER_ID);
    const files = container?.children ?? [];
    const expanded = files.find((node) => node.id === fileNodeId(service));
    // 展开节点不再由前端写死宽高，也不是叶子；它保留 partition 归属并携带真实子节点。
    expect(expanded?.width).toBeUndefined();
    expect(expanded?.height).toBeUndefined();
    expect(expanded?.children?.map((node) => node.id)).toEqual([
      `${service}::OrderService`,
      `${service}::OrderRepo`,
      `${service}::PricingPolicy`,
      `${service}::Settlement`,
      runId,
      settleId,
    ]);
    expect(expanded?.children?.find((node) => node.id === `${service}::OrderService`)).toMatchObject({
      width: DOMAIN_TYPE_ROW_SIZE.width,
      height: DOMAIN_TYPE_ROW_SIZE.height,
    });
    expect(expanded?.children?.find((node) => node.id === runId)).toMatchObject({
      width: DOMAIN_ENTRY_ROW_SIZE.width,
      height: DOMAIN_ENTRY_ROW_SIZE.height,
    });
    expect(expanded?.layoutOptions).toMatchObject({
      "elk.partitioning.partition": String(PARTITION_INTERNAL),
      "elk.algorithm": "layered",
      "elk.edgeRouting": "ORTHOGONAL",
    });
    expect(String(expanded?.layoutOptions?.["elk.padding"])).toContain(`bottom=${DOMAIN_EXPANDED_PADDING.bottom + DOMAIN_EXPANDED_FOOTER_HEIGHT}`);
    // 同文件边挂在文件复合容器上；跨文件边挂在域容器上由 ELK INCLUDE_CHILDREN 跨层级路由。
    expect(expanded?.edges?.map((item) => item.id)).toEqual([
      `se${service}::OrderService->${service}::OrderRepo:implements`,
      `se${service}::OrderService->${runId}:references`,
      `se${runId}->${settleId}:calls`,
    ]);
    expect(container?.edges?.map((item) => item.id)).toEqual([
      "fl0",
      `se${runId}->${repoId}:references`,
    ]);
    expect(container?.layoutOptions?.["elk.hierarchyHandling"]).toBe("INCLUDE_CHILDREN");
    expect(DOMAIN_EXPANDED_LAYOUT_OPTIONS["elk.algorithm"]).toBe("layered");
    // 边标签同时喂给 ELK 预留空间：文案与 React Flow 标签一致，跨文件边同样带标签。
    const internalCall = expanded?.edges?.find((item) => item.id === `se${runId}->${settleId}:calls`);
    expect(internalCall?.labels?.[0]).toMatchObject({ text: "调用 ×1", width: expect.any(Number), height: expect.any(Number) });
    const crossRef = container?.edges?.find((item) => item.id === `se${runId}->${repoId}:references`);
    expect(crossRef?.labels?.[0]).toMatchObject({ text: "引用 ×1" });
    expect(domainSymbolEdgeLabel("has_field", 3)).toBe("字段 ×3");
    expect(domainSymbolEdgeLabelSize("字段 ×1").width).toBeGreaterThan(30);
  });

  it("空展开容器保持最小占位，不塌成 0 尺寸", async () => {
    const graph = domainPartitionGraph({
      domain: { id: "order", label: "订单", files: FILES },
      expansions: [{ file: service, types: [], symbols: [], hiddenSymbolCount: 2 }],
    });
    const container = graph.children?.find((node) => node.id === DOMAIN_CONTAINER_ID);
    const expanded = container?.children?.find((node) => node.id === fileNodeId(service));
    expect(expanded?.width).toBe(DOMAIN_EXPANDED_FILE_WIDTH);
    expect(expanded?.height).toBe(DOMAIN_EXPANDED_FILE_EMPTY_HEIGHT + DOMAIN_EXPANDED_FOOTER_HEIGHT);
    const result = await elk.layout(graph, { layoutOptions: DOMAIN_PARTITION_LAYOUT_OPTIONS });
    const extended = extractElkLayout(result);
    expect(extended.positions[fileNodeId(service)]?.width).toBeGreaterThan(0);
  });

  it("真实 ELK 复合布局：展开容器自适应撑开、留在 Internal 列，内部子节点与边由 ELK 计算", async () => {
    const runId = `${service}::run`;
    const settleId = `${service}::settle`;
    const repoId = `${repo}::SqlRepo`;
    const repoExpansion: DomainFileExpansion = {
      file: repo,
      types: [typeNode(repoId, "SqlRepo", repo)],
      symbols: [],
    };
    const symbolLinks = expansionLinks(
      [expansion, repoExpansion],
      [
        edge(`${service}::OrderService`, `${service}::OrderRepo`, "implements"),
        edge(`${service}::OrderService`, runId, "references"),
        edge(`${service}::PricingPolicy`, `${service}::Settlement`, "references"),
        edge(runId, settleId, "calls"),
        edge(settleId, repoId, "references"),
      ],
    );
    const graph = domainPartitionGraph({
      domain: { id: "order", label: "订单", files: FILES },
      links: [
        { src: "src/order/http.rs", dst: service, ref_count: 2, sample_callsites: [] },
        { src: service, dst: repo, ref_count: 3, sample_callsites: [] },
      ],
      dock: [],
      expansions: [expansion, repoExpansion],
      symbolLinks,
    });
    const result = await elk.layout(graph, { layoutOptions: DOMAIN_PARTITION_LAYOUT_OPTIONS });
    const { positions, edges } = extractElkLayout(result);
    const expanded = absolute(positions, fileNodeId(service));
    const repoBox = absolute(positions, fileNodeId(repo));
    const entryBox = absolute(positions, fileNodeId("src/order/http.rs"));
    const apiBox = absolute(positions, fileNodeId("src/order/api.rs"));
    // 展开后由 ELK 自适应撑开（不再是固定 224 竖条），并保留在 Internal 列、不与其它列重叠。
    expect(expanded.width).toBeGreaterThan(DOMAIN_EXPANDED_FILE_WIDTH);
    expect(expanded.height).toBeGreaterThan(DOMAIN_FILE_NODE_SIZE.height);
    expect(expanded.x).toBeGreaterThan(apiBox.x);
    expect(expanded.x).toBeLessThan(repoBox.x);
    expect(entryBox.x).toBeLessThan(apiBox.x);
    const fileRects = FILES.map((item) => absolute(positions, fileNodeId(item.file)));
    for (const [index, left] of fileRects.entries()) {
      for (const right of fileRects.slice(index + 1)) {
        expect(overlaps(left, right), `${left.x} 与 ${right.x} 重叠`).toBe(false);
      }
    }
    const container = absolute(positions, DOMAIN_CONTAINER_ID);
    for (const rect of fileRects) {
      expect(rect.x).toBeGreaterThanOrEqual(container.x - 0.5);
      expect(rect.y).toBeGreaterThanOrEqual(container.y - 0.5);
      expect(rect.x + rect.width).toBeLessThanOrEqual(container.x + container.width + 0.5);
      expect(rect.y + rect.height).toBeLessThanOrEqual(container.y + container.height + 0.5);
    }
    // 子节点由 ELK 放在复合父容器内部：父子关系、二维分层坐标、互不重叠。
    const childIds = [
      `${service}::OrderService`,
      `${service}::OrderRepo`,
      `${service}::PricingPolicy`,
      `${service}::Settlement`,
      runId,
      settleId,
    ];
    const children = childIds.map((id) => ({ id, rect: absolute(positions, id) }));
    for (const child of children) {
      expect(positions[child.id]?.parent).toBe(fileNodeId(service));
      expect(child.rect.x).toBeGreaterThanOrEqual(expanded.x + DOMAIN_EXPANDED_PADDING.left - 0.5);
      expect(child.rect.y).toBeGreaterThanOrEqual(expanded.y + DOMAIN_EXPANDED_PADDING.top - 0.5);
      expect(child.rect.x + child.rect.width).toBeLessThanOrEqual(expanded.x + expanded.width - DOMAIN_EXPANDED_PADDING.right + 0.5);
      expect(child.rect.y + child.rect.height).toBeLessThanOrEqual(expanded.y + expanded.height - DOMAIN_EXPANDED_PADDING.bottom - DOMAIN_EXPANDED_FOOTER_HEIGHT + 0.5);
    }
    for (const [index, left] of children.entries()) {
      for (const right of children.slice(index + 1)) {
        expect(overlaps(left.rect, right.rect), `${left.id} 与 ${right.id} 重叠`).toBe(false);
      }
    }
    // 至少两个维度都发生分层/铺开：不是前端单列纵向堆叠。
    expect(new Set(children.map((child) => Math.round(child.rect.x))).size).toBeGreaterThan(1);
    expect(new Set(children.map((child) => Math.round(child.rect.y))).size).toBeGreaterThan(1);
    // 同文件与跨文件符号边都由 ELK 给出折线路由（非 React Flow 中心直连），端点落在对应子卡片内。
    const internalId = `se${runId}->${settleId}:calls`;
    const crossId = `se${settleId}->${repoId}:references`;
    for (const [id, sourceId, targetId] of [
      [internalId, runId, settleId],
      [crossId, settleId, repoId],
    ] as const) {
      const route = edges[id];
      expect(route, `缺少 ELK 路由:${id}`).toBeDefined();
      expect(route!.points.length).toBeGreaterThanOrEqual(2);
      const first = route!.points[0]!;
      const last = route!.points.at(-1)!;
      const sourceRect = absolute(positions, sourceId);
      const targetRect = absolute(positions, targetId);
      expect(first.x).toBeGreaterThanOrEqual(sourceRect.x - 1);
      expect(first.x).toBeLessThanOrEqual(sourceRect.x + sourceRect.width + 1);
      expect(first.y).toBeGreaterThanOrEqual(sourceRect.y - 1);
      expect(first.y).toBeLessThanOrEqual(sourceRect.y + sourceRect.height + 1);
      expect(last.x).toBeGreaterThanOrEqual(targetRect.x - 1);
      expect(last.x).toBeLessThanOrEqual(targetRect.x + targetRect.width + 1);
      expect(last.y).toBeGreaterThanOrEqual(targetRect.y - 1);
      expect(last.y).toBeLessThanOrEqual(targetRect.y + targetRect.height + 1);
      // ELK 排好的标签中心不落在任何内部节点卡片里，避免 `字段 ×N` 压住文字。
      const labelPos = route!.labelPos;
      for (const child of children) {
        const inside = labelPos.x > child.rect.x
          && labelPos.x < child.rect.x + child.rect.width
          && labelPos.y > child.rect.y
          && labelPos.y < child.rect.y + child.rect.height;
        expect(inside, `标签 ${id} 压住节点 ${child.id}`).toBe(false);
      }
    }
  });

  it("底部折叠摘要预留额外布局高度，避免压住最后一个内部节点", async () => {
    const withFooter = domainPartitionGraph({
      domain: { id: "order", label: "订单", files: FILES },
      expansions: [expansion],
    });
    const withoutFooter = domainPartitionGraph({
      domain: { id: "order", label: "订单", files: FILES },
      expansions: [{ ...expansion, hiddenSymbolCount: 0 }],
    });
    const [a, b] = await Promise.all([
      elk.layout(withFooter, { layoutOptions: DOMAIN_PARTITION_LAYOUT_OPTIONS }),
      elk.layout(withoutFooter, { layoutOptions: DOMAIN_PARTITION_LAYOUT_OPTIONS }),
    ]);
    const aPos = extractElkLayout(a).positions[fileNodeId(service)]!;
    const bPos = extractElkLayout(b).positions[fileNodeId(service)]!;
    expect(aPos.height - bPos.height).toBeGreaterThanOrEqual(DOMAIN_EXPANDED_FOOTER_HEIGHT - 0.5);
  });
});
