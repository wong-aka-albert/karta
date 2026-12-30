/**
 * 数据模型右栏：L1「全景摘要」/ L3「表档案」随 dataDisplay 切换。
 *
 * 硬约束：
 * - L1 只留 2×2 健康摘要 + 风险与待核查清单（点击直达 L3），严禁复读全仓表清单；
 * - L3 不复读列定义：表头 + DDL/ORM 源码直达 + 多域共写冲突拆解置顶 + 关联表摘要按
 *   FK / JOIN / 同事务 / 协同 分组 + 跳接口契约 + 返回数据全景；空维度整节隐藏。
 */

import type { DataModelView as DataModelProjection, DataModelEdge } from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import {
  dataTableSecondaryRisks,
  inspectorFromTable,
  isCoopRelation,
  mergedTableParties,
  ownershipStatusLabel,
  sliceDataModelView,
  tableRelationEdges,
  type TableRelationEdge,
} from "../../shared/dataModelShared";
import { fileName, shortPath, type InspectorNode } from "../../shared/ui";
import {
  backToDataOverview,
  dataSliceFilters,
  recipeWithDataFocusTable,
} from "./dataModelSlice";

export interface TableDossierPanelProps {
  view: DataModelProjection | null;
  recipe: ViewRecipe;
  onRecipe?(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onSource?(file: string, line: number): void;
}

const RELATION_GROUPS: Array<{ relation: DataModelEdge["relation"]; title: string }> = [
  { relation: "foreign_key", title: "FK 外键" },
  { relation: "sql_join", title: "JOIN 列级关联" },
  { relation: "co_transaction", title: "同事务共写" },
  { relation: "co_access", title: "同函数协同" },
];

export function TableDossierPanel({
  view,
  recipe,
  onRecipe,
  onNode,
  onSource,
}: TableDossierPanelProps) {
  if (!view) {
    return <div className="contract-dossier-empty">正在加载数据…</div>;
  }
  const openSite = (file: string, line: number, fallback: InspectorNode): void => {
    if (onSource) onSource(file, line);
    else onNode(fallback);
  };

  if (recipe.dataDisplay === "overview") {
    const sliced = sliceDataModelView(view, dataSliceFilters(recipe));
    const summary = sliced.summary;
    const riskTables = sliced.tables.filter((table) => table.is_shared_write || table.is_implicit);
    return (
      <div className="contract-dossier data-overview-dossier" aria-label="全景摘要">
        <header className="contract-detail-head">
          <div className="contract-dossier-title">
            <strong>全景摘要</strong>
          </div>
          <p className="contract-fact">数据模型的健康概况；点下方风险条目可直达对应表的单表解剖图。</p>
        </header>

        <section className="contract-section data-dossier-section" aria-label="数据健康摘要">
          <h4 className="contract-section-title">数据健康摘要</h4>
          <div className="data-health-grid">
            <div className="data-health-cell">
              <span>总表数</span>
              <strong className="tabular">{summary.total_tables}</strong>
            </div>
            <div className="data-health-cell">
              <span>单域持有</span>
              <strong className="tabular">{summary.single_owner_count}</strong>
            </div>
            <div className={`data-health-cell${summary.shared_write_count > 0 ? " is-risk" : ""}`}>
              <span>多域共写</span>
              <strong className="tabular">{summary.shared_write_count}</strong>
            </div>
            <div className={`data-health-cell${summary.implicit_count > 0 ? " is-implicit" : ""}`}>
              <span>隐式表</span>
              <strong className="tabular">{summary.implicit_count}</strong>
            </div>
          </div>
        </section>

        <section className="contract-section data-dossier-section" aria-label="风险与待核查">
          <h4 className="contract-section-title">
            风险与待核查<span className="contract-section-count tabular">{riskTables.length}</span>
          </h4>
          {riskTables.length === 0 ? (
            <p className="contract-fact">当前筛选范围内没有多域共写或隐式表风险。</p>
          ) : (
            <ul className="contract-callers data-risk-list">
              {riskTables.map((table) => (
                <li key={table.id}>
                  <button
                    type="button"
                    className="contract-caller"
                    title={`打开 ${table.label} 的单表解剖图`}
                    onClick={() => onRecipe?.(recipeWithDataFocusTable(recipe, table.id))}
                  >
                    <span className={`contract-caller-module ${table.is_shared_write ? "is-writer" : "is-reader"}`}>
                      {table.is_shared_write ? "共写" : "隐式"}
                    </span>
                    <strong>{table.label}</strong>
                    <small>
                      {table.is_shared_write
                        ? `${table.writer_groups.length} 个写入域${table.is_implicit ? " · 无 DDL" : ""}`
                        : "仅代码读写 · 暂无表定义"}
                    </small>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </section>
      </div>
    );
  }

  // L3：按原始投影解析焦点（搜索/风险芯片不应让当前表档案消失）。
  const table = view.tables.find((item) => item.id === recipe.dataFocusTable || item.label === recipe.dataFocusTable) ?? null;
  if (!table) {
    return (
      <div className="contract-dossier-empty" aria-label="表档案">
        {recipe.dataFocusTable ? "当前焦点表不在投影里，请返回数据全景重新选择。" : "从数据全景选择一张表查看表档案。"}
        {onRecipe && (
          <div style={{ marginTop: 8 }}>
            <button type="button" className="summary-pill" onClick={() => onRecipe(backToDataOverview(recipe))}>
              ← 返回数据全景
            </button>
          </div>
        )}
      </div>
    );
  }

  const risks = dataTableSecondaryRisks(table);
  const tableInspector = inspectorFromTable(table);
  const parties = mergedTableParties(view, table);
  const writers = parties.filter((entry) => entry.writer);
  const writerDomains = new Map<string, typeof writers>();
  for (const entry of writers) {
    const bucket = writerDomains.get(entry.group) ?? [];
    bucket.push(entry);
    writerDomains.set(entry.group, bucket);
  }
  // 固定 1 跳关联摘要；开启「只看精确连线」时不展示推断业务协同。
  const relationView = recipe.filters.extracted_only
    ? { ...view, edges: view.edges.filter((edge) => !isCoopRelation(edge)) }
    : view;
  const relations = tableRelationEdges(relationView, table);
  const relationByGroup = new Map<DataModelEdge["relation"], TableRelationEdge[]>();
  for (const item of [...relations.explicit, ...relations.coop]) {
    const bucket = relationByGroup.get(item.edge.relation) ?? [];
    if (!bucketHasEdge(bucket, item.edge)) bucket.push(item);
    relationByGroup.set(item.edge.relation, bucket);
  }

  return (
    <div className="contract-dossier data-table-dossier" data-table-id={table.id} aria-label="表档案">
      <header className="contract-detail-head">
        <div className="contract-dossier-title">
          <code>{table.label}</code>
          <span className={`contract-health-tag tone-${table.is_shared_write ? "danger" : table.is_implicit ? "neutral" : "good"}`}>
            {ownershipStatusLabel(table.ownership_status)}
          </span>
        </div>
        {risks.length > 0 && (
          <div className="data-risks">
            {risks.map((risk) => (
              <span key={risk.kind} className={`data-badge risk-${risk.kind}`} title={risk.title}>{risk.label}</span>
            ))}
          </div>
        )}
        <div className="contract-dossier-meta tabular">
          <span>读 {table.read_count} · 写 {table.write_count} · 写入域 {table.writer_groups.length} · 已知列 {table.column_count ?? table.columns?.length ?? 0}</span>
        </div>
        {table.is_implicit ? (
          <p className="contract-fact">隐式表：仓库内没有 DDL/ORM 定义，以下读写位置来自代码访问。</p>
        ) : (
          <div className="contract-dossier-actions" style={{ flexWrap: "wrap" }}>
            <span className="contract-fact">DDL/ORM：</span>
            <button
              type="button"
              className="contract-link"
              title={`查看定义源码 ${table.file}:${table.line}`}
              onClick={() => openSite(table.file, table.line, tableInspector)}
            >{`${table.file.length <= 32 ? shortPath(table.file, 32) : fileName(table.file)}:${table.line}`}</button>
            <button type="button" className="contract-link" onClick={() => onNode(tableInspector)}>定义证据</button>
          </div>
        )}
      </header>

      {table.is_shared_write && (
        <section className="contract-section data-dossier-section" aria-label="多域共写冲突拆解">
          <h4 className="contract-section-title">
            多域共写冲突拆解<span className="contract-section-count tabular">{table.writer_groups.length}</span>
          </h4>
          <p className="contract-fact">多个业务域同时写入这张表；修改字段或约束前先核对这些写入方。</p>
          <ul className="contract-callers data-conflict-list">
            {[...writerDomains.entries()].map(([group, entries]) => (
              <li key={group} className="data-conflict-domain">
                <div className="data-conflict-domain-head">
                  <strong>{group}</strong>
                  <span className="tabular">{entries.length} 个写函数</span>
                </div>
                <ul>
                  {entries.map((entry) => (
                    <li key={entry.key}>
                      <div className="data-conflict-entry">
                        <button
                          type="button"
                          className="contract-caller"
                          title={`${entry.party.label} · 写入位置 ${entry.writer?.site.file}:${entry.writer?.site.line}`}
                          onClick={() => entry.writer && openSite(entry.writer.site.file, entry.writer.site.line, {
                            id: entry.party.id,
                            label: entry.party.label,
                            kind: entry.party.kind,
                            file: entry.writer.site.file,
                            line: entry.writer.site.line,
                            end_line: entry.writer.site.line,
                          })}
                        >
                          <strong>{entry.party.label}</strong>
                          <small className="tabular">{`${fileName(entry.writer?.site.file ?? "")}:${entry.writer?.site.line ?? ""}`}</small>
                        </button>
                        <button
                          type="button"
                          className="contract-link data-party-flow"
                          title={`在统一业务流程中执行 ${entry.party.label}`}
                          onClick={() => onRecipe?.({
                            ...recipe,
                            view: "flow",
                            flowLevel: "entry",
                            flowGroup: null,
                            flowTopic: null,
                            focus: entry.party.id,
                            flowSignal: null,
                          })}
                        >查看执行流 →</button>
                      </div>
                    </li>
                  ))}
                </ul>
              </li>
            ))}
          </ul>
        </section>
      )}

      {RELATION_GROUPS.some((group) => (relationByGroup.get(group.relation)?.length ?? 0) > 0) && (
        <section className="contract-section data-dossier-section" aria-label="关联表摘要">
          <h4 className="contract-section-title">关联表摘要</h4>
          {RELATION_GROUPS.map((group) => {
            const items = (relationByGroup.get(group.relation) ?? []).filter((item, index, all) =>
              all.findIndex((candidate) => candidate.neighborId === item.neighborId
                && candidate.edge.source_column === item.edge.source_column
                && candidate.edge.target_column === item.edge.target_column) === index);
            if (items.length === 0) return null;
            return (
              <div key={group.relation} className="data-relation-group" data-relation={group.relation}>
                <h5>{group.title}<span className="tabular">{items.length}</span></h5>
                <ul className="contract-callers">
                  {items.map((item, index) => {
                    const evidence = item.edge.evidence ?? [];
                    const edge = item.edge;
                    const neighborInspector: InspectorNode = item.neighbor
                      ? inspectorFromTable(item.neighbor)
                      : {
                        id: item.neighborId,
                        label: item.neighborLabel,
                        kind: "db_table",
                        file: edge.file ?? table.file,
                        line: edge.line || table.line,
                        end_line: edge.line || table.line,
                      };
                    return (
                      <li key={`${group.relation}:${item.neighborId}:${index}`}>
                        <div className="data-relation-row">
                          <span className="data-relation-dir">
                            {group.relation === "foreign_key" || group.relation === "sql_join"
                              ? item.direction === "out" ? "引用" : "被引用"
                              : "协同"}
                          </span>
                          <button
                            type="button"
                            className="contract-link"
                            data-neighbor-table={item.neighborId}
                            title={`查看 ${item.neighborLabel} 的单表解剖图`}
                            onClick={() => {
                              if (item.neighbor && onRecipe) onRecipe(recipeWithDataFocusTable(recipe, item.neighbor.id));
                              else onNode(neighborInspector);
                            }}
                          >{item.neighborLabel}</button>
                          {(edge.source_column || edge.target_column) && (
                            <code className="data-relation-columns">{`${edge.source_column ?? "?"} → ${edge.target_column ?? "?"}`}</code>
                          )}
                          {edge.file && (
                            <button
                              type="button"
                              className="contract-link tabular data-relation-site"
                              title={`定位关系源码 ${edge.file}:${edge.line}`}
                              onClick={() => openSite(edge.file!, edge.line, neighborInspector)}
                            >{edge.line ? `${fileName(edge.file)}:${edge.line}` : "源码"}</button>
                          )}
                        </div>
                        {evidence.length > 0 && (
                          <ul className="data-evidence-list">
                            {evidence.slice(0, 4).map((ev) => (
                              <li key={`${ev.function}:${ev.file}:${ev.line}`}>
                                <button
                                  type="button"
                                  className="contract-link data-evidence-link"
                                  title={`定位到 ${ev.label || ev.function} · ${ev.file}:${ev.line}`}
                                  onClick={() => openSite(ev.file ?? "", ev.line, {
                                    id: ev.function,
                                    label: ev.label || ev.function,
                                    kind: "function",
                                    file: ev.file ?? "",
                                    line: ev.line,
                                    end_line: ev.line,
                                  })}
                                >
                                  <code>{ev.label || ev.function}</code>
                                  <small className="tabular">{fileName(ev.file ?? "")}:{ev.line}</small>
                                </button>
                              </li>
                            ))}
                            {evidence.length > 4 && <li className="data-evidence-more">另有 {evidence.length - 4} 个触发函数</li>}
                          </ul>
                        )}
                      </li>
                    );
                  })}
                </ul>
              </div>
            );
          })}
        </section>
      )}

      <footer className="data-dossier-footer">
        <button
          type="button"
          className="contract-link data-to-contracts"
          title={`在统一业务流程中查看与 ${table.label} 相关的入口`}
          onClick={() => onRecipe?.({
            ...recipe,
            view: "flow",
            flowLevel: "overview",
            flowGroup: null,
            flowTopic: null,
            focus: null,
            flowSignal: null,
          })}
        >在业务流程中查看入口全景 →</button>
        <button
          type="button"
          className="contract-link data-back-overview"
          onClick={() => onRecipe?.(backToDataOverview(recipe))}
        >← 返回数据全景</button>
      </footer>
    </div>
  );
}

function bucketHasEdge(bucket: TableRelationEdge[] | undefined, edge: DataModelEdge): boolean {
  if (!bucket) return false;
  return bucket.some((item) => item.edge.relation === edge.relation && item.edge.src === edge.src && item.edge.dst === edge.dst
    && item.edge.source_column === edge.source_column && item.edge.target_column === edge.target_column && item.edge.line === edge.line);
}
