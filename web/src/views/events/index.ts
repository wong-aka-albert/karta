/**
 * 异步事件一等视图（ViewKind = `events`）对外装配出口。
 *
 * App 装配契约：
 * - 中栏 `<EventsView ... onEventsData={setEventsProjection} />`；
 * - 左栏 `<EventsControls view={eventsProjection} recipe={recipe} onRecipe={...} filters={recipe.filters} onFilters={...} />`；
 * - 右栏「通道档案 | 证据与源码」的专有 Tab `<ChannelDossierPanel view={eventsProjection} ... />`。
 */

export { EventsView, type EventsViewProps } from "./EventsView";
export { EventsControls, type EventsControlsProps, eventParseOptionsDirty } from "./EventsControls";
export { ChannelDossierPanel, type ChannelDossierPanelProps } from "./ChannelDossierPanel";
export {
  eventChannelParties,
  findEventChannel,
  projectEventsView,
  sliceEventsByChannel,
  sliceEventsBySearch,
  sliceEventsToChannels,
} from "./eventsProjection";
