/**
 * 形态 2：纵向时序图。
 *
 * 本文件包含:
 * - [`FlowSequence`] —基于 `sequence_events` 的参与者生命线、`pre`/`post`/`action`/`teardown`
 *   洋葱序标注、事务 `BEGIN..COMMIT/ROLLBACK` 锁窗口与副作用徽章;
 * - [`sequencePhaseLabel`] —四个阶段的中文口径。
 *
 * 约束:
 * - 行/列几何完全确定性（[`sequenceRowY`]/[`sequenceLaneX`]）：同一份事件流两次绘制一致，
 *   行号后缀与「已展开」标记各占独立空间，不会互相压字；
 * - 点击任意事件把真实 `file:line` 证据交给右栏（不给没有位置的假链接）；
 * - 事务窗口只按 `tx_begin`/`tx_end` 的**事件序**成区间，不猜语义。
 */

import { useMemo, useState } from "react";
import type { PathEdge, SequenceEvent } from "../../api/types";
import { shortPath } from "../../shared/ui";
import {
  SEQUENCE_LANE_WIDTH,
  SEQUENCE_ROW_HEIGHT,
  SEQUENCE_SELF_LOOP_HEIGHT,
  effectTone,
  firstExpansionIndex,
  formatStepMainLabel,
  laneLabel,
  sequenceEventLink,
  sequenceLaneX,
  sequenceParticipants,
  sequenceRowY,
  sequenceSelfSourceY,
  sequenceTxWindowBounds,
  sequenceWidth,
  transactionWindows,
} from "../../shared/flowShared";

function sequencePhaseLabel(phase: SequenceEvent["phase"]): string {
  switch (phase) {
    case "pre":
      return "前置";
    case "post":
      return "后置";
    case "action":
      return "动作";
    case "teardown":
      return "清理";
  }
}

interface Props {
  events: readonly SequenceEvent[];
  onEdge(title: string, links: PathEdge[]): void;
}

