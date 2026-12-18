/**
 * 形态 3：折叠决策路径树。
 *
 * 本文件包含:
 * - [`FlowDecisionTree`] —键盘可导览的多级折叠决策树：方向键上下移动、左右折叠/展开、
 *   Enter 打开节点证据；每一行右侧是副作用与终态状态码标签列;
 * - [`DecisionRow`] —单行渲染（守卫、副作用、汇合点引用）。
 *
 * 约束:
 * - 折叠结构**不复制**后续子图：收敛用 `converges_to` 引用（前端只展示引用，不再展开）；
 * - 扁平序来自 `visibleDecisionRows`：折叠子树不占 Tab，也不会跳到看不见的节点；
 * - 空树给出诚实空态，不渲染只有根的空壳。
 */

import { useMemo, useState } from "react";
import type { DecisionTreeNode } from "../../api/types";
import {
  decisionTreeCount,
  decisionTreeDepth,
  effectKindLabel,
  effectTone,
  expandedDecisionIds,
  httpStatusClass,
  irreversibleEffects,
  visibleDecisionRows,
} from "../../shared/flowShared";

interface Props {
  tree: readonly DecisionTreeNode[];
  onSelect(node: DecisionTreeNode): void;
}

export function FlowDecisionTree({ tree, onSelect }: Props) {
  /**
   * 状态是「被折叠的 id」，不是「被展开的 id」。
   *
   * 存展开集合时，`useState` 初始值只算一次：切换入口后新树的所有 id 都不在旧集合里，
   * 决策树会整体塌成只剩根节点。折叠集合天然默认全展开，换树后不会误折叠
   * （外层 `<FlowDecisionTree key={入口}>` 仍会让折叠与光标彻底重置）。
   */
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(() => new Set<string>());
  const [cursor, setCursor] = useState(0);
  const expanded = useMemo(() => expandedDecisionIds(tree, collapsed), [tree, collapsed]);
  const rows = useMemo(() => visibleDecisionRows(tree, expanded), [tree, expanded]);
  const total = useMemo(() => decisionTreeCount(tree), [tree]);
  const depth = useMemo(() => decisionTreeDepth(tree), [tree]);

  if (tree.length === 0) {
    return (
      <div className="flow-decision-tree empty">
        <div className="flow-mode-head">
          <strong>决策路径树</strong>
          <span className="tabular">0 个分支</span>
        </div>
        <div className="empty-state">当前口径没有推导出决策分支（摘要降级模式需要 Native Bridge 或预构 ICFG 快照）。</div>
      </div>
    );
  }

  const toggle = (id: string): void => {
    setCollapsed((previous) => {
      const next = new Set(previous);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const activeRow = rows[Math.min(cursor, rows.length - 1)];

  return (
    <div className="flow-decision-tree">
      <div className="flow-mode-head">
        <strong>决策路径树</strong>
        <span className="tabular">{total} 个节点 · 最深 {depth} 层</span>
        <span className="flow-mode-hint">↑↓ 移动 · ←→ 折叠/展开 · Enter 打开证据</span>
      </div>
      <div
        className="decision-rows"
        role="tree"
        aria-label="业务流程决策树"
        tabIndex={0}
        onKeyDown={(event) => {
          if (rows.length === 0) return;
          if (event.key === "ArrowDown") {
            event.preventDefault();
            setCursor((value) => Math.min(rows.length - 1, value + 1));
            return;
          }
          if (event.key === "ArrowUp") {
            event.preventDefault();
            setCursor((value) => Math.max(0, value - 1));
            return;
          }
          if (!activeRow) return;
          if (event.key === "ArrowRight") {
            event.preventDefault();
            if (activeRow.node.children.length > 0 && !expanded.has(activeRow.node.id)) toggle(activeRow.node.id);
            return;
          }
          if (event.key === "ArrowLeft") {
            event.preventDefault();
            if (expanded.has(activeRow.node.id)) toggle(activeRow.node.id);
            return;
          }
          if (event.key === "Enter") {
            event.preventDefault();
            onSelect(activeRow.node);
          }
        }}
      >
        {rows.map((row, index) => {
          const node = row.node;
          const collapsible = node.children.length > 0;
          const open = expanded.has(node.id);
          const risks = irreversibleEffects(node.effects);
          const classes = [
            "decision-row",
            `kind-${node.kind}`,
            httpStatusClass(node.http_status),
            index === cursor ? "cursor" : "",
            node.http_status !== null && node.http_status >= 400 ? "early-exit" : "",
          ].filter(Boolean).join(" ");
          return (
            <div
              key={node.id}
              className={classes}
              role="treeitem"
              aria-level={row.depth + 1}
              aria-expanded={collapsible ? open : undefined}
              aria-selected={index === cursor}
              title={`${node.label}${node.converges_to ? ` · 汇合于 ${node.converges_to}` : ""}`}
              style={{ paddingLeft: 10 + row.depth * 18 }}
              onMouseEnter={() => setCursor(index)}
              onClick={() => {
                setCursor(index);
                onSelect(node);
              }}
            >
              <button
                type="button"
                className="decision-toggle"
                disabled={!collapsible}
                aria-label={collapsible ? (open ? "折叠" : "展开") : "叶子节点"}
                onClick={(event) => {
                  event.stopPropagation();
                  if (collapsible) toggle(node.id);
                }}
              >{collapsible ? (open ? "▾" : "▸") : "·"}</button>
              <span className="decision-label">{node.label}</span>
              {node.guard !== null && <span className="decision-guard">◇ {node.guard}</span>}
              {node.http_status !== null && (
                <span className={`decision-status tabular ${httpStatusClass(node.http_status)}`}>{node.http_status}</span>
              )}
              {node.converges_to !== null && (
                <span className="decision-converge" title="汇合点引用：不复制后续子图">⟵ {node.converges_to}</span>
              )}
              <span className="decision-effects">
                {node.effects.slice(0, 3).map((effect, effectIndex) => (
                  <span
                    key={`${effect.kind}:${effect.resource}:${effectIndex}`}
                    className={`decision-effect tone-${effectTone(effect)}`}
                  >{effectKindLabel(effect.kind)} {effect.resource}</span>
                ))}
                {risks.length > 0 && <span className="decision-risk">⚠ 一致性风险</span>}
              </span>
            </div>
          );
        })}
      </div>
    </div>
  );
}
