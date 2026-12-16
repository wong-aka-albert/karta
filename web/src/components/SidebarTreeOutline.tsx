import type { ReactNode } from "react";

/**
 * 公共树形大纲（物理目录大纲与逻辑业务域大纲共用）。
 *
 * 统一结构：缩进、▸/▾ 折叠、选中态、计数、右侧 + / −（或 ↗ 聚焦）展开动作、
 * 以及底部独立折叠分组（物理「无跨组连边」/ 逻辑「共享 Dock」）。
 * 视图只负责把各自数据转成树节点，不再复制一套 DOM 与 CSS。
 */
export interface SidebarTreeBadge {
  text: string;
  title?: string;
  tone?: "risk" | "warn" | "info" | "muted";
}

export interface SidebarTreeItem {
  id: string;
  label: string;
  count?: ReactNode;
  title?: string;
  selected?: boolean;
  /** 是否展开显示 children；缺省展开（false 时折叠并隐藏子树）。 */
  expanded?: boolean;
  /** 是否显示折叠箭头；缺省按是否有 children 推断。 */
  foldable?: boolean;
  children?: readonly SidebarTreeItem[];
  badge?: SidebarTreeBadge | null;
  /** `badge` 的别名，便于不同调用方用 alert 表达风险提示。 */
  alert?: SidebarTreeBadge | null;
  /** 行首图标（如角色色点）。 */
  leading?: ReactNode;
  leadingClassName?: string;
  /** false 时渲染为静态文本行（分组标题等不可选条目）。 */
  selectable?: boolean;
  onSelect?: () => void;
  onToggleFold?: () => void;
  /** 右侧 + / − / ↗ 动作；缺省不渲染。 */
  onToggleExpand?: () => void;
  expandIcon?: ReactNode;
  expandTitle?: string;
  expandAriaLabel?: string;
  expandPressed?: boolean;
  onToggleExpandClassName?: string;
  className?: string;
  labelClassName?: string;
}

export interface SidebarTreeGroupAction {
  title: string;
  ariaLabel?: string;
  icon: ReactNode;
  pressed?: boolean;
  onClick: () => void;
}

export interface SidebarTreeGroup {
  id: string;
  label: string;
  count?: ReactNode;
  title?: string;
  open: boolean;
  onToggle: () => void;
  action?: SidebarTreeGroupAction;
  items?: readonly SidebarTreeItem[];
  className?: string;
}

export interface SidebarTreeOutlineProps {
  ariaLabel: string;
  items: readonly SidebarTreeItem[];
  heading?: { label: string; count?: ReactNode };
  groupsHeading?: { label: string; count?: ReactNode };
  groups?: readonly SidebarTreeGroup[];
  empty?: ReactNode;
  className?: string;
}

