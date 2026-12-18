/**
 * Outcome Matrix：ICFG 可达终态矩阵（横泳道画布底部的联动面板）。
 *
 * 本文件包含:
 * - [`OutcomeMatrixPanel`] —按状态码排序的终态表格：守卫 DNF、早退锚点、副作用签名、
 *   读写差异；悬停只做预览、点击才锁定（[`outcomeRowState`] 是两者唯一的判定口径）；
 * - [`effectText`]/[`outcomeRowState`] —副作用与行状态的展示口径。
 *
 * 约束:
 * - **锁定与悬停是两个独立状态**：悬停预览会在移开鼠标后自动消失，点击锁定不会被
 *   悬停打断（旧实现共用一个 `activeId`，点行时正好被 `onMouseEnter` 置位，
 *   于是「点击」永远变成「取消高亮」）；
 * - 行高亮只做「选中/悬停」一件事，不改任何数据，也不重排矩阵；
 * - 终态顺序来自 [`sortedOutcomes`]（状态码升序 + 标签），同一份载荷两次渲染完全一致；
 * - 空矩阵要给出诚实空态（没有可达终态 ≠ 没有副作用），不渲染空表格骨架。
 */

import type { FlowEffect, OutcomeRow } from "../../api/types";
import {
  effectKindLabel,
  effectTone,
  guardText,
  httpStatusClass,
  irreversibleEffects,
  sortedOutcomes,
} from "../../shared/flowShared";

function effectText(effect: FlowEffect): string {
  const status = effect.status === "rolled_back"
    ? "回滚"
    : effect.status === "pending"
      ? "待定"
      : "提交";
  return `${effectKindLabel(effect.kind)} ${effect.resource}（${status}）`;
}

/** 一行的视觉状态：`active` 是点击锁定，`preview` 是悬停预览（同一行优先算 active）。 */
export function outcomeRowState(
  rowId: string,
  lockedId: string | null,
  hoveredId: string | null,
): "active" | "preview" | null {
  if (rowId === lockedId) return "active";
  if (rowId === hoveredId) return "preview";
  return null;
}

interface Props {
  outcomes: readonly OutcomeRow[];
  /** 点击锁定的行 id；null 表示没有锁定。 */
  lockedId: string | null;
  /** 悬停预览的行 id；null 表示没有悬停。 */
  hoveredId: string | null;
  /** 点击行：锁定该行，再次点击同一行取消锁定。 */
  onLock(id: string | null): void;
  /** 悬停预览：只换画布高亮，不改变锁定。 */
  onHover(id: string | null): void;
}

export function OutcomeMatrixPanel({ outcomes, lockedId, hoveredId, onLock, onHover }: Props) {
  const rows = sortedOutcomes(outcomes);
  if (rows.length === 0) {
    return (
      <section className="outcome-matrix empty" aria-label="Outcome Matrix">
        <div className="outcome-matrix-head">
          <strong>Outcome Matrix</strong>
          <span className="tabular">0 条终态</span>
        </div>
        <div className="empty-state">
          当前口径没有推导出可达终态：摘要降级模式下需要 Native Bridge 或预构 ICFG 快照才能得到分支与终态。
        </div>
      </section>
    );
  }
  const highlighted = lockedId ?? hoveredId;
  return (
    <section className="outcome-matrix" aria-label="Outcome Matrix">
      <div className="outcome-matrix-head">
        <strong>Outcome Matrix</strong>
        <span className="tabular">{rows.length} 条终态</span>
        <span className="outcome-matrix-hint">悬停预览路径 · 点击锁定/解锁高亮</span>
        {highlighted !== null && (
          <button
            type="button"
            className="outcome-clear"
            onClick={() => {
              onLock(null);
              onHover(null);
            }}
          >清除高亮</button>
        )}
      </div>
      <div className="outcome-matrix-scroll">
        <table>
          <thead>
            <tr>
              <th scope="col">状态</th>
              <th scope="col">终态</th>
              <th scope="col">守卫（DNF）</th>
              <th scope="col">早退锚点</th>
              <th scope="col">副作用</th>
              <th scope="col">读 / 写</th>
              <th scope="col">与其它终态的差异</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((row) => {
              const state = outcomeRowState(row.id, lockedId, hoveredId);
              const risks = irreversibleEffects(row.effects);
              const guards = guardText(row.guards);
              return (
                <tr
                  key={row.id}
                  className={[
                    "outcome-row",
                    state === "active" ? "active" : "",
                    state === "preview" ? "preview" : "",
                    row.is_early_exit ? "early-exit" : "",
                  ].filter(Boolean).join(" ")}
                  tabIndex={0}
                  aria-selected={state === "active"}
                  title={row.effect_signature === "" ? "无副作用" : row.effect_signature}
                  onMouseEnter={() => onHover(row.id)}
                  onMouseLeave={() => onHover(null)}
                  onFocus={() => onHover(row.id)}
                  onBlur={() => onHover(null)}
                  onClick={() => onLock(lockedId === row.id ? null : row.id)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter" || event.key === " ") {
                      event.preventDefault();
                      onLock(lockedId === row.id ? null : row.id);
                    }
                  }}
                >
                  <td>
                    <span className={`outcome-status ${httpStatusClass(row.http_status)} tabular`}>{row.http_status}</span>
                  </td>
                  <td>
                    <span className="outcome-label">{row.outcome_label}</span>
                    {row.is_early_exit && <span className="outcome-badge">早退</span>}
                  </td>
                  <td className="outcome-guards">
                    <div className="outcome-guards-text" title={guards}>{guards}</div>
                  </td>
                  <td className="outcome-anchor">
                    {row.early_exit_anchor
                      ? `${row.early_exit_anchor.label} · ${row.early_exit_anchor.hops} 跳`
                      : "—"}
                  </td>
                  <td className="outcome-effects">
                    <div className="outcome-effects-list">
                      {row.effects.length === 0 && <span className="muted">无副作用</span>}
                      {row.effects.map((effect, index) => (
                        <span
                          key={`${effect.kind}:${effect.resource}:${index}`}
                          className={`outcome-effect tone-${effectTone(effect)}`}
                          title={effect.consistency_risk ?? `${effect.resource} · ${effect.modality} · ${effect.status}`}
                        >{effectText(effect)}</span>
                      ))}
                      {risks.length > 0 && (
                        <span className="outcome-risk">⚠ 一致性风险</span>
                      )}
                    </div>
                  </td>
                  <td className="outcome-rw tabular">
                    <div className="outcome-rw-pair">
                      <span className="rw-read">读 {row.reads.length}</span>
                      <span className="rw-write">写 {row.writes.length}</span>
                    </div>
                  </td>
                  <td className="outcome-diff">
                    <div className="outcome-diff-list">
                      {row.differences.length === 0
                        ? "—"
                        : row.differences.map((line) => <span key={line}>{line}</span>)}
                    </div>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </section>
  );
}
