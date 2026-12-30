/** 统一 Flow 卡片展示用的契约口径（与旧 contractsDiagnostic 展示函数保持同文案，不反向依赖 views）。 */
import type { ContractEndpointCard, ContractProtocol, Relation } from "../api/types";
import { contractProtocolLabel } from "./contractsShared";

/** 业务关系的中文语义词；面向用户绝不直接打印 `Relation` 原始枚举。 */
export function contractRelationLabel(relation: Relation): string {
  switch (relation) {
    case "handled_by": return "由处理函数承接";
    case "calls": return "调用";
    case "calls_endpoint": return "触发接口";
    case "reads_table": return "读取数据表";
    case "writes_table": return "写入数据表";
    case "publishes_event": return "发布事件";
    case "subscribes_event": return "订阅事件";
    case "references": return "引用结构";
    case "has_field": return "包含字段";
    case "imports": return "导入";
    case "implements": return "实现";
    case "inherits": return "继承";
    case "uses": return "使用";
    case "defines": return "定义";
    case "contains": return "包含";
    case "foreign_key": return "外键关联";
    case "manifest_dep": return "清单依赖";
  }
}

export function contractHealthText(health: ContractEndpointCard["health"]): string {
  switch (health) {
    case "connected": return "已连通";
    case "dangling_client": return "悬空调用";
    case "orphan_server": return "无仓内调用";
  }
}

export function contractMethodToken(
  protocol: ContractProtocol,
  method?: string,
): { label: string; className: string } {
  if (protocol === "http" && method) {
    const upper = method.toUpperCase();
    const label = upper === "DELETE" ? "DEL" : upper;
    const kind = upper === "GET" || upper === "HEAD"
      ? "get"
      : upper === "POST"
        ? "post"
        : upper === "PUT" || upper === "PATCH"
          ? "put"
          : upper === "DELETE"
            ? "delete"
            : "other";
    return { label, className: `method-${kind}` };
  }
  return { label: contractProtocolLabel(protocol), className: `proto-${protocol}` };
}

export function shortSymbolLabel(raw: string): string {
  const trimmed = raw.trim();
  const sep = trimmed.indexOf("::");
  if (sep !== -1) {
    const prefix = trimmed.slice(0, sep);
    if (prefix.includes("/") || prefix.includes(".")) return trimmed.slice(sep + 2);
  }
  const slash = trimmed.lastIndexOf("/");
  if (slash !== -1 && trimmed.includes(".")) return trimmed.slice(slash + 1);
  return trimmed;
}
