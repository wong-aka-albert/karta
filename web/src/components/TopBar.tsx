/**
 * 顶栏：单行 44px —— 3 个核心工作台 split 按钮 + 锚定浮层形态选择。
 *
 * 本文件包含:
 * - [`TopBar`] —品牌、历史、3 个工作台 split 按钮、面包屑、Audit/Blast、Ctrl K、复制/导入、
 *   主题与左右栏折叠;13 个形态只出现在锚定浮层 [`CategoryMenu`] 里;
 * - [`CategorySplit`] —「点击文字进入该工作台最近形态 + 独立 chevron 展开浮层」的紧凑 split 按钮;
 * - [`breadcrumbDetail`] —面包屑尾段的视图内定位信息（纯函数）。
 *
 * 约束（ADR-2）:
 * - 顶栏只保留 3 个核心工作台：依赖全景 / 业务领域与治理 / 业务流程与状态;
 * - 浮层是 `position: fixed` 的 overlay，**不占**文档流高度：顶栏下面直接就是工作区网格;
 * - 同时最多展开一个工作台浮层；点击浮层外、Escape/Tab、切换视图/历史/URL 变化、窗口 resize 都关闭它;
 * - 工作台只是 UI 分组，URL 是扁平 `v=architecture|…|events`（13 个子形态 ID），
 *   从不写入工作台 ID;
 * - 布局 `flex` + `nowrap`，宽屏与约 920px 都不折行、不互相遮挡。
 */

import { useCallback, useEffect, useRef, useState } from "react";
import type { ViewKind } from "../api/types";
import type { ViewRecipe } from "../state/recipe";
import {
  VIEW_CATEGORIES,
  VIEW_LABELS,
  type ViewCategory,
  type ViewCategoryMeta,
} from "../state/navCategories";
import type { DataClient } from "../api/types";
import { CategoryMenu, NAV_MENU_WIDTH, navMenuId } from "./CategoryMenu";
import { ExportMenu } from "./ExportMenu";
import { shortPath } from "./ui";

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  activeCategory: ViewCategory;
  theme: "dark" | "light";
  leftOpen: boolean;
  rightOpen: boolean;
  canBack: boolean;
  canForward: boolean;
  onToggleLeft(): void;
  onToggleRight(): void;
  onToggleTheme(): void;
  onBack(): void;
  onForward(): void;
  onView(view: ViewKind): void;
  onCategory(category: ViewCategory): void;
  onSearch(): void;
  onAudit(): void;
  onImpact(): void;
  onCopyRecipe(): void;
  onImportRecipe(): void;
  stale: { changed: number; removed: number; sample: string[] } | null;
  onDismissStale(): void;
}

