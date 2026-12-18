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
  AbsentRule,
  DomainBoundaryRole,
  DomainDockGroup,
  DomainEdge,
  DomainFile,
  DomainFileEdge,
  DomainFileSymbol,
  DomainGovernanceDomain,
  DomainGovernanceEdge,
  DomainGovernanceView,
  DomainTypeNode,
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
  "elk.padding": "[top=80,left=18,bottom=18,right=18]",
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
/** 空展开容器（没有任何可见类型/符号）的最小尺寸；有子节点时容器宽高由 ELK 复合布局自适应。 */
export const DOMAIN_EXPANDED_FILE_WIDTH = 224;
export const DOMAIN_EXPANDED_FILE_EMPTY_HEIGHT = 112;
/** 展开容器内子卡片尺寸：类型行（kind+角色 / 名称+指标）与入口/跨文件符号行。 */
export const DOMAIN_TYPE_ROW_SIZE = { width: 200, height: 50 } as const;
export const DOMAIN_ENTRY_ROW_SIZE = { width: 200, height: 28 } as const;
/** ELK 复合容器内边距：顶部给头部（角色/路径/指标）预留 68px，左右各 12px。 */
export const DOMAIN_EXPANDED_PADDING = { top: 68, left: 12, right: 12, bottom: 12 } as const;
/** 容器底部「其余 N 个内部符号」摘要行预留高度（加在 ELK bottom padding 上，避免压住最后一行）。 */
export const DOMAIN_EXPANDED_FOOTER_HEIGHT = 30;
/** 展开文件内部 layered 子图：节点排布与同文件调用/引用边全部交给 ELK 复合布局。 */
export const DOMAIN_EXPANDED_LAYOUT_OPTIONS: Record<string, string> = {
  "elk.algorithm": "layered",
  "elk.direction": "DOWN",
  "elk.edgeRouting": "ORTHOGONAL",
  "elk.spacing.nodeNode": "14",
  "elk.layered.spacing.nodeNodeBetweenLayers": "26",
  "elk.layered.spacing.edgeNodeBetweenLayers": "14",
  "elk.spacing.edgeNode": "14",
  "elk.spacing.edgeEdge": "10",
  "elk.layered.mergeEdges": "false",
  "elk.separateConnectedComponents": "false",
};

const SYMBOL_EDGE_RANK_LABELS: Record<DomainEdge["kind"], string> = {
  has_field: "字段",
  implements: "实现",
  inherits: "继承",
  references: "引用",
  calls: "调用",
};

/** 展开容器内符号级边的展示文案（同时喂给 ELK 作为标签占位，与实际 React Flow 标签一致）。 */
export function domainSymbolEdgeLabel(kind: DomainEdge["kind"], count: number): string {
  return `${SYMBOL_EDGE_RANK_LABELS[kind]} ×${count}`;
}

/**
 * 标签占位尺寸：ELK 会按它给标签预留空间并绕开子节点，避免 `字段 ×N` 压住卡片文字。
 * 按 9px 等宽字体（中文按双宽）+ 左右 6px 内边距 + 边框估算，取整并留 1px 余量。
 */
export function domainSymbolEdgeLabelSize(text: string): { width: number; height: number } {
  let width = 0;
  for (const char of text) {
    width += (char.codePointAt(0) ?? 0) > 0x2e80 ? 10 : 5.6;
  }
  return { width: Math.ceil(width + 14), height: 18 };
}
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
  /** 已展开文件：文件卡片原地变 ELK 复合父容器，内部类型/关键符号子图由 ELK 自动布局。 */
  expansions?: readonly DomainFileExpansion[] | undefined;
  /** 两端都已展开的符号级边（同文件边进文件复合容器，跨文件边进域容器由 ELK 跨层级路由）。 */
  symbolLinks?: readonly DomainExpansionLink[] | undefined;
  /** 四角色分区方向：LR（RIGHT，默认）或 TB（DOWN），由左下角控制岛统一切换。 */
  direction?: "DOWN" | "RIGHT" | undefined;
}

/** 一个已展开文件的数据切片：只含该文件的类型与入口/跨文件函数。 */
export interface DomainFileExpansion {
  file: string;
  types: readonly DomainTypeNode[];
  symbols: readonly DomainFileSymbol[];
  /** 后端返回的类型总数与关键符号总数；与列出条数不等时说明触发了预算截断。 */
  typeTotal?: number;
  typesTruncated?: boolean;
  symbolTotal?: number;
  symbolsTruncated?: boolean;
  /** 默认折叠、不画成卡片的其余内部符号数（容器底部一行摘要）。 */
  hiddenSymbolCount?: number;
}

/** 文件展开后的符号级边：同文件进复合容器，跨文件进域容器由 ELK 跨层级路由。 */
export interface DomainExpansionLink extends DomainEdge {
  id: string;
  srcFile: string;
  dstFile: string;
  internal: boolean;
}

