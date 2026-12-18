import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { clientFromLocation } from "./api/client";
import { archParams } from "./state/params";
import type {
  AlignmentRibbon,
  ArchEdge,
  ArchNode,
  ContributingView,
  DataClient,
  DomainAlignmentView as DomainAlignmentProjection,
  DomainFile,
  DomainFileEdge,
  DomainGovernanceDomain,
  DomainGovernanceEdge,
  DomainGovernanceView as DomainGovernanceProjection,
  GitDiffQuery,
  SymbolHit,
  ViewFilters,
  ViewKind,
} from "./api/types";
import { ImpactPanel } from "./components/panels/BlastPanel";
import { canImpactNode, canImpactTargetId } from "./components/base/inspectorContext";
import { LeftSidebar, type SidebarPanel } from "./components/shell/LeftSidebar";
import { RightInspector } from "./components/shell/RightInspector";
import { SearchPalette } from "./components/shell/SearchPalette";
import { TopBar } from "./components/shell/TopBar";
import { ImpactStatusProvider } from "./components/shell/ViewShell";
import type { InspectorNode, InspectorValue, SourceRequest } from "./shared/ui";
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
import { ArchView, inspectorFromArch, pickAutoExpandGroup, type PendingExpansion } from "./views/arch/ArchView";
import { ButterflyView } from "./views/explore/ButterflyView";
import { DsmView } from "./views/dsm/DsmView";
import { PathView } from "./views/explore/PathView";
import { TreemapView } from "./views/domains/TreemapView";
import { assessExpansion, collapseWithDescendants } from "./shared/expansion";
import { commonDirectory } from "./shared/dsmDrill";
import { initialImpactTargets } from "./shared/overlayStyle";
import {
  focusedDomain,
  inspectorFromAlignmentRibbon,
  inspectorFromDock,
  inspectorFromDomain,
  inspectorFromDomainFile,
  type DomainEdgeContext,
} from "./shared/domainGovernanceShared";

const RECIPE_STORAGE_KEY = "karta.view-recipe.v1";
const THEME_STORAGE_KEY = "karta.theme.v1";
/** Activity Bar 固定宽；左栏可拖拽的是面板内容区（220–420px）。 */
const LEFT_ACTIVITY_WIDTH = 44;
const LEFT_PANEL_DEFAULT_WIDTH = 260;
const LEFT_PANEL_MIN_WIDTH = 220;
const LEFT_PANEL_MAX_WIDTH = 420;

const FlowView = lazy(() => import("./views/flow/FlowView").then((module) => ({ default: module.FlowView })));
/** `views/domains` 只通过主视图门面暴露给装配层：视图、大纲与审计队列共享同一动态 chunk。 */
const loadDomainFeature = () => import("./views/domains/DomainGovernanceView");
const DomainGovernanceView = lazy(() =>
  loadDomainFeature().then((module) => ({ default: module.DomainGovernanceView })));
const DomainAuditQueue = lazy(() =>
  loadDomainFeature().then((module) => ({ default: module.DomainAuditQueue })));
const DomainOutline = lazy(() =>
  loadDomainFeature().then((module) => ({ default: module.DomainOutline })));
const loadAlignmentFeature = () => import("./views/domains/DomainAlignmentView");
const DomainAlignmentView = lazy(() =>
  loadAlignmentFeature().then((module) => ({ default: module.DomainAlignmentView })));
const AlignmentMisplacedPanel = lazy(() =>
  loadAlignmentFeature().then((module) => ({ default: module.AlignmentMisplacedPanel })));
const ContractsView = lazy(() =>
  import("./views/contracts/ContractsView").then((module) => ({ default: module.ContractsView })));
const DataModelView = lazy(() =>
  import("./views/data-model/DataModelView").then((module) => ({ default: module.DataModelView })));
const ReflexionView = lazy(() =>
  import("./views/domains/ReflexionView").then((module) => ({ default: module.ReflexionView })));
