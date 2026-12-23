/**
 * 数据模型一等视图的右栏「表档案」（通过 RightShell 的专有档案槽位组合）。
 *
 * 本文件包含:
 * - [`TableDossierPanel`] —当前表的列摘要、DDL/ORM `file:line` 位置、写方/读方清单（含各自
 *   在该表上的真实读写发生行）、多域共写与隐式事实、外键邻接；
 * - 所有点击都落到 `onNode`（对象证据 + 源码）或 `onSource`（精确 `file:line` 源码），
 *   邻表点击同时可写 `dataFocusTable` 让画布与档案保持同一焦点。
 *
 * 硬约束:
 * - 扁平文档流 + 1px 分割线，不套圆角阴影卡片盒，不出现原始字段名/枚举值；
 * - 空节整节不占位（无列摘要不渲染「列定义」、无写方不渲染「写方」、非风险表不渲染风险节、无外键不渲染外键节）；
 * - 隐式表绝不把物化位置伪装成 DDL 定义；焦点表被切片排除时不擅自换成别的表。
 */

import type { DataModelView as DataModelProjection } from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import { dataTableRisks, inspectorFromTable, ownershipStatusLabel } from "../../shared/dataModelShared";
import { shortPath, type InspectorNode } from "../../shared/ui";
import {
  dataSliceFilters,
  parseTableColumns,
  resolveFocusTable,
  sliceDataModelView,
  tableForeignKeys,
  tableWritersAndReaders,
} from "./dataModelSlice";