function TreeRow({ item, depth }: { item: SidebarTreeItem; depth: number }) {
  const children = item.children ?? [];
  const foldable = item.foldable ?? children.length > 0;
  const expanded = item.expanded !== false;
  const badge = item.badge ?? item.alert;
  const count = item.count !== undefined && item.count !== null
    ? <small className="tabular">{item.count}</small>
    : null;
  const labelContent = (
    <>
      {item.leading !== undefined && (
        <span className={`outline-leading${item.leadingClassName ? ` ${item.leadingClassName}` : ""}`} aria-hidden="true">
          {item.leading}
        </span>
      )}
      <span className="outline-label-text">{item.label}</span>
    </>
  );
  return (
    <div className={`outline-item${item.className ? ` ${item.className}` : ""}`}>
      <div
        className={`outline-row${item.selected ? " selected" : ""}`}
        style={depth > 0 ? { paddingLeft: `${depth * 12 + 4}px` } : undefined}
      >
        {foldable ? (
          <button
            type="button"
            className="tree-toggle"
            aria-label={expanded ? "折叠条目" : "展开条目"}
            aria-expanded={expanded}
            onClick={item.onToggleFold}
          >{expanded ? "▾" : "▸"}</button>
        ) : <span className="tree-spacer" />}
        {item.selectable === false ? (
          <span
            className={`outline-label outline-label-static${item.labelClassName ? ` ${item.labelClassName}` : ""}`}
            title={item.title}
          >
            {labelContent}
            {count}
          </span>
        ) : (
          <button
            type="button"
            className={`outline-label${item.labelClassName ? ` ${item.labelClassName}` : ""}`}
            title={item.title}
            onClick={item.onSelect}
          >
            {labelContent}
            {count}
          </button>
        )}
        {badge && (
          <span
            className={`outline-badge tone-${badge.tone ?? "muted"}`}
            title={badge.title}
          >{badge.text}</span>
        )}
        {item.onToggleExpand && (
          <button
            type="button"
            className={`outline-expand${item.expandPressed ? " active" : ""}${item.onToggleExpandClassName ? ` ${item.onToggleExpandClassName}` : ""}`}
            aria-label={item.expandAriaLabel}
            aria-pressed={item.expandPressed}
            title={item.expandTitle}
            onClick={item.onToggleExpand}
          >{item.expandIcon ?? (item.expandPressed ? "−" : "+")}</button>
        )}
      </div>
      {expanded && children.length > 0 && children.map((child) => (
        <TreeRow key={child.id} item={child} depth={depth + 1} />
      ))}
    </div>
  );
}

export function SidebarTreeOutline({
  ariaLabel,
  items,
  heading,
  groupsHeading,
  groups = [],
  empty,
  className,
}: SidebarTreeOutlineProps): ReactNode {
  return (
    <div className={`outline-tree sidebar-tree-outline${className ? ` ${className}` : ""}`} aria-label={ariaLabel}>
      {heading && (
        <div className="outline-heading">
          <span>{heading.label}</span>
          {heading.count !== undefined && heading.count !== null && (
            <small className="tabular">{heading.count}</small>
          )}
        </div>
      )}
      {items.length === 0
        ? (empty ? <div className="empty-state">{empty}</div> : null)
        : items.map((item) => <TreeRow key={item.id} item={item} depth={0} />)}
      {groups.length > 0 && (
        <section className="outline-bottom-groups" aria-label="辅助分组">
          {groupsHeading && (
            <div className="outline-heading outline-groups-heading">
              <span>{groupsHeading.label}</span>
              {groupsHeading.count !== undefined && groupsHeading.count !== null && (
                <small className="tabular">{groupsHeading.count}</small>
              )}
            </div>
          )}
          {groups.map((group) => (
            <div
              key={group.id}
              className={`outline-bottom-group${group.className ? ` ${group.className}` : ""}${group.open ? " open" : ""}`}
            >
              <div className="outline-row outline-bottom-row">
                <button
                  type="button"
                  className="tree-toggle"
                  aria-label={`${group.open ? "折叠" : "展开"} ${group.label}`}
                  aria-expanded={group.open}
                  onClick={group.onToggle}
                >{group.open ? "▾" : "▸"}</button>
                <button
                  type="button"
                  className="outline-label"
                  title={group.title}
                  onClick={group.onToggle}
                >
                  <span className="outline-label-text">{group.label}</span>
                  {group.count !== undefined && group.count !== null && (
                    <small className="tabular">{group.count}</small>
                  )}
                </button>
                {group.action && (
                  <button
                    type="button"
                    className={`outline-expand outline-action${group.action.pressed ? " active" : ""}`}
                    title={group.action.title}
                    aria-label={group.action.ariaLabel ?? group.action.title}
                    aria-pressed={group.action.pressed}
                    onClick={group.action.onClick}
                  >{group.action.icon}</button>
                )}
              </div>
              {group.open && group.items && group.items.length > 0 && (
                <div className="outline-bottom-items">
                  {group.items.map((item) => <TreeRow key={item.id} item={item} depth={1} />)}
                </div>
              )}
            </div>
          ))}
        </section>
      )}
    </div>
  );
}