const EventsView = lazy(() =>
  import("./views/contracts/EventsView").then((module) => ({ default: module.EventsView })));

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
  /** Activity Bar 三面板互斥；默认 Explorer，URL 带影响面时直接落在影响面。 */
  const [activeLeftPanel, setActiveLeftPanel] = useState<SidebarPanel>(
    () => (initialRecipe.impact ? "impact" : "explorer"),
  );
  const [leftWidth, setLeftWidth] = useState(LEFT_PANEL_DEFAULT_WIDTH);
  const [rightOpen, setRightOpen] = useState(false);
  const [rightWidth, setRightWidth] = useState(360);
  const [searchOpen, setSearchOpen] = useState(false);
  const [inspector, setInspector] = useState<InspectorValue | null>(null);
  const [sourceRequest, setSourceRequest] = useState<SourceRequest | null>(null);
  const [impactTargets, setImpactTargets] = useState<string[]>([]);
  const [impactDepthLimit, setImpactDepthLimit] = useState(3);
  const [diffLoading, setDiffLoading] = useState(false);
  const [diffError, setDiffError] = useState<string | null>(null);
  const [diffNote, setDiffNote] = useState<string | null>(null);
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
  /** Alluvial 当前作用域投影：上报后右侧检视器「错放明细」标签复用，避免重复请求。 */
  const [alignmentProjection, setAlignmentProjection] = useState<DomainAlignmentProjection | null>(null);
  /** 递增后请求右侧检视器从「错放明细」切回「证据与源码」展示画布选中的对象。 */
  const [inspectorEvidenceFocus, setInspectorEvidenceFocus] = useState(0);
  useEffect(() => {
    if (recipe.view !== "alignment") setAlignmentProjection(null);
  }, [recipe.view]);
  const [auditFile, setAuditFile] = useState<string | null>(null);
  /** 写回 karta.arch.toml 成功后递增：视图与审计队列一起重新拉投影。 */
  const [domainRefresh, setDomainRefresh] = useState(0);
  /** L2 原地展开文件：按业务域保存，左栏树与画布卡片共用同一份集合。 */
  const [domainExpandedByDomain, setDomainExpandedByDomain] = useState<Record<string, string[]>>({});
  const activeDomainId = useMemo(
    () => (domainProjection ? focusedDomain(recipe, domainProjection.domains)?.id ?? null : null),
    [domainProjection, recipe],
  );
  const activeDomainExpanded = activeDomainId ? (domainExpandedByDomain[activeDomainId] ?? []) : [];
  const toggleDomainFile = useCallback((file: string) => {
    if (!activeDomainId) return;
    setDomainExpandedByDomain((previous) => {
      const current = previous[activeDomainId] ?? [];
      const next = current.includes(file)
        ? current.filter((item) => item !== file)
        : [...current, file].sort((left, right) => left.localeCompare(right));
      return { ...previous, [activeDomainId]: next };
    });
  }, [activeDomainId]);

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
    // 只有真实图节点才能作为影响面震源；group:/domain: 等容器节点点选后只查看定义/说明，
    // 绝不把非法 ID 送进 /api/impact（否则右栏会显示「未找到符号: group:…」）。
    if (recipe.impact && canImpactNode(node)) {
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
  const chooseEvidence = (title: string, view: ContributingView, edge?: ArchEdge) => {
    setInspector({ type: "evidence", title, view, ...(edge ? { edge } : {}) });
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
      // 证据树与架构图同口径：只走物理工程结构。
      tree_mode: "physical",
      edge_ids: edge.evidence_ids ?? [],
      filters: recipe.filters,
    }).then((view) => {
      chooseEvidence(title, view, edge);
    }).catch((reason: unknown) => {
      const detail = reason instanceof Error ? reason.message : String(reason);
      setInspector({ type: "evidence", title: `${title} · 证据加载失败: ${detail}`, view: emptyContributing(edge.src, edge.dst) });
      openInspector();
    });
  };
  /**
   * 业务域边界（L1）域间边 → 标准 contributing 证据树。
   *
   * `domain:<id>` 端点只在逻辑域口径下有定义；HTTP Bridge 读取 karta.arch.toml，
   * WASM 从已建立的 domains 增量缓存取同一份 spec，两条路径返回同一棵三层树。
   */
  const chooseDomainEdge = (edge: DomainGovernanceEdge, context: DomainEdgeContext) => {
    const title = `业务域依赖 · ${context.srcLabel} → ${context.dstLabel}`
      + `${context.cycleIndex !== null ? ` · ↺ 域间循环 #${context.cycleIndex}` : ""}`;
    void client.contributing(`domain:${edge.src}`, `domain:${edge.dst}`, {
      limit: 500,
      tree_mode: "logical_domain",
      // 业务域投影的 file_edges 含类型边；证据树同口径才能与 ref_count 对上。
      filters: { ...recipe.filters, include_type_only: true },
    }).then((view) => {
      chooseEvidence(title, { ...view, src: context.srcLabel, dst: context.dstLabel });
    }).catch((reason: unknown) => {
      const detail = reason instanceof Error ? reason.message : String(reason);
      setInspector({
        type: "evidence",
        title: `${title} · 证据加载失败: ${detail}`,
        view: emptyContributing(context.srcLabel, context.dstLabel),
      });
      openInspector();
    });
  };
  /** 业务域边界（L2）域内文件边 → 标准 contributing 文件对证据树。 */
  const chooseDomainFileEdge = (edge: DomainFileEdge, _domain: DomainGovernanceDomain) => {
    const title = `文件依赖 · ${edge.src} → ${edge.dst}`;
    void client.contributing(`file:${edge.src}`, `file:${edge.dst}`, {
      limit: 500,
      tree_mode: "logical_domain",
      filters: { ...recipe.filters, include_type_only: true },
    }).then((view) => {
      chooseEvidence(title, { ...view, src: edge.src, dst: edge.dst });
    }).catch((reason: unknown) => {
      const detail = reason instanceof Error ? reason.message : String(reason);
      setInspector({
        type: "evidence",
        title: `${title} · 证据加载失败: ${detail}`,
        view: emptyContributing(edge.src, edge.dst),
      });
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
  const runGitDiffImpact = useCallback((request: GitDiffQuery = {}) => {
    setDiffLoading(true);
    setDiffError(null);
    setDiffNote(null);
    void client.gitDiff(request).then((diff) => {
      const focus = recipe.focus && canImpactTargetId(recipe.focus) ? recipe.focus : null;
      const nextTargets = initialImpactTargets(null, focus, diff);
      setImpactTargets(nextTargets);
      setActiveLeftPanel("impact");
      setLeftOpen(true);
      if (!recipe.impact) commit({ ...recipe, impact: true });
      if (!diff.available) {
        setDiffNote("当前模式或 git 状态无法读取该基线；离线 WASM 不提供 git diff。");
      } else if (nextTargets.length === 0) {
        setDiffNote("该基线没有改动文件，可切换基线或手动添加震源。");
      }
    }).catch((reason: unknown) => {
      setImpactTargets([]);
      setDiffError(reason instanceof Error ? reason.message : String(reason));
    }).finally(() => setDiffLoading(false));
  }, [client, commit, recipe]);
  const closeImpact = () => {
    setImpactTargets([]);
    setDiffError(null);
    setDiffNote(null);
    if (recipe.impact) commit({ ...recipe, impact: false });
    setActiveLeftPanel((panel) => (panel === "impact" ? "explorer" : panel));
  };
  const addImpactTarget = useCallback((id: string) => {
    const target = id.trim();
    if (!canImpactTargetId(target)) return;
    setImpactTargets((previous) => (previous.includes(target) ? previous : [...previous, target]));
    setDiffError(null);
    setDiffNote(null);
    setActiveLeftPanel("impact");
    setLeftOpen(true);
    if (!recipe.impact) commit({ ...recipe, impact: true });
  }, [commit, recipe]);
  const removeImpactTarget = (id: string) => {
    setImpactTargets((previous) => previous.filter((target) => target !== id));
  };
  const clearImpactTargets = () => {
    setImpactTargets([]);
    setDiffError(null);
    setDiffNote(null);
  };
  const selectLeftPanel = (panel: SidebarPanel) => {
    // 点击已激活图标：收起左栏；再次点顶栏 ◧ 或任意图标恢复该面板。
    if (leftOpen && activeLeftPanel === panel) {
      setLeftOpen(false);
      return;
    }
    setActiveLeftPanel(panel);
    setLeftOpen(true);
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
      recipe.view !== "domain_governance"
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
    if (!canImpactTargetId(id)) return;
    setImpactTargets([id]);
    setDiffError(null);
    setDiffNote(null);
    // 左列表 → 右源码：影响面在左栏 Activity Bar 第 2 项，不在右栏堆叠。
    setActiveLeftPanel("impact");
    setLeftOpen(true);
    if (!recipe.impact) commit({ ...recipe, impact: true });
  }, [commit, recipe]);

  // 上下文动作「Flow → Path」与「Contract Handler → Flow」由各自视图工具栏渲染
  // （components/base/viewActions.tsx）；App/TopBar 不再维护全局 contextShortcut 管道。
  const startResize = (side: "left" | "right", startX: number) => {
    const initial = side === "left" ? leftWidth : rightWidth;
    const onMove = (event: PointerEvent) => {
      const delta = event.clientX - startX;
      if (side === "left") {
        setLeftWidth(Math.max(LEFT_PANEL_MIN_WIDTH, Math.min(LEFT_PANEL_MAX_WIDTH, initial + delta)));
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
    if (!recipe.impact) return;
    setActiveLeftPanel("impact");
    setLeftOpen(true);
    if (impactTargets.length > 0) return;
    if (recipe.focus && canImpactTargetId(recipe.focus)) {
      setImpactTargets([recipe.focus]);
      return;
    }
    void client.gitDiff().then((diff) => {
      const focus = recipe.focus && canImpactTargetId(recipe.focus) ? recipe.focus : null;
      setImpactTargets(initialImpactTargets(null, focus, diff));
    }).catch(() => setImpactTargets([]));
  }, [recipe.impact]);

  useEffect(() => {
    const keyboard = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setSearchOpen(true);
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
  }, [commit, recipe]);

  /**
   * 拖拽条是覆盖在面板接缝上的 6px 命中区（左右各压 3px），不占独立网格轨道：
   * 这样画布头能无缝接到左右侧栏，两端不再露出背景缝隙。
   */
  const RESIZER_WIDTH = 6;
  const RESIZER_OVERHANG = RESIZER_WIDTH / 2;
  const gridStyle = {
    gridTemplateColumns: [
      leftOpen ? `${leftWidth + LEFT_ACTIVITY_WIDTH}px` : "",
      "minmax(320px, 1fr)",
      rightOpen ? `${rightWidth}px` : "",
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
        onToggleLeft={() => setLeftOpen((value) => !value)}
        onToggleRight={() => setRightOpen((value) => {
          const next = !value;
          if (next && window.innerWidth < 1100) setLeftOpen(false);
          return next;
        })}
        onToggleTheme={toggleTheme}
        onView={chooseView}
        onCategory={chooseCategory}
        onSearch={() => setSearchOpen(true)}
      />
      <div className="workbench-grid" style={gridStyle}>
        {leftOpen && (
          <>
            <LeftSidebar
              client={client}
              architecture={architecture.data}
              recipe={recipe}
              filters={recipe.filters}
              businessEmpty={businessEmpty}
              activePanel={activeLeftPanel}
              onSelectPanel={selectLeftPanel}
              impactCount={impactTargets.length}
              impactPanel={(
                <ImpactPanel
                  data={impact.data}
                  loading={impact.loading}
                  error={impact.error}
                  targets={impactTargets}
                  depth={impactDepthLimit}
                  onDepth={setImpactDepthLimit}
                  onClose={closeImpact}
                  onUseDiff={runGitDiffImpact}
                  onAddTarget={addImpactTarget}
                  onRemoveTarget={removeImpactTarget}
                  onClearTargets={clearImpactTargets}
                  diffLoading={diffLoading}
                  diffError={diffError}
                  diffNote={diffNote}
                  onNode={chooseNode}
                  onSource={(file, line) => {
                    setSourceRequest({ file, line });
                    openInspector();
                  }}
                />
              )}
              stale={visibleStale}
              domainOutline={(
                <Suspense fallback={null}>
                  <DomainOutline
                    view={domainProjection ?? null}
                    focus={recipe.focus}
                    onSelectDomain={(domain) => chooseNode(inspectorFromDomain(domain))}
                    onFocusDomain={(domain) => {
                      const active = (recipe.focus ?? "").replace(/^domain:/, "") === domain.id;
                      if (!active) commit({ ...recipe, view: "domain_governance", focus: domain.id });
                    }}
                    onSelectFile={(file: DomainFile) => {
                      setAuditFile(file.file);
                      chooseNode(inspectorFromDomainFile(file));
                    }}
                    onSelectDockGroup={(group) => chooseNode(inspectorFromDock(group))}
                    {...(activeDomainId !== null ? {
                      expandedFiles: activeDomainExpanded,
                      onToggleFile: toggleDomainFile,
                    } : {})}
                  />
                </Suspense>
              )}
              onDismissStale={() => setDismissedStale(staleKey)}
              onHealthNode={chooseNode}
              onHealthSource={(file, line) => {
                setSourceRequest({ file, line });
                openInspector();
              }}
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
              className="pane-resizer pane-resizer-left"
              style={{ left: `${leftWidth + LEFT_ACTIVITY_WIDTH - RESIZER_OVERHANG}px` }}
              role="separator"
              aria-orientation="vertical"
              aria-label="调整左侧栏宽度"
              title="拖拽调整宽度，双击复位"
              onPointerDown={(event) => {
                event.preventDefault();
                startResize("left", event.clientX);
              }}
              onDoubleClick={() => setLeftWidth(LEFT_PANEL_DEFAULT_WIDTH)}
            />
          </>
        )}
        <main className="center-stage">
          <ImpactStatusProvider
            status={{
              active: recipe.impact,
              targetCount: impactTargets.length,
              loading: impact.loading,
              error: impact.error,
              onExit: closeImpact,
            }}
          >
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
                  onEdge={chooseDomainEdge}
                  onFileEdge={chooseDomainFileEdge}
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
                  expandedFiles={activeDomainExpanded}
                  onToggleExpandedFile={toggleDomainFile}
                />
              </Suspense>
            )}
            {recipe.view === "alignment" && (
              <Suspense fallback={<div className="view-message"><span className="spinner" />正在计算物理-逻辑对齐…</div>}>
                <DomainAlignmentView
                  client={client}
                  filters={recipe.filters}
                  recipe={recipe}
                  onRecipe={commit}
                  onNode={(node) => {
                    setInspectorEvidenceFocus((value) => value + 1);
                    chooseNode(node);
                  }}
                  onBusinessEmpty={setBusinessEmpty}
                  onViewData={setAlignmentProjection}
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
                recipe={recipe}
                onRecipe={commit}
                audit={audit.data}
                impact={impact.data}
                onNode={chooseNode}
                onDrill={(node) => commit({ ...recipe, view: "butterfly", focus: node.id })}
              />
            )}
            </div>
          </ImpactStatusProvider>
        </main>
        {rightOpen && (
          <>
            <div
              className="pane-resizer pane-resizer-right"
              style={{ right: `${rightWidth - RESIZER_OVERHANG}px` }}
              role="separator"
              aria-orientation="vertical"
              aria-label="调整右侧栏宽度"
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
              auditLabel={recipe.view === "alignment" ? "错放明细" : "域审计"}
              evidenceFocusToken={inspectorEvidenceFocus}
              auditPanel={
                recipe.view === "domain_governance" && domainProjection ? (
                  <Suspense fallback={null}>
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
                  </Suspense>
                ) : recipe.view === "alignment" && alignmentProjection ? (
                  <Suspense fallback={<div className="view-message"><span className="spinner" />正在加载错放明细…</div>}>
                    <AlignmentMisplacedPanel
                      view={alignmentProjection}
                      selectedRibbon={recipe.alignmentSelected}
                      onPick={(ribbon: AlignmentRibbon) => {
                        const index = alignmentProjection.ribbons.indexOf(ribbon);
                        const ribbonId = index >= 0 ? `r${index}` : null;
                        // 再点一次已选条目即取消高亮；不需要额外的「清除选中」按钮。
                        const nextSelected = ribbonId !== null && recipe.alignmentSelected === ribbonId
                          ? null
                          : ribbonId;
                        commit(normalizeRecipe({
                          ...recipe,
                          alignmentSelected: nextSelected,
                        }));
                        chooseNode(inspectorFromAlignmentRibbon(
                          {
                            left_id: ribbon.left_id,
                            right_id: ribbon.right_id,
                            file_count: ribbon.file_count,
                            loc: ribbon.loc,
                            is_misplaced: ribbon.is_misplaced,
                            misplaced_file_count: ribbon.misplaced_file_count ?? (ribbon.is_misplaced ? ribbon.file_count : 0),
                            sample_files: ribbon.sample_files,
                          },
                          alignmentProjection.left_nodes.find((node) => node.id === ribbon.left_id),
                          alignmentProjection.right_nodes.find((node) => node.id === ribbon.right_id),
                        ));
                      }}
                    />
                  </Suspense>
                ) : undefined
              }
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