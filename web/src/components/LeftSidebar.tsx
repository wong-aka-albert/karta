import { useEffect, useState } from "react";
import type { ArchNode, ArchitectureView, Relation, ViewFilters, ViewKind } from "../api/types";
import {
  ALL_RELATIONS,
  BOUNDARY_RELATIONS,
  MANIFEST_RELATIONS,
  SOURCE_RELATIONS,
  type ViewRecipe,
} from "../state/recipe";
import { NumberFilter, TextFilter } from "./FilterFields";
import { relationShortLabel } from "./ui";
import {
  CONTRACT_PROTOCOLS,
  HEALTH_PILLS,
  contractProtocolLabel,
  healthFilterOf,
  healthOfFilter,
  toggleProtocol,
} from "../views/contractsShared";
import {
  BROKER_LABELS,
  EVENT_BROKER_PILLS,
  EVENT_HEALTH_PILLS,
  HEALTH_LABELS,
  toggleEventValue,
} from "../views/eventsShared";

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

/** 结构视图：这些视图的「任务」本身就是物理结构，左栏直接给目录大纲。 */
export function isStructureView(view: ViewKind): boolean {
  return view === "architecture" || view === "dsm" || view === "treemap";
}

interface Props {
  architecture: ArchitectureView | null;
  recipe: ViewRecipe;
  filters: ViewFilters;
  /** 当前业务视图没有任何真实数据（无端点/无表）时，筛选控件收成一句说明。 */
  businessEmpty: boolean;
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

export function LeftSidebar(props: Props) {
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [isolatedOpen, setIsolatedOpen] = useState(true);
  /**
   * 左栏只做一件事：结构视图（分层架构/DSM/Treemap）看物理目录，
   * 业务视图默认看当前任务的筛选，目录大纲降为次级标签页。
   */
  const structureView = isStructureView(props.recipe.view);
  const [sidebarTab, setSidebarTab] = useState<"task" | "outline">(
    () => (structureView ? "outline" : "task"),
  );
  useEffect(() => {
    setSidebarTab(isStructureView(props.recipe.view) ? "outline" : "task");
  }, [props.recipe.view]);
  const showOutline = structureView || sidebarTab === "outline";
  const showTask = !structureView && sidebarTab === "task";
  const nodes = props.architecture?.nodes ?? [];
  const isolated = props.architecture?.isolated_groups ?? [];
  const isBusiness = props.recipe.view === "flow"
    || props.recipe.view === "domain"
    || props.recipe.view === "contracts"
    || props.recipe.view === "data_model"
    || props.recipe.view === "reflexion"
    || props.recipe.view === "events";
  const groupPaths = nodes.filter((node) => node.kind === "group").map((node) => node.path);
  const roots = nodes.filter((node) => !node.parent);
  const childrenOf = (id: string) => nodes.filter((node) => node.parent === id);

  /** 分组与「还有文件」的目录都能在左栏直接展开一层（与画布卡片同口径）。 */
  const drillable = (node: ArchNode): boolean =>
    node.kind === "group" || (node.kind === "directory" && node.file_count > 0);

  const renderNode = (node: ArchNode, depth = 0): React.ReactNode => {
    const children = childrenOf(node.id);
    const isCollapsed = collapsed.has(node.id);
    return (
      <div key={node.id}>
        <div className="outline-row" style={{ paddingLeft: `${depth * 12 + 4}px` }}>
          {children.length > 0 ? (
            <button
              className="tree-toggle"
              aria-label={isCollapsed ? "展开目录" : "折叠目录"}
              onClick={() => {
                setCollapsed((previous) => {
                  const next = new Set(previous);
                  if (next.has(node.id)) next.delete(node.id); else next.add(node.id);
                  return next;
                });
              }}
            >{isCollapsed ? "▸" : "▾"}</button>
          ) : <span className="tree-spacer" />}
          <button className={`outline-label ${node.has_cycle ? "cycle" : ""}`} onClick={() => props.onSelect(node)}>
            <span>{node.label}</span><small>{node.kind === "group" ? node.file_count : node.symbol_count}</small>
          </button>
          {drillable(node) && (
            <button
              className="outline-expand"
              aria-label={props.recipe.expanded.includes(node.path) ? `收起 ${node.label}` : `展开 ${node.label}`}
              title={props.recipe.expanded.includes(node.path) ? "收起一层" : `展开一层（新增 ${node.direct_child_count} 个直接子项）`}
              onClick={() => props.onToggleExpand(node)}
            >{props.recipe.expanded.includes(node.path) ? "−" : "+"}</button>
          )}
        </div>
        {!isCollapsed && children.map((child) => renderNode(child, depth + 1))}
      </div>
    );
  };

  const toggleRelation = (relation: Relation) => {
    const current = props.filters.relations;
    const relations = current.includes(relation)
      ? current.filter((item) => item !== relation)
      : ALL_RELATIONS.filter((item) => [...current, relation].includes(item));
    props.onFilters({ ...props.filters, relations });
  };

  return (
    <aside className="left-sidebar panel">
      <div className="panel-heading">
        {structureView ? (
          <strong>目录大纲</strong>
        ) : (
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
        <div className="heading-actions">
          <span>{nodes.length}</span>
          <button className="panel-close" title="收起左侧导览栏 (快捷键 [)" aria-label="收起左侧导览栏" onClick={props.onClose}>×</button>
        </div>
      </div>
      {showOutline && (
      <div className="outline-tree">
        {roots.map((node) => renderNode(node))}
        {roots.length === 0 && isolated.length === 0 && <div className="empty-state">架构数据加载后显示目录。</div>}
        {isolated.length > 0 && (
          <div className="isolated-group">
            <button
              type="button"
              className="isolated-toggle"
              title="当前关系筛选下没有任何跨组连边，已从主画布收纳；源码直连与 HTTP/表跨边界关系都算在内"
              onClick={() => setIsolatedOpen((open) => !open)}
            >
              <span>{isolatedOpen ? "▾" : "▸"} 无跨组连边</span>
              <small className="tabular">{isolated.length}</small>
            </button>
            {isolatedOpen && isolated.map((node) => (
              <div key={node.id} className="outline-row">
                <span className="tree-spacer" />
                <button className="outline-label muted" onClick={() => props.onSelect(node)}>
                  <span>◇ {node.label}</span>
                  <small className="tabular">{node.file_count} 文件</small>
                </button>
              </div>
            ))}
          </div>
        )}
      </div>
      )}
      {showTask && props.recipe.view === "flow" && (
        <div className="filter-section business-controls">
          <div className="section-title">执行流切片</div>
          {props.recipe.focus && <button className="summary-pill" onClick={() => props.onRecipe({ ...props.recipe, focus: null })}>清除当前入口</button>}
          <label className="business-control">泳道粒度
            <select value={props.recipe.flowGranularity} onChange={(event) => props.onRecipe({ ...props.recipe, flowGranularity: event.target.value === "file" ? "file" : "group" })}>
              <option value="group">顶层分组</option><option value="file">文件</option>
            </select>
          </label>
          <label className="business-control">调用深度 <span className="tabular">{props.recipe.flowDepth}</span>
            <input type="range" min="1" max="8" value={props.recipe.flowDepth} onChange={(event) => props.onRecipe({ ...props.recipe, flowDepth: Number(event.target.value) })} />
          </label>
          <details className="advanced-section">
            <summary>高级参数</summary>
            <div className="business-control-pair">
              <label className="business-control">步数上限
                <input type="number" min="10" max="400" value={props.recipe.flowSteps} onChange={(event) => props.onRecipe({ ...props.recipe, flowSteps: Number(event.target.value) })} />
              </label>
              <label className="business-control">节点上限
                <input type="number" min="10" max="200" value={props.recipe.flowNodes} onChange={(event) => props.onRecipe({ ...props.recipe, flowNodes: Number(event.target.value) })} />
              </label>
            </div>
            <label className="toggle-row"><input type="checkbox" checked={props.recipe.collapseSameLane} onChange={(event) => props.onRecipe({ ...props.recipe, collapseSameLane: event.target.checked })} />折叠纯同泳道包装</label>
            <label className="business-control">公共工具折叠阈值（0 关闭）
              <input type="number" min="0" max="10000" value={props.recipe.collapseFanoutOver} onChange={(event) => props.onRecipe({ ...props.recipe, collapseFanoutOver: Number(event.target.value) })} />
            </label>
          </details>
        </div>
      )}
      {showTask && props.recipe.view === "domain" && (
        <div className="filter-section business-controls">
          <div className="section-title">领域模型范围</div>
          <label className="business-control">作用域
            <select value={props.recipe.domainScope ?? ""} onChange={(event) => props.onRecipe({ ...props.recipe, domainScope: event.target.value || null })}>
              <option value="">全仓核心</option>
              {groupPaths.map((path) => <option key={path} value={path}>{path}</option>)}
            </select>
          </label>
          <label className="business-control">类型上限
            <input type="number" min="10" max="200" value={props.recipe.domainLimit} onChange={(event) => props.onRecipe({ ...props.recipe, domainLimit: Number(event.target.value) })} />
          </label>
          <label className="toggle-row"><input type="checkbox" checked={props.recipe.hideIsolated} onChange={(event) => props.onRecipe({ ...props.recipe, hideIsolated: event.target.checked })} />隐藏孤立类型</label>
          <label className="toggle-row"><input type="checkbox" checked={props.recipe.hideScaffolding} onChange={(event) => props.onRecipe({ ...props.recipe, hideScaffolding: event.target.checked })} />隐藏脚手架类型</label>
          <label className="toggle-row"><input type="checkbox" checked={props.recipe.includeSignatureRefs} onChange={(event) => props.onRecipe({ ...props.recipe, includeSignatureRefs: event.target.checked })} />展示签名引用</label>
        </div>
      )}
      {showTask && props.recipe.view === "contracts" && (
        <div className="filter-section business-controls">
          <div className="section-title">接口契约筛选</div>
          {props.businessEmpty ? (
            <p className="sidebar-hint">
              当前索引没有识别到任何接口契约（HTTP 路由 / MCP 工具 / proto / OpenAPI），
              筛选在有端点后生效。
            </p>
          ) : (
            <>
              <div className="segmented-control" role="group" aria-label="契约健康态筛选">
                {HEALTH_PILLS.map((pill) => (
                  <button
                    key={pill.filter}
                    type="button"
                    className={healthFilterOf(props.recipe.contractHealth) === pill.filter ? "active" : ""}
                    onClick={() => props.onRecipe({
                      ...props.recipe,
                      contractHealth: healthOfFilter(pill.filter),
                    })}
                  >{pill.label}</button>
                ))}
              </div>
              <div className="contract-protocols" role="group" aria-label="协议筛选">
                <button
                  type="button"
                  className={props.recipe.contractProtocols.length === 0 ? "active" : ""}
                  onClick={() => props.onRecipe({ ...props.recipe, contractProtocols: [] })}
                >全部</button>
                {CONTRACT_PROTOCOLS.map((protocol) => (
                  <button
                    key={protocol}
                    type="button"
                    className={props.recipe.contractProtocols.includes(protocol) ? "active" : ""}
                    onClick={() => props.onRecipe({
                      ...props.recipe,
                      contractProtocols: toggleProtocol(props.recipe.contractProtocols, protocol),
                    })}
                  >{contractProtocolLabel(protocol)}</button>
                ))}
              </div>
              <TextFilter
                label="作用域"
                value={props.recipe.contractScope}
                placeholder="如 web"
                onCommit={(scope) => props.onRecipe({ ...props.recipe, contractScope: scope })}
              />
              <TextFilter
                label="路径前缀"
                value={props.recipe.contractPathPrefix}
                placeholder="/api/"
                onCommit={(prefix) => props.onRecipe({ ...props.recipe, contractPathPrefix: prefix })}
              />
              <NumberFilter
                label="端点上限"
                value={props.recipe.contractLimit}
                min={10}
                max={200}
                onCommit={(limit) => props.onRecipe({ ...props.recipe, contractLimit: limit })}
              />
              <p className="sidebar-hint">画布顶部只保留汇总、「展开执行流 →」与全局重置。</p>
            </>
          )}
        </div>
      )}
      {showTask && props.recipe.view === "data_model" && (
        <div className="filter-section business-controls">
          <div className="section-title">数据模型筛选</div>
          {props.businessEmpty ? (
            <p className="sidebar-hint">
              当前工作区没有扫描到数据库 DDL、ORM Schema 或表读写操作；筛选在有表后生效。
            </p>
          ) : (
            <>
              <TextFilter
                label="焦点表"
                value={props.recipe.dataFocusTable}
                placeholder="table:orders"
                clearable
                onCommit={(focus) => props.onRecipe({ ...props.recipe, dataFocusTable: focus })}
              />
              <TextFilter
                label="作用域"
                value={props.recipe.dataScope}
                placeholder="如 crates/orders"
                onCommit={(scope) => props.onRecipe({ ...props.recipe, dataScope: scope })}
              />
              {props.recipe.dataMode === "erd" && (
                <label className="business-control">外键跳数
                  <select
                    value={props.recipe.dataErdHops}
                    onChange={(event) => props.onRecipe({
                      ...props.recipe,
                      dataErdHops: Number(event.target.value) === 2 ? 2 : 1,
                    })}
                  >
                    <option value="1">1 跳</option>
                    <option value="2">2 跳</option>
                  </select>
                </label>
              )}
              <label className="toggle-row">
                <input
                  type="checkbox"
                  checked={props.recipe.dataSharedWritesOnly}
                  onChange={(event) => props.onRecipe({
                    ...props.recipe,
                    dataSharedWritesOnly: event.target.checked,
                  })}
                />⚠ 只看多域共写
              </label>
              <NumberFilter
                label="表上限"
                value={props.recipe.dataLimit}
                min={10}
                max={200}
                onCommit={(limit) => props.onRecipe({ ...props.recipe, dataLimit: limit })}
              />
              <p className="sidebar-hint">模式切换、汇总与 Blast Radius 在画布顶部工具栏。</p>
            </>
          )}
        </div>
      )}
      {showTask && props.recipe.view === "reflexion" && (
        <div className="filter-section business-controls">
          <div className="section-title">域聚类与反射</div>
          {props.recipe.reflexionMode === "cluster" ? (
            <>
              <label className="business-control">分辨率 γ
                <span className="tabular"> {props.recipe.clusterResolution.toFixed(2)}</span>
                <input
                  type="range"
                  min="0.4"
                  max="2.5"
                  step="0.1"
                  value={props.recipe.clusterResolution}
                  onChange={(event) => props.onRecipe({
                    ...props.recipe,
                    clusterResolution: Number(event.target.value),
                  })}
                />
              </label>
              <label className="business-control">最小域文件数
                <input
                  type="number"
                  min="1"
                  max="1000"
                  value={props.recipe.clusterMinSize}
                  onChange={(event) => props.onRecipe({
                    ...props.recipe,
                    clusterMinSize: Number(event.target.value),
                  })}
                />
              </label>
              <label className="toggle-row">
                <input
                  type="checkbox"
                  checked={props.recipe.clusterHideIsolated}
                  onChange={(event) => props.onRecipe({
                    ...props.recipe,
                    clusterHideIsolated: event.target.checked,
                  })}
                />隐藏零连边文件
              </label>
              <p className="sidebar-hint">
                γ 越大越倾向细粒度子域；模块度与内聚度均由核心确定性计算，
                「生成 arch.toml 草案」在画布顶部。
              </p>
            </>
          ) : (
            <>
              <TextFilter
                label="作用域"
                value={props.recipe.reflexionScope}
                placeholder="模块 ID 或路径前缀"
                clearable
                onCommit={(scope) => props.onRecipe({ ...props.recipe, reflexionScope: scope })}
              />
              <label className="toggle-row">
                <input
                  type="checkbox"
                  checked={props.recipe.reflexionViolationsOnly}
                  onChange={(event) => props.onRecipe({
                    ...props.recipe,
                    reflexionViolationsOnly: event.target.checked,
                  })}
                />只显示违规边
              </label>
              <p className="sidebar-hint">
                规则来自工作区根的 karta.arch.toml；缺失时画布给出 `karta arch init` 提示。
              </p>
            </>
          )}
        </div>
      )}
      {showTask && props.recipe.view === "events" && (
        <div className="filter-section business-controls">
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
                    className={props.recipe.eventsBrokers.includes(broker) ? "selected" : ""}
                    onClick={() => props.onRecipe({
                      ...props.recipe,
                      eventsBrokers: toggleEventValue(props.recipe.eventsBrokers, broker),
                    })}
                  >{BROKER_LABELS[broker]}</button>
                ))}
              </div>
              <div className="relation-filter" title="健康态：只看有发布方/有消费方的通道">
                <span className="relation-label">健康</span>
                {EVENT_HEALTH_PILLS.map((health) => (
                  <button
                    key={health}
                    className={props.recipe.eventsHealth.includes(health) ? "selected" : ""}
                    onClick={() => props.onRecipe({
                      ...props.recipe,
                      eventsHealth: toggleEventValue(props.recipe.eventsHealth, health),
                    })}
                  >{HEALTH_LABELS[health]}</button>
                ))}
              </div>
              <TextFilter
                label="主题前缀"
                value={props.recipe.eventsTopicPrefix}
                placeholder="如 order."
                clearable
                onCommit={(prefix) => props.onRecipe({ ...props.recipe, eventsTopicPrefix: prefix })}
              />
              <TextFilter
                label="作用域"
                value={props.recipe.eventsScope}
                placeholder="如 crates/orders"
                clearable
                onCommit={(scope) => props.onRecipe({ ...props.recipe, eventsScope: scope })}
              />
              <NumberFilter
                label="通道上限"
                value={props.recipe.eventsLimit}
                min={10}
                max={200}
                onCommit={(limit) => props.onRecipe({ ...props.recipe, eventsLimit: limit })}
              />
              <p className="sidebar-hint">画布顶部只保留汇总、「展开执行流 →」与全局重置。</p>
            </>
          )}
        </div>
      )}
      <div className="filter-section">
        <div className="section-title">降噪与投影</div>
        <label className="toggle-row">
          <input
            type="checkbox"
            checked={props.recipe.view === "flow"
              ? props.recipe.flowHideTests
              : props.recipe.view === "domain"
                ? props.recipe.domainHideTests
                : props.recipe.view === "contracts"
                  ? props.recipe.contractHideTests
                  : props.recipe.view === "data_model"
                    ? props.recipe.dataHideTests
                    : props.recipe.view === "events"
                      ? props.recipe.eventsHideTests
                      : props.filters.hide_tests}
            onChange={(event) => {
              if (props.recipe.view === "flow") {
                props.onRecipe({ ...props.recipe, flowHideTests: event.target.checked });
              } else if (props.recipe.view === "domain") {
                props.onRecipe({ ...props.recipe, domainHideTests: event.target.checked });
              } else if (props.recipe.view === "contracts") {
                props.onRecipe({ ...props.recipe, contractHideTests: event.target.checked });
              } else if (props.recipe.view === "data_model") {
                props.onRecipe({ ...props.recipe, dataHideTests: event.target.checked });
              } else if (props.recipe.view === "events") {
                props.onRecipe({ ...props.recipe, eventsHideTests: event.target.checked });
              } else {
                props.onFilters({ ...props.filters, hide_tests: event.target.checked });
              }
            }}
          />隐藏测试
        </label>
        <label className="toggle-row" title="只保留语法树直接确认的关系，隐藏跨文件推断连线">
          <input
            type="checkbox"
            checked={props.filters.extracted_only}
            onChange={(event) => props.onFilters({ ...props.filters, extracted_only: event.target.checked })}
          />仅精确解析
        </label>
        {!isBusiness && (
          <>
            <label className="toggle-row" title="快捷键 T">
              <input type="checkbox" checked={props.reduce} onChange={props.onReduce} />传递约简 <kbd>T</kbd>
            </label>
            <label className="toggle-row" title="默认把跨容器关系收敛到分组边界；开启后显示已展开一侧的文件细线">
              <input type="checkbox" checked={props.expandCross} onChange={props.onExpandCross} />展开跨容器文件细线
            </label>
            <details className="advanced-section">
              <summary>关系类型筛选</summary>
              <div className="relation-filter">
                {SOURCE_RELATIONS.map((relation) => (
                  <button
                    key={relation}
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
                    className={props.filters.relations.includes(relation) ? "selected" : ""}
                    onClick={() => toggleRelation(relation)}
                    title={RELATION_HINTS[relation]}
                  >{relationShortLabel(relation)}</button>
                ))}
              </div>
            </details>
          </>
        )}
      </div>
    </aside>
  );
}
