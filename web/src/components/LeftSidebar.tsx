/**
 * 左栏（LeftSidebar）— VS Code 式 Activity Bar + 多面板切换。
 *
 * Activity Bar 固定 44px 竖向承载 3 个互斥面板：
 * 1. 大纲 / 筛选：结构视图直接给目录大纲；业务视图默认「当前筛选」+ 次级「目录大纲」Tab；
 *    下含投影与分组、降噪与高级（低频参数收进 `<details> 高级参数`）；
 * 2. 影响面：选震源、切 diff 基线、切 d1/d2/d3 深度、浏览震源与受影响文件清单；
 * 3. 图健康：索引新鲜度 + Audit 解析体检，点击问题在右栏打开源码。
 *
 * 本文件包含:
 * - [`SidebarPanel`] —三面板类型；
 * - [`isStructureView`] —结构视图（分层架构/DSM/Treemap）判据；
 * - [`LeftSidebar`] —Activity Bar、面板头与三面板内容；
 * - [`PathEndpointFields`] / [`PathEndpointInput`] —路径追踪起点/终点搜索（含候选下拉）。
 *
 * 约束：所有表单控件走 `FilterFields` 的统一栅格；筛选/投影只在这里出现；顶栏与画布头不重复控件。
 */

import { useEffect, useRef, useState, type ReactNode } from "react";
import type {
  ArchNode,
  ArchitectureView,
  AuditOverlay,
  DataClient,
  DomainDockGroup,
  DomainFile,
  DomainGovernanceDomain,
  DomainGovernanceView as DomainGovernanceProjection,
  Relation,
  SymbolHit,
  ViewFilters,
  ViewKind,
} from "../api/types";
import {
  ALL_RELATIONS,
  BOUNDARY_RELATIONS,
  FLOW_RENDER_MODE_LABELS,
  FLOW_RENDER_MODES,
  MANIFEST_RELATIONS,
  SOURCE_RELATIONS,
  normalizeRecipe,
  type FlowRenderMode,
  type TreemapMetricKey,
  type TreemapTintKey,
  type ViewRecipe,
} from "../state/recipe";
import { NumberFilter, RangeFilter, SelectFilter, TextFilter } from "./FilterFields";
import { GraphHealthPanel, healthTone } from "./GraphHealth";
import { Button, IconButton } from "./Button";
import { DomainOutline } from "./DomainOutline";
import { SidebarTreeOutline, type SidebarTreeGroup, type SidebarTreeItem } from "./SidebarTreeOutline";
import { relationShortLabel, type InspectorNode } from "../shared/ui";
import { useData } from "../hooks/useData";
import {
  CONTRACT_PROTOCOLS,
  HEALTH_PILLS,
  contractProtocolLabel,
  hasContractFilters,
  healthFilterOf,
  healthOfFilter,
  toggleProtocol,
} from "../shared/contractsShared";
import {
  BROKER_LABELS,
  EVENT_BROKER_PILLS,
  EVENT_HEALTH_PILLS,
  HEALTH_LABELS,
  hasEventFilters,
  toggleEventValue,
} from "../shared/eventsShared";
import { DATA_DEFAULTS, hasDataFilters } from "../shared/dataModelShared";
import { hasReflexionFilters } from "../shared/reflexionShared";
import {
  DSM_LIMITS,
  dsmLimitLabel,
  withDsmGranularity,
  withDsmIndirect,
  withDsmLimit,
  withDsmSequencing,
} from "../shared/dsmDrill";
import {
  TREEMAP_METRIC_LABELS,
  TREEMAP_MODE_OPTIONS,
  TREEMAP_TINT_LABELS,
  effectiveTreemapArea,
  effectiveTreemapTint,
  treemapAreaOptions,
  treemapTintOptions,
} from "../shared/treemapControls";

/** 关系名的点名说明：按钮只放关系名，悬停给出人话。 */
const RELATION_HINTS: Partial<Record<Relation, string>> = {
  manifest_dep: "清单声明依赖：Cargo.toml / package.json 等静态解析出的包级依赖",
  calls_endpoint: "客户端函数调用 HTTP/RPC/MCP 端点",
  handled_by: "端点由哪个服务端 Handler 实现",
  reads_table: "函数/方法读取数据表",
  writes_table: "函数/方法写入数据表",
  foreign_key: "外键：子表 → 父表",
  publishes_event: "发布到异步事件通道",
  subscribes_event: "从异步事件通道消费",
};

const DSM_GRANULARITY_OPTIONS = [
  { value: "package", label: "包" },
  { value: "group", label: "分组" },
  { value: "directory", label: "目录" },
  { value: "file", label: "文件" },
];

const DSM_SEQUENCING_OPTIONS = [
  { value: "component_partition", label: "Lattix 分区" },
  { value: "aeap_banding", label: "AEAP 底座沉底" },
  { value: "alap_banding", label: "ALAP 底座靠前" },
];

/**
 * 结构视图：这些视图的「任务」本身就是结构，左栏直接给大纲而不是业务筛选双 Tab。
 *
 * `domain_governance` 纳入主结构视图模式（业务域大纲，不再拆当前筛选/目录大纲）；
 * 其余业务视图仍保留「当前筛选」+ 次级「目录大纲」。
 */
export function isStructureView(view: ViewKind): boolean {
  return view === "architecture" || view === "dsm" || view === "treemap" || view === "domain_governance";
}

/** 左栏 Activity Bar 的 3 个互斥面板。 */
export type SidebarPanel = "explorer" | "impact" | "health";

