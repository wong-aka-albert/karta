import type { ArchNode } from "../api/types";
import { ViewContextPath } from "../components/ViewShell";
import { SOFT_NODE_BUDGET } from "../shared/expansion";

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
 * 选中目录/包级节点时可进入的类型模型作用域。
 *
 * 只认真实目录：文件节点没有目录级模型入口；`scope_path` 是磁盘真实路径（省略逻辑投影），
 * 缺省时退回节点 `path`。这也是没有 `karta.arch.toml` 的仓库进入领域类型模型的兜底入口。
 */
export function directoryTypeModelScope(node: Pick<ArchNode, "kind" | "path" | "scope_path"> | null | undefined): string | null {
  if (!node || (node.kind !== "group" && node.kind !== "directory")) return null;
  const scope = (node.scope_path || node.path || "").trim().replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
  return scope === "" || scope === "." ? null : scope;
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

/**
 * 兼容旧导出的路径条：现在由 `ViewShell` 的 `ViewContextPath` + 独立主动作组成，
 * 不再自己写一套面包屑外壳。主视图直接使用 ViewShell。
 */
export function ArchBreadcrumb({ scope, onEnterScope, onOpenInDsm }: BreadcrumbProps) {
  const segments = scopeSegments(scope);
  if (segments.length === 0) return null;
  return (
    <div className="view-context-with-action">
      <ViewContextPath
        items={[
          { label: "全局", title: "回到全局视图", onClick: () => onEnterScope(null) },
          ...segments.map((segment, index) => {
            const prefix = segments.slice(0, index + 1).join("/");
            const current = index === segments.length - 1;
            return current
              ? { label: segment, current: true, title: scope ?? segment }
              : { label: segment, title: `进入 ${prefix}`, onClick: () => onEnterScope(prefix) };
          }),
        ]}
      />
      <button type="button" className="view-action" onClick={() => onOpenInDsm(scope, true)}>
        在 DSM 查看此目录
      </button>
    </div>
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