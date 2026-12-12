import type { ArchNode } from "../api/types";
import { SOFT_NODE_BUDGET } from "./expansion";

/** 待确认的柔性护栏展开请求：画布内横幅据此渲染，不弹任何原生对话框。 */
export interface PendingExpansion {
  node: ArchNode;
  status: "warn" | "block";
  projected: number;
}

/** 作用域面包屑的分段（`src/api` → `["src", "api"]`）。 */
export function scopeSegments(scope: string | null): string[] {
  if (!scope) return [];
  return scope.split("/").filter(Boolean);
}

/**
 * 活跃节点软预算：超过后在画布内提示并给一键 DSM，绝不偷偷裁节点。
 *
 * 500 是「ELK 分层 + 标签仍可读」的经验上限；展开动作的预算另见 `SOFT_NODE_BUDGET`，
 * 这里管的是单次渲染规模。
 */
export const ARCH_ACTIVE_NODE_BUDGET = 500;

export function overActiveNodeBudget(activeNodes: number): boolean {
  return activeNodes > ARCH_ACTIVE_NODE_BUDGET;
}

interface BreadcrumbProps {
  scope: string | null;
  onEnterScope(path: string | null): void;
  onOpenInDsm(path: string | null, hasSubdirs: boolean): void;
}

/** 目录作用域面包屑：`全部 / src / api`，点击任一级退回该层。 */
export function ArchBreadcrumb({ scope, onEnterScope, onOpenInDsm }: BreadcrumbProps) {
  const segments = scopeSegments(scope);
  if (segments.length === 0) return null;
  return (
    <nav className="arch-breadcrumb" aria-label="目录作用域">
      <button type="button" onClick={() => onEnterScope(null)}>全部</button>
      {segments.map((segment, index) => {
        const prefix = segments.slice(0, index + 1).join("/");
        const current = index === segments.length - 1;
        return (
          <span className="arch-breadcrumb-segment" key={prefix}>
            <span className="arch-breadcrumb-sep" aria-hidden="true">/</span>
            <button
              type="button"
              className={current ? "is-current" : ""}
              aria-current={current ? "page" : undefined}
              onClick={() => onEnterScope(prefix)}
            >{segment}</button>
          </span>
        );
      })}
      <button type="button" className="arch-breadcrumb-dsm" onClick={() => onOpenInDsm(scope, true)}>
        在 DSM 查看此目录
      </button>
    </nav>
  );
}

interface BannerProps {
  pending: PendingExpansion;
  onOpenInDsm(path: string | null, hasSubdirs: boolean): void;
  onEnterScope(path: string | null): void;
  onForceExpand(node: ArchNode): void;
  onDismiss(): void;
}

/**
 * 画布内柔性护栏横幅。
 *
 * 全部是普通 `<button type="button">`：工作台里不允许出现浏览器原生确认对话框，
 * 否则大仓库逐级展开会被一串同步弹窗卡住。
 */
export function ArchGuardrailBanner({ pending, onOpenInDsm, onEnterScope, onForceExpand, onDismiss }: BannerProps) {
  return (
    <div className="arch-guardrail-banner" role="status">
      <span className="arch-guardrail-text">
        {pending.status === "block" ? "节点过多" : "节点较多"}：展开「{pending.node.label}」后活跃节点预计达 {pending.projected}（建议上限 {SOFT_NODE_BUDGET}）。
      </span>
      <div className="arch-guardrail-actions">
        <button
          type="button"
          className="primary"
          onClick={() => onOpenInDsm(
            pending.node.scope_path || null,
            pending.node.directory_count > 0,
          )}
        >转到该目录 DSM</button>
        <button
          type="button"
          onClick={() => onEnterScope(pending.node.scope_path || null)}
        >进入此目录单独看</button>
        {pending.status === "warn" && (
          <button type="button" onClick={() => onForceExpand(pending.node)}>仍然展开</button>
        )}
        <button type="button" onClick={onDismiss}>取消</button>
      </div>
    </div>
  );
}