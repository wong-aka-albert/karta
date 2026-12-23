/**
 * 异步事件右栏「通道档案」`ChannelDossierPanel`。
 *
 * - 展示 Broker、完整 Topic，以及真实相连的**全部**发布方与消费方（含 `file:line`）；
 * - 点击参与方节点调用 `onNode`，点击 `file:line` 位置调用 `onSource`；
 * - 真实 consumer 提供「展开执行流 →」：`onRecipe({ ...recipe, view: "flow", focus: consumer.id })`；
 * - 空节不占位：发布方 / 消费方集合为空时不渲染对应小节或占位盒。
 *
 * 组件无 Hooks，输入全部来自 props，不额外请求数据、不猜参与方。
 */

import type { EventPartyNode, EventsView } from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import type { InspectorNode } from "../../shared/ui";
import {
  BROKER_LABELS,
  HEALTH_LABELS,
  inspectorFromChannel,
  inspectorFromParty,
} from "../../shared/eventsShared";
import { eventChannelParties, findEventChannel, sliceEventsBySearch } from "./eventsProjection";

export interface ChannelDossierPanelProps {
  view: EventsView | null;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onSource?(file: string, line: number): void;
}

function healthTone(health: EventsView["channels"][number]["health"]): string {
  if (health === "connected") return "tone-good";
  if (health === "unconsumed") return "tone-danger";
  return "tone-neutral";
}

export function ChannelDossierPanel({
  view,
  recipe,
  onRecipe,
  onNode,
  onSource,
}: ChannelDossierPanelProps) {
  const channel = view
    ? (findEventChannel(view, recipe.eventChannel)
      ?? (!recipe.eventChannel ? sliceEventsBySearch(view, recipe.eventsSearch).channels[0] ?? null : null))
    : null;

  if (!view || !channel) {
    return (
      <div className="contract-dossier-empty channel-dossier-empty">
        {view && recipe.eventChannel
          ? "所选通道不在当前事件投影中。"
          : "在左侧目录或画布中选择一个事件通道查看通道档案。"}
      </div>
    );
  }

  const { publishers, consumers } = eventChannelParties(view, channel.id);

  const openPartySource = (party: EventPartyNode): void => {
    if (onSource) onSource(party.file, party.line);
    else onNode(inspectorFromParty(party));
  };

  const renderPartyList = (parties: readonly EventPartyNode[], isConsumer: boolean) => (
    <ul style={{ listStyle: "none", margin: 0, padding: 0, display: "flex", flexDirection: "column", gap: 6, minWidth: 0 }}>
      {parties.map((party) => (
        <li
          key={`${party.side}:${party.id}`}
          style={{ display: "flex", flexWrap: "wrap", alignItems: "baseline", gap: "4px 10px", minWidth: 0 }}
        >
          <button
            type="button"
            className="contract-link"
            title={`查看节点证据：${party.label}`}
            onClick={() => onNode(inspectorFromParty(party))}
            style={{ fontWeight: 600, fontSize: 12 }}
          >{party.label}</button>
          <button
            type="button"
            className="contract-link"
            title={`查看源码：${party.file}:${party.line}`}
            onClick={() => openPartySource(party)}
            style={{ color: "var(--text-secondary)" }}
          >{party.file}:{party.line}</button>
          {isConsumer && (
            <button
              type="button"
              className="contract-expand-flow"
              onClick={() => onRecipe({ ...recipe, view: "flow", focus: party.id })}
            >展开执行流 →</button>
          )}
        </li>
      ))}
    </ul>
  );

  return (
    <article className="contract-dossier channel-dossier" data-channel-id={channel.id}>
      <div className="contract-detail-head">
        <div className="contract-dossier-meta">
          <span className="event-broker">{BROKER_LABELS[channel.broker]}</span>
          <span className={`contract-health-tag ${healthTone(channel.health)}`}>{HEALTH_LABELS[channel.health]}</span>
        </div>
        <div className="contract-dossier-title">
          <button
            type="button"
            onClick={() => onNode(inspectorFromChannel(channel))}
            title={`${channel.topic}（点击查看通道节点证据）`}
            style={{
              flex: "1 1 0", minWidth: 0, border: 0, background: "transparent", padding: 0,
              textAlign: "left", cursor: "pointer", display: "block",
            }}
          >
            <code style={{ display: "block", wordBreak: "break-word", overflowWrap: "anywhere", color: "var(--text-primary)", fontFamily: "var(--mono)", fontSize: 13, fontWeight: 600, lineHeight: 1.4 }}>{channel.topic}</code>
          </button>
        </div>
        {channel.file && (
          <button
            type="button"
            className="contract-link"
            title="查看通道定义源码"
            onClick={() => {
              if (onSource) onSource(channel.file, channel.line);
              else onNode(inspectorFromChannel(channel));
            }}
          >{channel.file}:{channel.line}</button>
        )}
      </div>

      <section className="contract-section" aria-label="Broker">
        <h3 className="contract-section-title">Broker</h3>
        <p className="contract-fact">{BROKER_LABELS[channel.broker]}</p>
      </section>

      {publishers.length > 0 && (
        <section className="contract-section" aria-label="发布方">
          <h3 className="contract-section-title">
            发布方 <span className="contract-section-count tabular">{publishers.length}</span>
          </h3>
          {renderPartyList(publishers, false)}
        </section>
      )}

      {consumers.length > 0 && (
        <section className="contract-section" aria-label="消费方">
          <h3 className="contract-section-title">
            消费方 <span className="contract-section-count tabular">{consumers.length}</span>
          </h3>
          {renderPartyList(consumers, true)}
        </section>
      )}
    </article>
  );
}