function breadcrumbDetail(recipe: ViewRecipe): { raw: string; display: string } | null {
  switch (recipe.view) {
    case "domain": {
      const text = recipe.domainScope ?? "全仓核心";
      return { raw: text, display: text };
    }
    case "flow":
    case "butterfly":
      return recipe.focus ? { raw: recipe.focus, display: shortPath(recipe.focus) } : null;
    case "path": {
      if (recipe.from && recipe.to) {
        return {
          raw: `${recipe.from} → ${recipe.to}`,
          display: `${shortPath(recipe.from, 24)} → ${shortPath(recipe.to, 24)}`,
        };
      }
      const single = recipe.from ?? recipe.to;
      return single ? { raw: single, display: shortPath(single) } : null;
    }
    case "contracts": {
      const scope = recipe.contractScope ?? recipe.contractPathPrefix;
      return scope ? { raw: scope, display: scope } : null;
    }
    default:
      return null;
  }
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
 * 紧凑 split 按钮：左半点是「进入该大类最近访问视图」的一键入口，
 * 激活时在同一按钮内追加当前子视图名；右半点是独立的 chevron，只负责开合浮层。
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
  const detail = breadcrumbDetail(recipe);
  /** 同时最多一个浮层；坐标来自触发按钮的视口矩形，浮层本身 fixed 不占高度。 */
  const [menu, setMenu] = useState<{ category: ViewCategory; top: number; left: number } | null>(null);
  /** 「索引过期」只读浮层：锚点取按钮视口矩形，面板 fixed 贴整条 44px 顶栏下方。 */
  const [staleAnchor, setStaleAnchor] = useState<{ top: number; right: number } | null>(null);
  const [staleCopied, setStaleCopied] = useState(false);
  const [staleCopyError, setStaleCopyError] = useState(false);
  const staleButtonRef = useRef<HTMLButtonElement | null>(null);
  const chevronRefs = useRef<Partial<Record<ViewCategory, HTMLButtonElement | null>>>({});
  const headerRef = useRef<HTMLElement | null>(null);

  const closeStale = useCallback((restoreFocus = false) => {
    if (restoreFocus) staleButtonRef.current?.focus();
    setStaleAnchor(null);
  }, []);

  const closeMenu = useCallback((restoreFocus = false) => {
    // 先同步把焦点还给 chevron，再卸载浮层：不会把焦点丢到 body 上。
    if (restoreFocus && menu) chevronRefs.current[menu.category]?.focus();
    setMenu(null);
  }, [menu]);

  // 切视图、浏览历史、URL（hash）变化都会换掉 recipe 身份：两个浮层都立即关闭。
  useEffect(() => {
    setMenu(null);
    setStaleAnchor(null);
  }, [recipe]);

  // 浮层打开期间：Escape 关闭并把焦点还给触发按钮；窗口 resize 关闭，避免锚点错位。
  useEffect(() => {
    if (!menu && !staleAnchor) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      if (menu) closeMenu(true);
      if (staleAnchor) closeStale(true);
    };
    const onResize = () => {
      setMenu(null);
      setStaleAnchor(null);
    };
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("resize", onResize);
    };
  }, [closeMenu, closeStale, menu, staleAnchor]);

  // 点面板外关闭：不引入新的遮罩层，顶栏高度与命中区域都不变。
  useEffect(() => {
    if (!staleAnchor) return;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Element)) {
        setStaleAnchor(null);
        return;
      }
      if (target.closest(".stale-popover") || target.closest(".stale-status")) return;
      setStaleAnchor(null);
    };
    document.addEventListener("pointerdown", onPointerDown);
    return () => document.removeEventListener("pointerdown", onPointerDown);
  }, [staleAnchor]);

  const copyIndexCommand = () => {
    const command = "karta index .";
    const clipboard = typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (!clipboard) {
      setStaleCopyError(true);
      return;
    }
    void clipboard.writeText(command).then(
      () => { setStaleCopied(true); setStaleCopyError(false); },
      () => { setStaleCopyError(true); },
    );
  };

  const toggleMenu = (category: ViewCategory, element: HTMLButtonElement) => {
    if (menu?.category === category) {
      setMenu(null);
      return;
    }
    // 两个顶栏浮层互斥：同一时刻最多展开一个。
    setStaleAnchor(null);
    const rect = element.getBoundingClientRect();
    const headerBottom = headerRef.current?.getBoundingClientRect().bottom ?? rect.bottom;
    const maxLeft = Math.max(8, window.innerWidth - NAV_MENU_WIDTH - 8);
    setMenu({
      category,
      // 垂直方向锚在整条 44px 顶栏下方，水平方向锚在该大类的 chevron 上。
      top: Math.round(Math.max(rect.bottom, headerBottom) + 4),
      left: Math.round(Math.max(8, Math.min(rect.left, maxLeft))),
    });
  };

  return (
    <>
      <header className="topbar" ref={headerRef}>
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
        <div className="history-buttons">
          <button title="后退 (Alt+←)" disabled={!props.canBack} onClick={props.onBack}>←</button>
          <button title="前进 (Alt+→)" disabled={!props.canForward} onClick={props.onForward}>→</button>
        </div>
        <nav className="category-tabs" aria-label="核心工作台">
          {VIEW_CATEGORIES.map((category) => (
            <CategorySplit
              key={category.id}
              category={category}
              active={props.activeCategory === category.id}
              expanded={menu?.category === category.id}
              currentView={recipe.view}
              onEnter={() => {
                // 已激活工作台的主文字区不再是无反应的空操作：它就是这个工作台浮层的开关；
                // 未激活工作台才直达该组最近访问的形态（一次点击换一组）。
                if (props.activeCategory === category.id) {
                  const toggleElement = chevronRefs.current[category.id];
                  if (toggleElement) toggleMenu(category.id, toggleElement);
                  return;
                }
                closeMenu();
                props.onCategory(category.id);
              }}
              onToggle={(element) => toggleMenu(category.id, element)}
              onChevronRef={(element) => {
                chevronRefs.current[category.id] = element;
              }}
            />
          ))}
        </nav>
        {/* 工作台与形态名已由左侧激活的 split 按钮展示（`· 当前形态`），面包屑只留差异信息。 */}
        <div className={`breadcrumbs${detail ? " has-detail" : ""}`} title={detail ? detail.raw : "当前工作区"}>
          <span>工作区</span>
          {detail && <><span>›</span><strong>{detail.display}</strong></>}
        </div>
        {props.stale && (
          <button
            ref={staleButtonRef}
            type="button"
            className={`stale-status${staleAnchor ? " open" : ""}`}
            aria-haspopup="dialog"
            aria-expanded={staleAnchor !== null}
            title="索引与磁盘文件存在差异，点击查看变更文件与重建命令"
            onClick={() => {
              if (staleAnchor) {
                setStaleAnchor(null);
                return;
              }
              closeMenu();
              const rect = staleButtonRef.current?.getBoundingClientRect();
              const bar = headerRef.current?.getBoundingClientRect();
              if (!rect) return;
              setStaleCopied(false);
              setStaleCopyError(false);
              setStaleAnchor({
                top: Math.round(Math.max(rect.bottom, bar?.bottom ?? rect.bottom) + 6),
                right: Math.round(Math.max(8, window.innerWidth - rect.right)),
              });
            }}
          >索引过期 · {props.stale.changed + props.stale.removed}</button>
        )}
        <div className="overlay-toggles">
          <button className={recipe.audit ? "active audit" : ""} onClick={props.onAudit}>Audit</button>
          <button
            className={recipe.impact ? "active impact" : ""}
            title="影响面分析 (Blast Radius)"
            onClick={props.onImpact}
          >Blast</button>
        </div>
        <button
          className="command-button"
          title="搜索符号 (Ctrl+K / ⌘K)"
          aria-label="搜索符号"
          onClick={props.onSearch}
        ><kbd>Ctrl K</kbd></button>
        <div className="recipe-actions">
          <button title="复制含 ViewRecipe 的 URL" onClick={props.onCopyRecipe}>复制</button>
          <button title="导入 URL 或 hash 配方" onClick={props.onImportRecipe}>导入</button>
        </div>
        <ExportMenu client={props.client} recipe={recipe} />
        <button
          className="theme-toggle"
          title={props.theme === "dark" ? "当前暗色主题，点击切换为亮色" : "当前亮色主题，点击切换为暗色"}
          aria-label="切换主题"
          onClick={props.onToggleTheme}
        >{props.theme === "dark" ? "☀ 亮色" : "☾ 暗色"}</button>
        <div className="panel-toggles">
          <button
            className={`chrome-toggle ${props.leftOpen ? "active" : ""}`}
            title="折叠/展开左侧导览栏 (快捷键 [)"
            aria-label="切换左侧导览栏"
            onClick={props.onToggleLeft}
          >
            <svg width="15" height="15" viewBox="0 0 15 15" fill="none" aria-hidden="true">
              <rect x="1.5" y="2.5" width="12" height="10" rx="1.8" stroke="currentColor" strokeWidth="1.3" />
              {props.leftOpen && <rect x="2.2" y="3.2" width="3.2" height="8.6" rx="0.8" fill="currentColor" fillOpacity="0.24" />}
              <line x1="5.7" y1="2.5" x2="5.7" y2="12.5" stroke="currentColor" strokeWidth="1.3" />
            </svg>
          </button>
          <button
            className={`chrome-toggle ${props.rightOpen ? "active" : ""}`}
            title="展开/收起右侧源码检视器 (快捷键 ])"
            aria-label="切换右侧检视器"
            onClick={props.onToggleRight}
          >
            <svg width="15" height="15" viewBox="0 0 15 15" fill="none" aria-hidden="true">
              <rect x="1.5" y="2.5" width="12" height="10" rx="1.8" stroke="currentColor" strokeWidth="1.3" />
              {props.rightOpen && <rect x="9.6" y="3.2" width="3.2" height="8.6" rx="0.8" fill="currentColor" fillOpacity="0.24" />}
              <line x1="9.3" y1="2.5" x2="9.3" y2="12.5" stroke="currentColor" strokeWidth="1.3" />
            </svg>
          </button>
        </div>
      </header>
      {menu && (
        <>
          <div
            className="nav-menu-backdrop"
            aria-hidden="true"
            onClick={() => closeMenu(true)}
          />
          <CategoryMenu
            category={menu.category}
            current={recipe.view}
            top={menu.top}
            left={menu.left}
            onPick={(view) => {
              closeMenu(true);
              props.onView(view);
            }}
            onClose={() => closeMenu(true)}
          />
        </>
      )}
      {staleAnchor && props.stale && (
        <div
          className="stale-popover"
          role="dialog"
          aria-label="索引过期修复指引（只读）"
          style={{ top: staleAnchor.top, right: staleAnchor.right }}
        >
          <div className="stale-title">索引与当前工作区存在差异（只读）</div>
          <div className="stale-stats tabular">
            修改 {props.stale.changed} 个文件 · 删除 {props.stale.removed} 个文件
          </div>
          {props.stale.sample.length > 0 && (
            <ul className="stale-sample">
              {props.stale.sample.slice(0, 8).map((path) => (
                <li key={path} title={path}>{path}</li>
              ))}
            </ul>
          )}
          <p className="stale-hint">工作台只读，不会自行写盘；在终端重建索引后刷新页面即可。</p>
          <div className="stale-command">
            <code>karta index .</code>
            <button type="button" onClick={copyIndexCommand}>{staleCopied ? "已复制" : "复制命令"}</button>
          </div>
          {staleCopyError && <p className="stale-hint error">复制失败，请手动在终端执行上面的命令。</p>}
          <div className="stale-actions">
            <button
              type="button"
              onClick={() => {
                props.onDismissStale();
                setStaleAnchor(null);
              }}
            >忽略本次提醒</button>
          </div>
        </div>
      )}
    </>
  );
}