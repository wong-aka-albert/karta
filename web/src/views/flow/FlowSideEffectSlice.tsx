/**
 * 形态 4：精简副作用切片。
 *
 * 本文件包含:
 * - [`FlowSideEffectSlice`] —只保留「直接变更状态」与「控制变更/终态的守卫」的 CDG 反向切片：
 *   左列按资源聚合的读写状态，右列是决定这些写入是否发生的守卫与终态；
 * - 事务逃逸、回滚抵消与 `IrreversibleConsistencyRisk` 在这一屏必须一眼可见。
 *
 * 约束:
 * - 只读 `side_effect_slice`，不在前端重算切片（切片语义属于 core）；
 * - 资源按 `kind:resource` 去重排序，同一份载荷两次渲染顺序一致；
 * - 空切片给出诚实空态：没有任何副作用是重要结论，不是「还没加载」。
 */

import { useMemo } from "react";
import type { BusinessFlowEdge, BusinessFlowNode, FlowEffect } from "../../api/types";
import type { InspectorNode } from "../../shared/ui";
import {
  effectKindLabel,
  effectSignatureText,
  effectTone,
  httpStatusClass,
  inspectorFromFlowNode,
  irreversibleEffects,
} from "../../shared/flowShared";

interface ResourceRow {
  key: string;
  kind: string;
  resource: string;
  effects: FlowEffect[];
  nodes: string[];
  representative: FlowEffect;
}

function resourceRows(nodes: readonly BusinessFlowNode[]): ResourceRow[] {
  const grouped = new Map<string, ResourceRow>();
  for (const node of nodes) {
    for (const effect of node.effects) {
      const key = `${effect.kind}:${effect.resource}`;
      const existing = grouped.get(key);
      if (existing) {
        existing.effects.push(effect);
        if (!existing.nodes.includes(node.label)) existing.nodes.push(node.label);
        continue;
      }
      grouped.set(key, {
        key,
        kind: effect.kind,
        resource: effect.resource,
        effects: [effect],
        nodes: [node.label],
        representative: effect,
      });
    }
  }
  return [...grouped.values()].sort((left, right) => (
    left.kind.localeCompare(right.kind) || left.resource.localeCompare(right.resource)
  ));
}

interface Props {
  nodes: readonly BusinessFlowNode[];
  edges: readonly BusinessFlowEdge[];
  onNode(node: InspectorNode): void;
}

export function FlowSideEffectSlice({ nodes, edges, onNode }: Props) {
  const rows = useMemo(() => resourceRows(nodes), [nodes]);
  const guards = useMemo(
    () => nodes.filter((node) => node.predicate !== null || node.http_status !== null),
    [nodes],
  );
  const effectsByNode = useMemo(
    () => new Map(nodes.map((node) => [node.id, node.effects])),
    [nodes],
  );
  const risks = useMemo(
    () => nodes.flatMap((node) => irreversibleEffects(node.effects).map((effect) => ({ node, effect }))),
    [nodes],
  );

  if (nodes.length === 0) {
    return (
      <div className="flow-side-effects empty">
        <div className="flow-mode-head">
          <strong>副作用切片</strong>
          <span className="tabular">0 条状态变更</span>
        </div>
        <div className="empty-state">
          这条入口在 CDG 反向切片里没有任何状态变更：纯读路径或摘要降级模式（需要 Native Bridge 才能看到事务与回滚）。
        </div>
      </div>
    );
  }

  return (
    <div className="flow-side-effects">
      <div className="flow-mode-head">
        <strong>副作用切片</strong>
        <span className="tabular">{rows.length} 个资源 · {nodes.length} 个关键节点 · {edges.length} 条依赖</span>
        <span className="flow-mode-hint">只保留直接变更状态与决定变更的守卫（CDG 反向切片）</span>
      </div>
      {risks.length > 0 && (
        <div className="side-effect-risks">
          {risks.map(({ node, effect }) => (
            <button
              key={`${node.id}:${effect.kind}:${effect.resource}`}
              type="button"
              className="side-effect-risk"
              title={`${node.file}:${node.line}`}
              onClick={() => onNode(inspectorFromFlowNode(node))}
            >
              ⚠ {effect.resource} · {effect.consistency_risk ?? "回滚后仍已提交"}
            </button>
          ))}
        </div>
      )}
      <div className="side-effect-columns">
        <section className="side-effect-resources">
          <div className="section-title tabular">状态变更资源</div>
          {rows.length === 0 && (
            <div className="empty-state">切片内没有直接的资源写入或状态变更（右侧仅展示影响终态的关键守卫）。</div>
          )}
          {rows.map((row) => {
            const tone = effectTone(row.representative);
            const statuses = [...new Set(row.effects.map((effect) => effect.status))].sort();
            return (
              <div key={row.key} className={`side-effect-row tone-${tone}`}>
                <span className="side-effect-kind">{effectKindLabel(row.kind)}</span>
                <strong>{row.resource}</strong>
                <span className="side-effect-status tabular">{statuses.join(" / ")}</span>
                <small title={row.nodes.join(", ")}>{row.nodes.slice(0, 3).join(" · ")}</small>
                <span className="side-effect-raw">{effectSignatureText(row.representative)}</span>
              </div>
            );
          })}
        </section>
        <section className="side-effect-guards">
          <div className="section-title tabular">决定变更的守卫 / 终态</div>
          {guards.length === 0 && <div className="empty-state">切片里没有守卫：所有副作用都在必经路径上。</div>}
          {guards.map((node) => (
            <button
              key={node.id}
              type="button"
              className="side-effect-node"
              title={`${node.file}:${node.line}`}
              onClick={() => onNode(inspectorFromFlowNode(node))}
            >
              <span className="side-effect-lane">{node.lane}</span>
              <strong>{node.label}</strong>
              {node.predicate !== null && <span className="side-effect-predicate">◇ {node.predicate}</span>}
              {node.http_status !== null && (
                <span className={`side-effect-http tabular ${httpStatusClass(node.http_status)}`}>{node.http_status}</span>
              )}
              <span className="side-effect-count tabular">
                {(effectsByNode.get(node.id) ?? []).length} 项变更
              </span>
            </button>
          ))}
        </section>
      </div>
      <div className="side-effect-edges">
        <div className="section-title tabular">切片内依赖</div>
        <div className="side-effect-edge-list">
          {edges.map((edge, index) => (
            <span key={`${edge.src}->${edge.dst}:${index}`} className="side-effect-edge">
              {edge.src} → {edge.dst}
              {edge.label !== null && <em>{edge.label}</em>}
            </span>
          ))}
        </div>
      </div>
    </div>
  );
}
