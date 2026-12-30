import type {
  ContractEndpointCard,
  EntryCandidate,
  EventChannelCard,
} from "../api/types";
import type { FlowSignal } from "../state/recipe";

export interface FlowRiskLookup {
  has_write_effect?: boolean;
  has_consistency_risk?: boolean;
}

export function flowQueryIncludes(query: string, ...parts: Array<string | null | undefined>): boolean {
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  return parts.some((part) => (part ?? "").toLowerCase().includes(needle));
}

export function flowEndpointMatchesSignal(
  endpoint: ContractEndpointCard,
  signal: FlowSignal | null,
  risk: FlowRiskLookup | undefined,
): boolean {
  if (signal === null) return true;
  switch (signal) {
    case "dangling":
      return endpoint.health === "dangling_client";
    case "overlap":
      return endpoint.signals.similar_endpoints.length > 0;
    case "read_write":
      return endpoint.signals.read_method_has_write_effect !== null;
    case "consistency_risk":
      return risk?.has_consistency_risk === true;
    default:
      return false;
  }
}

export function flowEndpointMatches(
  endpoint: ContractEndpointCard,
  query: string,
  signal: FlowSignal | null,
  risk: FlowRiskLookup | undefined,
): boolean {
  return flowQueryIncludes(
    query,
    endpoint.label,
    endpoint.path,
    endpoint.method,
    endpoint.handler_signatures.join(" "),
    endpoint.id,
  ) && flowEndpointMatchesSignal(endpoint, signal, risk);
}

export function flowChannelMatches(
  channel: EventChannelCard,
  query: string,
  signal: FlowSignal | null,
): boolean {
  if (!flowQueryIncludes(query, channel.label, channel.topic, channel.broker, channel.file)) return false;
  if (signal === null) return true;
  if (signal === "unconsumed" || signal === "orphan_consumer") return channel.health === signal;
  return false;
}

export function flowTaskMatches(
  task: EntryCandidate,
  query: string,
  signal: FlowSignal | null,
  risk: FlowRiskLookup | undefined,
): boolean {
  if (!flowQueryIncludes(query, task.label, task.file, task.id)) return false;
  if (signal === null) return true;
  if (signal === "consistency_risk") {
    return risk?.has_consistency_risk === true || task.has_consistency_risk === true;
  }
  return false;
}
