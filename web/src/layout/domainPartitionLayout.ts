/**
 * 形态 1（四角色边界图）的 ELK 布局输入（纯函数）。
 *
 * 本文件包含:
 * - [`PARTITION_OF_ROLE`]/[`DOMAIN_ROLE_COLUMNS`] —边界角色 → 分区列（1..4）的唯一映射;
 * - [`DOMAIN_PARTITION_LAYOUT_OPTIONS`] —`elk.partitioning.activate: true` 的 layered 右向布局;
 * - [`domainPartitionGraph`] —聚焦域：域容器（四列文件卡片）+ 底部 Shared Dock 容器;
 * - [`domainsOverviewGraph`] —全景：域卡片 + Dock 卡片，边携带四态反射结论;
 * - [`DOMAIN_FILE_NODE_SIZE`]/[`domainBoxSize`]/[`dockCardSize`] —卡片尺寸，供 React Flow 复用。
 *
 * 口径:
 * - **不设置** `elk.layered.considerModelOrder.*`：`elkjs 0.11.1` 在嵌套容器 + 分区下会崩;
 * - 分区列顺序固定 `Entrypoint → ExportedApi/Internal → DataAccess`（1→4），
 *   文件只出现在自己角色对应的列里，不为了“好看”重排角色;
 * - 共享底座（SharedKernel / SharedContract / Infra）**不进入**业务列分区，而是独立容器，
 *   避免高扇入底座连线贯穿业务层;
 * - 图里只画真实存在的端点：缺端点的边直接丢弃（不画悬空线）。
 */

import type { ElkNode } from "elkjs/lib/elk-api";
import type {
  DomainBoundaryRole,
  DomainDockGroup,
  DomainFile,
  DomainFileEdge,
  DomainGovernanceDomain,
  DomainGovernanceEdge,
  DomainGovernanceView,
} from "../api/types";

/** 物理分区列：ELK `elk.partitioning.partition` 的取值。 */
export const PARTITION_ENTRYPOINT = 1;
export const PARTITION_EXPORTED_API = 2;
export const PARTITION_INTERNAL = 3;
export const PARTITION_DATA_ACCESS = 4;

export type PartitionColumn =
  | typeof PARTITION_ENTRYPOINT
  | typeof PARTITION_EXPORTED_API
  | typeof PARTITION_INTERNAL
  | typeof PARTITION_DATA_ACCESS;

/**
 * 边界角色 → 分区列。
 *
 * `ExportedApi` 与 `Internal` 各占一列：对外门面必须先于内部实现出现在读取顺序上，
 * 否则读者会先看到实现细节。
 */
export const PARTITION_OF_ROLE: Record<DomainBoundaryRole, PartitionColumn> = {
  entrypoint: PARTITION_ENTRYPOINT,
  exported_api: PARTITION_EXPORTED_API,
  internal: PARTITION_INTERNAL,
  data_access: PARTITION_DATA_ACCESS,
};

export const DOMAIN_ROLE_COLUMNS: ReadonlyArray<{
  partition: PartitionColumn;
  role: DomainBoundaryRole;
  label: string;
  hint: string;
}> = [
  { partition: PARTITION_ENTRYPOINT, role: "entrypoint", label: "Entrypoint", hint: "进程/路由入口，只向下调用" },
  { partition: PARTITION_EXPORTED_API, role: "exported_api", label: "ExportedApi", hint: "对外门面，可被其它域合法依赖" },
  { partition: PARTITION_INTERNAL, role: "internal", label: "Internal", hint: "域内实现，跨域依赖即泄露" },
  { partition: PARTITION_DATA_ACCESS, role: "data_access", label: "DataAccess", hint: "表/路由/主题访问点" },
];

/**
 * 分区布局选项。
 *
 * `elk.partitioning.activate` 打开后，同一容器内 `partition` 值决定列归属；layered 只做
 * 列内排序，不做跨列搬运。故意**不**设 `considerModelOrder.*`（0.11.1 嵌套崩溃）。
 */