export function FlowSequence({ events, onEdge }: Props) {
  const [active, setActive] = useState<number | null>(null);
  const participants = useMemo(() => sequenceParticipants(events), [events]);
  const participantIndex = useMemo(
    () => new Map(participants.map((participant, index) => [participant.id, index])),
    [participants],
  );
  const firstExpand = useMemo(() => firstExpansionIndex(events), [events]);
  const windows = useMemo(() => transactionWindows(events), [events]);
  const width = sequenceWidth(participants.length);
  const height = Math.max(120, events.length * SEQUENCE_ROW_HEIGHT + 60);
  const activeEvent = active === null ? null : events.find((event) => event.index === active) ?? null;

  return (
    <div className="flow-sequence">
      <div className="sequence-scroll">
        <div className="sequence-inner" style={{ width }}>
        <div className="sequence-lane-headers">
          {participants.map((participant, index) => (
            <section
              key={participant.id}
              className={activeEvent && (activeEvent.src === participant.id || activeEvent.dst === participant.id)
                ? "active"
                : ""}
              style={{ left: sequenceLaneX(index) - SEQUENCE_LANE_WIDTH / 2, width: SEQUENCE_LANE_WIDTH }}
            >
              <div>
                <strong title={participant.id}>{participant.label}</strong>
                <span className="tabular">#{participant.firstIndex}</span>
              </div>
              <small title={participant.id}>{shortPath(participant.id, 34)}</small>
            </section>
          ))}
        </div>
        <svg
          className="sequence-svg"
          width={width}
          height={height}
          viewBox={`0 0 ${width} ${height}`}
          role="img"
          aria-label="业务流程时序"
        >
          {windows.map((window) => {
            // 首行事务的 `rowY(0) - 30` 是负数：夹到 0 才不会被 SVG `viewBox` 顶边裁掉。
            const { top, bottom } = sequenceTxWindowBounds(window);
            return (
              <g key={`tx-${window.startIndex}`} className="sequence-tx-window">
                <rect x={0} y={top} width={width} height={Math.max(0, bottom - top)} />
                <text x={8} y={top + 14}>事务窗口 BEGIN … {window.endIndex > window.startIndex ? "COMMIT/ROLLBACK" : "未结束"}</text>
              </g>
            );
          })}
          {participants.map((participant, index) => {
            const x = sequenceLaneX(index);
            const highlighted = activeEvent && (activeEvent.src === participant.id || activeEvent.dst === participant.id);
            return (
              <g key={participant.id} className={highlighted ? "sequence-lifeline active" : "sequence-lifeline"}>
                <line x1={x} y1={0} x2={x} y2={height} />
                <circle cx={x} cy={0} r={4} />
              </g>
            );
          })}
          {events.map((event, rowIndex) => {
            const srcIndex = participantIndex.get(event.src);
            const dstIndex = participantIndex.get(event.dst);
            if (srcIndex === undefined || dstIndex === undefined) return null;
            const x1 = sequenceLaneX(srcIndex);
            const x2 = sequenceLaneX(dstIndex);
            const y = sequenceRowY(rowIndex);
            const sameColumn = x1 === x2;
            const direction = x2 >= x1 ? 1 : -1;
            const shaftX = sameColumn ? x2 + 10 : x2 - direction * 10;
            const loopY = y + SEQUENCE_SELF_LOOP_HEIGHT;
            const expandedAt = firstExpand.get(event.dst);
            const badge = expandedAt !== undefined && expandedAt < event.index
              ? `↗ 已于 #${expandedAt} 展开`
              : event.tx_begin
                ? "⟐ 事务开始"
                : event.tx_end
                  ? "⟐ 事务结束"
                  : null;
            const mainText = formatStepMainLabel(event.index, event.label, event.line, sameColumn ? 30 : 46);
            const classes = [
              "sequence-step",
              `phase-${event.phase}`,
              `lane-${event.lane}`,
              sameColumn ? "same-lane" : "cross-lane",
              active === event.index ? "active" : "",
            ].filter(Boolean).join(" ");
            return (
              <g
                key={event.index}
                className={classes}
                role="button"
                tabIndex={0}
                aria-label={`#${event.index} ${sequencePhaseLabel(event.phase)} ${event.src} → ${event.dst} · ${event.label}`}
                onMouseEnter={() => setActive(event.index)}
                onMouseLeave={() => setActive(null)}
                onClick={() => onEdge(
                  `时序 #${event.index} · ${event.src} → ${event.dst}`,
                  [sequenceEventLink(event)],
                )}
                onKeyDown={(keyboard) => {
                  if (keyboard.key === "Enter" || keyboard.key === " ") {
                    keyboard.preventDefault();
                    onEdge(
                      `时序 #${event.index} · ${event.src} → ${event.dst}`,
                      [sequenceEventLink(event)],
                    );
                  }
                }}
              >
                <title>{`#${event.index} · ${sequencePhaseLabel(event.phase)} · ${event.file}:${event.line}`}</title>
                <rect className="sequence-hit" x={0} y={y - 26} width={width} height={SEQUENCE_ROW_HEIGHT - 4} />
                <text className="sequence-order tabular" x={4} y={y + 4}>{event.index}</text>
                <text className="sequence-phase" x={28} y={y + 4}>{sequencePhaseLabel(event.phase)}</text>
                <circle className="sequence-call-origin" cx={x1} cy={y} r={2.5} />
                {sameColumn ? (
                  <path className="sequence-call-line" d={`M ${x1},${y} h 40 V ${loopY} H ${shaftX}`} />
                ) : (
                  <line className="sequence-call-line" x1={x1} y1={y} x2={shaftX} y2={y} />
                )}
                <polygon
                  className="sequence-arrow"
                  points={sameColumn
                    ? `${x2},${loopY} ${x2 + 10},${loopY - 4.5} ${x2 + 10},${loopY + 4.5}`
                    : `${x2},${y} ${x2 - direction * 10},${y - 4.5} ${x2 - direction * 10},${y + 4.5}`}
                />
                <text
                  className="sequence-label"
                  x={sameColumn ? x1 + 8 : (x1 + x2) / 2}
                  y={y - 10}
                  textAnchor={sameColumn ? "start" : "middle"}
                >{mainText}</text>
                {event.effects.length > 0 && !sameColumn && (
                  <g className="sequence-effects">
                    {event.effects.slice(0, 3).map((effect, index) => (
                      <circle
                        key={`${effect.kind}:${effect.resource}:${index}`}
                        className={`sequence-effect tone-${effectTone(effect)}`}
                        cx={(x1 + x2) / 2 - 8 + index * 10}
                        cy={y + 8}
                        r={3}
                      >
                        <title>{`${effect.kind} ${effect.resource}`}</title>
                      </circle>
                    ))}
                  </g>
                )}
                {badge !== null && (
                  <text
                    className="sequence-source"
                    x={sameColumn ? x1 + 8 : (x1 + x2) / 2}
                    y={sameColumn ? sequenceSelfSourceY(rowIndex) : y + 22}
                    textAnchor={sameColumn ? "start" : "middle"}
                  >{badge}</text>
                )}
              </g>
            );
          })}
          {events.length === 0 && (
            <text className="sequence-empty" x={width / 2} y={48} textAnchor="middle">
              当前入口没有派生出的时序事件（摘要降级模式只有管道与副作用摘要）。
            </text>
          )}
        </svg>
      </div>
      </div>
      <div className="sequence-lane-legend">
        {["pre", "action", "post", "teardown"].map((phase) => (
          <span key={phase} className={`phase-chip phase-${phase}`}>{sequencePhaseLabel(phase as SequenceEvent["phase"])}</span>
        ))}
        <span className="muted">生命线条数 = 参与者；事务窗口按事件序成区间</span>
      </div>
      {activeEvent && (
        <div className="sequence-active-hint">
          <strong>#{activeEvent.index}</strong> {laneLabel(activeEvent.lane)} · {activeEvent.file}:{activeEvent.line}
        </div>
      )}
    </div>
  );
}