export interface TableDossierPanelProps {
  /** 与主画布同代共享的切片投影（来自 `DataModelView` 的 `onDataData`）。 */
  view: DataModelProjection | null;
  recipe: ViewRecipe;
  onRecipe?(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onSource?(file: string, line: number): void;
}

export function TableDossierPanel({
  view,
  recipe,
  onRecipe,
  onNode,
  onSource,
}: TableDossierPanelProps) {
  if (!view) {
    return <div className="contract-dossier-empty">正在加载表档案…</div>;
  }

  // 与主画布、左栏目录使用同一纯函数切片，保证三栏口径一致。
  const sliced = sliceDataModelView(view, dataSliceFilters(recipe));
  const table = resolveFocusTable(sliced, recipe.dataFocusTable);
  if (!table) {
    const missingFocus = (recipe.dataFocusTable ?? "").trim();
    return (
      <div className="contract-dossier-empty">
        {missingFocus
          ? "当前焦点表不在本筛选投影内，未擅自切换为其它表。"
          : "在左侧表目录或主画布中选择一张表查看表档案。"}
        {missingFocus && onRecipe && (
          <div style={{ marginTop: 8 }}>
            <button
              type="button"
              className="summary-pill"
              onClick={() => onRecipe({ ...recipe, dataFocusTable: null })}
            >清除焦点表</button>
          </div>
        )}
      </div>
    );
  }

  const openSite = (file: string, line: number, fallback: InspectorNode): void => {
    if (onSource) onSource(file, line);
    else onNode(fallback);
  };

  const columns = parseTableColumns(table);
  const { writers, readers } = tableWritersAndReaders(sliced, table);
  const foreignKeys = tableForeignKeys(sliced, table);
  const risks = dataTableRisks(table);
  const tableInspector = inspectorFromTable(table);
  const hasRiskFacts = table.is_shared_write || table.is_implicit;
  const containerLabelById = new Map(sliced.containers.map((container) => [container.id, container.label]));

  const renderPartySection = (
    title: string,
    entries: ReturnType<typeof tableWritersAndReaders>["writers"],
    sideLabel: string,
    sideClass: string,
  ) => {
    if (entries.length === 0) return null;
    return (
      <section className="contract-section data-dossier-section" aria-label={title}>
        <h4 className="contract-section-title">
          {title}<span className="contract-section-count tabular">{entries.length}</span>
        </h4>
        <ul className="contract-callers">
          {entries.map((entry) => {
            const groupLabel = containerLabelById.get(entry.party.container_id)
              ?? entry.party.container_id.replace(/^container:/, "");
            const siteText = `${entry.site.file}:${entry.site.line}`;
            return (
              <li key={`${entry.party.container_id}|${entry.party.id}|${entry.party.side}`}>
                <button
                  type="button"
                  className="contract-caller"
                  data-party-id={entry.party.id}
                  title={`${entry.party.label}（${groupLabel}）· ${sideLabel}位置 ${siteText}（点击查看证据与源码）`}
                  onClick={() => onNode({
                    id: entry.party.id,
                    label: entry.party.label,
                    kind: entry.party.kind,
                    file: entry.site.file,
                    line: entry.site.line,
                    end_line: entry.site.line,
                  })}
                >
                  <span className={`contract-caller-module ${sideClass}`}>{sideLabel}</span>
                  <strong>{entry.party.label}</strong>
                  <small className="tabular">{`${shortPath(entry.site.file, 20)}:${entry.site.line}`}</small>
                </button>
              </li>
            );
          })}
        </ul>
      </section>
    );
  };

  return (
    <div
      className="contract-dossier data-table-dossier"
      data-table-id={table.id}
      aria-label="表档案"
    >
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
              <span key={risk.kind} className={`data-badge risk-${risk.kind}`} title={risk.title}>
                {risk.label}
              </span>
            ))}
          </div>
        )}
        <div className="contract-dossier-meta tabular">
          <span>读 {table.read_count} · 写 {table.write_count} · 外键 ↑{table.foreign_key_out_count} ↓{table.foreign_key_in_count}</span>
        </div>
        {table.is_implicit ? (
          <p className="contract-fact">隐式表：仓库内无 DDL/ORM 定义，未伪造列结构。</p>
        ) : table.file ? (
          <div className="contract-dossier-actions" style={{ flexWrap: "wrap" }}>
            <span className="contract-fact">DDL/ORM：</span>
            <button
              type="button"
              className="contract-link"
              title={`查看定义源码 ${table.file}:${table.line}`}
              onClick={() => openSite(table.file, table.line, tableInspector)}
            >{`${shortPath(table.file, 34)}:${table.line}`}</button>
            <button
              type="button"
              className="contract-link"
              onClick={() => onNode(tableInspector)}
            >定义证据</button>
          </div>
        ) : null}
      </header>

      {columns.length > 0 && (
        <section className="contract-section data-dossier-section" aria-label="列定义">
          <h4 className="contract-section-title">
            列定义<span className="contract-section-count tabular">{columns.length}</span>
          </h4>
          <ul className="contract-callers">
            {columns.map((column, index) => (
              <li key={`${index}:${column}`}>
                <button
                  type="button"
                  className="contract-caller"
                  title={`${column} — 点击定位到表定义 ${table.file}:${table.line}`}
                  onClick={() => openSite(table.file, table.line, tableInspector)}
                >
                  <code style={{ fontFamily: "var(--mono)", fontSize: 12, whiteSpace: "pre-wrap", overflowWrap: "anywhere", textAlign: "left" }}>
                    {column}
                  </code>
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}

      {renderPartySection("写方", writers, "写", "is-writer")}
      {renderPartySection("读方", readers, "读", "is-reader")}

      {hasRiskFacts && (
        <section className="contract-section data-dossier-section" aria-label="共写与隐式事实">
          <h4 className="contract-section-title">共写与隐式事实</h4>
          {table.is_shared_write && (
            <p className="contract-fact">
              多域共写：被 {table.writer_groups.length} 个顶层分组同时写入
              {table.writer_groups.length > 0 ? `（${table.writer_groups.join("、")}）` : ""}。
            </p>
          )}
          {table.is_implicit && (
            <div style={{ display: "flex", flexDirection: "column", gap: 4, minWidth: 0 }}>
              <p className="contract-fact">
                隐式表：源码里有真实读写操作，但仓库中未扫描到 DDL 或 ORM 表定义。
              </p>
              {table.file && (
                <button
                  type="button"
                  className="contract-link"
                  title={`定位首次读写/物化位置 ${table.file}:${table.line}`}
                  onClick={() => openSite(table.file, table.line, tableInspector)}
                >{`读写位置 ${shortPath(table.file, 30)}:${table.line}`}</button>
              )}
            </div>
          )}
        </section>
      )}

      {foreignKeys.length > 0 && (
        <section className="contract-section data-dossier-section" aria-label="外键邻接">
          <h4 className="contract-section-title">
            外键邻接<span className="contract-section-count tabular">{foreignKeys.length}</span>
          </h4>
          <ul className="contract-callers">
            {foreignKeys.map((item, index) => {
              const edgeFile = item.edge.file;
              const neighborInspector: InspectorNode = item.neighbor
                ? inspectorFromTable(item.neighbor)
                : {
                  id: item.neighborId,
                  label: item.neighborLabel,
                  kind: "db_table",
                  file: item.edge.file ?? table.file,
                  line: item.edge.line || table.line,
                  end_line: item.edge.line || table.line,
                };
              return (
                <li key={`${item.direction}:${item.neighborId}:${index}`}>
                  <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0 }}>
                    <span style={{ flex: "none", color: "var(--text-muted)", fontSize: 12 }}>
                      {item.direction === "out" ? "指向" : "被引用"}
                    </span>
                    <button
                      type="button"
                      className="contract-link"
                      data-neighbor-table={item.neighborId}
                      title={`查看 ${item.neighborLabel} 档案与证据`}
                      onClick={() => {
                        if (item.neighbor && onRecipe) {
                          onRecipe({ ...recipe, dataFocusTable: item.neighbor.id });
                        }
                        onNode(neighborInspector);
                      }}
                      style={{ flex: "1 1 auto", minWidth: 0, fontWeight: 600 }}
                    >{item.neighborLabel}</button>
                    {edgeFile && (
                      <button
                        type="button"
                        className="contract-link tabular"
                        title={`查看外键定义 ${edgeFile}:${item.edge.line}`}
                        onClick={() => openSite(edgeFile, item.edge.line, neighborInspector)}
                        style={{ flex: "none", color: "var(--text-muted)" }}
                      >{item.edge.line ? `:${item.edge.line}` : "源码"}</button>
                    )}
                  </div>
                </li>
              );
            })}
          </ul>
        </section>
      )}
    </div>
  );
}
