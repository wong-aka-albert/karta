/**
 * 形态 1：四角色业务域边界图（默认主视图）。
 *
 * 本文件包含:
 * - [`DomainGovernanceView`] —域全景 ⇄ 聚焦域两层画布、四态规则叠加开关、指标栏;
 * - [`DomainFrame`]/[`DomainFileCard`] —域容器（角色分布条）与文件卡片;
 * - [`DomainCard`]/[`DockCard`] —全景域卡片与共享底座停靠卡。
 *
 * 硬约束:
 * - 事实全部来自 `GET /api/view/domains`（WASM 模式走 Worker `domains` 投影）：
 *   角色、置信度、来源层级、泄露标记都由 core 给出，前端不改判;
 * - ELK 只在 Worker 里跑（`layout/domainPartitionLayout.ts` 给纯输入）：
 *   域内四列分区，Dock 由 `placeDock` 叠在业务域下方;
 * - 文件级连线只在后端提供 `file_edges` 时才画；缺省时明确提示，不按目录猜边;
 * - 审计改派不在这里做：右侧「域审计队列」（`DomainAuditQueue`）负责预览与写回。
 */

import { useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import {
  Handle,
  Position,
  type Edge,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import type {
  AbsentRule,
  ArchDraft,
  DataClient,
  DomainDockGroup,
  DomainEdge,
  DomainFile,
  DomainFileEdge,
  DomainFileSymbol,
  DomainGovernanceDomain,
  DomainGovernanceEdge,
  DomainGovernanceView as DomainGovernanceProjection,
  DomainTypeNode,
  ReflexionState,
  ViewFilters,
} from "../../api/types";
import { MetricsPopover, ViewContextPath, ViewShell } from "../../components/shell/ViewShell";
import { GraphStage } from "../../components/shell/GraphStage";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import { buildDomainEdgeTooltip, buildFileEdgeTooltip } from "../../components/base/dependencyInsight";
import { NodeMetricChips } from "../../components/base/NodeMetricChips";
import { fileName, formatCompactCount, formatExactCount, kindIcon, nodeKindLabel, shortPath, type InspectorNode } from "../../shared/ui";
import { useData } from "../../hooks/useData";
import { layoutSignature, useInteractiveGraph } from "../../hooks/useInteractiveGraph";
import {
  DOMAIN_CONTAINER_ID,
  DOMAIN_OVERVIEW_LAYOUT_OPTIONS,
  DOMAIN_PARTITION_LAYOUT_OPTIONS,
  dockNodeId,
  dockVisibleFiles,
  domainNodeId,
  domainPartitionGraph,
  domainSymbolEdgeLabel,
  domainsOverviewGraph,
  droppedOverviewEdges,
  expansionLinks,
  fileNodeId,
  partitionLinks,
  placeDock,
  type DomainFileExpansion,
  type PlacedDockCard,
} from "../../layout/domainPartitionLayout";
import { useElkLayout } from "../../layout/useElkLayout";
import type { LayoutEdgeRoute } from "../../layout/types";
import type { ViewRecipe } from "../../state/recipe";
import { analyzeDomainCycles } from "./domainCycles";
import { domainRoleLabel } from "../../shared/domainRole";
import {
  DOMAIN_DOCK_HINT,
  DOMAIN_LEAK_HINT,
  DOMAIN_ROLE_LABELS,
  DOMAIN_ROLE_ORDER,
  PROVENANCE_BADGES,
  confidenceHint,
  confidencePercent,
  confidenceTone,
  displayableDomains,
  domainAbsentCount,
  domainGovernanceBanner,
  domainKindHint,
  domainRuleOverlay,
  entropyHint,
  focusedDomain,
  inspectorFromDock,
  inspectorFromDomain,
  inspectorFromDomainFile,
  metricRows,
  roleDistribution,
  secondaryRoleHint,
  type DomainEdgeContext,
} from "../../shared/domainGovernanceShared";
import { ArchDraftDialog } from "./ArchDraftDialog";

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  /** 域间边点击：统一走 contributing 逻辑域证据树；上下文带环号与域标签。 */
  onEdge(edge: DomainGovernanceEdge, context: DomainEdgeContext): void;
  /** 可见缺失规则（灰虚线边）点击：检视器展示规则原文与清理提示。 */
  onAbsentRule?(rule: AbsentRule): void;
  /** 域内文件边点击：统一走 contributing 文件对证据树。 */
  onFileEdge?(edge: DomainFileEdge, domain: DomainGovernanceDomain): void;
  /** 选中一个文件：右侧审计队列据此定位条目（不改聚焦域）。 */
  onSelectFile?(file: string): void;
  onBusinessEmpty(empty: boolean): void;
  /** 把投影上报给 App：右侧审计队列与它共用同一份数据，不重复请求。 */
  onViewData?(view: DomainGovernanceProjection | null): void;
  /** 审计写回成功后由 App 递增，触发重新拉取投影。 */
  refreshToken?: number;
  filters: ViewFilters;
  /** 受控展开文件集合（App 与左栏共用）；省略时本组件内部维护。 */
  expandedFiles?: readonly string[];
  onToggleExpandedFile?(file: string): void;
}

type DomainFileCardData = {
  file: DomainFile;
  onSelect(): void;
  /** 右上角 + / −：原地展开或收起文件内的类型与关键入口符号。 */
  onToggle?(): void;
  expanded?: boolean;
  loading?: boolean;
  error?: string | null;
} & Record<string, unknown>;
/** 展开后的文件父容器：文件级边仍连到父容器，内部行由 React Flow 子节点承载。 */
type DomainFileContainerData = {
  file: DomainFile;
  expansion: DomainFileExpansion;
  typeTotal: number;
  typesTruncated: boolean;
  symbolTotal: number;
  symbolsTruncated: boolean;
  hiddenSymbolCount: number;
  onSelect(): void;
  onToggle(): void;
} & Record<string, unknown>;
type DomainTypeRowData = { domain: DomainTypeNode } & Record<string, unknown>;
type DomainEntryRowData = { symbol: DomainFileSymbol } & Record<string, unknown>;
type DomainFrameData = {
  domain: DomainGovernanceDomain;
  /** L1 原地展开的域容器：右上角 + / − 收起为域卡片、↘ 进入二级视图（L2 不传）。 */
  onCollapse?(): void;
  onFocus?(): void;
} & Record<string, unknown>;
type DomainCardData = {
  domain: DomainGovernanceDomain;
  direction: "DOWN" | "RIGHT";
  onFocus(): void;
  /** L1 卡片右上角 + / −：原地展开为四角色文件容器，留在全部域画布。 */
  onToggleExpand?(): void;
  expanded?: boolean;
  /** 四态叠加开启时，该域上的越界/缺失边数（来自 core 的 `edges`）。 */
  divergent: number;
  absent: number;
  /** 域间循环编号（1 起）；不在任何环内为 null。由 core 的域间边做 SCC，不猜边。 */
  cycleIndex: number | null;
  cycleLabels: string[];
} & Record<string, unknown>;
type DockCardData = {
  group: DomainDockGroup;
  files: DomainFile[];
  direction: "DOWN" | "RIGHT";
} & Record<string, unknown>;

type FileCardNode = Node<DomainFileCardData, "domainFile">;
type FileContainerNode = Node<DomainFileContainerData, "domainFileContainer">;
type TypeRowNode = Node<DomainTypeRowData, "domainTypeRow">;
type EntryRowNode = Node<DomainEntryRowData, "domainEntryRow">;
type FrameNode = Node<DomainFrameData, "domainFrame">;
type CardNode = Node<DomainCardData, "domainCard">;
type DockNode = Node<DockCardData, "dockCard">;
type GraphNode = FrameNode | FileCardNode | FileContainerNode | TypeRowNode | EntryRowNode | CardNode | DockNode;
type FlowEdge = Edge<RoutedEdgeData>;

/** 角色色条：四段固定顺序，宽度按真实占比。 */
function RoleBar({ files, dense = false }: { files: readonly Pick<DomainFile, "boundary_role">[]; dense?: boolean }) {
  const distribution = roleDistribution(files);
  return (
    <div className={`domain-role-bar${dense ? " dense" : ""}`} aria-hidden="true">
      {distribution.map((segment) => (
        <span
          key={segment.role}
          className={`domain-role-seg role-${segment.role}`}
          style={{ width: `${(segment.ratio * 100).toFixed(2)}%` }}
          title={`${DOMAIN_ROLE_LABELS[segment.role]} ${segment.count}（${(segment.ratio * 100).toFixed(0)}%）`}
        />
      ))}
    </div>
  );
}

function FileToggleButton({
  file,
  expanded,
  loading,
  onToggle,
}: {
  file: string;
  expanded: boolean;
  loading: boolean;
  onToggle?: () => void;
}) {
  if (!onToggle) return null;
  const label = expanded ? "收起" : "展开";
  return (
    <button
      type="button"
      className="domain-file-toggle nodrag"
      aria-expanded={expanded}
      aria-label={`${label} ${file} 的类型与关键入口符号`}
      title={loading ? "正在读取文件内类型与关键入口符号…" : `${label}：在卡片原位查看类型与关键入口符号，双击卡片同样切换`}
      onClick={(event) => {
        event.stopPropagation();
        onToggle();
      }}
      onDoubleClick={(event) => event.stopPropagation()}
    >{loading ? "…" : expanded ? "−" : "+"}</button>
  );
}

function DomainFileCard({ data, selected }: NodeProps<FileCardNode>) {
  const file = data.file;
  const badge = PROVENANCE_BADGES[file.provenance_tier];
  const tone = confidenceTone(file.confidence);
  const leak = file.encapsulation_leak;
  return (
    <div
      className={`domain-file-card role-${file.boundary_role}${selected ? " selected" : ""}${leak ? " leak" : ""}${data.expanded ? " is-expanded" : ""}`}
      title={`${file.file}\n角色 ${DOMAIN_ROLE_LABELS[file.boundary_role]} · 置信度 ${confidencePercent(file.confidence)}\n来源 ${badge.label}\n双击或点右上角 ${data.expanded ? "−" : "+"} 原地${data.expanded ? "收起" : "展开"}类型与入口符号`}
      onDoubleClick={(event) => {
        event.stopPropagation();
        data.onToggle?.();
      }}
    >
      <Handle type="target" position={Position.Left} />
      <div className="domain-file-head">
        <span className={`domain-role-badge role-${file.boundary_role}`}>
          {DOMAIN_ROLE_LABELS[file.boundary_role]}
        </span>
        <span className={`domain-provenance ${badge.short}`} title={badge.label}>{badge.short}</span>
        {file.conflict && <span className="domain-conflict" title={`归属冲突：也可能是 ${file.secondary_domain ?? "另一个域"}`}>⚠ 冲突</span>}
      </div>
      <FileToggleButton
        file={file.file}
        expanded={data.expanded === true}
        loading={data.loading === true}
        {...(data.onToggle ? { onToggle: data.onToggle } : {})}
      />
      <button
        type="button"
        className="domain-file-path nodrag"
        title={`${file.file}（点击在右侧检视器展开五信号与泄露证据）`}
        onClick={(event) => {
          event.stopPropagation();
          data.onSelect();
        }}
      >{shortPath(file.file, 34)}</button>
      <div className={`domain-confidence ${tone}`} title={confidenceHint(file.confidence)}>
        <span style={{ width: `${Math.round(Math.max(0, Math.min(1, file.confidence)) * 100)}%` }} />
      </div>
      <div className="domain-file-foot">
        <span className="tabular" title={confidenceHint(file.confidence)}>{confidencePercent(file.confidence)}</span>
        <span className="tabular" title={entropyHint(file.entropy)}>熵 {Math.round(file.entropy * 100)}%</span>
        {file.secondary_roles.length > 0 && (
          <span title={secondaryRoleHint(file.secondary_roles)}>胖 {file.secondary_roles.length}</span>
        )}
        {leak && <span className="domain-leak" title={DOMAIN_LEAK_HINT}>泄露</span>}
        {data.error && <span className="domain-file-expand-error" title={data.error}>展开失败</span>}
      </div>
      {/* ELK 负责真实路由；React Flow 仍需要两端 Handle 才会实例化域内文件边。 */}
      <Handle type="source" position={Position.Right} />
    </div>
  );
}

/** 展开后的文件父容器：头部沿用原卡片信息，子行由布局注入并渲染在容器内部。 */
function DomainFileContainer({ data, selected }: NodeProps<FileContainerNode>) {
  const file = data.file;
  const badge = PROVENANCE_BADGES[file.provenance_tier];
  const leak = file.encapsulation_leak;
  const typeCount = data.expansion.types.length;
  const typeLabel = data.typesTruncated
    ? `${typeCount}/${data.typeTotal} 类型`
    : `${data.typeTotal || typeCount} 类型`;
  const rowsEmpty = typeCount === 0 && data.expansion.symbols.length === 0;
  const hiddenCount = data.hiddenSymbolCount;
  const hiddenHint = hiddenCount > 0
    ? `另有 ${hiddenCount} 个既非类型、也未参与跨文件连线的内部符号（helper/私有函数等）默认折叠；完整清单见左栏大纲与右栏源码。`
    : undefined;
  return (
    <div
      className={`domain-file-container role-${file.boundary_role}${selected ? " selected" : ""}${leak ? " leak" : ""}`}
      title={`${file.file}\n角色 ${DOMAIN_ROLE_LABELS[file.boundary_role]} · 置信度 ${confidencePercent(file.confidence)}\n来源 ${badge.label}\n双击或点右上角 − 收起文件`}
      onDoubleClick={(event) => {
        event.stopPropagation();
        data.onToggle();
      }}
    >
      <Handle type="target" position={Position.Left} />
      <div className="domain-file-container-head">
        <div className="domain-file-head">
          <span className={`domain-role-badge role-${file.boundary_role}`}>
            {DOMAIN_ROLE_LABELS[file.boundary_role]}
          </span>
          <span className={`domain-provenance ${badge.short}`} title={badge.label}>{badge.short}</span>
          {file.conflict && <span className="domain-conflict" title={`归属冲突：也可能是 ${file.secondary_domain ?? "另一个域"}`}>⚠ 冲突</span>}
        </div>
        <FileToggleButton file={file.file} expanded loading={false} onToggle={data.onToggle} />
        <button
          type="button"
          className="domain-file-path nodrag"
          title={`${file.file}（点击在右侧检视器展开五信号与泄露证据）`}
          onClick={(event) => {
            event.stopPropagation();
            data.onSelect();
          }}
        >{shortPath(file.file, 34)}</button>
        <div
          className="domain-file-container-meta tabular"
          title={data.symbolsTruncated
            ? `共 ${data.symbolTotal} 个入口/跨文件关键符号，当前只列出前 ${data.expansion.symbols.length} 个`
            : undefined}
        >
          <span title={data.typesTruncated
            ? `共 ${data.typeTotal} 个类型，当前只列出前 ${typeCount} 个`
            : undefined}
          >{typeLabel}</span>
          {data.symbolTotal > 0 && (
            <span
              className={data.symbolsTruncated ? "truncated" : undefined}
              title={data.symbolsTruncated
                ? `共 ${data.symbolTotal} 个入口/跨文件关键符号，当前只列出前 ${data.expansion.symbols.length} 个`
                : `共 ${data.symbolTotal} 个对外入口或参与跨文件连线的关键符号`}
            >
              {data.symbolTotal} 符号{data.symbolsTruncated ? "+" : ""}
            </span>
          )}
          <span>{confidencePercent(file.confidence)}</span>
          {leak && <span className="domain-leak" title={DOMAIN_LEAK_HINT}>泄露</span>}
        </div>
      </div>
      {rowsEmpty && (
        <div className="domain-file-empty">该文件内未识别到类型或关键入口符号</div>
      )}
      {hiddenCount > 0 && (
        <div
          className="domain-file-container-foot"
          title={hiddenHint}
        >其余 {hiddenCount} 个内部符号</div>
      )}
      <Handle type="source" position={Position.Right} />
    </div>
  );
}

/** ELK 已计算内部/跨文件完整正交路径；React Flow 仅需每张子卡片一个默认端口来实例化边。 */
function SymbolHandles() {
  return (
    <>
      <Handle type="target" position={Position.Left} />
      <Handle type="source" position={Position.Right} />
    </>
  );
}

/** 展开容器里的类型行：kind + DDD 角色 + 名称 + 字段/实现/方法计数。 */
function DomainTypeRow({ data, selected }: NodeProps<TypeRowNode>) {
  const node = data.domain;
  return (
    <div
      className={`domain-symbol-row domain-type-row role-${node.role}${selected ? " selected" : ""}`}
      title={`${node.label} · ${nodeKindLabel(node.kind)} · ${domainRoleLabel(node.role)}\n${node.file}:${node.line}\n字段 ${node.field_out_count} · 实现 ${node.impl_count} · 方法 ${node.method_count}`}
    >
      <SymbolHandles />
      <div className="domain-type-row-head">
        <span className="domain-type-row-kind">{kindIcon(node.kind)} {nodeKindLabel(node.kind)}</span>
        <span className={`domain-role role-${node.role}`}>{domainRoleLabel(node.role)}</span>
      </div>
      <div className="domain-type-row-title">
        <strong title={node.label}>{node.label}</strong>
        <span className="tabular" title="结构体/类字段数 · 实现接口数 · 方法数">
          字段 {node.field_out_count} · 实现 {node.impl_count} · 方法 {node.method_count}
        </span>
      </div>
    </div>
  );
}

/** 展开容器里的关键符号行：对外入口标「入口」，仅参与跨文件连线的私有函数标「跨文件」。 */
function DomainEntryRow({ data, selected }: NodeProps<EntryRowNode>) {
  const symbol = data.symbol;
  const crossOnly = symbol.is_cross_file === true && !symbol.is_entry;
  return (
    <div
      className={`domain-symbol-row domain-entry-row${symbol.is_entry ? " is-entry" : ""}${crossOnly ? " is-cross-file" : ""}${selected ? " selected" : ""}`}
      title={`${nodeKindLabel(symbol.kind)} ${symbol.label}\n${symbol.file}:${symbol.line}${symbol.signature ? `\n${symbol.signature}` : ""}${crossOnly ? "\n参与同域跨文件调用/引用，因此保留在展开容器内" : ""}`}
    >
      <SymbolHandles />
      <span className="domain-entry-kind" aria-hidden="true">{kindIcon(symbol.kind)}</span>
      <code title={symbol.signature ?? symbol.label}>{symbol.label}</code>
      {symbol.is_entry && <span className="domain-entry-badge">入口</span>}
      {crossOnly && <span className="domain-entry-badge cross" title="参与同域跨文件连线">跨文件</span>}
    </div>
  );
}

function DomainFrame({ data, width, height }: NodeProps<FrameNode>) {
  const presentRoles = DOMAIN_ROLE_ORDER.filter((role) => (
    data.domain.files.some((file) => file.boundary_role === role)
  ));
  const visibleRoles = presentRoles.length > 0 ? presentRoles : DOMAIN_ROLE_ORDER;
  return (
    <div
      className={`domain-frame${data.onCollapse ? " is-overview-expanded" : ""}`}
      style={{ width, height }}
      onDoubleClick={data.onCollapse ? (event) => event.stopPropagation() : undefined}
    >
      {data.onCollapse && (
        <>
          {/* 与折叠域卡片同位：L1 域间边仍以 domain:<id> 为端点，需要 React Flow Handle 才能实例化。 */}
          <Handle type="target" position={Position.Left} isConnectable={false} />
          <Handle type="source" position={Position.Right} isConnectable={false} />
          <div className="domain-card-actions">
            <button
              type="button"
              className="domain-card-expand domain-frame-collapse nodrag"
              aria-expanded="true"
              aria-label={`收起 ${data.domain.label} 的四角色文件边界`}
              title="收起该域：恢复为全部域里的折叠卡片，其他域卡片与域间连线保持不变"
              onClick={(event) => {
                event.stopPropagation();
                data.onCollapse?.();
              }}
              onDoubleClick={(event) => event.stopPropagation()}
            >−</button>
            {data.onFocus && (
              <button
                type="button"
                className="domain-card-drill nodrag"
                aria-label={`进入 ${data.domain.label} 的二级四角色视图`}
                title="仅看此域内部四角色文件边界（进入二级视图）"
                onClick={(event) => {
                  event.stopPropagation();
                  data.onFocus?.();
                }}
                onDoubleClick={(event) => event.stopPropagation()}
              >↘</button>
            )}
          </div>
        </>
      )}
      <div className="domain-frame-head">
        <span className="domain-frame-kicker">DOMAIN</span>
        <strong title={data.domain.label}>{data.domain.label}</strong>
        <NodeMetricChips
          className="domain-frame-metrics"
          files={data.domain.file_count}
          loc={data.domain.loc}
        />
      </div>
      <RoleBar files={data.domain.files} />
      <div className="domain-frame-columns" aria-hidden="true">
        {visibleRoles.map((role) => (
          <span key={role} className={`role-${role}`}>{DOMAIN_ROLE_LABELS[role]}</span>
        ))}
      </div>
    </div>
  );
}

function DomainCard({ data, selected }: NodeProps<CardNode>) {
  const domain = data.domain;
  const targetPos = data.direction === "DOWN" ? Position.Top : Position.Left;
  const sourcePos = data.direction === "DOWN" ? Position.Bottom : Position.Right;
  const leakCount = domain.files.filter((file) => file.encapsulation_leak).length;
  const drillTitle = "展开/聚焦该域的四角色文件边界";
  const expandable = data.onToggleExpand !== undefined && domain.files.length > 0;
  return (
    <div
      className={`domain-card${selected ? " selected" : ""}${data.expanded ? " is-expanded" : ""}`}
      onDoubleClick={(event) => {
        event.stopPropagation();
        data.onFocus();
      }}
    >
      <Handle type="target" position={targetPos} />
      <div className="card-kicker">
        <span>DOMAIN</span>
        <span className="tabular" title={domainKindHint(domain.kind)}>
          {domain.kind === "open" ? "开放底座" : "闭合域"}
        </span>
      </div>
      <div className="domain-card-head">
        <strong
          className="domain-card-title"
          title={`${domain.label}（点击在右侧查看域详情；双击或点 ↘ 进入二级四角色视图${expandable ? `；点 ${data.expanded ? "−" : "+"} 在全部域画布原地${data.expanded ? "收起" : "展开"}四角色容器` : ""}）`}
        >{domain.label}</strong>
      </div>
      <div className="domain-card-actions">
        {expandable && (
          <button
            type="button"
            className="domain-card-expand nodrag"
            aria-expanded={data.expanded === true}
            aria-label={`${data.expanded ? "收起" : "原地展开"} ${domain.label} 的四角色文件边界`}
            title={`${data.expanded ? "收起" : "原地展开"}该域的四角色文件边界：留在全部域画布，其他域卡片与域间连线保持可见`}
            onClick={(event) => {
              event.stopPropagation();
              data.onToggleExpand?.();
            }}
            onDoubleClick={(event) => event.stopPropagation()}
          >{data.expanded ? "−" : "+"}</button>
        )}
        <button
          type="button"
          className="domain-card-drill nodrag"
          title={drillTitle}
          aria-label={`展开/聚焦 ${domain.label} 的四角色文件边界`}
          onClick={(event) => {
            event.stopPropagation();
            data.onFocus();
          }}
          onDoubleClick={(event) => event.stopPropagation()}
        >↘</button>
      </div>
      <RoleBar files={domain.files} dense />
      <NodeMetricChips
        className="domain-card-metrics"
        files={domain.file_count}
        loc={domain.loc}
        filesTitle={`${formatExactCount(domain.file_count)} 个文件`}
        locTitle={`${formatExactCount(domain.loc)} 行代码`}
      >
        {leakCount > 0 && (
          <span className="domain-leak" title={DOMAIN_LEAK_HINT}>
            泄露 {leakCount}
          </span>
        )}
        {data.divergent > 0 && (
          <span className="domain-divergent" title="该域的越界依赖（规则不允许的实现引用）">
            ⚠ {data.divergent}
          </span>
        )}
        {data.absent > 0 && (
          <span className="domain-absent" title="规则允许但代码里还没有的依赖">
            ○ {data.absent}
          </span>
        )}
        {data.cycleIndex !== null && (
          <span
            className="domain-cycle"
            title={`域间循环 #${data.cycleIndex}：${data.cycleLabels.join(" → ")}`}
          >↺ 环 #{data.cycleIndex}</span>
        )}
      </NodeMetricChips>
      {domain.smells.length > 0 && (
        <div className="domain-card-smells" title={domain.smells.join(" / ")}>{domain.smells[0]}</div>
      )}
      <Handle type="source" position={sourcePos} />
    </div>
  );
}

function DockCard({ data }: NodeProps<DockNode>) {
  const group = data.group;
  const targetPos = data.direction === "DOWN" ? Position.Top : Position.Left;
  const loc = group.files.reduce((sum, file) => sum + file.loc, 0);
  return (
    <div className={`dock-card dock-${group.id}`} title={DOMAIN_DOCK_HINT}>
      <Handle type="target" position={targetPos} />
      <div className="card-kicker">
        <span title={DOMAIN_DOCK_HINT}>DOCK</span>
        <NodeMetricChips className="dock-metrics" files={group.files.length} loc={loc} />
      </div>
      <strong className="dock-title" title={`${group.label}：${DOMAIN_DOCK_HINT}`}>{group.label}</strong>
      <ul className="dock-files">
        {data.files.map((file) => (
          <li key={file.file}>
            <span className={`domain-role-dot role-${file.boundary_role}`} title={DOMAIN_ROLE_LABELS[file.boundary_role]} />
            <code title={file.file}>{shortPath(file.file, 26)}</code>
          </li>
        ))}
        {group.files.length > data.files.length && (
          <li className="muted">… 另有 {group.files.length - data.files.length} 个</li>
        )}
      </ul>
    </div>
  );
}

const nodeTypes = {
  domainFrame: DomainFrame,
  domainFile: DomainFileCard,
  domainFileContainer: DomainFileContainer,
  domainTypeRow: DomainTypeRow,
  domainEntryRow: DomainEntryRow,
  domainCard: DomainCard,
  dockCard: DockCard,
};
const edgeTypes = { elk: ElkOrthogonalEdge };

/** 缩略图节点配色：容器淡灰打底，文件按四角色着色，域卡沿用主视图蓝。 */
const MINIMAP_ROLE_COLOR: Record<DomainFile["boundary_role"], string> = {
  entrypoint: "var(--sem-fn)",
  exported_api: "var(--sem-trait)",
  internal: "var(--sem-struct)",
  data_access: "var(--sem-mod)",
};

export function domainMiniMapNodeColor(node: Node): string {
  if (node.type === "domainFrame") return "rgba(120, 117, 110, 0.15)";
  if (node.type === "domainFile" || node.type === "domainFileContainer") {
    const file = (node.data as Partial<DomainFileCardData & DomainFileContainerData>).file;
    if (file) return MINIMAP_ROLE_COLOR[file.boundary_role];
  }
  if (node.type === "domainTypeRow" || node.type === "domainEntryRow") return "var(--sem-fn)";
  if (node.type === "dockCard") return "var(--sem-external)";
  return "var(--sem-struct)";
}

/** 四态配色：`unmapped` 是「规则没覆盖到」而不是违规，保持中性灰。 */
const STATE_STYLE: Record<ReflexionState, { stroke: string; dash?: string }> = {
  convergent: { stroke: "var(--sem-trait)" },
  divergent: { stroke: "var(--sem-risk)" },
  absent: { stroke: "var(--sem-external)", dash: "6 4" },
  unmapped: { stroke: "var(--sem-external)", dash: "2 4" },
};

function symbolEdgeVisual(kind: DomainEdge["kind"]): {
  stroke: string;
  strokeDasharray?: string;
  arrow: "filled" | "hollow" | "diamond";
} {
  switch (kind) {
    case "has_field": return { stroke: "#2563eb", arrow: "diamond" };
    case "implements": return { stroke: "#7c3aed", strokeDasharray: "7 5", arrow: "hollow" };
    case "inherits": return { stroke: "#4f46e5", arrow: "hollow" };
    case "references": return { stroke: "#94a3b8", strokeDasharray: "2 5", arrow: "filled" };
    case "calls": return { stroke: "#0d9488", arrow: "filled" };
  }
}

/** 把内嵌四角色容器的 ELK 路由从内层坐标系平移到外层 L1 画布坐标系。 */
function translateRoute(route: LayoutEdgeRoute, dx: number, dy: number): LayoutEdgeRoute {
  return {
    points: route.points.map((point) => ({ x: point.x + dx, y: point.y + dy })),
    labelPos: { x: route.labelPos.x + dx, y: route.labelPos.y + dy },
  };
}

/** 空投影时的稳定空数组：避免每次渲染换新引用触发下游 memo 重算。 */
const NO_OVERLAY_EDGES: readonly DomainGovernanceEdge[] = [];
const NO_ABSENT_RULES: readonly AbsentRule[] = [];

export interface RenderedAbsentEdge {
  /** 在可见缺失规则列表中的下标，同时决定 ELK / React Flow 边 ID `ab<index>`。 */
  index: number;
  rule: AbsentRule;
  route: LayoutEdgeRoute;
}

/**
 * 实际渲染的可见缺失虚线边：只有 ELK 给出路由的规则才成线。
 *
 * 返回数组长度就是「全局可见缺失边数」——与画布真实渲染的缺失虚线边条数逐条对应。
 */
export function renderedAbsentEdges(
  rules: readonly AbsentRule[],
  routes: Readonly<Record<string, LayoutEdgeRoute>>,
): RenderedAbsentEdge[] {
  return rules.flatMap((rule, index) => {
    const route = routes[`ab${index}`];
    return route ? [{ index, rule, route }] : [];
  });
}

function stateLabel(state: ReflexionState): string {
  switch (state) {
    case "divergent": return "⚠ 越界";
    case "absent": return "○ 缺失";
    case "unmapped": return "？未覆盖";
    case "convergent": return "✓ 一致";
  }
}

export function DomainGovernanceView({
  client,
  recipe,
  onRecipe,
  onNode,
  onEdge,
  onAbsentRule,
  onFileEdge,
  onSelectFile,
  onBusinessEmpty,
  onViewData,
  refreshToken = 0,
  filters,
  expandedFiles: controlledExpandedFiles,
  onToggleExpandedFile,
}: Props) {
  const query = useData(() => client.domains(filters), [client, filters, refreshToken]);
  const view = query.data;
  // 展示层跳过无直接文件的纯分组容器（core/parsers）；原始投影仍上报给审计与 Alluvial 父链使用。
  const displayedDomains = useMemo(
    () => (view ? displayableDomains(view.domains) : []),
    [view],
  );
  // 四态叠加 / 共享 Dock / 只看违规是构图投影，统一由 LeftSidebar 改同一个 ViewRecipe。
  const showRules = recipe.domainShowRules;
  const showDock = recipe.domainShowDock;
  const violationsOnly = recipe.domainViolationsOnly;
  const [fitRequest, setFitRequest] = useState(0);
  const [direction, setDirection] = useState<"DOWN" | "RIGHT">("RIGHT");
  // 「生成 arch 草案」弹窗状态：草案来自 core，只读预览/复制/下载，不写磁盘。
  const [draft, setDraft] = useState<ArchDraft | null>(null);
  const [draftBusy, setDraftBusy] = useState(false);
  const [draftError, setDraftError] = useState<string | null>(null);
  // 展开状态绑定到具体聚焦域；切换域时不把旧域的文件名带进新域布局。
  const [expandedState, setExpandedState] = useState<{ domainId: string; files: string[] }>({
    domainId: "",
    files: [],
  });
  // L1「全部域」原地展开：同时只展开一个域为四角色容器，其他域卡片与域间边保留。
  const [expandedOverviewDomainId, setExpandedOverviewDomainId] = useState<string | null>(null);

  useEffect(() => {
    onViewData?.(view ?? null);
  }, [onViewData, view]);

  useEffect(() => {
    onBusinessEmpty(view !== null && displayedDomains.length === 0);
  }, [displayedDomains.length, onBusinessEmpty, view]);

  const focused = view ? focusedDomain(recipe, displayedDomains) : null;
  /**
   * 域间边与缺失规则的统一视图模型（§3.4）：
   * - 只看违规只作用于全景 → 仅 divergent 域间边，缺失边与容器级缺失规则同步隐藏；
   * - 可见缺失规则只在全景 + 四态叠加开启时进入画布，容器级规则只进顶栏浮层；
   * - 聚焦域详情既不受只看违规过滤，也不输出任何缺失规则。
   */
  const overlay = useMemo(
    () => (view
      ? domainRuleOverlay({
        view,
        displayable: displayedDomains,
        focused: focused !== null,
        showRules,
        violationsOnly,
      })
      : null),
    [displayedDomains, focused, showRules, view, violationsOnly],
  );
  const overlayEdges = overlay?.edges ?? NO_OVERLAY_EDGES;
  const visibleAbsentRules = overlay?.visibleAbsent ?? NO_ABSENT_RULES;
  const containerAbsentSummary = overlay?.containerSummary ?? null;
  const expandedOverviewDomain = useMemo(
    () => (!focused && view && expandedOverviewDomainId
      ? displayedDomains.find((domain) => domain.id === expandedOverviewDomainId && domain.files.length > 0) ?? null
      : null),
    [displayedDomains, expandedOverviewDomainId, focused, view],
  );
  const expandedFiles = useMemo(() => {
    if (!focused) return [];
    const known = new Set(focused.files.map((file) => file.file));
    const requested = controlledExpandedFiles
      ?? (expandedState.domainId === focused.id ? expandedState.files : []);
    return [...requested].filter((file) => known.has(file)).sort((left, right) => left.localeCompare(right));
  }, [controlledExpandedFiles, expandedState, focused]);
  const symbolGroups = useMemo(
    () => new Map((view?.file_symbols ?? []).map((group) => [group.file, group] as const)),
    [view],
  );
  const expansions = useMemo<DomainFileExpansion[]>(() => {
    if (!focused) return [];
    return expandedFiles.flatMap((file) => {
      if (!focused.files.some((entry) => entry.file === file)) return [];
      const group = symbolGroups.get(file);
      if (!group) return [];
      return [{
        file,
        types: group.types,
        symbols: group.symbols,
        typeTotal: group.type_total,
        typesTruncated: group.types_truncated,
        symbolTotal: group.symbol_total,
        symbolsTruncated: group.symbols_truncated,
        hiddenSymbolCount: group.hidden_symbol_count ?? 0,
      }];
    });
  }, [expandedFiles, focused, symbolGroups]);
  const expansionEdges = useMemo<DomainEdge[]>(() => view?.symbol_edges ?? [], [view]);
  const expansionByFile = useMemo(
    () => new Map(expansions.map((expansion) => [expansion.file, expansion] as const)),
    [expansions],
  );
  const symbolLinks = useMemo(
    () => expansionLinks(expansions, expansionEdges),
    [expansionEdges, expansions],
  );
  const dock = useMemo(
    () => (view && showDock ? view.dock.filter((group) => group.files.length > 0) : []),
    [showDock, view],
  );
  /** §1.6 域间依赖查环：只对可见业务域与实际绘制的域间边做 SCC，缺端点边不猜。 */
  const cycleAnalysis = useMemo(
    () => (view ? analyzeDomainCycles(displayedDomains, overlayEdges) : null),
    [displayedDomains, overlayEdges, view],
  );
  const domainLabels = useMemo(
    () => new Map((view?.domains ?? []).map((domain) => [domain.id, domain.label] as const)),
    [view],
  );
  const domainLabel = (id: string): string => domainLabels.get(id) ?? id;

  const partitionGraph = useMemo(() => (
    view && focused
      ? domainPartitionGraph({
        domain: focused,
        links: view.file_edges,
        dock,
        expansions,
        symbolLinks,
        direction,
      })
      : null
  ), [direction, dock, expansions, focused, symbolLinks, view]);
  const focusedLinks = useMemo(
    () => (focused ? partitionLinks(focused.files, view?.file_edges) : []),
    [focused, view?.file_edges],
  );
  // L1 原地展开的域：内部仍是同一套四角色分区图（四个角色列 + 域内文件边）。
  const overviewInnerGraph = useMemo(() => (
    view && !focused && expandedOverviewDomain
      ? domainPartitionGraph({ domain: expandedOverviewDomain, links: view.file_edges, direction })
      : null
  ), [direction, expandedOverviewDomain, focused, view]);
  const overviewInnerLinks = useMemo(
    () => (expandedOverviewDomain && view ? partitionLinks(expandedOverviewDomain.files, view.file_edges) : []),
    [expandedOverviewDomain, view],
  );

  const overviewLayoutOptions = useMemo(() => ({
    ...DOMAIN_OVERVIEW_LAYOUT_OPTIONS,
    "elk.direction": direction,
  }), [direction]);
  const partitionLayoutOptions = useMemo(() => ({
    ...DOMAIN_PARTITION_LAYOUT_OPTIONS,
    "elk.direction": direction,
  }), [direction]);
  const partitionLayout = useElkLayout(partitionGraph, partitionLayoutOptions);
  const overviewInnerLayout = useElkLayout(overviewInnerGraph, partitionLayoutOptions);
  const expandedOverviewFrame = expandedOverviewDomain
    ? overviewInnerLayout.positions[DOMAIN_CONTAINER_ID]
    : undefined;
  const expandedOverviewSize = useMemo(() => (
    expandedOverviewDomain && expandedOverviewFrame
      ? { id: expandedOverviewDomain.id, width: expandedOverviewFrame.width, height: expandedOverviewFrame.height }
      : undefined
  ), [expandedOverviewDomain, expandedOverviewFrame]);
  const overviewGraph = useMemo(() => (
    view && !focused && displayedDomains.length > 0
      ? domainsOverviewGraph({
        domains: displayedDomains,
        dock,
        edges: overlayEdges,
        absentEdges: visibleAbsentRules,
        ...(expandedOverviewSize ? { expandedDomain: expandedOverviewSize } : {}),
      })
      : null
  ), [displayedDomains, dock, expandedOverviewSize, focused, overlayEdges, view, visibleAbsentRules]);
  const overviewLayout = useElkLayout(overviewGraph, overviewLayoutOptions);
  const layout = focused ? partitionLayout : overviewLayout;
  /** 实际渲染的可见缺失虚线边：条数即「全局可见缺失边数」（§3.4.1）。 */
  const absentOverlayEdges = useMemo(
    () => (view && !focused ? renderedAbsentEdges(visibleAbsentRules, overviewLayout.edges) : []),
    [focused, overviewLayout.edges, view, visibleAbsentRules],
  );
  const visibleAbsentCount = absentOverlayEdges.length;

  const dockPlacement = useMemo(() => (
    focused && showDock && dock.length > 0
      ? placeDock(partitionLayout.positions, dock)
      : { y: 0, cards: [] as PlacedDockCard[], height: 0 }
  ), [dock, focused, partitionLayout.positions, showDock]);

  const focusDomain = (id: string) => {
    setFitRequest((previous) => previous + 1);
    onRecipe({ ...recipe, focus: id });
  };
  const clearFocus = () => {
    setFitRequest((previous) => previous + 1);
    onRecipe({ ...recipe, focus: null });
  };
  const toggleExpandedFile = useCallback((file: string) => {
    if (!focused) return;
    if (onToggleExpandedFile) {
      onToggleExpandedFile(file);
      return;
    }
    setExpandedState((previous) => {
      const base = previous.domainId === focused.id ? previous.files : [];
      const files = base.includes(file)
        ? base.filter((item) => item !== file)
        : [...base, file].sort((left, right) => left.localeCompare(right));
      return { domainId: focused.id, files };
    });
  }, [focused, onToggleExpandedFile]);

  const nodes = useMemo<GraphNode[]>(() => {
    if (!view) return [];
    if (focused) {
      const container = partitionLayout.positions[DOMAIN_CONTAINER_ID];
      const result: GraphNode[] = [];
      if (container) {
        result.push({
          id: DOMAIN_CONTAINER_ID,
          type: "domainFrame",
          position: { x: container.x, y: container.y },
          width: container.width,
          height: container.height,
          data: { domain: focused },
          selectable: false,
          draggable: false,
          style: { width: container.width, height: container.height },
        });
      }
      for (const file of focused.files) {
        const id = fileNodeId(file.file);
        const position = partitionLayout.positions[id];
        if (!position) continue;
        const onSelect = () => {
          onNode(inspectorFromDomainFile(file));
          // 只选文件、不改聚焦域：把 focus 改成文件路径会让 `focusedDomain` 找不到域，
          // 画布会莫名跳回全景。
          onSelectFile?.(file.file);
        };
        const expansion = expansionByFile.get(file.file);
        const requested = expandedFiles.includes(file.file);
        if (expansion) {
          result.push({
            id,
            type: "domainFileContainer",
            position: { x: position.x, y: position.y },
            width: position.width,
            height: position.height,
            parentId: DOMAIN_CONTAINER_ID,
            extent: "parent",
            zIndex: 1,
            data: {
              file,
              expansion,
              typeTotal: expansion.typeTotal ?? expansion.types.length,
              typesTruncated: expansion.typesTruncated === true,
              symbolTotal: expansion.symbolTotal ?? expansion.symbols.length,
              symbolsTruncated: expansion.symbolsTruncated === true,
              hiddenSymbolCount: expansion.hiddenSymbolCount ?? 0,
              onSelect,
              onToggle: () => toggleExpandedFile(file.file),
            },
          });
          // 子行坐标/尺寸来自真实 ELK 复合子图结果（相对父容器），不再由前端手写纵向坐标。
          const childRows = [
            ...expansion.types.map((type) => ({ id: type.id, kind: "type" as const, type })),
            ...expansion.symbols.map((symbol) => ({ id: symbol.id, kind: "symbol" as const, symbol })),
          ];
          for (const row of childRows) {
            const childPosition = partitionLayout.positions[row.id];
            if (!childPosition) continue;
            const child = {
              position: { x: childPosition.x, y: childPosition.y },
              width: childPosition.width,
              height: childPosition.height,
            };
            if (row.kind === "type") {
              result.push({
                id: row.id,
                type: "domainTypeRow",
                ...child,
                parentId: id,
                extent: "parent",
                draggable: false,
                zIndex: 2,
                data: { domain: row.type },
              });
            } else {
              result.push({
                id: row.id,
                type: "domainEntryRow",
                ...child,
                parentId: id,
                extent: "parent",
                draggable: false,
                zIndex: 2,
                data: { symbol: row.symbol },
              });
            }
          }
        } else {
          result.push({
            id,
            type: "domainFile",
            position: { x: position.x, y: position.y },
            width: position.width,
            height: position.height,
            parentId: DOMAIN_CONTAINER_ID,
            extent: "parent",
            data: {
              file,
              onSelect,
              onToggle: () => toggleExpandedFile(file.file),
              expanded: requested,
              loading: false,
              error: requested ? "当前后端投影未提供该文件的展开数据" : null,
            },
          });
        }
      }
      for (const card of dockPlacement.cards) {
        result.push({
          id: card.id,
          type: "dockCard",
          position: { x: card.x, y: card.y },
          width: card.width,
          height: card.height,
          data: { group: card.group, files: card.files, direction },
        });
      }
      return result;
    }
    const result: GraphNode[] = [];
    const overviewExpandedFrameId = expandedOverviewDomain ? domainNodeId(expandedOverviewDomain.id) : null;
    const overviewExpandedReady = expandedOverviewDomain !== null
      && overviewExpandedFrameId !== null
      && expandedOverviewFrame !== undefined
      && overviewLayout.positions[overviewExpandedFrameId] !== undefined;
    for (const domain of displayedDomains) {
      const position = overviewLayout.positions[domainNodeId(domain.id)];
      if (!position) continue;
      if (overviewExpandedReady && expandedOverviewDomain && domain.id === expandedOverviewDomain.id) {
        const frameId = domainNodeId(domain.id);
        // 仅替换当前域为四角色容器；父节点保留同一个 domain:<id>，域间连线端点不丢。
        result.push({
          id: frameId,
          type: "domainFrame",
          position: { x: position.x, y: position.y },
          width: position.width,
          height: position.height,
          draggable: false,
          data: {
            domain,
            onCollapse: () => {
              setFitRequest((previous) => previous + 1);
              setExpandedOverviewDomainId(null);
            },
            onFocus: () => focusDomain(domain.id),
          },
          style: { width: position.width, height: position.height },
        });
        for (const file of domain.files) {
          const childPosition = overviewInnerLayout.positions[fileNodeId(file.file)];
          if (!childPosition) continue;
          result.push({
            id: fileNodeId(file.file),
            type: "domainFile",
            position: { x: childPosition.x, y: childPosition.y },
            width: childPosition.width,
            height: childPosition.height,
            parentId: frameId,
            extent: "parent",
            draggable: false,
            data: {
              file,
              onSelect: () => {
                onNode(inspectorFromDomainFile(file));
                onSelectFile?.(file.file);
              },
              expanded: false,
              loading: false,
              error: null,
            },
          });
        }
        continue;
      }
      // 四态叠加开启时才把违规/缺失计数画到卡片上：关掉时卡片不该有“红色数字”的暗示。
      // `○ N` 只数与该域关联的可见缺失边（不混入容器级规则，也不要求各卡片之和等于全局边数）。
      const touched = showRules
        ? overlayEdges.filter((edge) => edge.src === domain.id || edge.dst === domain.id)
        : [];
      const cycleIndex = cycleAnalysis?.nodeCycle[domain.id] ?? null;
      const cycle = cycleIndex === null ? null : cycleAnalysis?.cycles[cycleIndex - 1] ?? null;
      result.push({
        id: domainNodeId(domain.id),
        type: "domainCard",
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        data: {
          domain,
          direction,
          onFocus: () => focusDomain(domain.id),
          ...(domain.files.length > 0 ? {
            onToggleExpand: () => {
              setFitRequest((previous) => previous + 1);
              setExpandedOverviewDomainId((previous) => (previous === domain.id ? null : domain.id));
            },
            expanded: expandedOverviewDomainId === domain.id,
          } : {}),
          divergent: touched.filter((edge) => edge.state === "divergent").length,
          absent: domainAbsentCount(domain.id, visibleAbsentRules),
          cycleIndex,
          cycleLabels: cycle ? cycle.nodes.map((id) => domainLabels.get(id) ?? id) : [],
        },
      });
    }
    for (const group of dock) {
      const position = overviewLayout.positions[dockNodeId(group.id)];
      if (!position) continue;
      result.push({
        id: dockNodeId(group.id),
        type: "dockCard",
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        data: { group, files: dockVisibleFiles(group), direction },
      });
    }
    return result;
  }, [cycleAnalysis, direction, displayedDomains, dock, dockPlacement.cards, domainLabels, expandedFiles, expandedOverviewDomain, expandedOverviewDomainId, expandedOverviewFrame, expansionByFile, focused, onNode, onSelectFile, overlayEdges, overviewInnerLayout.positions, overviewLayout.positions, partitionLayout.positions, showRules, toggleExpandedFile, view, visibleAbsentRules]);

  const edges = useMemo<FlowEdge[]>(() => {
    if (!view) return [];
    if (focused) {
      // 只有后端给出 file_edges 才画文件间连线；否则不猜。
      const routes: Record<string, LayoutEdgeRoute> = partitionLayout.edges;
      const fileEdges: FlowEdge[] = focusedLinks.flatMap((link) => {
        const route = routes[link.id];
        if (!route) return [];
        const violation = link.boundary_violation === true;
        const tooltip = buildFileEdgeTooltip(link, {
          srcLabel: fileName(link.src),
          dstLabel: fileName(link.dst),
        });
        return [{
          id: link.id,
          type: "elk" as const,
          source: fileNodeId(link.src),
          target: fileNodeId(link.dst),
          label: violation ? `⚠ ${link.ref_count}` : String(link.ref_count),
          data: {
            route,
            labelClass: violation ? "domain-edge-violation" : "domain-edge-plain",
            tooltip,
          },
          style: {
            stroke: violation ? "var(--sem-risk)" : "var(--border-hi)",
            strokeWidth: violation ? 1.8 : 1.2,
          },
        }];
      });
      // 展开文件的符号级边：路径全部由 ELK 复合子图计算（同文件在文件容器内、跨文件在域容器内），
      // 不再用中心上下/左右端口直连，避免 `字段 ×N` 标签压住卡片文字。
      const symbolEdges: FlowEdge[] = symbolLinks.flatMap((link) => {
        const route = routes[link.id];
        if (!route) return [];
        const visual = symbolEdgeVisual(link.kind);
        return [{
          id: link.id,
          type: "elk" as const,
          source: link.src,
          target: link.dst,
          label: domainSymbolEdgeLabel(link.kind, link.count),
          className: `domain-edge domain-symbol-edge domain-${link.kind}`,
          data: {
            route,
            labelClass: "domain-symbol-edge-label",
            arrow: visual.arrow,
          },
          style: {
            stroke: visual.stroke,
            ...(visual.strokeDasharray ? { strokeDasharray: visual.strokeDasharray } : {}),
            strokeWidth: link.kind === "references" ? 1 : Math.min(3.2, 1.2 + link.count * 0.2),
            opacity: link.confidence === "INFERRED" ? 0.72 : 1,
          },
        }];
      });
      return [...fileEdges, ...symbolEdges];
    }
    const routes = overviewLayout.edges;
    const domainEdges: FlowEdge[] = overlayEdges.flatMap((edge, index) => {
      const id = `de${index}`;
      const route = routes[id];
      if (!route) return [];
      const state = edge.state;
      const style = STATE_STYLE[state];
      const cycleIndex = cycleAnalysis?.edgeCycle[index] ?? null;
      const isCycle = cycleIndex !== null;
      const cycle = cycleIndex !== null ? cycleAnalysis?.cycles[cycleIndex - 1] ?? null : null;
      const cycleLabels = cycle ? cycle.nodes.map((nodeId) => domainLabels.get(nodeId) ?? nodeId) : [];
      const baseLabel = showRules ? `${stateLabel(state)} · ${edge.ref_count}` : String(edge.ref_count);
      const tooltip = buildDomainEdgeTooltip(edge, {
        srcLabel: domainLabels.get(edge.src) ?? edge.src,
        dstLabel: domainLabels.get(edge.dst) ?? edge.dst,
        cycleIndex,
        cycleLabels,
      });
      return [{
        id,
        type: "elk",
        source: domainNodeId(edge.src),
        target: domainNodeId(edge.dst),
        label: isCycle ? `↺ ${baseLabel}` : baseLabel,
        data: {
          route,
          labelClass: isCycle ? "domain-edge-cycle" : showRules ? `domain-edge-${state}` : "domain-edge-plain",
          tooltip,
        },
        style: isCycle
          ? { stroke: "var(--mfas-break)", strokeDasharray: "7 4" }
          : {
            stroke: showRules ? style.stroke : "var(--border-hi)",
            ...(showRules && style.dash ? { strokeDasharray: style.dash } : {}),
          },
      }];
    });
    // 规则允许但代码里没有的依赖：灰虚线（STATE_STYLE.absent 视觉），只画两端都可展示的可见缺失边。
    const absentEdges: FlowEdge[] = absentOverlayEdges.map(({ index, rule, route }) => {
      const tooltip = buildDomainEdgeTooltip(
        { src: rule.from, dst: rule.to, state: "absent" as const, ref_count: 0, sample_callsites: [] },
        {
          srcLabel: domainLabels.get(rule.from) ?? rule.from,
          dstLabel: domainLabels.get(rule.to) ?? rule.to,
        },
      );
      return {
        id: `ab${index}`,
        type: "elk" as const,
        source: domainNodeId(rule.from),
        target: domainNodeId(rule.to),
        label: stateLabel("absent"),
        data: { route, labelClass: "domain-edge-absent", tooltip },
        style: { stroke: STATE_STYLE.absent.stroke, strokeDasharray: STATE_STYLE.absent.dash },
      };
    });
    // L1 原地展开域的四角色容器内：画域内文件级连线（路由由内层 ELK 计算后平移到外层画布）。
    let overviewInnerEdges: FlowEdge[] = [];
    if (expandedOverviewDomain && expandedOverviewFrame) {
      const outerFrame = overviewLayout.positions[domainNodeId(expandedOverviewDomain.id)];
      if (outerFrame) {
        const dx = outerFrame.x - expandedOverviewFrame.x;
        const dy = outerFrame.y - expandedOverviewFrame.y;
        overviewInnerEdges = overviewInnerLinks.flatMap((link) => {
          const route = overviewInnerLayout.edges[link.id];
          if (!route) return [];
          const violation = link.boundary_violation === true;
          const tooltip = buildFileEdgeTooltip(link, {
            srcLabel: fileName(link.src),
            dstLabel: fileName(link.dst),
          });
          return [{
            id: `odfl:${expandedOverviewDomain.id}:${link.id}`,
            type: "elk" as const,
            source: fileNodeId(link.src),
            target: fileNodeId(link.dst),
            label: violation ? `⚠ ${link.ref_count}` : String(link.ref_count),
            data: {
              route: translateRoute(route, dx, dy),
              labelClass: violation ? "domain-edge-violation" : "domain-edge-plain",
              tooltip,
            },
            style: {
              stroke: violation ? "var(--sem-risk)" : "var(--border-hi)",
              strokeWidth: violation ? 1.8 : 1.2,
            },
          }];
        });
      }
    }
    return [...domainEdges, ...absentEdges, ...overviewInnerEdges];
  }, [absentOverlayEdges, cycleAnalysis, domainLabels, expandedOverviewDomain, expandedOverviewFrame, focused, focusedLinks, overlayEdges, overviewInnerLayout.edges, overviewInnerLinks, overviewLayout.edges, overviewLayout.positions, partitionLayout.edges, showRules, symbolLinks, view]);

  const interaction = useInteractiveGraph(nodes, edges);
  const fitIdentity = useMemo(
    () => (interaction.nodes.length > 0
      ? `${focused ? focused.id : "overview"}::${layoutSignature(interaction.nodes)}`
      : null),
    [focused, interaction.nodes],
  );

  const canvas = (
    <GraphStage<GraphNode, FlowEdge>
      nodes={interaction.nodes}
      edges={interaction.edges}
      nodeTypes={nodeTypes}
      edgeTypes={edgeTypes}
      interaction={interaction}
      onNodeClick={(node) => {
        if (node.type === "domainTypeRow") {
          const domain = (node.data as DomainTypeRowData).domain;
          onNode({
            id: domain.id,
            label: domain.label,
            kind: domain.kind,
            file: domain.file,
            line: domain.line,
            end_line: domain.end_line,
            ...(domain.signature ? { signature: domain.signature } : {}),
            in_degree: domain.in_degree,
            out_degree: domain.out_degree,
          });
          return;
        }
        if (node.type === "domainEntryRow") {
          const symbol = (node.data as DomainEntryRowData).symbol;
          onNode({
            id: symbol.id,
            label: symbol.label,
            kind: symbol.kind,
            file: symbol.file,
            line: symbol.line,
            end_line: symbol.end_line,
            ...(symbol.signature ? { signature: symbol.signature } : {}),
          });
          return;
        }
        const data = node.data as Partial<DomainFileContainerData & DomainFileCardData & DomainCardData & DockCardData>;
        if (data.file) onNode(inspectorFromDomainFile(data.file));
        else if (data.domain) onNode(inspectorFromDomain(data.domain));
        else if (data.group) onNode(inspectorFromDock(data.group));
      }}
      onEdgeClick={(edge) => {
        if (!view) return;
        if (focused) {
          // L2：域内文件边 → contributing 文件对证据树（两边都是真实文件路径）。
          const link = focusedLinks.find((candidate) => candidate.id === edge.id);
          if (link) onFileEdge?.(link, focused);
          return;
        }
        // L1 可见缺失边（灰虚线）：没有调用点证据，检视器只展示规则原文与清理提示。
        if (edge.id.startsWith("ab")) {
          const rule = visibleAbsentRules[Number(edge.id.slice(2))];
          if (rule) onAbsentRule?.(rule);
          return;
        }
        // L1 原地展开域内的文件边：统一走同一套文件对证据树。
        if (edge.id.startsWith("odfl:")) {
          if (!expandedOverviewDomain) return;
          const prefix = `odfl:${expandedOverviewDomain.id}:`;
          if (!edge.id.startsWith(prefix)) return;
          const link = overviewInnerLinks.find((candidate) => candidate.id === edge.id.slice(prefix.length));
          if (link) onFileEdge?.(link, expandedOverviewDomain);
          return;
        }
        // L1：域间边 → contributing 逻辑域证据树；附带环号与显示用域标签。
        const index = Number(edge.id.replace(/^de/, ""));
        const source = overlayEdges[index];
        if (!source) return;
        const cycleIndex = cycleAnalysis?.edgeCycle[index] ?? null;
        const cycle = cycleIndex !== null ? cycleAnalysis?.cycles[cycleIndex - 1] ?? null : null;
        onEdge(source, {
          cycleIndex,
          cycleLabels: cycle ? cycle.nodes.map((nodeId) => domainLabels.get(nodeId) ?? nodeId) : [],
          srcLabel: domainLabels.get(source.src) ?? source.src,
          dstLabel: domainLabels.get(source.dst) ?? source.dst,
        });
      }}
      legendTitle="四角色边界图例"
      legendItems={LEGEND}
      fitIdentity={fitIdentity}
      fitRequest={fitRequest}
      direction={direction}
      onToggleDirection={() => {
        setFitRequest((previous) => previous + 1);
        setDirection((previous) => (previous === "RIGHT" ? "DOWN" : "RIGHT"));
      }}
      miniMap={Boolean(view && !layout.loading && !layout.error && interaction.nodes.length > 0)}
      miniMapLabel="业务域边界缩略图"
      miniMapNodeColor={domainMiniMapNodeColor}
      minZoom={0.08}
      maxZoom={1.8}
    />
  );

  const metrics = view ? metricRows(view.metrics) : [];
  const dropped = view && !focused ? droppedOverviewEdges({ domains: displayedDomains, dock, edges: view.edges }) : 0;

  let stage: ReactNode;
  if (query.error) {
    stage = (
      <div className="view-message error">
        业务域投影失败：{query.error}
        <span className="muted">
          该形态需要 Bridge `GET /api/view/domains`（或 WASM Worker `domains` 投影）；旧版后端没有这个端点。
        </span>
      </div>
    );
  } else if (query.loading && !view) {
    stage = <div className="view-message"><span className="spinner" />正在投影文件级业务域…</div>;
  } else if (!view) {
    stage = <div className="view-message"><span className="spinner" />正在读取 karta.arch.toml…</div>;
  } else if (displayedDomains.length === 0) {
    stage = (
      <div className="view-message domain-governance-empty">
        <strong>当前规则下没有可展示的业务域</strong>
        <span className="muted">
          先运行 `karta arch init` 生成 v2 草案，或在 `karta.arch.toml` 里声明 `[domains.&lt;id&gt;]`。
        </span>
      </div>
    );
  } else if (layout.loading) {
    stage = <div className="view-message"><span className="spinner" />正在布局四角色分区…</div>;
  } else if (layout.error) {
    stage = <div className="view-message error">ELK 布局失败：{layout.error}</div>;
  } else {
    stage = canvas;
  }

  const contextPath = (
    <ViewContextPath
      items={focused
        ? [
          { label: "全部域", title: "回到全部业务域", onClick: clearFocus },
          { label: focused.label, current: true, title: focused.label },
        ]
        : [{ label: "全部域", current: true, title: "当前显示全部业务域" }]}
    />
  );
  const summaryPill = view ? (
    <MetricsPopover
      title={focused ? `${focused.label} · 归属质量` : "业务域归属质量"}
      summary={focused
        ? `${focused.file_count} 文件 · ${formatCompactCount(focused.loc)} 行`
        : `${displayedDomains.length} 域 · ${displayedDomains.reduce((sum, domain) => sum + domain.file_count, 0)} 文件`}
      metrics={[
        { label: "业务域数量", value: displayedDomains.length, hint: "当前规则下可展示的域" },
        { label: "文件归属总数", value: displayedDomains.reduce((sum, domain) => sum + domain.file_count, 0), hint: "按域容器内文件数汇总" },
        ...metrics.map((row) => ({ label: row.label, value: row.value, hint: row.hint })),
        {
          label: "域间循环（查环）",
          value: `${cycleAnalysis?.cycles.length ?? 0} 组`,
          tone: cycleAnalysis && cycleAnalysis.cycles.length > 0 ? "warn" as const : "default" as const,
          hint: "对业务域与域间依赖做强连通分量（SCC）：>1 个域互相可达或域自环即为循环",
        },
        ...(showRules && !focused && !violationsOnly
          ? [{ label: "可见缺失边", value: visibleAbsentCount, hint: "全景画布实际渲染的缺失规则虚线边（两端均在可展示业务域内）" }]
          : []),
        ...(dropped > 0
          ? [{ label: "因端点缺席未绘制边", value: dropped, tone: "warn" as const, hint: "端点不在当前域集合里的边不绘制" }]
          : []),
      ]}
    >
      {cycleAnalysis && cycleAnalysis.cycles.length > 0 && (
        <div className="metrics-note">
          域间循环依赖（SCC 强连通分量）：
          {cycleAnalysis.cycles.map((cycle) => `#${cycle.index} ${cycle.nodes.map(domainLabel).join(" ↔ ")}`).join("；")}
        </div>
      )}
      {dropped > 0 && (
        <div className="metrics-note">有 {dropped} 条域间边因端点缺席未绘制；不猜测、不补边。</div>
      )}
      {containerAbsentSummary && (
        <div
          className="metrics-note domain-container-absent"
          title="端点指向被隐藏的纯分组容器：画布不画悬空边，也不计入可见缺失边与单域卡片计数"
        >{containerAbsentSummary}</div>
      )}
    </MetricsPopover>
  ) : undefined;
  const loadDraft = () => {
    if (draftBusy) return;
    setDraftBusy(true);
    setDraftError(null);
    void client.archDraft({ hide_tests: filters.hide_tests }).then((value) => {
      setDraft(value);
    }).catch((error: unknown) => {
      setDraftError(error instanceof Error ? error.message : String(error));
    }).finally(() => {
      setDraftBusy(false);
    });
  };
  const primaryAction = (
    <>
      {draftError && (
        <span className="domain-draft-error" role="alert" title={draftError}>草案生成失败：{draftError}</span>
      )}
      <button
        type="button"
        className="view-action"
        title="按 core 业务域归类生成一份可提交的 karta.arch.toml 草案（只读，不写磁盘）"
        disabled={draftBusy}
        onClick={loadDraft}
      >{draftBusy ? "生成中…" : "生成 arch 草案"}</button>
    </>
  );
  // 两种截断严格分开：view.truncated（领域投影 / 审计队列）与 view.reflexion?.truncated（规则详情列表）各自独立文案。
  const bannerModel = view ? domainGovernanceBanner(view, focused !== null) : null;
  const banner = bannerModel ? (
    <div className="view-banner warning" role="status">
      {bannerModel.projection && <strong>{bannerModel.projection}</strong>}
      {bannerModel.reflexion && (
        <span className="domain-banner-reflexion">{bannerModel.reflexion}</span>
      )}
      {bannerModel.warnings.map((warning) => <span key={warning}>{warning}</span>)}
    </div>
  ) : undefined;

  return (
    <ViewShell
      className="domain-governance-view"
      ariaLabel="四角色业务域边界"
      contextPath={contextPath}
      {...(summaryPill ? { summaryPill } : {})}
      primaryAction={primaryAction}
      {...(banner ? { banner } : {})}
    >
      <div className="contracts-canvas domain-governance-canvas">{stage}</div>
      {draft && <ArchDraftDialog draft={draft} onClose={() => setDraft(null)} />}
    </ViewShell>
  );
}

const LEGEND = [
  { swatch: "text" as const, label: "四列分区：Entrypoint → ExportedApi → Internal → DataAccess" },
  { swatch: "text" as const, symbol: "▬", color: "var(--sem-fn)", label: "置信度条 = 归属确信度" },
  { swatch: "text" as const, symbol: "explicit", label: "来源徽章：explicit / anchor / multi / cochange / leiden" },
  { swatch: "solid" as const, color: "var(--sem-risk)", label: "红框 + 泄露 = EncapsulationLeak（跨域直连内部实现）" },
  { swatch: "solid" as const, color: "var(--sem-trait)", label: "青色边 = 一致（Convergent）" },
  { swatch: "solid" as const, color: "var(--sem-risk)", label: "红色边 = 违规越界（Divergent）" },
  { swatch: "dashed" as const, color: "var(--sem-external)", label: "灰虚线 = 规则允许但代码里没有（Absent）" },
  { swatch: "dashed" as const, color: "var(--mfas-break)", label: "琥珀虚线 + ↺ = 域间循环依赖（SCC 查环）" },
  { swatch: "solid" as const, color: "var(--sem-risk)", label: "域内文件边：红色 ⚠ = 逆向或跳层越界（如 Entrypoint 直达 DataAccess）" },
  { swatch: "text" as const, symbol: "▭", label: "底部 Dock = SharedKernel / SharedContract / Infra 停靠区" },
];

// `views/domains` 对装配层的唯一门面：App 只从主视图模块取用本域专属面板。
export { DomainAuditQueue } from "./DomainAuditQueue";
export { DomainOutline, type DomainOutlineProps } from "./DomainOutline";
