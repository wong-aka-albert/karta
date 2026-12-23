/**
 * 异步事件一等视图的自治左栏 `EventsControls`。
 *
 * 结构严格对齐 workbench-layout-spec L2.5:
 * 1. 唯一模糊搜索框（Topic / 通道名 / 发布方 / 消费方，纯前端 `eventsSearch`）；
 * 2. 快捷筛选芯片：只渲染真实命中的 Broker 与 `未消费` / `孤立订阅` 状态芯片；
 * 3. 单行通道目录（Broker 标 + Topic + 状态微标），点击写 `eventChannel`；
 * 4. 底部默认折叠「解析选项」：只放 `排除测试` 与 `只看精确连线`。
 *
 * 已移除废案：主题前缀、作用域、limit 数字输入。组件无 Hooks，便于纯函数式测试。
 */

import type { EventChannelHealth, EventsView, ViewFilters } from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import {
  BROKER_LABELS,
  EVENT_BROKER_PILLS,
  HEALTH_LABELS,
  toggleEventValue,
} from "../../shared/eventsShared";
import { channelHealthMark, sliceEventsBySearch } from "./eventsProjection";

export interface EventsControlsProps {
  view: EventsView | null;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  filters?: ViewFilters;
  onFilters?(filters: ViewFilters): void;
}

const EVENT_HEALTH_CHIPS: ReadonlyArray<{
  health: EventChannelHealth;
  label: string;
}> = [
  { health: "unconsumed", label: "未消费" },
  { health: "orphan_consumer", label: "孤立订阅" },
];

/** 解析选项是否偏离默认值（搜索词、Broker/状态芯片不算解析选项改动）。 */
export function eventParseOptionsDirty(
  recipe: Pick<ViewRecipe, "eventsHideTests">,
  filters: Pick<ViewFilters, "extracted_only">,
): boolean {
  return recipe.eventsHideTests !== true || filters.extracted_only;
}