interface Props {
  architecture: ArchitectureView | null;
  recipe: ViewRecipe;
  filters: ViewFilters;
  /** 当前业务视图没有任何真实数据（无端点/无表）时，筛选控件收成一句说明。 */
  businessEmpty: boolean;
  /** 路径追踪候选搜索与图健康按需 Audit 读取；旧调用方可省略（省略时仍渲染端点输入框与健康面板壳）。 */
  client?: DataClient;
  /** 当前激活面板；缺省为 Explorer（兼容旧调用方）。 */
  activePanel?: SidebarPanel;
  /** 点击 Activity Bar 图标：由宿主决定切换面板或收起已激活的左栏。 */
  onSelectPanel?(panel: SidebarPanel): void;
  /** 影响面角标数字（当前震源数）。 */
  impactCount?: number;
  /** 左栏「影响面」面板内容。 */
  impactPanel?: ReactNode;
  /** 左栏「图健康」面板内容；省略时由本组件按 `client` + `stale` 按需读取 Audit 渲染。 */
  healthPanel?: ReactNode;
  /** 业务域投影：`domain_governance` 左栏渲染业务域大纲（由 App 共享同一份数据，不重复请求）。 */
  domainView?: DomainGovernanceProjection | null;
  /** 聚焦/取消聚焦某个业务域（L2）。 */
  onDomainFocus?(id: string | null): void;
  /** 单击域名称：在右栏展示域详情（不触发页面跳转）。 */
  onDomainSelect?(domain: DomainGovernanceDomain): void;
  /** 单击域内/Dock 文件：打开右栏源码与五信号证据。 */
  onDomainSelectFile?(file: DomainFile): void;
  /** 单击共享 Dock 分组：在右栏查看底座详情。 */
  onDockSelect?(group: DomainDockGroup): void;
  /** 业务域 L2 当前已展开的文件（与画布 DomainFileCard +/− 共用状态）。 */
  domainExpandedFiles?: readonly string[];
  /** 左栏文件行 +/−：与画布文件卡片原地展开双向联动。 */
  onToggleDomainFile?(file: string): void;
  /** 索引新鲜度（过期文件数 + 样本），供图健康面板与 Activity Bar 黄点使用。 */
  stale?: { changed: number; removed: number; sample: string[] } | null;
  onDismissStale?(): void;
  onHealthNode?(node: InspectorNode): void;
  onHealthSource?(file: string, line: number): void;
  onRecipe(recipe: ViewRecipe): void;
  reduce: boolean;
  expandCross: boolean;
  onFilters(filters: ViewFilters): void;
  onReduce(): void;
  onExpandCross(): void;
  onSelect(node: ArchNode): void;
  /** 与画布同一口径的逐级展开/收起（分组与含文件的目录都可用）。 */
  onToggleExpand(node: ArchNode): void;
  onClose(): void;
}