export const DOMAIN_PARTITION_LAYOUT_OPTIONS: Record<string, string> = {
  "elk.algorithm": "layered",
  "elk.direction": "RIGHT",
  "elk.partitioning.activate": "true",
  // 域内文件常常彼此没有直接边（各自只连到别处）：不关掉连通分量打包，ELK 会把每个孤立
  // 节点当成独立分量按行列码放，分区列就退化成“2 列网格”。关掉后所有卡片同处一个分层图，
  // `elk.partitioning.partition` 才真正决定列。
  "elk.separateConnectedComponents": "false",
  "elk.edgeRouting": "ORTHOGONAL",
  "elk.spacing.nodeNode": "26",
  "elk.layered.spacing.nodeNodeBetweenLayers": "82",
  "elk.layered.spacing.edgeNodeBetweenLayers": "24",
  "elk.spacing.edgeNode": "22",
  "elk.spacing.edgeEdge": "12",
  "elk.layered.mergeEdges": "false",
  "elk.padding": "[top=34,left=18,bottom=18,right=18]",
};

/** 全景布局：域卡片 + Dock 卡片，不做分区（分区只用于域内部）。 */
export const DOMAIN_OVERVIEW_LAYOUT_OPTIONS: Record<string, string> = {
  "elk.algorithm": "layered",
  "elk.direction": "RIGHT",
  "elk.edgeRouting": "ORTHOGONAL",
  "elk.spacing.nodeNode": "34",
  "elk.layered.spacing.nodeNodeBetweenLayers": "120",
  "elk.layered.spacing.edgeNodeBetweenLayers": "26",
  "elk.spacing.edgeNode": "24",
  "elk.spacing.edgeEdge": "14",
  "elk.layered.mergeEdges": "false",
  "elk.padding": "[top=24,left=18,bottom=18,right=18]",
};

/** 文件卡片尺寸：角色角标 + 标题 + 置信度条 + 来源徽章三行足够，不预留列表高度。 */
export const DOMAIN_FILE_NODE_SIZE = { width: 212, height: 78 } as const;
/** 全景域卡片尺寸。 */
export const DOMAIN_CARD_SIZE = { width: 248, height: 104 } as const;
/** Dock 卡片：标题 + 计数 + 角色分布条。 */
export const DOCK_CARD_SIZE = { width: 236, height: 86 } as const;
/** Dock 里最多铺开的文件卡片数（其余按计数汇总，避免底座撑爆画布）。 */
export const DOCK_FILE_ROWS = 6;

export const DOMAIN_CONTAINER_ID = "domain";
export const DOMAIN_DOCK_ID = "dock";

/** 域卡片在 React Flow / ELK 里的节点 ID。 */
export function domainNodeId(id: string): string {
  return `domain:${id}`;
}

/** Dock 卡片 ID（`shared_kernel` / `shared_contract` / `infra` / `unassigned`）。 */
export function dockNodeId(id: string): string {
  return `dock:${id}`;
}

/** 文件卡片 ID：同一路径在域内唯一，前缀保证与域/底座节点不冲突。 */
export function fileNodeId(file: string): string {
  return `file:${file}`;
}

/** Dock 里实际铺开的文件（其余由调用方显示汇总计数）。 */
export function dockVisibleFiles(group: Pick<DomainDockGroup, "files">): DomainFile[] {
  return [...group.files]
    .sort((left, right) => right.loc - left.loc || left.file.localeCompare(right.file))
    .slice(0, DOCK_FILE_ROWS);
}

/** 底座卡片尺寸：标题区 + 铺开文件行数。 */
export function dockCardSize(group: Pick<DomainDockGroup, "files">): { width: number; height: number } {
  const rows = Math.min(group.files.length, DOCK_FILE_ROWS);
  return { width: DOCK_CARD_SIZE.width, height: DOCK_CARD_SIZE.height + rows * 22 };
}