export function EventsControls(props: EventsControlsProps) {
  const { view, recipe, onRecipe, onFilters } = props;
  const filters = props.filters ?? recipe.filters;

  const directoryView = view ? sliceEventsBySearch(view, recipe.eventsSearch) : null;
  const channels = directoryView?.channels ?? [];

  const brokerChips = view
    ? EVENT_BROKER_PILLS.map((broker) => ({
        broker,
        label: BROKER_LABELS[broker],
        count: view.channels.filter((channel) => channel.broker === broker).length,
        active: recipe.eventsBrokers.includes(broker),
      })).filter((chip) => chip.count > 0 || chip.active)
    : [];
  const healthChips = view
    ? EVENT_HEALTH_CHIPS.map((chip) => ({
        ...chip,
        count: view.channels.filter((channel) => channel.health === chip.health).length,
        active: recipe.eventsHealth.includes(chip.health),
      })).filter((chip) => chip.count > 0 || chip.active)
    : [];

  const dirty = eventParseOptionsDirty(recipe, filters);

  const updateExtractedOnly = (extracted_only: boolean): void => {
    const nextFilters = { ...filters, extracted_only };
    if (onFilters) onFilters(nextFilters);
    else onRecipe({ ...recipe, filters: nextFilters });
  };

  const resetParseOptions = (): void => {
    // 单次原子提交，避免外壳分别合并 recipe 与 filters 时互相覆盖。
    onRecipe({
      ...recipe,
      eventsHideTests: true,
      filters: { ...filters, extracted_only: false },
    });
  };

  return (
    <div className="events-controls" data-view="events">
      <section className="sidebar-section" aria-label="事件通道筛选">
        <div className="filter-body">
          <div className="contracts-search">
            <span className="contracts-search-icon" aria-hidden="true">⌕</span>
            <input
              type="text"
              className="contracts-search-input"
              aria-label="搜索事件通道"
              placeholder="搜索 Topic、发布方或消费方"
              value={recipe.eventsSearch}
              onChange={(event) => onRecipe({ ...recipe, eventsSearch: event.target.value })}
            />
            {recipe.eventsSearch && (
              <button
                type="button"
                className="contracts-search-clear"
                aria-label="清除事件搜索"
                title="清除搜索"
                onClick={() => onRecipe({ ...recipe, eventsSearch: "" })}
              >×</button>
            )}
          </div>
          {(brokerChips.length > 0 || healthChips.length > 0) && (
            <div className="contracts-signals" role="group" aria-label="事件快捷筛选">
              {brokerChips.map((chip) => (
                <button
                  key={chip.broker}
                  type="button"
                  className={`contract-signal-chip${chip.active ? " active" : ""}`}
                  aria-pressed={chip.active}
                  data-broker={chip.broker}
                  onClick={() => onRecipe({
                    ...recipe,
                    eventsBrokers: toggleEventValue(recipe.eventsBrokers, chip.broker),
                  })}
                >
                  <span>{chip.label}</span>
                  <span className="contract-signal-count tabular">{chip.count}</span>
                </button>
              ))}
              {healthChips.map((chip) => (
                <button
                  key={chip.health}
                  type="button"
                  className={`contract-signal-chip${chip.active ? " active" : ""}`}
                  aria-pressed={chip.active}
                  data-health={chip.health}
                  onClick={() => onRecipe({
                    ...recipe,
                    eventsHealth: toggleEventValue(recipe.eventsHealth, chip.health),
                  })}
                >
                  <span>{chip.label}</span>
                  <span className="contract-signal-count tabular">{chip.count}</span>
                </button>
              ))}
            </div>
          )}
        </div>
      </section>

      <section className="sidebar-section sidebar-primary" aria-label="事件通道目录">
        <div className="section-title" style={{ display: "flex", justifyContent: "space-between" }}>
          <span>事件通道</span>
          {view && <span className="tabular">{channels.length}</span>}
        </div>
        {!view ? (
          <p className="sidebar-directory-hint">事件通道加载后显示目录。</p>
        ) : channels.length === 0 ? (
          <p className="sidebar-directory-hint">当前搜索或筛选下没有事件通道。</p>
        ) : (
          <div className="contract-tree-rows events-channel-list" style={{ paddingLeft: 0 }}>
            {channels.map((channel) => {
              const selected = recipe.eventChannel === channel.id
                || recipe.eventChannel === channel.topic;
              return (
                <button
                  key={channel.id}
                  type="button"
                  className={`contract-tree-row events-channel-row${selected ? " selected" : ""}`}
                  aria-pressed={selected}
                  aria-current={selected ? "true" : undefined}
                  title={`${BROKER_LABELS[channel.broker]} · ${channel.topic}`}
                  onClick={() => onRecipe({ ...recipe, eventChannel: channel.id })}
                  style={{ display: "flex", flexWrap: "nowrap", whiteSpace: "nowrap" }}
                >
                  <span
                    className="contract-method-tag"
                    style={{ flex: "none", minWidth: 0, fontFamily: "inherit", fontSize: 12 }}
                  >{BROKER_LABELS[channel.broker]}</span>
                  <span className="contract-tree-path">{channel.topic}</span>
                  <span
                    className={`event-health health-${channel.health}`}
                    title={HEALTH_LABELS[channel.health]}
                    aria-hidden="true"
                    style={{ flex: "none", fontSize: 12 }}
                  >{channelHealthMark(channel.health)}</span>
                </button>
              );
            })}
          </div>
        )}
      </section>

      <section className="sidebar-section sidebar-advanced" aria-label="解析选项">
        <details className="advanced-section">
          <summary>解析选项{dirty ? " · 已调整" : ""}</summary>
          <div className="advanced-body">
            <label className="toggle-row" title="排除测试文件产生的发布与订阅">
              <input
                type="checkbox"
                checked={recipe.eventsHideTests}
                onChange={(event) => onRecipe({
                  ...recipe,
                  eventsHideTests: event.target.checked,
                })}
              />排除测试
            </label>
            <label className="toggle-row" title="只保留语法树直接确认的发布订阅关系">
              <input
                type="checkbox"
                checked={filters.extracted_only}
                onChange={(event) => updateExtractedOnly(event.target.checked)}
              />只看精确连线
            </label>
            {dirty && (
              <button
                type="button"
                className="summary-pill sidebar-reset"
                onClick={resetParseOptions}
              >恢复默认</button>
            )}
          </div>
        </details>
      </section>
    </div>
  );
}
