import type {
  BusinessFlowView,
  ContractEndpointCard,
  ContractHandlerPorts,
  ContractPort,
  ContractTypeRef,
} from "../api/types";
import {
  contractTypeMentionsLabel,
  parseContractTypeSummary,
  type ContractDigestItem,
} from "./contractDefinition";
import { nodeKindLabel } from "./ui";

/** 单入口共享的结构卡片预算：所有 handler 的入参 / 返回 / 错误合计不超过该值。 */
export const FLOW_STRUCTURE_BUDGET = 64;

export interface PortRow {
  binding: string | null;
  typeText: string;
  dtoId: string | null;
}

export type PortStructureKind = "inputs" | "outputs" | "errors";

export interface PortStructure {
  id: string;
  title: string;
  badge: string;
  kind: PortStructureKind;
  handler: ContractHandlerPorts;
  rows: PortRow[];
}

function portRow(port: ContractPort): PortRow {
  return { binding: port.binding, typeText: port.type_text || port.raw_type, dtoId: port.dto_id };
}

/** 结构卡节点与真实出口的挂接：只有 outputs/errors 有声明且有对应终态时才画。 */
export function portStructuresFor(
  endpoint: ContractEndpointCard,
  flow: BusinessFlowView,
): PortStructure[] {
  const result: PortStructure[] = [];
  const hasNormalExit = flow.icfg_nodes.some((node) => node.kind === "normal_exit");
  // 声明错误既可落在异常出口，也可落在 Rust `?` 等 5xx 提前返回；4xx 业务提前返回不算错误契约出口。
  const hasErrorExit = flow.icfg_nodes.some((node) => (
    node.kind === "exception_exit"
    || (node.kind === "early_exit" && (node.http_status ?? 0) >= 500)
  ));
  for (const [index, handler] of (endpoint.handler_ports ?? []).entries()) {
    const base = `flow-port:${endpoint.id}:${index}`;
    if (handler.inputs.length > 0) {
      result.push({
        id: `${base}:inputs`,
        title: `入参 · ${handler.handler_name}`,
        badge: "声明入参",
        kind: "inputs",
        handler,
        rows: handler.inputs.map(portRow),
      });
    }
    if (handler.outputs.length > 0 && hasNormalExit) {
      result.push({
        id: `${base}:outputs`,
        title: `正常返回 · ${handler.handler_name}`,
        badge: "声明返回",
        kind: "outputs",
        handler,
        rows: handler.outputs.map(portRow),
      });
    }
    if (handler.errors.length > 0 && hasErrorExit) {
      result.push({
        id: `${base}:errors`,
        title: `异常退出 · ${handler.handler_name}`,
        badge: "声明错误",
        kind: "errors",
        handler,
        rows: handler.errors.map(portRow),
      });
    }
    if (result.length >= FLOW_STRUCTURE_BUDGET) break;
  }
  return result.slice(0, FLOW_STRUCTURE_BUDGET);
}

export function referencedTypesById(endpoint: ContractEndpointCard): ReadonlyMap<string, ContractTypeRef> {
  return new Map(endpoint.referenced_types.map((type) => [type.id, type] as const));
}

export interface DtoFieldRow extends ContractDigestItem {
  child: ContractTypeRef | null;
}

export interface DtoFields {
  rows: DtoFieldRow[];
  truncated: boolean;
}

/** 解析真实字段摘要，并把字段类型文本里唯一引用的真实子 DTO 关联为下一跳（不伪造字段）。 */
export function dtoFieldsFor(
  dtoId: string,
  types: ReadonlyMap<string, ContractTypeRef>,
): DtoFields {
  const type = types.get(dtoId);
  if (!type) return { rows: [], truncated: false };
  const parsed = parseContractTypeSummary(type.kind, type.summary);
  const candidates = [...types.values()];
  return {
    truncated: parsed.truncated,
    rows: parsed.items.map((item) => {
      const child = item.detail
        ? candidates.find((candidate) => (
          candidate.id !== dtoId && contractTypeMentionsLabel(item.detail, candidate.label)
        )) ?? null
        : null;
      return { ...item, child };
    }),
  };
}

export function dtoPathKey(path: readonly string[]): string {
  return path.join(">");
}

/** 契约类型的中文种类；Rust 元组结构体（字段为 `0: …`）与具名字段结构体分开标注。 */
export function contractTypeKindLabel(
  type: Pick<ContractTypeRef, "kind" | "summary"> | null | undefined,
): string {
  if (!type) return "";
  if (type.kind === "struct") {
    const fields = parseContractTypeSummary(type.kind, type.summary);
    if (fields.items.length > 0 && fields.items.every((item) => /^\d+$/.test(item.name.trim()))) {
      return "元组结构";
    }
  }
  return nodeKindLabel(type.kind);
}

/** 卡片内逐行契约：基础类型行只展示文本，复合 DTO 行独立可展开。 */
export interface InlineContractRow {
  key: string;
  signature: string;
  typeKind: string | null;
  dtoId: string | null;
  expandable: boolean;
}

export function inlineContractRowsFor(
  structures: readonly PortStructure[],
  types: ReadonlyMap<string, ContractTypeRef>,
  scope?: string,
): InlineContractRow[] {
  const rows: InlineContractRow[] = [];
  for (const structure of structures) {
    for (const [index, row] of structure.rows.entries()) {
      const type = row.dtoId ? types.get(row.dtoId) : undefined;
      const hasFields = Boolean(
        row.dtoId && type && dtoFieldsFor(row.dtoId, types).rows.length > 0,
      );
      const signature = structure.kind === "inputs" && row.binding
        ? `${row.binding}: ${row.typeText}`
        : row.typeText;
      rows.push({
        key: `${scope ? `${scope}::` : ""}${structure.id}:${index}`,
        signature,
        typeKind: hasFields && type ? contractTypeKindLabel(type) : null,
        dtoId: hasFields ? row.dtoId : null,
        expandable: hasFields,
      });
    }
  }
  return rows;
}

export function expandableContractRowKeysFor(
  structures: readonly PortStructure[],
  types: ReadonlyMap<string, ContractTypeRef>,
  scope?: string,
): string[] {
  return inlineContractRowsFor(structures, types, scope)
    .filter((row) => row.expandable)
    .map((row) => row.key);
}
