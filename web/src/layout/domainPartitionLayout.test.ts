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
  DomainFile,
  DomainGovernanceDomain,
  DomainGovernanceEdge,
} from "../api/types";
import {
  DOMAIN_CONTAINER_ID,
  DOMAIN_DOCK_ID,
  DOMAIN_FILE_NODE_SIZE,
  DOMAIN_OVERVIEW_LAYOUT_OPTIONS,
  DOMAIN_PARTITION_LAYOUT_OPTIONS,
  dockNodeId,
  domainNodeId,
  domainPartitionGraph,
  domainsOverviewGraph,
  droppedOverviewEdges,
  dockVisibleFiles,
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
});