function ActivityIcon({ panel }: { panel: SidebarPanel }) {
  if (panel === "explorer") {
    return (
      <svg width="18" height="18" viewBox="0 0 20 20" fill="none" aria-hidden="true">
        <path d="M3.5 3.5h5l1.6 1.8h6.4v11.2h-13z" stroke="currentColor" strokeWidth="1.4" strokeLinejoin="round" />
        <path d="M6.2 8.5h7.6M6.2 11.2h5.4" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" />
      </svg>
    );
  }
  if (panel === "impact") {
    return (
      <svg width="18" height="18" viewBox="0 0 20 20" fill="none" aria-hidden="true">
        <circle cx="10" cy="10" r="6" stroke="currentColor" strokeWidth="1.4" />
        <circle cx="10" cy="10" r="2" fill="currentColor" />
        <path d="M10 2v3.2M10 14.8V18M2 10h3.2M14.8 10H18" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" />
      </svg>
    );
  }
  return (
    <svg width="18" height="18" viewBox="0 0 20 20" fill="none" aria-hidden="true">
      <path d="M2 10.2h3.8l1.9-4.8 3.4 9 2-4.2H18" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

function PathEndpointInput({
  label,
  value,
  client,
  onChange,
}: {
  label: string;
  value: string;
  client: DataClient | undefined;
  onChange(id: string): void;
}) {
  const [text, setText] = useState(value);
  const [focused, setFocused] = useState(false);
  const [hits, setHits] = useState<SymbolHit[]>([]);
  useEffect(() => setText(value), [value]);
  useEffect(() => {
    if (!focused || !text.trim() || !client) {
      setHits([]);
      return;
    }
    let active = true;
    const timer = window.setTimeout(() => {
      void client.search(text.trim(), undefined, 10).then((result) => {
        if (active) setHits(result.hits);
      }).catch(() => {
        if (active) setHits([]);
      });
    }, 100);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [client, focused, text]);
  const choose = (hit: SymbolHit) => {
    setText(hit.id);
    onChange(hit.id);
    setHits([]);
  };
  return (
    <label className="contract-field filter-field path-endpoint">
      <span className="filter-label">{label}</span>
      <span className="field-control">
        <input
          className="filter-input"
          value={text}
          onFocus={() => setFocused(true)}
          onBlur={() => window.setTimeout(() => setFocused(false), 120)}
          onChange={(event) => {
            setText(event.target.value);
            onChange(event.target.value);
          }}
          placeholder="符号名或完整节点 ID"
        />
        {focused && hits.length > 0 && (
          <div className="endpoint-candidates">
            {hits.map((hit) => (
              <button
                key={hit.id}
                type="button"
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => choose(hit)}
              >
                <strong>{hit.label}</strong>
                <span className="kind-badge">{hit.kind}</span>
                <small>{hit.file}:{hit.line}</small>
              </button>
            ))}
          </div>
        )}
      </span>
    </label>
  );
}

function PathEndpointFields({
  client,
  recipe,
  onRecipe,
}: {
  client: DataClient | undefined;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
}) {
  const [from, setFrom] = useState(recipe.from ?? "");
  const [to, setTo] = useState(recipe.to ?? "");
  useEffect(() => setFrom(recipe.from ?? ""), [recipe.from]);
  useEffect(() => setTo(recipe.to ?? ""), [recipe.to]);
  const commit = (nextFrom: string, nextTo: string) => {
    if (!nextFrom.trim() || !nextTo.trim()) return;
    onRecipe({ ...recipe, view: "path", from: nextFrom.trim(), to: nextTo.trim() });
  };
  const swap = () => {
    const nextFrom = to.trim();
    const nextTo = from.trim();
    setFrom(nextFrom);
    setTo(nextTo);
    if (nextFrom && nextTo) commit(nextFrom, nextTo);
  };
  return (
    <form
      className="sidebar-endpoint-form"
      onSubmit={(event) => {
        event.preventDefault();
        commit(from, to);
      }}
    >
      <PathEndpointInput label="起点 A" value={from} client={client} onChange={setFrom} />
      <button type="button" className="path-swap" title="对调起点与终点" onClick={swap}>⇄ 对调</button>
      <PathEndpointInput label="终点 B" value={to} client={client} onChange={setTo} />
      <Button
        type="submit"
        variant="primary"
        disabled={!from.trim() || !to.trim()}
      >追踪路径</Button>
    </form>
  );
}

export function LeftSidebar(props: Props) {
  const { recipe } = props;
  const activePanel = props.activePanel ?? "explorer";
  const healthActive = activePanel === "health";
  /** 最近一次健康审计缓存：切回 Explorer 后仍保留覆盖缺口黄点，但绝不后台轮询。 */
  const healthCacheRef = useRef<AuditOverlay | null>(null);
  // 健康面板按需读取：只有面板激活时才请求 Audit；折叠/切走即无常驻后台任务。
  const healthAudit = useData(
    () => {
      if (!healthActive || !props.client) return Promise.resolve(healthCacheRef.current);
      return props.client.audit().then((data) => {
        healthCacheRef.current = data;
        return data;
      });
    },
    [props.client, healthActive],
  );
  const stale = props.stale ?? null;
  const healthData = props.client ? healthAudit.data : null;
  const healthLoading = healthActive && props.client !== undefined && healthAudit.loading;
  const healthError = healthActive && props.client ? healthAudit.error : null;
  const tone = healthTone(stale, healthData, healthLoading, healthError);
  const panelTitle = activePanel === "impact" ? "影响面" : activePanel === "health" ? "图健康" : "大纲 / 筛选";
  const impactBadge = props.impactCount !== undefined && props.impactCount > 0
    ? (props.impactCount > 99 ? "99+" : String(props.impactCount))
    : null;
  const selectPanel = (panel: SidebarPanel) => props.onSelectPanel?.(panel);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [isolatedOpen, setIsolatedOpen] = useState(true);
  const structureView = isStructureView(recipe.view);
  const domainStructure = recipe.view === "domain_governance";
  /** 只有物理图结构视图消费传递约简/关系筛选；业务域边界只消费 hide_tests 与 only exact。 */
  const supportsGraphFilters = recipe.view === "architecture" || recipe.view === "dsm" || recipe.view === "treemap";
  const [sidebarTab, setSidebarTab] = useState<"task" | "outline">(
    () => (structureView ? "outline" : "task"),
  );
  useEffect(() => {
    setSidebarTab(isStructureView(recipe.view) ? "outline" : "task");
  }, [recipe.view]);
  const showOutline = structureView || sidebarTab === "outline";
  const showTask = !structureView && sidebarTab === "task";
  const nodes = props.architecture?.nodes ?? [];
  const isolated = props.architecture?.isolated_groups ?? [];
  const groupPaths = nodes.filter((node) => node.kind === "group").map((node) => node.path);
  const roots = nodes.filter((node) => !node.parent);
  const childrenOf = (id: string) => nodes.filter((node) => node.parent === id);
  const drillable = (node: ArchNode): boolean =>
    node.kind === "group" || (node.kind === "directory" && node.file_count > 0);

  const archItem = (node: ArchNode): SidebarTreeItem => {
    const children = childrenOf(node.id);
    const expanded = recipe.expanded.includes(node.path);
    return {
      id: node.id,
      label: node.label,
      count: node.kind === "group" ? node.file_count : node.symbol_count,
      foldable: children.length > 0,
      expanded: !collapsed.has(node.id),
      children: children.map(archItem),
      labelClassName: node.has_cycle ? "cycle" : "",
      onSelect: () => props.onSelect(node),
      onToggleFold: () => {
        setCollapsed((previous) => {
          const next = new Set(previous);
          if (next.has(node.id)) next.delete(node.id); else next.add(node.id);
          return next;
        });
      },
      ...(drillable(node) ? {
        onToggleExpand: () => props.onToggleExpand(node),
        expandIcon: expanded ? "−" : "+",
        expandPressed: expanded,
        expandAriaLabel: expanded ? `收起 ${node.label}` : `展开 ${node.label}`,
        expandTitle: expanded ? "收起一层" : `展开一层（新增 ${node.direct_child_count} 个直接子项）`,
      } : {}),
    };
  };
  const archItems = roots.map(archItem);
  const isolatedGroups: SidebarTreeGroup[] = isolated.length > 0 ? [{
    id: "isolated",
    label: "无跨组连边",
    count: isolated.length,
    title: "当前关系筛选下没有任何跨组连边，已从主画布收纳；源码直连与 HTTP/表跨边界关系都算在内",
    open: isolatedOpen,
    onToggle: () => setIsolatedOpen((open) => !open),
    items: isolated.map((node) => ({
      id: `isolated:${node.id}`,
      label: `◇ ${node.label}`,
      count: `${node.file_count} 文件`,
      title: `查看 ${node.label} 的节点详情`,
      onSelect: () => props.onSelect(node),
    })),
  }] : [];

  const toggleRelation = (relation: Relation) => {
    const current = props.filters.relations;
    const relations = current.includes(relation)
      ? current.filter((item) => item !== relation)
      : ALL_RELATIONS.filter((item) => [...current, relation].includes(item));
    props.onFilters({ ...props.filters, relations });
  };

  const resetContracts = () => {
    props.onRecipe({
      ...recipe,
      contractProtocols: [],
      contractHealth: [],
      contractScope: null,
      contractPathPrefix: null,
      contractLimit: 100,
    });
  };
  const resetEvents = () => {
    props.onRecipe({
      ...recipe,
      eventsBrokers: [],
      eventsHealth: [],
      eventsScope: null,
      eventsTopicPrefix: null,
      eventsLimit: 100,
      eventsHideTests: true,
    });
  };
  const resetDataModel = () => props.onRecipe({ ...recipe, ...DATA_DEFAULTS });
  const resetReflexion = () => props.onRecipe({
    ...recipe,
    reflexionScope: null,
    reflexionViolationsOnly: false,
    clusterResolution: 1,
    clusterHideIsolated: true,
    clusterMinSize: 2,
  });

  /* ── 1. 大纲 / 当前筛选 ─────────────────────────────────────────── */
  let task: ReactNode = null;
  if (showTask) {
    switch (recipe.view) {
      case "flow":
        task = (
          <div className="filter-body">
            <div className="section-title">业务流程范围</div>
            {recipe.focus && (
              <button
                type="button"
                className="summary-pill sidebar-wide"
                onClick={() => props.onRecipe({ ...recipe, focus: null })}
              >← 入口候选（清除当前入口）</button>
            )}
            <div className="filter-form">
              <RangeFilter
                label="ICFG 深度"
                value={recipe.flowDepth}
                min={1}
                max={8}
                onChange={(flowDepth) => props.onRecipe({ ...recipe, flowDepth })}
              />
            </div>
            <p className="sidebar-hint">在右侧「投影与分组」切换四种形态；节点上限在「高级参数」。</p>
          </div>
        );
        break;
      case "domain":
        task = (
          <div className="filter-body">
            <div className="section-title">领域模型范围</div>
            <p className="sidebar-hint" title="旧版领域类型模型仅作无 karta.arch.toml 仓库的目录兜底，不再按业务域归属过滤">
              仅在仓库没有 `karta.arch.toml` 时，从架构图的目录节点进入此类型模型兜底。
            </p>
            <div className="filter-form">
              <SelectFilter
                label="作用域"
                value={recipe.domainScope ?? ""}
                options={[
                  { value: "", label: "全仓核心" },
                  ...groupPaths.map((path) => ({ value: path, label: path })),
                ]}
                onChange={(value) => props.onRecipe({ ...recipe, domainScope: value || null })}
              />
            </div>
            <label className="toggle-row">
              <input
                type="checkbox"
                checked={recipe.hideIsolated}
                onChange={(event) => props.onRecipe({ ...recipe, hideIsolated: event.target.checked })}
              />隐藏孤立类型
            </label>
            <label className="toggle-row">
              <input
                type="checkbox"
                checked={recipe.hideScaffolding}
                onChange={(event) => props.onRecipe({ ...recipe, hideScaffolding: event.target.checked })}
              />隐藏脚手架类型
            </label>
            <label className="toggle-row">
              <input
                type="checkbox"
                checked={recipe.includeSignatureRefs}
                onChange={(event) => props.onRecipe({
                  ...recipe,
                  includeSignatureRefs: event.target.checked,
                })}
              />展示签名引用
            </label>
          </div>
        );
        break;
      case "contracts":
        task = (
          <div className="filter-body">
            <div className="section-title">接口契约筛选</div>
            {props.businessEmpty ? (
              <p className="sidebar-hint">
                当前索引没有识别到任何接口契约（HTTP 路由 / MCP 工具 / proto / OpenAPI），
                筛选在有端点后生效。
              </p>
            ) : (
              <>
                <div className="segmented-control multi" role="group" aria-label="契约健康态筛选">
                  {HEALTH_PILLS.map((pill) => (
                    <button
                      key={pill.filter}
                      type="button"
                      className={healthFilterOf(recipe.contractHealth) === pill.filter ? "active" : ""}
                      onClick={() => props.onRecipe({
                        ...recipe,
                        contractHealth: healthOfFilter(pill.filter),
                      })}
                    >{pill.label}</button>
                  ))}
                </div>
                <div className="contract-protocols" role="group" aria-label="协议筛选">
                  <button
                    type="button"
                    className={recipe.contractProtocols.length === 0 ? "active" : ""}
                    onClick={() => props.onRecipe({ ...recipe, contractProtocols: [] })}
                  >全部</button>
                  {CONTRACT_PROTOCOLS.map((protocol) => (
                    <button
                      key={protocol}
                      type="button"
                      className={recipe.contractProtocols.includes(protocol) ? "active" : ""}
                      onClick={() => props.onRecipe({
                        ...recipe,
                        contractProtocols: toggleProtocol(recipe.contractProtocols, protocol),
                      })}
                    >{contractProtocolLabel(protocol)}</button>
                  ))}
                </div>
                <div className="filter-form">
                  <TextFilter
                    label="作用域"
                    value={recipe.contractScope}
                    placeholder="如 web"
                    clearable
                    onCommit={(scope) => props.onRecipe({ ...recipe, contractScope: scope })}
                  />
                  <TextFilter
                    label="路径前缀"
                    value={recipe.contractPathPrefix}
                    placeholder="/api/"
                    clearable
                    onCommit={(prefix) => props.onRecipe({ ...recipe, contractPathPrefix: prefix })}
                  />
                </div>
                <button
                  type="button"
                  className="summary-pill sidebar-reset"
                  disabled={!hasContractFilters(recipe) && recipe.contractLimit === 100}
                  onClick={resetContracts}
                >重置筛选</button>
              </>
            )}
          </div>
        );
        break;
      case "data_model": {
        const resetDisabled = !hasDataFilters(recipe)
          && recipe.dataMode === DATA_DEFAULTS.dataMode
          && recipe.dataErdHops === DATA_DEFAULTS.dataErdHops
          && recipe.dataLimit === DATA_DEFAULTS.dataLimit
          && recipe.dataHideTests === DATA_DEFAULTS.dataHideTests;
        task = (
          <div className="filter-body">
            <div className="section-title">数据模型筛选</div>
            {props.businessEmpty ? (
              <p className="sidebar-hint">
                当前工作区没有扫描到数据库 DDL、ORM Schema 或表读写操作；筛选在有表后生效。
              </p>
            ) : (
              <>
                <div className="filter-form">
                  <TextFilter
                    label="焦点表"
                    value={recipe.dataFocusTable}
                    placeholder="table:orders"
                    clearable
                    onCommit={(focus) => props.onRecipe({ ...recipe, dataFocusTable: focus })}
                  />
                  <TextFilter
                    label="作用域"
                    value={recipe.dataScope}
                    placeholder="如 crates/orders"
                    clearable
                    onCommit={(scope) => props.onRecipe({ ...recipe, dataScope: scope })}
                  />
                  {recipe.dataMode === "erd" && (
                    <SelectFilter
                      label="外键跳数"
                      value={String(recipe.dataErdHops)}
                      options={[
                        { value: "1", label: "1 跳" },
                        { value: "2", label: "2 跳" },
                      ]}
                      onChange={(value) => props.onRecipe({
                        ...recipe,
                        dataErdHops: Number(value) === 2 ? 2 : 1,
                      })}
                    />
                  )}
                </div>
                <label className="toggle-row">
                  <input
                    type="checkbox"
                    checked={recipe.dataSharedWritesOnly}
                    onChange={(event) => props.onRecipe({
                      ...recipe,
                      dataSharedWritesOnly: event.target.checked,
                    })}
                  />⚠ 只看多域共写
                </label>
                <button
                  type="button"
                  className="summary-pill sidebar-reset"
                  disabled={resetDisabled}
                  onClick={resetDataModel}
                >重置筛选</button>
              </>
            )}
          </div>
        );
        break;
      }
      case "reflexion":
        task = (
          <div className="filter-body">
            <div className="section-title">{recipe.reflexionMode === "cluster" ? "聚类参数" : "反射范围"}</div>
            {recipe.reflexionMode === "cluster" ? (
              <>
                <div className="filter-form">
                  <RangeFilter
                    label="分辨率 γ"
                    value={recipe.clusterResolution}
                    min={0.4}
                    max={2.5}
                    step={0.1}
                    display={recipe.clusterResolution.toFixed(2)}
                    onChange={(clusterResolution) => props.onRecipe({ ...recipe, clusterResolution })}
                  />
                  <NumberFilter
                    label="最小域文件数"
                    value={recipe.clusterMinSize}
                    min={1}
                    max={1000}
                    onCommit={(clusterMinSize) => props.onRecipe({ ...recipe, clusterMinSize })}
                  />
                </div>
                <label className="toggle-row">
                  <input
                    type="checkbox"
                    checked={recipe.clusterHideIsolated}
                    onChange={(event) => props.onRecipe({
                      ...recipe,
                      clusterHideIsolated: event.target.checked,
                    })}
                  />隐藏零连边文件
                </label>
                <p className="sidebar-hint">
                  γ 越大越倾向细粒度子域；模块度与内聚度由核心确定性计算，
                  「生成 arch 草案」在画布头右侧。
                </p>
              </>
            ) : (
              <>
                <div className="filter-form">
                  <TextFilter
                    label="作用域"
                    value={recipe.reflexionScope}
                    placeholder="模块 ID 或路径前缀"
                    clearable
                    onCommit={(scope) => props.onRecipe({ ...recipe, reflexionScope: scope })}
                  />
                </div>
                <label className="toggle-row">
                  <input
                    type="checkbox"
                    checked={recipe.reflexionViolationsOnly}
                    onChange={(event) => props.onRecipe({
                      ...recipe,
                      reflexionViolationsOnly: event.target.checked,
                    })}
                  />只显示违规边
                </label>
                <p className="sidebar-hint">
                  规则来自工作区根的 karta.arch.toml；缺失时画布给出 `karta arch init` 提示。
                </p>
              </>
            )}
            <button
              type="button"
              className="summary-pill sidebar-reset"
              disabled={!hasReflexionFilters(recipe)}
              onClick={resetReflexion}
            >重置筛选</button>
          </div>
        );
        break;
      case "events":
        task = (
          <div className="filter-body">
            <div className="section-title">事件流筛选</div>
            {props.businessEmpty ? (
              <p className="sidebar-hint">
                当前工作区没有扫到异步事件；筛选在有事件通道后生效。
              </p>
            ) : (
              <>
                <div className="relation-filter" title="协议家族：只认这五类，SDK 名不参与 ID">
                  <span className="relation-label">协议</span>
                  {EVENT_BROKER_PILLS.map((broker) => (
                    <button
                      key={broker}
                      type="button"
                      className={recipe.eventsBrokers.includes(broker) ? "selected" : ""}
                      onClick={() => props.onRecipe({
                        ...recipe,
                        eventsBrokers: toggleEventValue(recipe.eventsBrokers, broker),
                      })}
                    >{BROKER_LABELS[broker]}</button>
                  ))}
                </div>
                <div className="relation-filter" title="健康态：只看有发布方/有消费方的通道">
                  <span className="relation-label">健康</span>
                  {EVENT_HEALTH_PILLS.map((health) => (
                    <button
                      key={health}
                      type="button"
                      className={recipe.eventsHealth.includes(health) ? "selected" : ""}
                      onClick={() => props.onRecipe({
                        ...recipe,
                        eventsHealth: toggleEventValue(recipe.eventsHealth, health),
                      })}
                    >{HEALTH_LABELS[health]}</button>
                  ))}
                </div>
                <div className="filter-form">
                  <TextFilter
                    label="主题前缀"
                    value={recipe.eventsTopicPrefix}
                    placeholder="如 order."
                    clearable
                    onCommit={(prefix) => props.onRecipe({ ...recipe, eventsTopicPrefix: prefix })}
                  />
                  <TextFilter
                    label="作用域"
                    value={recipe.eventsScope}
                    placeholder="如 crates/orders"
                    clearable
                    onCommit={(scope) => props.onRecipe({ ...recipe, eventsScope: scope })}
                  />
                </div>
                <button
                  type="button"
                  className="summary-pill sidebar-reset"
                  disabled={!hasEventFilters(recipe)}
                  onClick={resetEvents}
                >重置筛选</button>
              </>
            )}
          </div>
        );
        break;
      case "path":
        task = (
          <div className="filter-body">
            <div className="section-title">路径端点</div>
            <PathEndpointFields client={props.client} recipe={recipe} onRecipe={props.onRecipe} />
            <p className="sidebar-hint">候选列表区分同名符号的文件与行号；未选择完整节点前不会猜测。</p>
          </div>
        );
        break;
      case "alignment":
        task = (
          <div className="filter-body">
            <div className="section-title">错放筛选</div>
            <label className="toggle-row">
              <input
                type="checkbox"
                checked={recipe.alignmentOnlyMisplaced}
                onChange={(event) => props.onRecipe({
                  ...recipe,
                  alignmentOnlyMisplaced: event.target.checked,
                })}
              />只看错放
            </label>
            <button
              type="button"
              className="summary-pill sidebar-wide"
              disabled={recipe.alignmentSelected === null}
              onClick={() => props.onRecipe({ ...recipe, alignmentSelected: null })}
            >清除选中</button>
            <p className="sidebar-hint">只突出物理 ≠ 逻辑的支流；错放明细可在右侧检视器展开样本文件。</p>
          </div>
        );
        break;
      case "butterfly":
        task = (
          <div className="filter-body">
            <div className="section-title">当前焦点</div>
            {recipe.focus && (
              <button
                type="button"
                className="summary-pill sidebar-wide"
                onClick={() => props.onRecipe({ ...recipe, view: "butterfly", focus: null })}
              >清除当前焦点</button>
            )}
            <p className="sidebar-hint">上下游展开深度与 Type/Trait 镜头在「投影与分组」。</p>
          </div>
        );
        break;
      case "domain_governance":
        // 业务域边界是结构视图：左栏给业务域大纲，不渲染「当前筛选」任务表单。
        task = null;
        break;
      default:
        task = null;
    }
  }

  /* ── 2. 投影与分组（按视图按需出现） ─────────────────────────────── */
  let projection: ReactNode = null;
  switch (recipe.view) {
    case "architecture":
      // §1.6：分层架构只绑定物理工程结构（工作区/包 → 目录 → 文件）；
      // 逻辑业务域树不再混进这里，相关视角全部归「业务领域与治理」工作台。
      projection = null;
      break;
    case "dsm":
      projection = (
        <>
          <div className="filter-form">
            <SelectFilter
              label="粒度"
              value={recipe.dsmGranularity}
              options={DSM_GRANULARITY_OPTIONS}
              onChange={(value) => props.onRecipe(withDsmGranularity(recipe, value))}
            />
            <SelectFilter
              label="排序"
              value={recipe.dsmSequencing}
              options={DSM_SEQUENCING_OPTIONS}
              onChange={(value) => props.onRecipe(withDsmSequencing(recipe, value as ViewRecipe["dsmSequencing"]))}
            />
          </div>
          <label className="toggle-row" title="Direct 只画直接引用；Indirect 追加传递闭包可达格（非直接耦合）">
            <input
              type="checkbox"
              checked={recipe.dsmIndirect}
              onChange={(event) => props.onRecipe(withDsmIndirect(recipe, event.target.checked))}
            />Direct / Indirect
          </label>
        </>
      );
      break;
    case "data_model":
      projection = (
        <div className="projection-segmented">
          <span className="filter-label">模式</span>
          <div className="segmented-control" role="group" aria-label="数据模型模式">
            <button
              type="button"
              className={recipe.dataMode === "ownership" ? "active" : ""}
              aria-pressed={recipe.dataMode === "ownership"}
              title="业务模块 ↔ 数据表的读/写所有权与多域共写风险"
              onClick={() => props.onRecipe({ ...recipe, dataMode: "ownership" })}
            >所有权</button>
            <button
              type="button"
              className={recipe.dataMode === "erd" ? "active" : ""}
              aria-pressed={recipe.dataMode === "erd"}
              title="围绕焦点表展开 1–2 跳外键的局部聚合 ERD"
              onClick={() => props.onRecipe({ ...recipe, dataMode: "erd" })}
            >局部 ERD</button>
          </div>
        </div>
      );
      break;
    case "butterfly":
      projection = (
        <>
          <div className="filter-form">
            <RangeFilter
              label="入向深度"
              value={recipe.hopsIn}
              min={1}
              max={3}
              display={`${recipe.hopsIn} 跳`}
              onChange={(hopsIn) => props.onRecipe({ ...recipe, hopsIn })}
            />
            <RangeFilter
              label="出向深度"
              value={recipe.hopsOut}
              min={1}
              max={3}
              display={`${recipe.hopsOut} 跳`}
              onChange={(hopsOut) => props.onRecipe({ ...recipe, hopsOut })}
            />
          </div>
          <label className="toggle-row">
            <input
              type="checkbox"
              checked={recipe.typeOnly}
              onChange={(event) => props.onRecipe({ ...recipe, typeOnly: event.target.checked })}
            />Type / Trait 镜头
          </label>
        </>
      );
      break;
    case "path":
      projection = (
        <div className="filter-form">
          <RangeFilter
            label="路径深度"
            value={recipe.pathDepth}
            min={1}
            max={4}
            display={`${recipe.pathDepth} 跳`}
            onChange={(pathDepth) => props.onRecipe({ ...recipe, pathDepth })}
          />
          <SelectFilter
            label="关系范围"
            value={recipe.pathCallsOnly ? "calls" : "all"}
            options={[
              { value: "calls", label: "仅 calls" },
              { value: "all", label: "全部关系" },
            ]}
            onChange={(value) => props.onRecipe({ ...recipe, pathCallsOnly: value === "calls" })}
          />
        </div>
      );
      break;
    case "domain_governance":
      projection = (
        <>
          <label className="toggle-row" title="在域间边上叠加 Convergent / Divergent / Absent 四态规则结论">
            <input
              type="checkbox"
              checked={recipe.domainShowRules}
              onChange={(event) => props.onRecipe({ ...recipe, domainShowRules: event.target.checked })}
            />四态叠加
          </label>
          <label className="toggle-row" title="在业务域下方显示 SharedKernel / SharedContract / Infra 停靠区">
            <input
              type="checkbox"
              checked={recipe.domainShowDock}
              onChange={(event) => props.onRecipe({ ...recipe, domainShowDock: event.target.checked })}
            />共享 Dock
          </label>
        </>
      );
      break;
    case "treemap": {
      const mode = recipe.treemapMode;
      const area = effectiveTreemapArea(mode, recipe.treemapArea);
      const tint = effectiveTreemapTint(mode, recipe.treemapTint);
      projection = (
        <>
          <div className="segmented-control" role="group" aria-label="Treemap 视角">
            {TREEMAP_MODE_OPTIONS.map((option) => (
              <button
                key={option.value}
                type="button"
                className={mode === option.value ? "active" : ""}
                aria-pressed={mode === option.value}
                onClick={() => props.onRecipe({ ...recipe, treemapMode: option.value })}
              >{option.label}</button>
            ))}
          </div>
          <div className="filter-form">
            <SelectFilter
              label="面积"
              value={area}
              options={treemapAreaOptions(mode).map((value) => ({
                value,
                label: TREEMAP_METRIC_LABELS[value],
              }))}
              onChange={(value) => props.onRecipe(normalizeRecipe({
                ...recipe,
                treemapArea: value as TreemapMetricKey,
              }))}
            />
            <SelectFilter
              label="颜色"
              value={tint}
              options={treemapTintOptions(mode).map((value) => ({
                value,
                label: TREEMAP_TINT_LABELS[value],
              }))}
              onChange={(value) => props.onRecipe(normalizeRecipe({
                ...recipe,
                treemapTint: value as TreemapTintKey,
              }))}
            />
            {tint === "metric" && (
              <SelectFilter
                label="度量"
                value={recipe.treemapColorMetric}
                options={Object.entries(TREEMAP_METRIC_LABELS).map(([value, label]) => ({ value, label }))}
                onChange={(value) => props.onRecipe(normalizeRecipe({
                  ...recipe,
                  treemapColorMetric: value as TreemapMetricKey,
                }))}
              />
            )}
          </div>
        </>
      );
      break;
    }
    case "alignment":
      projection = (
        <div className="filter-form">
          <SelectFilter
            label="面积"
            value={recipe.alignmentWeight}
            options={[
              { value: "file_count", label: "文件数" },
              { value: "loc", label: "LOC" },
            ]}
            onChange={(value) => props.onRecipe({
              ...recipe,
              alignmentWeight: value === "loc" ? "loc" : "file_count",
            })}
          />
        </div>
      );
      break;
    case "reflexion":
      projection = (
        <div className="segmented-control" role="group" aria-label="视图模式">
          <button
            type="button"
            className={recipe.reflexionMode === "cluster" ? "active" : ""}
            aria-pressed={recipe.reflexionMode === "cluster"}
            onClick={() => props.onRecipe({ ...recipe, reflexionMode: "cluster" })}
          >业务域聚类</button>
          <button
            type="button"
            className={recipe.reflexionMode === "reflect" ? "active" : ""}
            aria-pressed={recipe.reflexionMode === "reflect"}
            onClick={() => props.onRecipe({ ...recipe, reflexionMode: "reflect" })}
          >逻辑反射</button>
        </div>
      );
      break;
    case "flow":
      projection = (
        <>
          <div className="segmented-control flow-mode-segmented" role="group" aria-label="业务流程形态">
            {FLOW_RENDER_MODES.map((mode: FlowRenderMode) => (
              <button
                key={mode}
                type="button"
                className={recipe.flowMode === mode ? "active" : ""}
                aria-pressed={recipe.flowMode === mode}
                onClick={() => props.onRecipe({ ...recipe, flowMode: mode })}
              >{FLOW_RENDER_MODE_LABELS[mode]}</button>
            ))}
          </div>
          <label className="toggle-row flow-toggle" title="把前端发起函数与请求/响应拦截器串到链路最前面（仅端点入口有效）">
            <input
              type="checkbox"
              checked={recipe.flowIncludeCallers}
              onChange={(event) => props.onRecipe({ ...recipe, flowIncludeCallers: event.target.checked })}
            />串联前端触发端
          </label>
          <label className="toggle-row flow-toggle" title="显示被折叠的纯工具/胶水函数节点">
            <input
              type="checkbox"
              checked={recipe.flowShowPure}
              onChange={(event) => props.onRecipe({ ...recipe, flowShowPure: event.target.checked })}
            />显示纯工具节点
          </label>
        </>
      );
      break;
    default:
      projection = null;
  }

  /* ── 3. 降噪与高级（统一顺序） ───────────────────────────────────── */
  const hideTests = recipe.view === "flow"
    ? recipe.flowHideTests
    : recipe.view === "domain"
      ? recipe.domainHideTests
      : recipe.view === "contracts"
        ? recipe.contractHideTests
        : recipe.view === "data_model"
          ? recipe.dataHideTests
          : recipe.view === "events"
            ? recipe.eventsHideTests
            : props.filters.hide_tests;
  const setHideTests = (checked: boolean) => {
    if (recipe.view === "flow") props.onRecipe({ ...recipe, flowHideTests: checked });
    else if (recipe.view === "domain") props.onRecipe({ ...recipe, domainHideTests: checked });
    else if (recipe.view === "contracts") props.onRecipe({ ...recipe, contractHideTests: checked });
    else if (recipe.view === "data_model") props.onRecipe({ ...recipe, dataHideTests: checked });
    else if (recipe.view === "events") props.onRecipe({ ...recipe, eventsHideTests: checked });
    else props.onFilters({ ...props.filters, hide_tests: checked });
  };

  let advanced: ReactNode = null;
  switch (recipe.view) {
    case "architecture":
      advanced = (
        <>
          <SelectFilter
            label="样本策略"
            value={recipe.archInlineSamples ? "inline" : "lazy"}
            title={"控制画图时是否提前带回每条边的源码证据样本：\n• 按需（默认）：画图只拉节点/连线/计数，点击边时再拉完整证据树，大仓库更快省流量\n• 内联：画图时顺便带回最多 10 条证据样本，适合小仓库减少一次点击请求"}
            options={[
              { value: "lazy", label: "按需", title: "画图只拉节点/连线/计数，点击边时再拉完整证据树（大仓库推荐）" },
              { value: "inline", label: "内联", title: "画图时顺便带回每条边最多 10 条证据样本（适合小仓库）" },
            ]}
            onChange={(value) => props.onRecipe(normalizeRecipe({
              ...recipe,
              archInlineSamples: value === "inline",
            }))}
          />
          <label className="toggle-row" title="默认把跨容器关系收敛到分组边界；开启后显示已展开一侧的文件细线">
            <input type="checkbox" checked={props.expandCross} onChange={props.onExpandCross} />展开跨容器文件细线
          </label>
        </>
      );
      break;
    case "dsm":
      advanced = (
        <SelectFilter
          label="上限"
          value={String(recipe.dsmLimit)}
          options={DSM_LIMITS.map((value) => ({ value: String(value), label: dsmLimitLabel(value) }))}
          onChange={(value) => props.onRecipe(withDsmLimit(recipe, value))}
        />
      );
      break;
    case "contracts":
      advanced = (
        <NumberFilter
          label="端点上限"
          value={recipe.contractLimit}
          min={10}
          max={200}
          onCommit={(contractLimit) => props.onRecipe({ ...recipe, contractLimit })}
        />
      );
      break;
    case "events":
      advanced = (
        <NumberFilter
          label="通道上限"
          value={recipe.eventsLimit}
          min={10}
          max={200}
          onCommit={(eventsLimit) => props.onRecipe({ ...recipe, eventsLimit })}
        />
      );
      break;
    case "data_model":
      advanced = (
        <NumberFilter
          label="表上限"
          value={recipe.dataLimit}
          min={10}
          max={200}
          onCommit={(dataLimit) => props.onRecipe({ ...recipe, dataLimit })}
        />
      );
      break;
    case "domain":
      advanced = (
        <NumberFilter
          label="类型上限"
          value={recipe.domainLimit}
          min={10}
          max={200}
          onCommit={(domainLimit) => props.onRecipe({ ...recipe, domainLimit })}
        />
      );
      break;
    case "flow":
      advanced = (
        <NumberFilter
          label="节点上限"
          value={recipe.flowNodes}
          min={10}
          max={400}
          onCommit={(flowNodes) => props.onRecipe({ ...recipe, flowNodes })}
        />
      );
      break;
    default:
      advanced = <p className="sidebar-hint">此视图没有额外的低频参数。</p>;
  }

  return (
    <aside className={`left-sidebar panel sidebar-panel-${activePanel}`}>
      <nav className="activity-bar" aria-label="左栏面板">
        <button
          type="button"
          className={`activity-item${activePanel === "explorer" ? " active" : ""}`}
          data-panel="explorer"
          aria-label="大纲 / 筛选"
          aria-pressed={activePanel === "explorer"}
          title="大纲 / 筛选：目录与当前视图筛选"
          onClick={() => selectPanel("explorer")}
        >
          <ActivityIcon panel="explorer" />
        </button>
        <button
          type="button"
          className={`activity-item${activePanel === "impact" ? " active" : ""}`}
          data-panel="impact"
          aria-label="影响面"
          aria-pressed={activePanel === "impact"}
          title="影响面：选震源、切 diff 基线与波及深度"
          onClick={() => selectPanel("impact")}
        >
          <ActivityIcon panel="impact" />
          {impactBadge !== null && (
            <span className="activity-badge tabular" aria-label={`${props.impactCount} 个震源`}>{impactBadge}</span>
          )}
        </button>
        <button
          type="button"
          className={`activity-item${activePanel === "health" ? " active" : ""}`}
          data-panel="health"
          aria-label="图健康"
          aria-pressed={activePanel === "health"}
          title={stale ? "图健康：索引过期或覆盖缺口，点击查看新鲜度与解析体检" : "图健康：索引新鲜度、位置精度、未解析引用与语言覆盖缺口"}
          onClick={() => selectPanel("health")}
        >
          <ActivityIcon panel="health" />
          {tone !== "healthy" && (
            <span className={`activity-dot tone-${tone}`} data-tone={tone} aria-hidden="true" />
          )}
        </button>
      </nav>
      <div className="sidebar-panel-content">
      <div className="panel-heading">
        <strong className="sidebar-title">{panelTitle}</strong>
        <div className="heading-actions">
          <IconButton className="panel-close" label="收起左侧导览栏" title="收起左侧导览栏 (快捷键 [)" onClick={props.onClose} />
        </div>
      </div>
      {activePanel === "explorer" ? (
      <div className="sidebar-scroll">
        {!structureView && (
          <div className="sidebar-tabs" role="group" aria-label="左栏内容">
            <button
              type="button"
              className={sidebarTab === "task" ? "active" : ""}
              aria-pressed={sidebarTab === "task"}
              onClick={() => setSidebarTab("task")}
            >当前筛选</button>
            <button
              type="button"
              className={sidebarTab === "outline" ? "active" : ""}
              aria-pressed={sidebarTab === "outline"}
              onClick={() => setSidebarTab("outline")}
            >目录大纲</button>
          </div>
        )}
        <section className="sidebar-section sidebar-primary" data-section="filter" aria-label="大纲与当前筛选">
          {structureView && (
            <div className="section-title sidebar-outline-title">
              {domainStructure ? "业务域大纲" : "目录大纲"}
            </div>
          )}
          {domainStructure && (
            <DomainOutline
              view={props.domainView ?? null}
              focus={recipe.focus}
              onSelectDomain={(domain) => props.onDomainSelect?.(domain)}
              onFocusDomain={(domain) => {
                const active = (recipe.focus ?? "").replace(/^domain:/, "") === domain.id;
                if (!active) props.onDomainFocus?.(domain.id);
              }}
              onSelectFile={(file) => props.onDomainSelectFile?.(file)}
              {...(props.onDockSelect ? { onSelectDockGroup: props.onDockSelect } : {})}
              {...(props.domainExpandedFiles ? { expandedFiles: props.domainExpandedFiles } : {})}
              {...(props.onToggleDomainFile ? { onToggleFile: props.onToggleDomainFile } : {})}
            />
          )}
          {showOutline && !domainStructure && (
            <SidebarTreeOutline
              ariaLabel="目录大纲"
              items={archItems}
              groups={isolatedGroups}
              empty={roots.length === 0 && isolated.length === 0 ? "架构数据加载后显示目录。" : undefined}
            />
          )}
          {showTask && task}
        </section>

        {!props.businessEmpty && projection !== null && (
          <section
            className="sidebar-section sidebar-projection"
            data-section="projection"
            aria-label={domainStructure ? "投影与降噪" : "投影与分组"}
          >
            <div className="section-title">{domainStructure ? "投影与降噪" : "投影与分组"}</div>
            {projection}
            {domainStructure && (
              <>
                <label className="toggle-row">
                  <input type="checkbox" checked={hideTests} onChange={(event) => setHideTests(event.target.checked)} />隐藏测试
                </label>
                <label className="toggle-row" title="只保留语法树直接确认的关系，隐藏跨文件推断连线">
                  <input
                    type="checkbox"
                    checked={props.filters.extracted_only}
                    onChange={(event) => props.onFilters({ ...props.filters, extracted_only: event.target.checked })}
                  />仅精确解析
                </label>
              </>
            )}
          </section>
        )}

        {!props.businessEmpty && !domainStructure && (
        <section className="sidebar-section sidebar-advanced" data-section="advanced" aria-label="降噪与高级">
          <div className="section-title">降噪与高级</div>
          <label className="toggle-row">
            <input type="checkbox" checked={hideTests} onChange={(event) => setHideTests(event.target.checked)} />隐藏测试
          </label>
          <label className="toggle-row" title="只保留语法树直接确认的关系，隐藏跨文件推断连线">
            <input
              type="checkbox"
              checked={props.filters.extracted_only}
              onChange={(event) => props.onFilters({ ...props.filters, extracted_only: event.target.checked })}
            />仅精确解析
          </label>
          {supportsGraphFilters && (
            <label className="toggle-row" title="快捷键 T">
              <input type="checkbox" checked={props.reduce} onChange={props.onReduce} />传递约简 <kbd>T</kbd>
            </label>
          )}
          <details className="advanced-section">
            <summary>高级参数</summary>
            <div className="advanced-body">
              {advanced}
              {supportsGraphFilters && (
                <div className="advanced-relations">
                  <span className="advanced-label">关系类型</span>
                  <div className="relation-filter">
                    {SOURCE_RELATIONS.map((relation) => (
                      <button
                        key={relation}
                        type="button"
                        className={props.filters.relations.includes(relation) ? "selected" : ""}
                        onClick={() => toggleRelation(relation)}
                        title={RELATION_HINTS[relation]}
                      >{relationShortLabel(relation)}</button>
                    ))}
                  </div>
                  <div className="relation-filter" title="清单声明依赖：Cargo.toml / package.json 等静态解析出的包级依赖">
                    <span className="relation-label">清单</span>
                    {MANIFEST_RELATIONS.map((relation) => (
                      <button
                        key={relation}
                        type="button"
                        className={props.filters.relations.includes(relation) ? "selected" : ""}
                        onClick={() => toggleRelation(relation)}
                        title={RELATION_HINTS[relation]}
                      >{relationShortLabel(relation)}</button>
                    ))}
                  </div>
                  <div className="relation-filter boundary" title="跨边界关系：HTTP/RPC/MCP 调用、Handler 归属、表读写、外键与异步事件">
                    <span className="relation-label">跨边界</span>
                    {BOUNDARY_RELATIONS.map((relation) => (
                      <button
                        key={relation}
                        type="button"
                        className={props.filters.relations.includes(relation) ? "selected" : ""}
                        onClick={() => toggleRelation(relation)}
                        title={RELATION_HINTS[relation]}
                      >{relationShortLabel(relation)}</button>
                    ))}
                  </div>
                </div>
              )}
            </div>
          </details>
        </section>
        )}
      </div>
      ) : activePanel === "impact" ? (
        <div className="sidebar-scroll sidebar-panel-body sidebar-impact-body">
          {props.impactPanel ?? (
            <div className="empty-state">影响面：在画布或右栏选择真实符号 / 表 / 文件作为震源。</div>
          )}
        </div>
      ) : (
        <div className="sidebar-scroll sidebar-panel-body sidebar-health-body">
          {props.healthPanel ?? (
            <GraphHealthPanel
              data={healthData}
              loading={healthLoading}
              error={healthError}
              stale={stale}
              onDismissStale={props.onDismissStale ?? (() => undefined)}
              {...(props.onHealthNode ? { onNode: props.onHealthNode } : {})}
              {...(props.onHealthSource ? { onSource: props.onHealthSource } : {})}
            />
          )}
        </div>
      )}
      </div>
    </aside>
  );
}