/** 域卡片尺寸：固定头部 + 角色分布条（视图按四段画，不逐文件铺开）。 */
export function domainBoxSize(_domain: Pick<DomainGovernanceDomain, "files">): { width: number; height: number } {
  return { width: DOMAIN_CARD_SIZE.width, height: DOMAIN_CARD_SIZE.height };
}

/** 域内文件按角色列分组；顺序稳定（角色列 → 路径）。 */
export function filesByPartition(
  files: readonly DomainFile[],
): Array<{ partition: PartitionColumn; role: DomainBoundaryRole; files: DomainFile[] }> {
  return DOMAIN_ROLE_COLUMNS.map((column) => ({
    partition: column.partition,
    role: column.role,
    files: files
      .filter((file) => file.boundary_role === column.role)
      .sort((left, right) => left.file.localeCompare(right.file)),
  }));
}

export interface DomainPartitionInput {
  domain: Pick<DomainGovernanceDomain, "id" | "label" | "files">;
  /** 域内文件级耦合（后端 `file_edges`）；缺省时只排版不画线。 */
  links?: readonly DomainFileEdge[] | undefined;
  /** 共享底座分组；由 [`placeDock`] 在布局结果下方排开，不进入 ELK 分区。 */
  dock?: readonly DomainDockGroup[] | undefined;
}

/**
 * 域内文件级边（带稳定 id）。
 *
 * 只保留两个端点都真实存在于本域的边；视图渲染与 ELK 输入必须用**同一个**列表，
 * 否则过滤后的下标会与布局里的 `fl{i}` 错位，画出不存在的连线。
 */
export function partitionLinks(
  files: readonly DomainFile[],
  links: readonly DomainFileEdge[] | undefined,
): Array<DomainFileEdge & { id: string }> {
  if (!links || links.length === 0) return [];
  const known = new Set(files.map((file) => file.file));
  return links
    .filter((link) => known.has(link.src) && known.has(link.dst) && link.src !== link.dst)
    .map((link, index) => ({ ...link, id: `fl${index}` }));
}

/**
 * 聚焦域布局图：根节点下只有一个业务域容器（四列分区）。
 *
 * Dock **不交给 ELK**：ELK layered 会把互不相连的连通分量按自己的打包启发式排队，
 * 底座可能被摆到业务域旁边甚至上面。停靠区的位置由 [`placeDock`] 在布局结果上确定性地
 * 叠到业务域底部，既保证“底座在下”，也让底座不参与分区排序。
 */
export function domainPartitionGraph(input: DomainPartitionInput): ElkNode {
  const files = input.domain.files;
  return {
    id: "domain-partition",
    layoutOptions: { "elk.direction": "DOWN" },
    children: [
      {
        id: DOMAIN_CONTAINER_ID,
        layoutOptions: {
          "elk.direction": "RIGHT",
          "elk.partitioning.activate": "true",
          "elk.separateConnectedComponents": "false",
          "elk.padding": "[top=34,left=18,bottom=18,right=18]",
        },
        children: files.map((file) => ({
          id: fileNodeId(file.file),
          width: DOMAIN_FILE_NODE_SIZE.width,
          height: DOMAIN_FILE_NODE_SIZE.height,
          layoutOptions: { "elk.partitioning.partition": String(PARTITION_OF_ROLE[file.boundary_role]) },
        })),
        edges: partitionLinks(files, input.links).map((link) => ({
          id: link.id,
          sources: [fileNodeId(link.src)],
          targets: [fileNodeId(link.dst)],
        })),
      },
    ],
  };
}

export interface PlacedDockCard {
  group: DomainDockGroup;
  id: string;
  x: number;
  y: number;
  width: number;
  height: number;
  /** 卡片下方实际铺开的文件。 */
  files: DomainFile[];
}

export interface DockPlacement {
  /** 停靠区顶部 y（业务域容器底边 + 间距）。 */
  y: number;
  cards: PlacedDockCard[];
  /** 停靠区总高度（含卡片标题与铺开行）。 */
  height: number;
}

