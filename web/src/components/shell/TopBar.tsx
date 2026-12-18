/**
 * 顶栏（44px 单行）：极简全局能力。
 *
 * 右侧从左到右严格只有 4 组：`Ctrl K`、`导出 ▾`、`☾ / ☀` 主题、纯图标 `◧` / `◨`。
 * 左侧是 Karta 品牌 + 3 个核心工作台 split 按钮。
 *
 * 本文件包含:
 * - [`TopBar`] —只渲染上述固定元素；
 * - [`CategorySplit`] —「点击文字进入该工作台最近形态 + 独立 chevron 展开浮层」的紧凑 split 按钮。
 *
 * 约束:
 * - `● 图健康` 已迁移到左侧 Activity Bar 第 3 项；`⋯` 更多 / 改动影响 / 复制链接 / 导入配方全部移除；
 * - 历史前后退、静态「工作区 › …」面包屑、孤立英文 Audit/Blast 全部不再出现；
 * - 形态浮层 `position: fixed`，不占文档流高度；Escape / resize / 切换视图自动关闭。
 */

import { useCallback, useEffect, useRef, useState } from "react";
import type { DataClient, ViewKind } from "../../api/types";
import type { InspectorNode } from "../../shared/ui";
import type { ViewRecipe } from "../../state/recipe";
import {
  VIEW_CATEGORIES,
  VIEW_LABELS,
  type ViewCategory,
  type ViewCategoryMeta,
} from "../../state/navCategories";
import { CategoryMenu, NAV_MENU_WIDTH, navMenuId } from "./CategoryMenu";
import { ExportMenu } from "./ExportMenu";

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  activeCategory: ViewCategory;
  theme: "dark" | "light";
  leftOpen: boolean;
  rightOpen: boolean;
  onToggleLeft(): void;
  onToggleRight(): void;
  onToggleTheme(): void;
  onView(view: ViewKind): void;
  onCategory(category: ViewCategory): void;
  onSearch(): void;
  /** 以下旧回调已随 `● 图健康` / `⋯` 更多菜单移除；保留可选声明只为兼容旧调用方。 */
  onGitDiffImpact?(): void;
  onCopyRecipe?(): void;
  onImportRecipe?(): void;
  stale?: { changed: number; removed: number; sample: string[] } | null;
  onDismissStale?(): void;
  onHealthNode?(node: InspectorNode): void;
  onHealthSource?(file: string, line: number): void;
}

interface SplitProps {
  category: ViewCategoryMeta;
  active: boolean;
  expanded: boolean;
  currentView: ViewKind;
  onEnter(): void;
  onToggle(element: HTMLButtonElement): void;
  onChevronRef(element: HTMLButtonElement | null): void;
}

/**
 * 紧凑 split 按钮：左半点进入该大类最近访问视图，右半点独立开合浮层。
 * 激活时在同一按钮内追加当前子视图名；13 个形态只存在于锚定浮层。
 */
function CategorySplit({
  category,
  active,
  expanded,
  currentView,
  onEnter,
  onToggle,
  onChevronRef,
}: SplitProps) {
  const candidates = category.views.map((view) => VIEW_LABELS[view]).join(" / ");
  const currentLabel = VIEW_LABELS[currentView];
  return (
    <div className={`nav-split${active ? " active" : ""}${expanded ? " open" : ""}`}>
      <button
        type="button"
        className="nav-main"
        title={`${category.label}：${candidates}｜${active ? "点击展开/收起形态浮层" : "点击进入该工作台最近访问的形态"}`}
        aria-pressed={active}
        onClick={onEnter}
      >
        <span className="nav-main-label">{category.label}</span>
        {active && (
          <span className="nav-main-view" title={`当前形态：${currentLabel}`}>· {currentLabel}</span>
        )}
      </button>
      <button
        type="button"
        className="nav-chevron"
        ref={onChevronRef}
        title={`展开 ${category.label} 形态（${candidates}）`}
        aria-label={`选择${category.label}形态`}
        aria-haspopup="menu"
        aria-expanded={expanded}
        aria-controls={navMenuId(category.id)}
        onClick={(event) => onToggle(event.currentTarget)}
      >
        <svg width="9" height="6" viewBox="0 0 9 6" fill="none" aria-hidden="true">
          <path d="M1 1.1 4.5 4.6 8 1.1" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      </button>
    </div>
  );
}

