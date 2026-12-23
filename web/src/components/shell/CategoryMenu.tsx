/**
 * 工作台锚定浮层：列出该工作台下的形态，绝不占用文档流高度。
 *
 * 本文件包含:
 * - [`CategoryMenu`] —`role="menu"` 的浮动面板，挂在 44px 顶栏某个工作台下方;
 * - [`NAV_MENU_WIDTH`] —浮层宽度常量，与 `TopBar` 的视口裁剪计算共用同一数值。
 *
 * 约束:
 * - 形态数量由 [`viewsOfCategory`] 决定（依赖全景 7 个、业务领域 3 个、流程 1 个），
 *   浮层不假设固定条数，后续新增形态不需要改这里;
 * - 定位由 `TopBar` 用 `position: fixed` 的 `top/left` 传入，因此浮层不会撑开布局;
 * - 键盘语义全部来自 [`menuKeyCommand`] 纯函数：Escape/Tab 关闭，↑↓←→/Home/End 组内循环;
 * - 打开时焦点落在当前形态上，关闭后焦点由 `TopBar` 还给 chevron 触发按钮。
 */

import { useEffect, useRef, useState, type CSSProperties } from "react";
import type { ViewKind } from "../../api/types";
import {
  VIEW_LABELS,
  categoryLabel,
  menuKeyCommand,
  subviewDescription,
  viewsOfCategory,
  type ViewCategory,
} from "../../state/navCategories";

export const NAV_MENU_WIDTH = 268;

export function navMenuId(category: ViewCategory): string {
  return `nav-menu-${category}`;
}

interface Props {
  category: ViewCategory;
  /** 顶栏当前视图；用于高亮当前态与初始焦点。 */
  current: ViewKind;
  top: number;
  left: number;
  width?: number;
  /** 已实际扫描到的资产数；未知不标记，只有真实 0 才标灰。 */
  assetCounts?: Partial<Record<ViewKind, number>> | undefined;
  onPick(view: ViewKind): void;
  onClose(): void;
}

export function CategoryMenu({
  category,
  current,
  top,
  left,
  width = NAV_MENU_WIDTH,
  assetCounts = {},
  onPick,
  onClose,
}: Props) {
  const views = viewsOfCategory(category);
  const activeIndex = views.indexOf(current);
  const [focusIndex, setFocusIndex] = useState(activeIndex >= 0 ? activeIndex : 0);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);

  // 打开时把焦点放到当前子视图上；此后由键盘处理器 roving 接管。
  useEffect(() => {
    const target = itemRefs.current[focusIndex] ?? itemRefs.current[0];
    target?.focus();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const moveTo = (index: number) => {
    setFocusIndex(index);
    itemRefs.current[index]?.focus();
  };

  const style: CSSProperties = { top, left, width };

  return (
    <div
      className="nav-menu"
      id={navMenuId(category)}
      role="menu"
      aria-label={`${categoryLabel(category)}形态`}
      style={style}
      onKeyDown={(event) => {
        const command = menuKeyCommand(event.key, focusIndex, views.length);
        if (!command) return;
        // Escape 由本浮层收回焦点；Tab 只关闭，后续 Tab 交给浏览器继续移动焦点。
        if (event.key !== "Tab") event.preventDefault();
        if (command.type === "close") {
          onClose();
          return;
        }
        moveTo(command.index);
      }}
    >
      {views.map((view, index) => {
        const active = view === current;
        const empty = assetCounts[view] === 0;
        return (
          <button
            key={view}
            ref={(node) => {
              itemRefs.current[index] = node;
            }}
            type="button"
            role="menuitemradio"
            aria-checked={active}
            tabIndex={index === focusIndex ? 0 : -1}
            className={`nav-menu-item${active ? " active" : ""}${empty ? " is-empty" : ""}`}
            data-empty={empty ? "true" : undefined}
            title={empty ? "当前索引没有扫描到这类资产；仍可打开查看提取范围与空态说明" : undefined}
            onClick={() => onPick(view)}
            onMouseEnter={() => setFocusIndex(index)}
          >
            <span className="nav-menu-label">{VIEW_LABELS[view]}{empty ? " (0)" : ""}</span>
            <span className="nav-menu-desc">{subviewDescription(view)}</span>
            {active && <span className="nav-menu-check" aria-hidden="true">✓</span>}
          </button>
        );
      })}
    </div>
  );
}