export interface DockPlacementOptions {
  /** 业务域容器与停靠区之间的间距。 */
  gap?: number;
  /** 停靠卡片之间的水平间距。 */
  cardGap?: number;
  /** 是否铺开底座文件卡片（false 只留汇总卡）。 */
  expandFiles?: boolean;
}

/**
 * 把共享底座停靠到业务域下方。
 *
 * `positions` 是 `useElkLayout`/`extractElkLayout` 的原样结果（域容器为父相对坐标，
 * 这里只读它的 `y/height`，因为根节点原点即 (0,0)）。卡片从左到右等距排开，顺序沿用
 * 后端给出的 Dock 顺序（`shared_kernel → shared_contract → infra → unassigned`）。
 */
export function placeDock(
  positions: Record<string, { x: number; y: number; width: number; height: number }>,
  dock: readonly DomainDockGroup[],
  options: DockPlacementOptions = {},
): DockPlacement {
  const gap = options.gap ?? 26;
  const cardGap = options.cardGap ?? 22;
  const expandFiles = options.expandFiles ?? true;
  const container = positions[DOMAIN_CONTAINER_ID];
  const top = container ? container.y + container.height + gap : gap;
  const groups = dock.filter((group) => group.files.length > 0);
  let x = container?.x ?? 0;
  const cards = groups.map((group) => {
    const size = dockCardSize(group);
    const card: PlacedDockCard = {
      group,
      id: dockNodeId(group.id),
      x,
      y: top,
      width: size.width,
      height: size.height,
      files: expandFiles ? dockVisibleFiles(group) : [],
    };
    x += size.width + cardGap;
    return card;
  });
  const height = cards.reduce((tallest, card) => Math.max(tallest, card.height), 0);
  return { y: top, cards, height };
}

/** 全景输入：只看域与底座，不看单文件。 */
export interface DomainsOverviewInput {
  domains: readonly DomainGovernanceDomain[];
  dock: readonly DomainDockGroup[];
  edges: readonly DomainGovernanceEdge[];
}

/** 全景里真实存在的节点集合（域 + 有文件的 Dock 组）。 */
export function overviewNodeIds(input: Pick<DomainsOverviewInput, "domains" | "dock">): Set<string> {
  const ids = new Set(input.domains.map((domain) => domainNodeId(domain.id)));
  for (const group of input.dock) {
    if (group.files.length > 0) ids.add(dockNodeId(group.id));
  }
  return ids;
}

/**
 * 全景布局图：域卡片与 Dock 卡片同列排版，边带四态结论。
 *
 * 端点缺失的边（例如域已被过滤掉）直接丢弃——画一条没有端点的线只会误导。
 */
export function domainsOverviewGraph(input: DomainsOverviewInput): ElkNode {
  const known = overviewNodeIds(input);
  const children: NonNullable<ElkNode["children"]> = [
    ...input.domains.map((domain) => ({ id: domainNodeId(domain.id), ...domainBoxSize(domain) })),
    ...input.dock
      .filter((group) => group.files.length > 0)
      .map((group) => ({ id: dockNodeId(group.id), ...dockCardSize(group) })),
  ];
  const edges = input.edges.flatMap((edge, index) => {
    const source = domainNodeId(edge.src);
    const target = domainNodeId(edge.dst);
    if (!known.has(source) || !known.has(target)) return [];
    return [{
      id: `de${index}`,
      sources: [source],
      targets: [target],
    }];
  });
  return { id: "domains-overview", children, edges };
}

/** 全景里因端点缺席而未绘制的边数量：UI 据此说明而不是静默丢边。 */
export function droppedOverviewEdges(input: DomainsOverviewInput): number {
  const known = overviewNodeIds(input);
  return input.edges.filter((edge) => (
    !known.has(domainNodeId(edge.src)) || !known.has(domainNodeId(edge.dst))
  )).length;
}

/** 顶栏四态叠加是否可用：没有任何域间边时开关没有意义。 */
export function overlayEnabled(view: Pick<DomainGovernanceView, "edges">): boolean {
  return view.edges.length > 0;
}