export function TopBar(props: Props) {
  const { recipe } = props;
  /** 工作台形态浮层；坐标来自触发按钮视口矩形，浮层 fixed 不占高度。 */
  const [categoryMenu, setCategoryMenu] = useState<{ category: ViewCategory; top: number; left: number } | null>(null);
  const chevronRefs = useRef<Partial<Record<ViewCategory, HTMLButtonElement | null>>>({});
  const categoryNavRef = useRef<HTMLElement | null>(null);
  const headerRef = useRef<HTMLElement | null>(null);

  const closeCategory = useCallback((restoreFocus = false) => {
    if (restoreFocus && categoryMenu) chevronRefs.current[categoryMenu.category]?.focus();
    setCategoryMenu(null);
  }, [categoryMenu]);

  // 切换视图 / URL（hash）→ 形态浮层立即关闭。
  useEffect(() => {
    setCategoryMenu(null);
  }, [recipe]);

  // Escape 关闭归还焦点；resize 关闭；点击浮层与工作台切换区之外关闭。
  useEffect(() => {
    if (!categoryMenu) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      closeCategory(true);
    };
    const onResize = () => closeCategory(false);
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Element)) return;
      if (categoryNavRef.current?.contains(target)) return;
      if (target.closest(".nav-menu") !== null) return;
      closeCategory(false);
    };
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("resize", onResize);
    window.addEventListener("pointerdown", onPointerDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("pointerdown", onPointerDown);
    };
  }, [categoryMenu, closeCategory]);

  const toggleCategory = (category: ViewCategory, element: HTMLButtonElement) => {
    if (categoryMenu?.category === category) {
      setCategoryMenu(null);
      return;
    }
    const rect = element.getBoundingClientRect();
    const headerBottom = headerRef.current?.getBoundingClientRect().bottom ?? rect.bottom;
    const top = Math.round(Math.max(rect.bottom, headerBottom) + 6);
    const maxLeft = Math.max(8, window.innerWidth - NAV_MENU_WIDTH - 8);
    const left = Math.round(Math.max(8, Math.min(rect.left, maxLeft)));
    setCategoryMenu({ category, top, left });
  };

  const themeTitle = props.theme === "dark"
    ? "当前暗色主题，点击切换为亮色"
    : "当前亮色主题，点击切换为暗色";

  return (
    <>
      <header className="topbar" ref={headerRef}>
        <div className="topbar-left">
          <div className="brand">
            <span className="brand-mark" aria-hidden="true">
              <svg width="24" height="24" viewBox="0 0 24 24" fill="none">
                <defs>
                  <linearGradient id="cg-brand-grad" x1="0" y1="0" x2="24" y2="24" gradientUnits="userSpaceOnUse">
                    <stop offset="0%" stopColor="#2563EB" />
                    <stop offset="100%" stopColor="#1D4ED8" />
                  </linearGradient>
                </defs>
                <rect width="24" height="24" rx="6" fill="url(#cg-brand-grad)" />
                <line x1="16.5" y1="7" x2="16.5" y2="17" stroke="#93C5FD" strokeOpacity="0.55" strokeWidth="1.35" strokeLinecap="round" />
                <path d="M16.5 7 L7 12 L16.5 17" stroke="#FFFFFF" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" />
                <circle cx="7" cy="12" r="2.3" fill="#FFFFFF" />
                <circle cx="16.5" cy="7" r="2.15" fill="#93C5FD" />
                <circle cx="16.5" cy="17" r="2.15" fill="#FFFFFF" />
              </svg>
            </span>
            <strong>Karta</strong>
          </div>
          <nav className="category-tabs" aria-label="核心工作台" ref={categoryNavRef}>
            {VIEW_CATEGORIES.map((category) => (
              <CategorySplit
                key={category.id}
                category={category}
                active={props.activeCategory === category.id}
                expanded={categoryMenu?.category === category.id}
                currentView={recipe.view}
                onEnter={() => {
                  if (props.activeCategory === category.id) {
                    const toggleElement = chevronRefs.current[category.id];
                    if (toggleElement) toggleCategory(category.id, toggleElement);
                    return;
                  }
                  closeCategory();
                  props.onCategory(category.id);
                }}
                onToggle={(element) => toggleCategory(category.id, element)}
                onChevronRef={(element) => {
                  chevronRefs.current[category.id] = element;
                }}
              />
            ))}
          </nav>
        </div>

        <div className="topbar-right">
          <button
            type="button"
            className="command-button"
            title="搜索符号与命令 (Ctrl+K / ⌘K)"
            aria-label="搜索符号与命令"
            onClick={props.onSearch}
          ><kbd>Ctrl K</kbd></button>
          <ExportMenu client={props.client} recipe={recipe} />
          <button
            type="button"
            className="theme-toggle"
            title={themeTitle}
            aria-label="切换主题"
            onClick={props.onToggleTheme}
          >{props.theme === "dark" ? "☀" : "☾"}</button>
          <div className="panel-toggles">
            <button
              type="button"
              className={`chrome-toggle ${props.leftOpen ? "active" : ""}`}
              title="折叠/展开左侧导览栏 (快捷键 [)"
              aria-label="切换左侧导览栏"
              onClick={props.onToggleLeft}
            >◧</button>
            <button
              type="button"
              className={`chrome-toggle ${props.rightOpen ? "active" : ""}`}
              title="展开/收起右侧检视器 (快捷键 ])"
              aria-label="切换右侧检视器"
              onClick={props.onToggleRight}
            >◨</button>
          </div>
        </div>
      </header>
      {categoryMenu && (
        <>
          <div
            className="nav-menu-backdrop"
            aria-hidden="true"
            onClick={() => closeCategory(true)}
          />
          <CategoryMenu
            category={categoryMenu.category}
            current={recipe.view}
            top={categoryMenu.top}
            left={categoryMenu.left}
            onPick={(view) => {
              closeCategory(true);
              props.onView(view);
            }}
            onClose={() => closeCategory(true)}
          />
        </>
      )}
    </>
  );
}
