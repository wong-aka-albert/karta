import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { clientFromLocation } from "./api/client";
import { archParams } from "./api/params";
import type {
  ArchEdge,
  ArchNode,
  ContributingView,
  DataClient,
  DomainGovernanceView as DomainGovernanceProjection,
  SymbolHit,
  ViewFilters,
  ViewKind,
} from "./api/types";
import { AuditPanel } from "./components/AuditPanel";
import { DomainAuditQueue } from "./components/DomainAuditQueue";
import { BlastPanel } from "./components/BlastPanel";
import { LeftSidebar } from "./components/LeftSidebar";
import { RightInspector } from "./components/RightInspector";
import { SearchPalette } from "./components/SearchPalette";
import { TopBar } from "./components/TopBar";
import type { InspectorNode, InspectorValue, SourceRequest } from "./components/ui";
import { useData } from "./hooks/useData";
import { NavHistory } from "./state/navHistory";
import {
  browserCategoryStorage,
  categoryOfView,
  createCategoryMemory,
  targetViewForCategory,
  type ViewCategory,
} from "./state/navCategories";
import { defaultRecipe, normalizeRecipe, type ViewRecipe } from "./state/recipe";
import { parseRecipe, serializeRecipe } from "./state/recipeUrl";
import { ArchView, inspectorFromArch, type PendingExpansion } from "./views/ArchView";
import { pickAutoExpandGroup } from "./views/archAutoExpand";
import { ButterflyView } from "./views/ButterflyView";
import { DsmView } from "./views/DsmView";
import { PathView } from "./views/PathView";
import { TreemapView } from "./views/TreemapView";
import { assessExpansion, collapseWithDescendants } from "./views/expansion";
import { commonDirectory } from "./views/dsmDrill";
import { initialImpactTargets } from "./views/overlayStyle";

const RECIPE_STORAGE_KEY = "karta.view-recipe.v1";
const THEME_STORAGE_KEY = "karta.theme.v1";

const FlowView = lazy(() => import("./views/FlowView").then((module) => ({ default: module.FlowView })));
const DomainView = lazy(() => import("./views/DomainView").then((module) => ({ default: module.DomainView })));
const DomainGovernanceView = lazy(() =>
  import("./views/DomainGovernanceView").then((module) => ({ default: module.DomainGovernanceView })));
const DomainAlignmentView = lazy(() =>
  import("./views/DomainAlignmentView").then((module) => ({ default: module.DomainAlignmentView })));
const ContractsView = lazy(() =>
  import("./views/ContractsView").then((module) => ({ default: module.ContractsView })));
const DataModelView = lazy(() =>
  import("./views/DataModelView").then((module) => ({ default: module.DataModelView })));
const ReflexionView = lazy(() =>
  import("./views/ReflexionView").then((module) => ({ default: module.ReflexionView })));
const EventsView = lazy(() =>
  import("./views/EventsView").then((module) => ({ default: module.EventsView })));

function loadInitialRecipe(): ViewRecipe {
  if (window.location.hash.length > 1) return parseRecipe(window.location.hash);
  try {
    const stored = window.localStorage.getItem(RECIPE_STORAGE_KEY);
    if (stored) return parseRecipe(stored);
  } catch {
    // 隐私模式禁用存储时，URL 仍提供完整恢复能力。
  }
  return defaultRecipe();
}

function loadInitialTheme(): "dark" | "light" {
  const queryTheme = new URLSearchParams(window.location.search).get("theme");
  if (queryTheme === "light" || queryTheme === "dark") return queryTheme;
  try {
    const stored = window.localStorage.getItem(THEME_STORAGE_KEY);
    if (stored === "light" || stored === "dark") return stored;
  } catch {
    // ignore
  }
  return "light";
}

/** 证据请求失败时的空证据树：右栏仍给出明确的失败文案，而不是假装没有依赖。 */
function emptyContributing(src: string, dst: string): ContributingView {
  return { src, dst, total: 0, truncated: false, links: [], packages: [] };
}