/** 从展开投影中筛出两端都在已展开文件可见子节点集合内的边；缺端点不猜不补。 */
export function expansionLinks(
  expansions: readonly DomainFileExpansion[],
  edges: readonly DomainEdge[] | undefined,
): DomainExpansionLink[] {
  if (!edges || edges.length === 0 || expansions.length === 0) return [];
  const fileOf = new Map<string, string>();
  for (const expansion of expansions) {
    for (const type of expansion.types) fileOf.set(type.id, expansion.file);
    for (const symbol of expansion.symbols) fileOf.set(symbol.id, expansion.file);
  }
  return edges.flatMap((edge) => {
    const srcFile = fileOf.get(edge.src);
    const dstFile = fileOf.get(edge.dst);
    if (!srcFile || !dstFile) return [];
    return [{
      ...edge,
      id: `se${edge.src}->${edge.dst}:${edge.kind}`,
      srcFile,
      dstFile,
      internal: srcFile === dstFile,
    }];
  });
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
  const direction = input.direction ?? "RIGHT";
  const expansions = new Map((input.expansions ?? []).map((expansion) => [expansion.file, expansion] as const));
  const symbolLinks = input.symbolLinks ?? [];
  const children = files.map((file): ElkNode => {
    const id = fileNodeId(file.file);
    const partition = String(PARTITION_OF_ROLE[file.boundary_role]);
    const expansion = expansions.get(file.file);
    if (!expansion) {
      return {
        id,
        width: DOMAIN_FILE_NODE_SIZE.width,
        height: DOMAIN_FILE_NODE_SIZE.height,
        layoutOptions: { "elk.partitioning.partition": partition },
      };
    }
    // 展开文件是真正的 ELK 复合父容器：类型/函数子卡片和同文件符号边一起交给 ELK。
    // 不预设固定宽高，由 ELK 根据子图分层结果与 padding 自适应撑开。
    const childNodes: ElkNode[] = [
      ...expansion.types.map((type): ElkNode => ({
        id: type.id,
        width: DOMAIN_TYPE_ROW_SIZE.width,
        height: DOMAIN_TYPE_ROW_SIZE.height,
      })),
      ...expansion.symbols.map((symbol): ElkNode => ({
        id: symbol.id,
        width: DOMAIN_ENTRY_ROW_SIZE.width,
        height: DOMAIN_ENTRY_ROW_SIZE.height,
      })),
    ];
    const hiddenCount = expansion.hiddenSymbolCount ?? 0;
    const bottom = DOMAIN_EXPANDED_PADDING.bottom + (hiddenCount > 0 ? DOMAIN_EXPANDED_FOOTER_HEIGHT : 0);
    if (childNodes.length === 0) {
      return {
        id,
        width: DOMAIN_EXPANDED_FILE_WIDTH,
        height: DOMAIN_EXPANDED_FILE_EMPTY_HEIGHT + (hiddenCount > 0 ? DOMAIN_EXPANDED_FOOTER_HEIGHT : 0),
        layoutOptions: { "elk.partitioning.partition": partition },
      };
    }
    const internalEdges = symbolLinks
      .filter((link) => link.internal && link.srcFile === file.file)
      .map((link) => {
        const text = domainSymbolEdgeLabel(link.kind, link.count);
        const size = domainSymbolEdgeLabelSize(text);
        return {
          id: link.id,
          sources: [link.src],
          targets: [link.dst],
          labels: [{ id: `${link.id}::label`, text, ...size }],
        };
      });
    return {
      id,
      layoutOptions: {
        ...DOMAIN_EXPANDED_LAYOUT_OPTIONS,
        "elk.partitioning.partition": partition,
        "elk.padding": `[top=${DOMAIN_EXPANDED_PADDING.top},left=${DOMAIN_EXPANDED_PADDING.left},bottom=${bottom},right=${DOMAIN_EXPANDED_PADDING.right}]`,
      },
      children: childNodes,
      edges: internalEdges,
    };
  });
  const edges = [
    ...partitionLinks(files, input.links).map((link) => ({
      id: link.id,
      sources: [fileNodeId(link.src)],
      targets: [fileNodeId(link.dst)],
    })),
    // 跨文件符号边连接到各展开文件内部的子节点：ELK INCLUDE_CHILDREN 负责跨层级路由。
    // 同样带标签占位，ELK 会把标签放在不压住节点文字的通道上。
    ...symbolLinks
      .filter((link) => !link.internal)
      .map((link) => {
        const text = domainSymbolEdgeLabel(link.kind, link.count);
        const size = domainSymbolEdgeLabelSize(text);
        return {
          id: link.id,
          sources: [link.src],
          targets: [link.dst],
          labels: [{ id: `${link.id}::label`, text, ...size }],
        };
      }),
  ];
  const hasNested = children.some((child) => (child.children?.length ?? 0) > 0);
  return {
    id: "domain-partition",
    layoutOptions: { "elk.direction": "DOWN" },
    children: [
      {
        id: DOMAIN_CONTAINER_ID,
        layoutOptions: {
          ...DOMAIN_PARTITION_LAYOUT_OPTIONS,
          "elk.direction": direction,
          ...(hasNested ? { "elk.hierarchyHandling": "INCLUDE_CHILDREN" } : {}),
          "elk.padding": "[top=80,left=18,bottom=18,right=18]",
        },
        children,
        edges,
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
  /**
   * 可见缺失规则（规则允许但代码里没有的依赖，§3.4.1）。
   *
   * 与真实域间边一起进入 ELK 路由，边 ID 固定为 `ab<index>`（index 为其在本数组中的下标）；
   * 端点不在节点集合里的规则直接丢弃，不画悬空虚线。
   */
  absentEdges?: readonly AbsentRule[] | undefined;
  /** L1 原地展开的单域：用其四角色容器尺寸替换折叠域卡片，其余域保持折叠。 */
  expandedDomain?: { id: string; width: number; height: number } | undefined;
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
    ...input.domains.map((domain) => {
      const size = input.expandedDomain?.id === domain.id
        ? { width: input.expandedDomain.width, height: input.expandedDomain.height }
        : domainBoxSize(domain);
      return { id: domainNodeId(domain.id), ...size };
    }),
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
  const absentEdges = (input.absentEdges ?? []).flatMap((rule, index) => {
    const source = domainNodeId(rule.from);
    const target = domainNodeId(rule.to);
    if (!known.has(source) || !known.has(target)) return [];
    return [{
      id: `ab${index}`,
      sources: [source],
      targets: [target],
    }];
  });
  return { id: "domains-overview", children, edges: [...edges, ...absentEdges] };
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
