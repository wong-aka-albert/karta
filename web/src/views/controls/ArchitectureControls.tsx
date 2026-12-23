import { useState } from "react";
import type { ArchNode, ArchitectureView, Relation, ViewFilters } from "../../api/types";
import {
  BOUNDARY_RELATIONS,
  MANIFEST_RELATIONS,
  SOURCE_RELATIONS,
  type ViewRecipe,
} from "../../state/recipe";
import { relationShortLabel, RELATION_HINTS } from "../../shared/ui";
import { SidebarTreeOutline, type SidebarTreeGroup, type SidebarTreeItem } from "../../components/shell/SidebarTreeOutline";
import { FilterOptions, toggleRelationSelection } from "./FilterOptions";

export interface ArchitectureControlsProps {
  architecture: ArchitectureView | null;
  recipe: ViewRecipe;
  filters: ViewFilters;
  reduce: boolean;
  expandCross: boolean;
  onFilters(filters: ViewFilters): void;
  onReduce(): void;
  onExpandCross(): void;
  onSelect(node: ArchNode): void;
  onToggleExpand(node: ArchNode): void;
}

/** 分层架构自治左栏：物理目录大纲树 + 底部默认折叠的解析降噪。 */
export function ArchitectureControls({
  architecture,
  recipe,
  filters,
  reduce,
  expandCross,
  onFilters,
  onReduce,
  onExpandCross,
  onSelect,
  onToggleExpand,
}: ArchitectureControlsProps) {
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [isolatedOpen, setIsolatedOpen] = useState(true);
  const nodes = architecture?.nodes ?? [];
  const isolated = architecture?.isolated_groups ?? [];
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
      onSelect: () => onSelect(node),
      onToggleFold: () => {
        setCollapsed((previous) => {
          const next = new Set(previous);
          if (next.has(node.id)) next.delete(node.id); else next.add(node.id);
          return next;
        });
      },
      ...(drillable(node) ? {
        onToggleExpand: () => onToggleExpand(node),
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
    title: "当前关系筛选下没有跨组连边的目录，已从主画布收纳",
    open: isolatedOpen,
    onToggle: () => setIsolatedOpen((open) => !open),
    items: isolated.map((node) => ({
      id: `isolated:${node.id}`,
      label: `◇ ${node.label}`,
      count: `${node.file_count} 文件`,
      title: `查看 ${node.label} 的节点详情`,
      onSelect: () => onSelect(node),
    })),
  }] : [];

  const toggleRelation = (relation: Relation) => {
    onFilters({
      ...filters,
      relations: toggleRelationSelection(filters.relations, relation),
    });
  };
  const renderRelationButtons = (relations: readonly Relation[]) => relations.map((relation) => (
    <button
      key={relation}
      type="button"
      className={filters.relations.includes(relation) ? "selected" : ""}
      aria-pressed={filters.relations.includes(relation)}
      onClick={() => toggleRelation(relation)}
      title={RELATION_HINTS[relation]}
    >{relationShortLabel(relation)}</button>
  ));

  return (
    <>
      <section className="sidebar-section sidebar-primary architecture-outline-section" aria-label="物理目录大纲">
        <div className="section-title sidebar-outline-title">物理目录</div>
        <SidebarTreeOutline
          ariaLabel="物理目录大纲"
          items={archItems}
          groups={isolatedGroups}
          empty={roots.length === 0 && isolated.length === 0 ? "架构数据加载后显示目录。" : undefined}
        />
      </section>
      <section className="sidebar-section sidebar-advanced architecture-noise-section" aria-label="解析降噪">
        <details className="advanced-section">
          <summary>解析降噪</summary>
          <div className="advanced-body">
            <FilterOptions
              hideTests={filters.hide_tests}
              onHideTests={(hide_tests) => onFilters({ ...filters, hide_tests })}
              extractedOnly={filters.extracted_only}
              onExtractedOnly={(extracted_only) => onFilters({ ...filters, extracted_only })}
            />
            <label className="toggle-row" title="传递约简（快捷键 T）：隐藏被传递路径覆盖的冗余连线">
              <input type="checkbox" checked={reduce} onChange={onReduce} />传递约简 <kbd>T</kbd>
            </label>
            <label className="toggle-row" title="默认把跨容器关系收敛到分组边界；开启后显示已展开一侧的文件细线">
              <input type="checkbox" checked={expandCross} onChange={onExpandCross} />展开跨容器文件细线
            </label>
            <div className="advanced-relations">
              <span className="advanced-label">关系类型</span>
              <div className="relation-filter" aria-label="源码关系">
                <span className="relation-label">源码</span>
                {renderRelationButtons(SOURCE_RELATIONS)}
              </div>
              <div className="relation-filter" aria-label="清单关系" title="配置文件声明的包级依赖">
                <span className="relation-label">清单</span>
                {renderRelationButtons(MANIFEST_RELATIONS)}
              </div>
              <div className="relation-filter boundary" aria-label="跨边界关系" title="接口调用、表读写、外键与异步事件等跨边界关系">
                <span className="relation-label">跨边界</span>
                {renderRelationButtons(BOUNDARY_RELATIONS)}
              </div>
            </div>
          </div>
        </details>
      </section>
    </>
  );
}