export default function App() {
  const [client, setClient] = useState<DataClient | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    void clientFromLocation().then(setClient).catch((reason: unknown) => {
      setError(reason instanceof Error ? reason.message : String(reason));
    });
  }, []);
  if (error) return <div className="fatal-message"><strong>无法加载 karta 数据</strong><span>{error}</span></div>;
  if (!client) return <div className="fatal-message"><span className="spinner" /><strong>正在连接工作区…</strong></div>;
  return <Workbench client={client} />;
}

function Workbench({ client }: { client: DataClient }) {
  const [initialRecipe] = useState(loadInitialRecipe);
  const historyRef = useRef(new NavHistory<ViewRecipe>(
    initialRecipe,
    (left, right) => serializeRecipe(left) === serializeRecipe(right),
  ));
  const [recipe, setRecipe] = useState(initialRecipe);
  const [theme, setTheme] = useState<"dark" | "light">(loadInitialTheme);
  const [leftOpen, setLeftOpen] = useState(true);
  const [leftWidth, setLeftWidth] = useState(248);
  const [rightOpen, setRightOpen] = useState(false);
  const [rightWidth, setRightWidth] = useState(360);
  const [searchOpen, setSearchOpen] = useState(false);
  const [inspector, setInspector] = useState<InspectorValue | null>(null);
  const [sourceRequest, setSourceRequest] = useState<SourceRequest | null>(null);
  const [impactTargets, setImpactTargets] = useState<string[]>([]);
  const [impactDepthLimit, setImpactDepthLimit] = useState(3);
  const [dismissedStale, setDismissedStale] = useState<string | null>(null);
  /** 触碰软护栏的待确认展开；由画布内横幅处理，绝不弹原生 confirm。 */
  const [pendingExpansion, setPendingExpansion] = useState<PendingExpansion | null>(null);
  /**
   * 首屏单根自动展开只做一次：URL/缓存里已带 `expanded=` 或用户手动点过
   * `+`／`−` 之后就不再介入。
   */
  const autoExpandedRef = useRef<boolean>(
    initialRecipe.expanded.length > 0 || window.location.hash.includes("expanded="),
  );
  // 当前业务视图是否「仓库里根本没有这类数据」：由视图自己上报，左栏据此收起无效筛选。
  const [businessEmpty, setBusinessEmpty] = useState(false);
  useEffect(() => {
    setBusinessEmpty(false);
  }, [recipe.view]);
  /** 工作台最近访问形态；localStorage 不可用时仅内存记忆。 */
  const [categoryMemory] = useState(() => createCategoryMemory(browserCategoryStorage()));
  /**
   * 文件级业务域投影：`domain_governance` 视图拉取后上报，右侧审计队列复用同一份数据
   * （不再发第二次 `/api/view/domains`）。
   */
  const [domainProjection, setDomainProjection] = useState<DomainGovernanceProjection | null>(null);
  const [auditFile, setAuditFile] = useState<string | null>(null);
  /** 写回 karta.arch.toml 成功后递增：视图与审计队列一起重新拉投影。 */
  const [domainRefresh, setDomainRefresh] = useState(0);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    const themeColor = document.querySelector('meta[name="theme-color"]');
    if (themeColor) {
      themeColor.setAttribute("content", theme === "dark" ? "#0B0C0F" : "#FAF9F7");
    }
  }, [theme]);

  // 工作台「最近访问形态」记忆：只观察扁平 v= 值，不改 URL 语义。
  useEffect(() => {
    categoryMemory.remember(recipe.view);
  }, [categoryMemory, recipe.view]);

  const toggleTheme = useCallback(() => {
    const next = theme === "dark" ? "light" : "dark";
    setTheme(next);
    try {
      window.localStorage.setItem(THEME_STORAGE_KEY, next);
    } catch {
      // ignore
    }
  }, [theme]);

  const status = useData(() => client.status(), [client]);
  const stale = status.data?.stale ?? null;
  const staleKey = JSON.stringify(stale);
  const visibleStale = stale
    && (stale.changed > 0 || stale.removed > 0)
    && dismissedStale !== staleKey
    ? stale
    : null;
  const params = useMemo(() => archParams(recipe), [recipe]);
  const architecture = useData(() => client.arch(params), [client, params]);
  const audit = useData(
    () => recipe.audit ? client.audit() : Promise.resolve(null),
    [client, recipe.audit],
  );
  const impact = useData(
    () => recipe.impact && impactTargets.length > 0
      ? client.impact(impactTargets, impactDepthLimit, 50)
      : Promise.resolve(null),
    [client, recipe.impact, impactTargets, impactDepthLimit],
  );

  useEffect(() => {
    if (recipe.view !== "architecture" || autoExpandedRef.current) return;
    const data = architecture.data;
    if (!data) return;
    const groupPath = pickAutoExpandGroup(data, recipe.expanded);
    if (!groupPath) return;
    autoExpandedRef.current = true;
    // 走 setRecipe（不写历史）：首屏自动展开不该占掉一次「后退」。
    setRecipe((prev) => normalizeRecipe({ ...prev, expanded: [groupPath] }));
  }, [architecture.data, recipe.expanded, recipe.view]);

  useEffect(() => {
    const encoded = serializeRecipe(recipe);
    window.history.replaceState(null, "", `${window.location.pathname}${window.location.search}#${encoded}`);
    try {
      window.localStorage.setItem(RECIPE_STORAGE_KEY, encoded);
    } catch {
      // URL 已持久化；存储被禁用不影响当前会话。
    }
  }, [recipe]);
  useEffect(() => {
    const onHashChange = () => {
      if (window.location.hash.slice(1) === serializeRecipe(recipe)) return;
      const next = parseRecipe(window.location.hash);
      historyRef.current.push(next);
      setRecipe(next);
    };
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
  }, [recipe]);

  const openInspector = useCallback(() => {
    setRightOpen(true);
    if (window.innerWidth < 1100) {
      setLeftOpen(false);
    }
  }, []);

  const commit = useCallback((next: ViewRecipe) => {
    const normalized = normalizeRecipe(next);
    historyRef.current.push(normalized);
    setRecipe(normalized);
  }, []);
  const navigate = useCallback((direction: "back" | "forward") => {
    setRecipe(direction === "back" ? historyRef.current.back() : historyRef.current.forward());
  }, []);
  const returnFromButterfly = () => {
    if (historyRef.current.canBack) {
      navigate("back");
      return;
    }
    commit({ ...recipe, view: "butterfly", focus: null });
  };
  const chooseView = (view: ViewKind) => {
    if (view !== recipe.view) {
      setInspector(null);
      setSourceRequest(null);
      setRightOpen(false);
      setAuditFile(null);
      // 离开「业务领域与治理」工作台时丢掉文件级投影：审计队列不能展示别的过滤口径下的旧结论。
      if (categoryOfView(view) !== "domains") setDomainProjection(null);
    }
    commit({ ...recipe, view });
  };
  /** 顶栏工作台只切换「形态」：`v=` 保存的始终是子形态 ID，不写工作台 ID。 */
  const chooseCategory = (category: ViewCategory) => {
    chooseView(targetViewForCategory(category, recipe.view, categoryMemory));
  };
  const chooseNode = (node: InspectorNode) => {
    setInspector({ type: "node", node });
    setSourceRequest(null);
    openInspector();
    if (recipe.impact) {
      setImpactTargets([node.id]);
    }
  };
  const chooseEdge = (title: string, links: import("./api/types").PathEdge[]) => {
    setInspector({ type: "edge", title, links });
    const evidence = links.find((link) => link.file);
    const evidenceFile = evidence?.file;
    setSourceRequest(evidence && evidenceFile
      ? { file: evidenceFile, line: evidence.line }
      : null);
    openInspector();
  };
  /**
   * v1 证据树落点：右栏展示 Package → FilePair → file:line。
   *
   * 源码预览取第一条可定位调用点，点击树里任意一行仍会走 `onSource` 重新打开。
   */
  const chooseEvidence = (title: string, view: ContributingView) => {
    setInspector({ type: "evidence", title, view });
    const first = view.packages
      .flatMap((pkg) => pkg.file_pairs)
      .flatMap((pair) => pair.callsites)
      .find((site) => typeof site.file === "string" && site.file !== "");
    setSourceRequest(first?.file ? { file: first.file, line: first.line } : null);
    openInspector();
  };
  const chooseArchEdge = (edge: ArchEdge) => {
    const title = `聚合依赖 · ${edge.src} → ${edge.dst}`;
    const scope = recipe.archScope;
    void client.contributing(edge.src, edge.dst, {
      limit: 300,
      scope,
      tree_mode: recipe.archTreeMode,
      edge_ids: edge.evidence_ids ?? [],
      filters: recipe.filters,
    }).then((view) => {
      chooseEvidence(title, view);
    }).catch((reason: unknown) => {
      const detail = reason instanceof Error ? reason.message : String(reason);
      setInspector({ type: "evidence", title: `${title} · 证据加载失败: ${detail}`, view: emptyContributing(edge.src, edge.dst) });
      openInspector();
    });
  };
  /**
   * 逐级展开/收起：分组与目录都能点开，一层只放直接子目录与直属文件。
   *
   * 超过软护栏时不再弹浏览器原生确认框：改为在画布内挂一条柔性横幅，
   * 由用户选择「转到该目录 DSM」「进入此目录单独看」或「仍然展开」。
   */
  const toggleExpand = (node: ArchNode) => {
    if (node.kind !== "group" && node.kind !== "directory") return;
    // 用户亲手展开/收起过：首屏自动展开从此不再介入。
    autoExpandedRef.current = true;
    setPendingExpansion(null);
    if (recipe.expanded.includes(node.path)) {
      commit({ ...recipe, expanded: collapseWithDescendants(recipe.expanded, node.path) });
      return;
    }
    const assessment = assessExpansion(architecture.data?.nodes.length ?? 0, node);
    if (assessment.status === "allow") {
      commit({ ...recipe, expanded: [...recipe.expanded, node.path] });
      return;
    }
    setPendingExpansion({ node, status: assessment.status, projected: assessment.projected });
  };
  const forceExpand = (node: ArchNode) => {
    setPendingExpansion(null);
    autoExpandedRef.current = true;
    if (recipe.expanded.includes(node.path)) return;
    commit({ ...recipe, expanded: [...recipe.expanded, node.path] });
  };
  /** 进入某个目录作用域；空作用域即回到「全部」。 */
  const enterScope = (path: string | null) => {
    setPendingExpansion(null);
    autoExpandedRef.current = false;
    commit({ ...recipe, view: "architecture", archScope: path, expanded: [] });
  };
  /** 转到 DSM：目录里有子目录就按目录矩阵看，纯文件目录直接摊平成文件矩阵。 */
  const openInDsm = (scopePath: string | null, hasSubdirs: boolean) => {
    setPendingExpansion(null);
    commit({
      ...recipe,
      view: "dsm",
      dsmScope: scopePath,
      dsmGranularity: hasSubdirs ? "directory" : "file",
      dsmLimit: 0,
    });
  };
  const toggleImpact = () => {
    if (recipe.impact) {
      setImpactTargets([]);
      commit({ ...recipe, impact: false });
      return;
    }
    commit({ ...recipe, impact: true });
    const selected = inspector?.type === "node" ? inspector.node.id : recipe.focus;
    if (selected) setImpactTargets([selected]);
  };
  const useDiff = () => {
    void client.gitDiff().then((diff) => {
      setImpactTargets(initialImpactTargets(null, recipe.focus, diff));
    });
  };
  const copyRecipe = () => {
    const url = window.location.href;
    if (navigator.clipboard) {
      void navigator.clipboard.writeText(url).catch(() => window.prompt("复制视图配方 URL", url));
    } else {
      window.prompt("复制视图配方 URL", url);
    }
  };
  const importRecipe = () => {
    const value = window.prompt("粘贴含 ViewRecipe 的 URL 或 hash");
    if (!value?.trim()) return;
    const text = value.trim();
    commit(parseRecipe(text.includes("://") ? new URL(text).hash : text));
  };
  const chooseSearch = (hit: SymbolHit) => {
    // 搜索命中只有语法树信息，没有 1 跳上下文：不硬填 0，交给检视器按真实上下文回填，
    // 否则顶部「入度 0 / 出度 0」会和「引用 (19)」自相矛盾。
    chooseNode({
      id: hit.id,
      label: hit.label,
      kind: hit.kind,
      file: hit.file,
      line: hit.line,
      end_line: hit.end_line,
      ...(hit.signature ? { signature: hit.signature } : {}),
    });
    if (recipe.view === "flow") {
      commit({ ...recipe, view: "flow", focus: hit.id });
    } else if (
      recipe.view !== "domain"
      && recipe.view !== "domain_governance"
      && recipe.view !== "alignment"
      && recipe.view !== "contracts"
      && recipe.view !== "data_model"
      && recipe.view !== "reflexion"
      && recipe.view !== "events"
    ) {
      // 依赖全景里的搜索命中进入蝴蝶流；领域/契约/数据/聚类/事件各有自己的落点。
      commit({ ...recipe, view: "butterfly", focus: hit.id });
    }
  };

  const blastTarget = useCallback((id: string) => {
    setImpactTargets([id]);
    if (!recipe.impact) commit({ ...recipe, impact: true });
  }, [commit, recipe]);

  // 上下文动作「Flow → Path」与「Contract Handler → Flow」由各自视图工具栏渲染
  // （views/viewActions.tsx）；App/TopBar 不再维护全局 contextShortcut 管道。
  const startResize = (side: "left" | "right", startX: number) => {
    const initial = side === "left" ? leftWidth : rightWidth;
    const onMove = (event: PointerEvent) => {
      const delta = event.clientX - startX;
      if (side === "left") {
        setLeftWidth(Math.max(180, Math.min(420, initial + delta)));
      } else {
        setRightWidth(Math.max(260, Math.min(560, initial - delta)));
      }
    };
    const onUp = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
  };

  useEffect(() => {
    if (!recipe.impact || impactTargets.length > 0) return;
    if (recipe.focus) {
      setImpactTargets([recipe.focus]);
      return;
    }
    void client.gitDiff().then((diff) => {
      setImpactTargets(initialImpactTargets(null, recipe.focus, diff));
    });
  }, [recipe.impact]);

  useEffect(() => {
    const keyboard = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setSearchOpen(true);
        return;
      }
      if (event.altKey && event.key === "ArrowLeft") {
        event.preventDefault();
        navigate("back");
        return;
      }
      if (event.altKey && event.key === "ArrowRight") {
        event.preventDefault();
        navigate("forward");
        return;
      }
      const target = event.target as HTMLElement | null;
      if (target?.matches("input, textarea, select, [contenteditable=true]")) return;
      if (event.key === "[") {
        setLeftOpen((value) => !value);
      } else if (event.key === "]") {
        setRightOpen((value) => {
          const next = !value;
          if (next && window.innerWidth < 1100) setLeftOpen(false);
          return next;
        });
      } else if (event.key.toLowerCase() === "t") {
        commit({ ...recipe, reduce: !recipe.reduce });
      }
    };
    window.addEventListener("keydown", keyboard);
    return () => window.removeEventListener("keydown", keyboard);
  }, [commit, navigate, recipe]);

  /** 拖拽条轨道宽必须与 `.pane-resizer` 的 width 一致（6px），否则鼠标命中区与视觉差 2px。 */
  const RESIZER_TRACK = "6px";
  const gridStyle = {
    gridTemplateColumns: [
      leftOpen ? `${leftWidth}px ${RESIZER_TRACK}` : "",
      "minmax(320px, 1fr)",
      rightOpen ? `${RESIZER_TRACK} ${rightWidth}px` : "",
    ].filter(Boolean).join(" "),
  };

  return (
    <div className="workbench-shell">
      <TopBar
        client={client}
        recipe={recipe}
        activeCategory={categoryOfView(recipe.view)}
        theme={theme}
        leftOpen={leftOpen}
        rightOpen={rightOpen}
        canBack={historyRef.current.canBack}
        canForward={historyRef.current.canForward}
        onToggleLeft={() => setLeftOpen((value) => !value)}
        onToggleRight={() => setRightOpen((value) => {
          const next = !value;
          if (next && window.innerWidth < 1100) setLeftOpen(false);
          return next;
        })}
        onToggleTheme={toggleTheme}
        onBack={() => navigate("back")}
        onForward={() => navigate("forward")}
        onView={chooseView}
        onCategory={chooseCategory}
        onSearch={() => setSearchOpen(true)}
        onAudit={() => commit({ ...recipe, audit: !recipe.audit })}
        onImpact={toggleImpact}
        onCopyRecipe={copyRecipe}
        onImportRecipe={importRecipe}
        stale={visibleStale}
        onDismissStale={() => setDismissedStale(staleKey)}
      />
      <div className="workbench-grid" style={gridStyle}>
        {leftOpen && (
          <>
            <LeftSidebar
              architecture={architecture.data}
              recipe={recipe}
              filters={recipe.filters}
              businessEmpty={businessEmpty}
              onRecipe={commit}
              reduce={recipe.reduce}
              expandCross={recipe.expandCross}
              onFilters={(filters: ViewFilters) => commit({ ...recipe, filters })}
              onReduce={() => commit({ ...recipe, reduce: !recipe.reduce })}
              onExpandCross={() => commit({ ...recipe, expandCross: !recipe.expandCross })}
              onSelect={(node) => chooseNode(inspectorFromArch(node))}
              onToggleExpand={toggleExpand}
              onClose={() => setLeftOpen(false)}
            />
            <div
              className="pane-resizer"
              role="separator"
              aria-orientation="vertical"
              title="拖拽调整宽度，双击复位"
              onPointerDown={(event) => {
                event.preventDefault();
                startResize("left", event.clientX);
              }}
              onDoubleClick={() => setLeftWidth(248)}
            />
          </>
        )}
        <main className="center-stage">
          {(recipe.audit || recipe.impact) && (
            <div className="diagnostic-bars">
              {recipe.audit && (
                <AuditPanel
                  data={audit.data}
                  loading={audit.loading}
                  error={audit.error}
                  onClose={() => commit({ ...recipe, audit: false })}
                  onNode={chooseNode}
                  onSource={(file, line) => {
                    setSourceRequest({ file, line });
                    openInspector();
                  }}
                />
              )}
              {recipe.impact && (
                <BlastPanel
                  data={impact.data}
                  loading={impact.loading}
                  error={impact.error}
                  targets={impactTargets}
                  depth={impactDepthLimit}
                  onDepth={setImpactDepthLimit}
                  onClose={() => commit({ ...recipe, impact: false })}
                  onUseDiff={useDiff}
                  onNode={chooseNode}
                  onSource={(file, line) => {
                    setSourceRequest({ file, line });
                    openInspector();
                  }}
                />
              )}
            </div>
          )}
          <div className="stage-viewport">
            {recipe.view === "architecture" && (
              <ArchView
                data={architecture.data}
                loading={architecture.loading}
                error={architecture.error}
                recipe={recipe}
                onRecipe={commit}
                scope={recipe.archScope}
                pendingExpansion={pendingExpansion}
                audit={audit.data}
                impact={impact.data}
                onNode={chooseNode}
                onToggleExpand={toggleExpand}
                onEnterScope={enterScope}
                onForceExpand={forceExpand}
                onDismissExpansion={() => setPendingExpansion(null)}
                onOpenInDsm={openInDsm}
                onEdge={chooseArchEdge}
              />
            )}
            {recipe.view === "flow" && (
              <Suspense fallback={<div className="view-message"><span className="spinner" />正在加载执行流…</div>}>
                <FlowView
                  client={client}
                  recipe={recipe}
                  onRecipe={commit}
                  onNode={chooseNode}
                  onEdge={chooseEdge}
                />
              </Suspense>
            )}
            {recipe.view === "domain" && (
              <Suspense fallback={<div className="view-message"><span className="spinner" />正在加载领域模型…</div>}>
                <DomainView
                  client={client}
                  recipe={recipe}
                  onNode={chooseNode}
                  onEdge={chooseEdge}
                />
              </Suspense>
            )}
            {recipe.view === "contracts" && (
              <Suspense fallback={<div className="view-message"><span className="spinner" />正在加载接口契约…</div>}>
                <ContractsView
                  client={client}
                  recipe={recipe}
                  onRecipe={commit}
                  onNode={chooseNode}
                  onEdge={chooseEdge}
                  onImpact={blastTarget}
                  onBusinessEmpty={setBusinessEmpty}
                />
              </Suspense>
            )}
            {recipe.view === "data_model" && (
              <Suspense fallback={<div className="view-message"><span className="spinner" />正在加载数据模型…</div>}>
                <DataModelView
                  client={client}
                  recipe={recipe}
                  onRecipe={commit}
                  onNode={chooseNode}
                  onEdge={chooseEdge}
                  onImpact={blastTarget}
                  onView={chooseView}
                  onBusinessEmpty={setBusinessEmpty}
                />
              </Suspense>
            )}
            {recipe.view === "reflexion" && (
              <Suspense fallback={<div className="view-message"><span className="spinner" />正在加载业务域聚类…</div>}>
                <ReflexionView
                  client={client}
                  recipe={recipe}
                  onRecipe={commit}
                  onNode={chooseNode}
                  onEdge={chooseEdge}
                  onBusinessEmpty={setBusinessEmpty}
                />
              </Suspense>
            )}
            {recipe.view === "events" && (
              <Suspense fallback={<div className="view-message"><span className="spinner" />正在加载异步事件流…</div>}>
                <EventsView
                  client={client}
                  recipe={recipe}
                  onRecipe={commit}
                  onNode={chooseNode}
                  onEdge={chooseEdge}
                  onImpact={blastTarget}
                  onBusinessEmpty={setBusinessEmpty}
                />
              </Suspense>
            )}
            {recipe.view === "butterfly" && (
              <ButterflyView
                client={client}
                recipe={recipe}
                audit={audit.data}
                impact={impact.data}
                canBack={historyRef.current.canBack}
                onBack={returnFromButterfly}
                onRecipe={commit}
                onNode={chooseNode}
                onEdge={chooseEdge}
              />
            )}
            {recipe.view === "path" && (
              <PathView
                client={client}
                recipe={recipe}
                audit={audit.data}
                impact={impact.data}
                onRecipe={commit}
                onNode={chooseNode}
                onEdge={chooseEdge}
              />
            )}
            {recipe.view === "dsm" && (
              <DsmView
                client={client}
                theme={theme}
                recipe={recipe}
                onRecipe={commit}
                audit={audit.data}
                impact={impact.data}
                onEvidence={chooseEvidence}
                onSource={(file, line) => {
                  setSourceRequest({ file, line });
                  openInspector();
                }}
                onOpenInArch={(paths) => {
                  // 直接切到两条耦合路径的最深共同目录：逐级展开下，
                  // 「展开若干祖先」既啰嗦又可能被预算拦住，聚焦目录一定找得到节点。
                  setPendingExpansion(null);
                  autoExpandedRef.current = false;
                  commit({
                    ...recipe,
                    view: "architecture",
                    archScope: commonDirectory(paths),
                    expanded: [],
                  });
                }}
              />
            )}
            {recipe.view === "domain_governance" && (
              <Suspense fallback={<div className="view-message"><span className="spinner" />正在加载四角色域边界…</div>}>
                <DomainGovernanceView
                  client={client}
                  recipe={recipe}
                  filters={recipe.filters}
                  onRecipe={commit}
                  onNode={chooseNode}
                  onEdge={chooseEdge}
                  onView={chooseView}
                  onSelectFile={(file) => {
                    setAuditFile(file);
                    openInspector();
                  }}
                  onBusinessEmpty={setBusinessEmpty}
                  onViewData={(projection) => {
                    setDomainProjection(projection);
                    if (projection && auditFile && !projection.audit_queue.some((item) => item.file === auditFile)) {
                      setAuditFile(null);
                    }
                  }}
                  refreshToken={domainRefresh}
                />
              </Suspense>
            )}
            {recipe.view === "alignment" && (
              <Suspense fallback={<div className="view-message"><span className="spinner" />正在计算物理-逻辑对齐…</div>}>
                <DomainAlignmentView
                  client={client}
                  filters={recipe.filters}
                  onNode={chooseNode}
                  onBusinessEmpty={setBusinessEmpty}
                  refreshToken={domainRefresh}
                />
              </Suspense>
            )}
            {recipe.view === "treemap" && (
              <TreemapView
                client={client}
                theme={theme}
                filters={recipe.filters}
                mode={recipe.treemapMode}
                onMode={(mode) => commit({ ...recipe, treemapMode: mode })}
                audit={audit.data}
                impact={impact.data}
                onNode={chooseNode}
                onDrill={(node) => commit({ ...recipe, view: "butterfly", focus: node.id })}
              />
            )}
          </div>
        </main>
        {rightOpen && (
          <>
            <div
              className="pane-resizer"
              role="separator"
              aria-orientation="vertical"
              title="拖拽调整宽度，双击复位"
              onPointerDown={(event) => {
                event.preventDefault();
                startResize("right", event.clientX);
              }}
              onDoubleClick={() => setRightWidth(360)}
            />
            <RightInspector
              client={client}
              root={status.data?.root ?? ""}
              value={inspector}
              sourceRequest={sourceRequest}
              auditPanel={domainProjection && (
                recipe.view === "domain_governance" || recipe.view === "alignment"
              ) ? (
                  <DomainAuditQueue
                    client={client}
                    view={domainProjection}
                    filters={recipe.filters}
                    selectedFile={auditFile}
                    onSelectFile={setAuditFile}
                    onSource={(file, line) => {
                      setSourceRequest({ file, line });
                      openInspector();
                    }}
                    onNode={chooseNode}
                    onApplied={() => setDomainRefresh((value) => value + 1)}
                  />
                ) : null}
              onSource={(file, line) => {
                setSourceRequest({ file, line });
                openInspector();
              }}
              onClose={() => setRightOpen(false)}
              onFocusButterfly={(id) => commit({ ...recipe, view: "butterfly", focus: id })}
              onBlast={blastTarget}
              onTraceFlow={(id) => commit({ ...recipe, view: "flow", focus: id })}
              onExpandPure={recipe.view === "flow" ? () => commit({ ...recipe, flowShowPure: true }) : undefined}
            />
          </>
        )}
      </div>
      <SearchPalette open={searchOpen} client={client} onClose={() => setSearchOpen(false)} onSelect={chooseSearch} />
    </div>
  );
}