import { useEffect, useRef, useState, type ReactNode } from "react";
import type { ContributingView, DataClient, PathEdge, Relation, SourceLine, SourceResponse } from "../../api/types";
import { httpStatusClass } from "../../shared/flowShared";
import { ABSENT_RULE_HINT, absentRuleLine, absentRuleRelations } from "../../shared/domainGovernanceShared";
import { IconButton } from "../base/Button";
import {
  displayUnitName,
  displayUnitPath,
  evidenceFilePairCount,
  evidenceQualitativeHint,
  evidenceRelationCounts,
  evidenceSites,
} from "../base/dependencyInsight";
import { canImpactNode, canQuerySymbolContext, isExecutableSymbol, splitNodeReferences } from "../base/inspectorContext";
import {
  edgeScopeLabel,
  endpointPresentation,
  fileName,
  highlightCodeLine,
  initialSourceWindow,
  kindIcon,
  nodeKindLabel,
  PROVENANCE_HINTS,
  relationHint,
  relationPresentation,
  relationShortLabel,
  shortPath,
  visibilityOf,
  type InspectorNode,
  type InspectorValue,
  type SourceRequest,
} from "../../shared/ui";

interface Props {
  client: DataClient;
  root: string;
  value: InspectorValue | null;
  sourceRequest: SourceRequest | null;
  onSource(file: string, line: number): void;
  onClose(): void;
  /**
   * 侧栏第二主标签的内容（如域审计队列或错放明细）：与「证据与源码」互斥显示，
   * 不占证据段或源码预览的滚动空间。
   */
  auditPanel?: ReactNode;
  /** 第二主标签标题；缺省「域审计」，Alluvial 复用同一侧栏插槽显示「错放明细」。 */
  auditLabel?: string;
  /** 递增令牌：画布主动选中对象时请求切回「证据与源码」；列表内点选不改变当前标签。 */
  evidenceFocusToken?: number;
  /** 跨视图跳转枢纽：把当前符号带到蝴蝶流/影响面/执行流。 */
  onFocusButterfly?(id: string): void;
  onBlast?(id: string): void;
  onTraceFlow?(id: string): void;
  /** 业务流程：把被折叠的纯工具节点展开（切到「显示纯工具节点」）。 */
  onExpandPure?: (() => void) | undefined;
}

function RelationCard({
  link,
  active,
  onSource,
}: {
  link: PathEdge;
  active: boolean;
  onSource(file: string, line: number): void;
}) {
  const relation = relationPresentation(link.relation);
  const source = endpointPresentation(link.src);
  const target = endpointPresentation(link.dst);
  const confidenceTitle = link.confidence === "EXTRACTED"
    ? "解析器直接从源码语法确认此关系"
    : "调用写在源码中；目标由唯一名称、限定路径或导入范围解析，多义目标不会落边";
  return (
    <button
      className={`relation-card ${active ? "active" : ""}`}
      onClick={() => link.file && onSource(link.file, link.line)}
      title="查看此关系的真实源码证据"
    >
      <span className="relation-card-head">
        <strong>{relation.action}关系</strong>
        <span className={`evidence-badge ${link.confidence.toLowerCase()}`} title={confidenceTitle}>
          {link.confidence === "EXTRACTED" ? "源码直接确认" : "跨文件目标"}
        </span>
      </span>
      <span className="relation-endpoint">
        <span className="endpoint-role">{relation.sourceRole}</span>
        <strong title={link.src}>{source.name}</strong>
        {source.file && <code>{source.file}</code>}
      </span>
      <span className="relation-connector" aria-hidden="true">↓</span>
      <span className="relation-endpoint target">
        <span className="endpoint-role">{relation.targetRole}</span>
        <strong title={link.dst}>{target.name}</strong>
        {target.file && <code>{target.file}</code>}
      </span>
      <span className="relation-evidence">
        {link.file ? `证据 ${link.file}:${link.line}` : "此关系没有位置证据"}
        {link.file && <span>查看源码 ↗</span>}
      </span>
    </button>
  );
}

const SNIPPET_EXPAND_CHUNK = 80;
const FULL_EXPAND_CHUNK = 500;
const WRAP_STORAGE_KEY = "karta.inspector.wrap.v1";
const FULL_FILE_STORAGE_KEY = "karta.inspector.full-file.v1";

function loadInspectorPref(key: string): boolean {
  try {
    return window.localStorage.getItem(key) === "1";
  } catch {
    return false;
  }
}

function saveInspectorPref(key: string, value: boolean): void {
  try {
    window.localStorage.setItem(key, value ? "1" : "0");
  } catch {
    // 存储被禁用时保持当前会话状态即可。
  }
}

/**
 * v1 证据树：Package → FilePair → 调用点（§5.5）。
 *
 * 每个文件对是一张可折叠卡片：头部显示短文件名 + `N 处`，行内固定三列对齐
 * （关系 58px / 仅 `:行号` / 标记）。弱化常规「精确 / #id」，只突出「启发式」与「测试」。
 */
function EvidenceTree({
  view,
  activeEdgeId,
  onSource,
  relationFilter,
}: {
  view: ContributingView;
  /** 仅当前选中的那一条原始边高亮；同文件同行可能有多个独立目标，不能按行号判断。 */
  activeEdgeId: number | null;
  onSource(file: string, line: number, edgeId: number): void;
  relationFilter: Relation | "all";
}) {
  const [collapsedPairs, setCollapsedPairs] = useState<Set<string>>(() => new Set());
  const togglePair = (key: string) => {
    setCollapsedPairs((previous) => {
      const next = new Set(previous);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };
  const visiblePackages = view.packages
    .map((pkg) => ({
      ...pkg,
      file_pairs: pkg.file_pairs
        .map((pair) => ({
          ...pair,
          callsites: relationFilter === "all"
            ? pair.callsites
            : pair.callsites.filter((site) => site.relation === relationFilter),
        }))
        .filter((pair) => pair.callsites.length > 0),
    }))
    .filter((pkg) => pkg.file_pairs.length > 0);
  return (
    <div className="evidence-tree">
      {view.packages.length === 0 && (
        <div className="empty-state">此耦合没有文件级证据：可能是清单声明、间接可达，或后端未返回证据树。</div>
      )}
      {view.packages.length > 0 && visiblePackages.length === 0 && (
        <div className="empty-state">该关系类型下没有引用行。</div>
      )}
      {visiblePackages.map((pkg) => (
        <section className="evidence-package" key={pkg.id}>
          <header className="evidence-package-head" title={pkg.id}>
            <strong title={displayUnitPath(pkg.src_package)}>{displayUnitName(pkg.src_package)}</strong>
            <span aria-hidden="true">→</span>
            <strong title={displayUnitPath(pkg.dst_package)}>{displayUnitName(pkg.dst_package)}</strong>
            <span
              className="tabular"
              title={`${pkg.file_pairs.length} 组不同的「来源文件 → 目标文件」`}
            >涉及 {pkg.file_pairs.length} 组文件</span>
          </header>
          {pkg.file_pairs.map((pair) => {
            const pairKey = `${pkg.id}:${pair.src_file}→${pair.dst_file}`;
            const collapsed = collapsedPairs.has(pairKey);
            return (
              <section className={`evidence-pair${collapsed ? " collapsed" : ""}`} key={pairKey}>
                <button
                  type="button"
                  className="evidence-pair-head"
                  aria-expanded={!collapsed}
                  title={`${pair.src_file} → ${pair.dst_file}`}
                  onClick={() => togglePair(pairKey)}
                >
                  <span className="evidence-pair-toggle" aria-hidden="true">{collapsed ? "▸" : "▾"}</span>
                  <strong className="evidence-pair-file" title={pair.src_file}>{fileName(pair.src_file)}</strong>
                  <span className="evidence-pair-arrow" aria-hidden="true">→</span>
                  <strong className="evidence-pair-file" title={pair.dst_file}>{fileName(pair.dst_file)}</strong>
                  <span className="evidence-pair-count tabular">{pair.callsites.length} 处</span>
                </button>
                {!collapsed && (
                  <div className="evidence-pair-body">
                    {pair.callsites.map((site) => {
                      const active = activeEdgeId !== null && site.edge_id === activeEdgeId;
                      const sourceName = endpointPresentation(site.src).name;
                      const targetName = endpointPresentation(site.dst).name;
                      const endpointLabel = `${sourceName} → ${targetName}`;
                      const locationTitle = site.file
                        ? `${site.file}:${site.line} · ${endpointLabel}`
                        : `${endpointLabel}（该关系没有位置证据）`;
                      return (
                        <button
                          key={`${site.edge_id}:${site.file ?? ""}:${site.line}:${site.relation}`}
                          type="button"
                          className={`evidence-row${active ? " active" : ""}`}
                          disabled={!site.file}
                          title={site.file ? `跳到 ${site.file}:${site.line} · ${endpointLabel}` : "该关系没有位置证据"}
                          onClick={() => {
                            if (site.file) onSource(site.file, site.line, site.edge_id);
                          }}
                        >
                          <span className="evidence-relation" title={relationHint(site.relation)}>
                            {relationShortLabel(site.relation)}
                          </span>
                          <span className="evidence-location" title={locationTitle}>
                            <span className={`evidence-line${site.file ? " tabular" : ""}`}>
                              {site.file ? `:${site.line}` : "无位置"}
                            </span>
                            {/* 同一行可能同时引用多个目标符号（各自是独立原始边）：显示目标名，避免看起来像重复行。 */}
                            <span className="evidence-target" title={`${site.src} → ${site.dst}`}>
                              {site.file ? "→ " : ""}{targetName}
                            </span>
                          </span>
                          <span className="evidence-tags">
                            <span
                              className={`evidence-flag confidence-${site.confidence.toLowerCase()}`}
                              title={PROVENANCE_HINTS[site.provenance]}
                            >{site.confidence === "INFERRED" ? "启发式" : "精确"}</span>
                            {site.scope !== "production" && (
                              <span
                                className={`evidence-flag scope-${site.scope}`}
                                title={`作用域：${edgeScopeLabel(site.scope)}`}
                              >{site.scope === "test" ? "测试" : edgeScopeLabel(site.scope)}</span>
                            )}
                            <span className="evidence-edge-id tabular" title={`原始边 #${site.edge_id}`}>#{site.edge_id}</span>
                          </span>
                        </button>
                      );
                    })}
                  </div>
                )}
              </section>
            );
          })}
        </section>
      ))}
    </div>
  );
}

function mergeSourceLines(first: SourceLine[], second: SourceLine[]): SourceLine[] {
  const seen = new Set<number>();
  const merged: SourceLine[] = [];
  for (const item of [...first, ...second]) {
    if (seen.has(item.number)) continue;
    seen.add(item.number);
    merged.push(item);
  }
  return merged;
}

function inspectorContextHint(node: InspectorNode): string | null {
  // 对齐画布是聚合对象，标签、数值与样本已经说明自己；不再塞一块小字解释。
  if (node.id.startsWith("alignment:") || node.id.startsWith("ribbon:")) return null;
  if (node.kind === "domain") {
    return "这是整个业务域，不是某个函数或文件，所以没有「谁引用了它」的清单；域和域之间的连线在画布上看。";
  }
  return "这是模块/目录分组节点，没有符号级引用；跨组依赖请点画布上的聚合边查看明细。";
}

export function RightInspector({
  client,
  root,
  value,
  sourceRequest,
  onSource,
  onClose,
  auditPanel,
  auditLabel,
  evidenceFocusToken,
  onFocusButterfly,
  onBlast,
  onTraceFlow,
  onExpandPure,
}: Props) {
  const [source, setSource] = useState<SourceResponse | null>(null);
  const [loading, setLoading] = useState(false);
  const [loadingMore, setLoadingMore] = useState<"up" | "down" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [expandedFull, setExpandedFull] = useState<boolean>(() => loadInspectorPref(FULL_FILE_STORAGE_KEY));
  /** 节点模式的双标签：边模式固定看引用，节点模式默认看源码。 */
  const [tab, setTab] = useState<"source" | "refs">(value?.type === "edge" ? "refs" : "source");
  /** 右栏两个主标签：证据与源码（默认）/ 第二主标签（仅传 auditPanel 时出现）。 */
  const [mainTab, setMainTab] = useState<"evidence" | "audit">("evidence");
  const hasAudit = auditPanel !== undefined && auditPanel !== null && auditPanel !== false;
  const showingAudit = hasAudit && mainTab === "audit";
  const auditTitle = auditLabel?.trim() || "域审计";
  const evidenceFocusRef = useRef(evidenceFocusToken ?? 0);
  useEffect(() => {
    if (evidenceFocusToken === undefined || evidenceFocusToken === evidenceFocusRef.current) return;
    evidenceFocusRef.current = evidenceFocusToken;
    setMainTab("evidence");
  }, [evidenceFocusToken]);
  const [wrapLines, setWrapLines] = useState<boolean>(() => loadInspectorPref(WRAP_STORAGE_KEY));
  const toggleWrapLines = () => {
    setWrapLines((previous) => {
      const next = !previous;
      saveInspectorPref(WRAP_STORAGE_KEY, next);
      return next;
    });
  };
  const toggleExpandedFull = () => {
    setExpandedFull((previous) => {
      const next = !previous;
      saveInspectorPref(FULL_FILE_STORAGE_KEY, next);
      return next;
    });
  };
  /** 聚合边证据视图的关系类型胶囊过滤；切换证据对象时回到「全部」。 */
  const [relationFilter, setRelationFilter] = useState<Relation | "all">("all");
  /** 当前选中的原始边（按 view 身份绑定）：同一行可能有多条独立引用，高亮必须精确到边。 */
  const [selectedEvidence, setSelectedEvidence] = useState<{ view: ContributingView; edgeId: number } | null>(null);
  useEffect(() => {
    setRelationFilter("all");
  }, [value]);
  /** 节点模式的完整 1 跳上下游（独立于当前视图过滤）。 */
  const [contextEdges, setContextEdges] = useState<PathEdge[]>([]);
  const [contextLoading, setContextLoading] = useState(false);
  const [contextError, setContextError] = useState<string | null>(null);
  const contextReqIdRef = useRef(0);
  const reqIdRef = useRef(0);
  const preRef = useRef<HTMLPreElement>(null);
  const activeLineRef = useRef<HTMLDivElement>(null);
  const shouldScrollToTargetRef = useRef(false);
  const selectedNode = value?.type === "node" ? value.node : null;
  const selectedNodeId = selectedNode?.id ?? null;
  /** 容器/虚拟分组没有符号级上下文，1 跳查询直接跳过。 */
  const contextQueryable = selectedNode !== null && canQuerySymbolContext(selectedNode);
  const file = sourceRequest?.file ?? selectedNode?.file ?? null;
  const line = sourceRequest?.line ?? selectedNode?.line ?? 0;
  const endLine = sourceRequest ? sourceRequest.line : (selectedNode?.end_line ?? line);
  const symbolKind = sourceRequest ? null : (selectedNode?.kind ?? null);
  const evidenceMode = sourceRequest !== null;
  const initialWindow = initialSourceWindow({
    kind: symbolKind,
    line,
    endLine,
    evidenceMode,
    expandedFull,
  });
  const sourceMode = initialWindow.mode;
  const expandChunk = sourceMode === "full" ? FULL_EXPAND_CHUNK : SNIPPET_EXPAND_CHUNK;
  const symbolEnd = !evidenceMode && selectedNode && selectedNode.kind !== "file"
    ? Math.max(line, selectedNode.end_line || line)
    : line;

  useEffect(() => {
    const reqId = ++reqIdRef.current;
    setError(null);
    setSource(null);
    setLoadingMore(null);
    if (!file || !client.capabilities.source) return;
    let active = true;
    setLoading(true);
    void client.source(file, initialWindow.start, initialWindow.end)
      .then((result) => {
        if (active && reqIdRef.current === reqId) {
          shouldScrollToTargetRef.current = sourceMode === "full" && line > 1;
          setSource(result);
        }
      })
      .catch((reason: unknown) => {
        if (active && reqIdRef.current === reqId) {
          setError(reason instanceof Error ? reason.message : String(reason));
        }
      })
      .finally(() => {
        if (active && reqIdRef.current === reqId) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [client, file, line, initialWindow.start, initialWindow.end, sourceMode]);

  useEffect(() => {
    if (!source || !shouldScrollToTargetRef.current) return;
    shouldScrollToTargetRef.current = false;
    activeLineRef.current?.scrollIntoView({ block: "center" });
  }, [source]);

  // 换选中目标时回到该模式的默认标签：边看引用、节点看源码。
  useEffect(() => {
    setTab(value?.type === "edge" ? "refs" : "source");
  }, [value]);

  // 节点模式顺手拉完整 1 跳上下游：视图内的过滤与 Top N 折叠不该改变「这个符号连了谁」。
  // 依赖只吃「选中节点 id + 是否可查」：重复点同一个节点不会再重发一次 butterfly。
  useEffect(() => {
    if (!selectedNodeId || !contextQueryable) {
      contextReqIdRef.current += 1;
      setContextEdges([]);
      setContextError(null);
      setContextLoading(false);
      return;
    }
    const reqId = ++contextReqIdRef.current;
    let active = true;
    setContextLoading(true);
    setContextError(null);
    void client
      .butterfly({
        target: selectedNodeId,
        hops_in: 1,
        hops_out: 1,
        limit: 40,
        type_only: false,
        hide_tests: false,
        extracted_only: false,
        relations: [],
      })
      .then((view) => {
        if (active && contextReqIdRef.current === reqId) setContextEdges(view.edges);
      })
      .catch((reason: unknown) => {
        if (active && contextReqIdRef.current === reqId) {
          setContextEdges([]);
          setContextError(reason instanceof Error ? reason.message : String(reason));
        }
      })
      .finally(() => {
        if (active && contextReqIdRef.current === reqId) setContextLoading(false);
      });
    return () => {
      active = false;
    };
  }, [client, contextQueryable, selectedNodeId]);

  const loadEarlier = async () => {
    if (!file || !source || source.start <= 1 || loadingMore) return;
    const reqId = reqIdRef.current;
    const nextStart = Math.max(1, source.start - expandChunk);
    const nextEnd = source.start - 1;
    const prevHeight = preRef.current?.scrollHeight ?? 0;
    setLoadingMore("up");
    try {
      let result = await client.source(file, nextStart, nextEnd);
      if (reqIdRef.current !== reqId) return;
      if (result.lines.length > 0 && result.end < nextEnd) {
        const alignedStart = Math.max(1, source.start - result.lines.length);
        result = await client.source(file, alignedStart, nextEnd);
        if (reqIdRef.current !== reqId) return;
      }
      setSource((prev) => (prev ? {
        ...prev,
        available: true,
        start: Math.min(prev.start, result.start),
        total_lines: result.total_lines,
        lines: mergeSourceLines(result.lines, prev.lines),
      } : prev));
      window.requestAnimationFrame(() => {
        const pre = preRef.current;
        if (pre) pre.scrollTop += pre.scrollHeight - prevHeight;
      });
    } catch (reason: unknown) {
      if (reqIdRef.current === reqId) {
        setError(reason instanceof Error ? reason.message : String(reason));
      }
    } finally {
      if (reqIdRef.current === reqId) setLoadingMore(null);
    }
  };

  const loadLater = async () => {
    if (!file || !source || source.end >= source.total_lines || loadingMore) return;
    const reqId = reqIdRef.current;
    const nextStart = source.end + 1;
    const nextEnd = Math.min(source.total_lines, source.end + expandChunk);
    setLoadingMore("down");
    try {
      const result = await client.source(file, nextStart, nextEnd);
      if (reqIdRef.current !== reqId) return;
      setSource((prev) => (prev ? {
        ...prev,
        available: true,
        end: Math.max(prev.end, result.end),
        total_lines: result.total_lines,
        truncated: result.truncated,
        lines: mergeSourceLines(prev.lines, result.lines),
      } : prev));
    } catch (reason: unknown) {
      if (reqIdRef.current === reqId) {
        setError(reason instanceof Error ? reason.message : String(reason));
      }
    } finally {
      if (reqIdRef.current === reqId) setLoadingMore(null);
    }
  };

  // `root` 是产图者机器上的绝对路径，离线/WASM 模式下对访客是死链；只有 Bridge 才指向本地工作区。
  const editorLink = client.mode === "http" && file
    ? `vscode://file/${root.replace(/\\/g, "/").replace(/\/$/, "")}/${file}:${Math.max(1, line)}`
    : null;
  const isComplete = source ? source.start <= 1 && source.end >= source.total_lines : false;
  const references = selectedNode
    ? splitNodeReferences(selectedNode.id, contextEdges)
    : { inbound: [] as PathEdge[], outbound: [] as PathEdge[] };
  const referenceCount = references.inbound.length + references.outbound.length;
  const canContext = contextQueryable;
  const canTrace = selectedNode !== null && isExecutableSymbol(selectedNode.kind);
  /**
   * 1 跳上下文**真的拿到边**之后，顶部入/出度改用同一份计数，和「引用 (N)」标签一致；
   * 还没拿到（加载中/失败/确实没有 1 跳边）时退回节点自带的度数，绝不先摆一个 0。
   */
  const contextReady = canContext && !contextLoading && !contextError && contextEdges.length > 0;
  const degreeIn = contextReady ? references.inbound.length : selectedNode?.in_degree;
  const degreeOut = contextReady ? references.outbound.length : selectedNode?.out_degree;
  const showDegrees = degreeIn !== undefined || degreeOut !== undefined;
  /** 源码标签页的标题：定义片段不再重复长路径，命中证据仍标「命中源码」。 */
  const sourceHeading = source
    ? !evidenceMode && selectedNode && selectedNode.file === source.file
      ? selectedNode.kind === "file" && selectedNode.end_line <= selectedNode.line
        ? "文件源码"
        : "源码定义"
      : sourceMode === "evidence"
        ? "命中源码"
        : shortPath(source.file)
    : "";
  const sourcePreview = <>
    {!client.capabilities.source && file && (
      <div className="wasm-note">纯 WASM 模式不读取磁盘；上方签名与位置仍可直接核实。</div>
    )}
    {client.capabilities.source && source && !source.available && !loading && !error && (
      <div className="wasm-note">未能从源站读取该文件：可能未提交、已移动，或源站不允许跨域。</div>
    )}
    {loading && <div className="source-loading"><span className="spinner" />读取只读源码…</div>}
    {error && <div className="source-error">{error}</div>}
    {source && source.available && (
      <div className={sourceMode === "evidence" ? "source-viewer compact" : "source-viewer"}>
        <div className="source-title">
          <span title={source.file}>{sourceHeading}</span>
          <div className="source-title-meta">
            <span className="tabular">
              {isComplete
                ? `共 ${source.total_lines} 行`
                : `第 ${source.start}–${source.end} / ${source.total_lines} 行`}
            </span>
            <button
              type="button"
              className={`source-action${wrapLines ? " active" : ""}`}
              aria-pressed={wrapLines}
              title="长注释与宽签名在窄栏里折行显示（跨文件/视图持久保持）"
              onClick={toggleWrapLines}
            >折行</button>
            <button
              type="button"
              className={`source-action${expandedFull ? " active" : ""}`}
              aria-pressed={expandedFull}
              title="开启后默认展开完整文件上下文（跨文件/视图持久保持）"
              onClick={toggleExpandedFull}
            >查看完整文件</button>
          </div>
        </div>
        <pre ref={preRef} className={wrapLines ? "wrap-lines" : ""}>
          {source.start > 1 && (
            <button
              type="button"
              className="source-more-btn"
              disabled={loadingMore !== null}
              onClick={() => void loadEarlier()}
            >
              {loadingMore === "up"
                ? "正在加载更早行…"
                : `↑ 向上显示前 ${Math.min(expandChunk, source.start - 1)} 行（上方还有 ${source.start - 1} 行）`}
            </button>
          )}
          {source.lines.map((sourceLine) => {
            const isActive = sourceLine.number === line;
            const inRange = !isActive && sourceLine.number > line && sourceLine.number <= symbolEnd;
            return (
              <div
                key={sourceLine.number}
                ref={isActive ? activeLineRef : undefined}
                className={isActive ? "source-line active" : inRange ? "source-line in-range" : "source-line"}
              >
                <span className="tabular">{sourceLine.number}</span>
                <code>{highlightCodeLine(sourceLine.text).map((part, idx) => (
                  <span key={idx} className={`tok-${part.token}`}>{part.text}</span>
                ))}</code>
              </div>
            );
          })}
          {source.end < source.total_lines && (
            <button
              type="button"
              className="source-more-btn"
              disabled={loadingMore !== null}
              onClick={() => void loadLater()}
            >
              {loadingMore === "down"
                ? "正在加载后续行…"
                : `↓ 向下显示后 ${Math.min(expandChunk, source.total_lines - source.end)} 行（下方还有 ${source.total_lines - source.end} 行）`}
            </button>
          )}
        </pre>
      </div>
    )}
  </>;

  const visibility = selectedNode ? visibilityOf(selectedNode.signature) : null;
  /** 跨视图流转：影响面只对真实符号/表/文件开放；分组节点不渲染入口，App 也拒绝把它送进 impact。 */
  const actions: { label: string; title: string; run: () => void }[] = [];
  if (selectedNode && canImpactNode(selectedNode) && onBlast) {
    actions.push({
      label: "影响面",
      title: `以 ${selectedNode.label} 为震源查看变更影响面`,
      run: () => onBlast(selectedNode.id),
    });
  }
  if (selectedNode && canContext && onFocusButterfly) {
    actions.push({
      label: "蝴蝶流",
      title: "在蝴蝶流中聚焦当前符号",
      run: () => onFocusButterfly(selectedNode.id),
    });
  }
  if (selectedNode && canTrace && onTraceFlow) {
    actions.push({ label: "执行流", title: "追踪当前函数的执行流", run: () => onTraceFlow(selectedNode.id) });
  }
  const showTabs = selectedNode !== null && canContext;
  const evidenceView = value?.type === "evidence" ? value.view : null;
  const evidenceEdge = value?.type === "evidence" ? value.edge : undefined;
  const evidenceRelationList = evidenceView ? evidenceRelationCounts(evidenceView, evidenceEdge) : [];
  const evidenceHint = evidenceView ? evidenceQualitativeHint(evidenceView, evidenceEdge) : null;
  const evidencePairs = evidenceView ? evidenceFilePairCount(evidenceView) : 0;
  const evidenceSiteList = evidenceView ? evidenceSites(evidenceView) : [];
  const fallbackEvidenceEdgeId = (() => {
    if (!evidenceView) return null;
    const preferred = sourceRequest
      ? evidenceSiteList.find((site) => site.file === sourceRequest.file && site.line === sourceRequest.line)
      : (evidenceSiteList.find((site) => site.file) ?? evidenceSiteList[0]);
    return preferred?.edge_id ?? null;
  })();
  const activeEvidenceEdgeId = selectedEvidence && selectedEvidence.view === evidenceView
    ? selectedEvidence.edgeId
    : fallbackEvidenceEdgeId;
  const showSource = value?.type === "edge"
    || value?.type === "evidence"
    || (value === null && sourceRequest !== null)
    || (selectedNode !== null && (!canContext || tab === "source") && file !== null);
  const contextHint = selectedNode !== null && !canContext ? inspectorContextHint(selectedNode) : null;

  const inspectorMode = value?.type === "edge"
    ? "edge-mode"
    : value?.type === "evidence"
      ? "evidence-mode"
      : value?.type === "rule"
        ? "rule-mode"
        : "node-mode";
  return (
    <aside className={`right-inspector panel ${inspectorMode}`}>
      <div className="panel-heading">
        <strong>{hasAudit ? "检视器" : "证据与源码"}</strong>
        <div className="heading-actions">
          <IconButton className="panel-close" label="收起检视器" title="收起检视器 (快捷键 ])" onClick={onClose} />
        </div>
      </div>
      {hasAudit && (
        <div className="inspector-main-tabs" role="tablist" aria-label="右栏视图">
          <button
            type="button"
            role="tab"
            aria-selected={!showingAudit}
            className={!showingAudit ? "active" : ""}
            onClick={() => setMainTab("evidence")}
          >证据与源码</button>
          <button
            type="button"
            role="tab"
            aria-selected={showingAudit}
            className={showingAudit ? "active" : ""}
            onClick={() => setMainTab("audit")}
          >{auditTitle}</button>
        </div>
      )}
      {showingAudit ? (
        <div className="inspector-sections inspector-audit-tab" role="tabpanel" aria-label={auditTitle}>
          {auditPanel}
        </div>
      ) : (
      <div className="inspector-sections" role="tabpanel" aria-label="证据与源码">
        {(value !== null || editorLink) && (
          <section className="inspector-section inspector-object" aria-label="对象头与跳转">
            {selectedNode && (
              <div className="definition-card">
                <div className="definition-title">
                  <span className="kind-icon">{kindIcon(selectedNode.kind)}</span>
                  <strong>{selectedNode.label}</strong>
                  {visibility && <span className={`vis-dot vis-${visibility}`} title={`可见性: ${visibility}`} />}
                  <span className="kind-badge" title={selectedNode.kind}>{nodeKindLabel(selectedNode.kind)}</span>
                </div>
                {selectedNode.parent_scope && <div className="scope-card">作用域 · {selectedNode.parent_scope}</div>}
                {typeof selectedNode.symbol_count === "number" ? (
                  <div className="scope-card inspector-scale tabular">
                    符号数 {selectedNode.symbol_count}
                    {typeof selectedNode.file_count === "number" ? ` · 文件 ${selectedNode.file_count}` : ""}
                    {typeof selectedNode.loc === "number" ? ` · 精确 LOC ${selectedNode.loc}` : ""}
                  </div>
                ) : (typeof selectedNode.file_count === "number" || typeof selectedNode.loc === "number") ? (
                  <div className="scope-card inspector-scale tabular">
                    {selectedNode.kind !== "file" && typeof selectedNode.file_count === "number" ? `文件 ${selectedNode.file_count}` : ""}
                    {selectedNode.kind !== "file" && typeof selectedNode.file_count === "number" && typeof selectedNode.loc === "number" ? " · " : ""}
                    {typeof selectedNode.loc === "number" ? `LOC ${selectedNode.loc}` : ""}
                  </div>
                ) : null}
                {selectedNode.file && (
                  <div className="location-card tabular">
                    {selectedNode.kind === "file" && selectedNode.end_line <= selectedNode.line
                      ? selectedNode.file
                      : `${selectedNode.file}:${selectedNode.line}–${selectedNode.end_line}`}
                  </div>
                )}
                {selectedNode.signature && <pre className="signature-card">{selectedNode.signature}</pre>}
                {selectedNode.flow && (
                  <div className="inspector-flow-facts">
                    <div className="section-title tabular">流程事实</div>
                    <div className="flow-fact-row">
                      <span>泳道</span>
                      <strong>{selectedNode.flow.lane}</strong>
                    </div>
                    {selectedNode.flow.predicate !== null && (
                      <div className="flow-fact-row">
                        <span>分支谓词</span>
                        <code>{selectedNode.flow.predicate}</code>
                      </div>
                    )}
                    {selectedNode.flow.httpStatus !== null && (
                      <div className="flow-fact-row">
                        <span>终态</span>
                        <span className={`flow-fact-status ${httpStatusClass(selectedNode.flow.httpStatus)}`}>
                          {selectedNode.flow.httpStatus}
                        </span>
                      </div>
                    )}
                    {selectedNode.flow.dispatchProvenance !== null && (
                      <div className="flow-fact-row">
                        <span>多态消歧</span>
                        <strong>{selectedNode.flow.dispatchProvenance}</strong>
                      </div>
                    )}
                    {selectedNode.flow.backEdge && (
                      <div className="flow-fact-hint">该节点由环回/递归回边到达，不是主时间轴上的顺序步骤。</div>
                    )}
                    {selectedNode.flow.foldedPure && (
                      <div className="flow-fact-hint">
                        被折叠的纯工具/胶水函数。
                        {onExpandPure && (
                          <button type="button" className="flow-fact-action" onClick={onExpandPure}>展开纯工具节点</button>
                        )}
                      </div>
                    )}
                    {selectedNode.flow.effects.length > 0 && (
                      <>
                        <div className="section-title tabular">状态变更 · {selectedNode.flow.effects.length}</div>
                        <ul className="flow-effect-list">
                          {selectedNode.flow.effects.map((effect, index) => (
                            <li key={`${effect.label}:${index}`} className={`tone-${effect.tone}`}>
                              <span>{effect.label}</span>
                              {effect.risk !== null && <em>⚠ {effect.risk}</em>}
                            </li>
                          ))}
                        </ul>
                      </>
                    )}
                  </div>
                )}
                {showDegrees && selectedNode?.kind === "domain" && (
                  <div className="degree-cards tabular">
                    <span className="degree-static">
                      跨域连线 {degreeIn ?? 0} 条
                    </span>
                  </div>
                )}
                {showDegrees && selectedNode?.kind !== "domain" && (
                  <div className="degree-cards tabular">
                    {canContext ? (
                      <>
                        <button type="button" className="degree-pill-btn" onClick={() => setTab("refs")}>入度 {degreeIn ?? 0}</button>
                        <button type="button" className="degree-pill-btn" onClick={() => setTab("refs")}>出度 {degreeOut ?? 0}</button>
                      </>
                    ) : (
                      <>
                        <span className="degree-static">入度 {degreeIn ?? 0}</span>
                        <span className="degree-static">出度 {degreeOut ?? 0}</span>
                      </>
                    )}
                  </div>
                )}
                {actions.length > 0 && (
                  <div className="inspector-actions">
                    {actions.map((action) => (
                      <button key={action.label} type="button" title={action.title} onClick={action.run}>{action.label}</button>
                    ))}
                  </div>
                )}
                {contextHint && (
                  <div className="context-filter-hint">{contextHint}</div>
                )}
              </div>
            )}
            {value?.type === "evidence" && evidenceView && (
              <div className="definition-card inspector-object-card inspector-evidence-head">
                <div className="definition-title dependency-title">
                  <strong title={displayUnitPath(evidenceView.src)}>{displayUnitName(evidenceView.src)}</strong>
                  <span className="dependency-arrow" aria-hidden="true">→</span>
                  <strong title={displayUnitPath(evidenceView.dst)}>{displayUnitName(evidenceView.dst)}</strong>
                </div>
                <div className="dependency-summary tabular">
                  <span title={`${evidencePairs} 组不同的「来源文件 → 目标文件」`}>涉及 {evidencePairs} 组文件</span>
                  <span title="这些文件之间的调用、导入、类型引用、清单声明等总次数">共 {evidenceView.total} 处引用</span>
                  {evidenceView.truncated && (
                    <span className="dsm-truncated" title="只返回了前一部分证据行">已截断</span>
                  )}
                </div>
                {evidenceRelationList.length > 0 && (
                  <div className="dependency-relations" role="group" aria-label="按关系类型筛选引用">
                    <button
                      type="button"
                      className={`relation-chip${relationFilter === "all" ? " active" : ""}`}
                      aria-pressed={relationFilter === "all"}
                      title="全部关系类型"
                      onClick={() => setRelationFilter("all")}
                    >全部 <b className="tabular">{evidenceView.total}</b></button>
                    {evidenceRelationList.map((item) => (
                      <button
                        key={item.relation}
                        type="button"
                        className={`relation-chip${relationFilter === item.relation ? " active" : ""}`}
                        aria-pressed={relationFilter === item.relation}
                        title={item.hint}
                        onClick={() => setRelationFilter(relationFilter === item.relation ? "all" : item.relation)}
                      >{item.label} <b className="tabular">{item.count}</b></button>
                    ))}
                  </div>
                )}
                {evidenceHint && (
                  <div className={`dependency-hint tone-${evidenceHint.tone}`}>
                    <span aria-hidden="true">ⓘ</span>
                    <span>{evidenceHint.text}</span>
                  </div>
                )}
              </div>
            )}
            {value?.type === "edge" && (
              <div className="definition-card inspector-object-card">
                <div className="definition-title">
                  <strong>{value.title}</strong>
                  <span className="kind-badge">聚合边</span>
                </div>
                <div className="scope-card">{value.links.length} 条位置证据</div>
              </div>
            )}
            {value?.type === "rule" && (
              <div className="definition-card inspector-object-card">
                <div className="definition-title dependency-title">
                  <strong title={value.rule.from}>{value.rule.from}</strong>
                  <span className="dependency-arrow" aria-hidden="true">→</span>
                  <strong title={value.rule.to}>{value.rule.to}</strong>
                  <span className="kind-badge">缺失规则</span>
                </div>
                <div className="scope-card">规则允许但代码里没有这条依赖（Absent）</div>
              </div>
            )}
            {!value && file && (
              <div className="definition-card inspector-object-card">
                <div className="definition-title">
                  <strong title={file}>{shortPath(file)}</strong>
                  <span className="kind-badge">源码定位</span>
                </div>
                <div className="location-card tabular">{file}:{line}</div>
              </div>
            )}
            {editorLink && <a className="editor-link" href={editorLink}>在 VS Code 中打开 ↗</a>}
          </section>
        )}

        <section className="inspector-section inspector-evidence" aria-label="证据与关系">
          {!value && <div className="empty-state inspector-empty">点击节点查看定义，点击边查看精确引用行。</div>}
          {selectedNode?.details?.map((section) => (
            <div className="inspector-details" key={section.title}>
              <div className="section-title tabular">{section.title}</div>
              {section.hint && <div className="context-filter-hint">{section.hint}</div>}
              {section.items.length === 0 && <div className="empty-state">没有可列出的明细。</div>}
              {section.items.map((item) => (
                <button
                  key={`${item.file ?? ""}:${item.line ?? 0}:${item.label}`}
                  type="button"
                  className="detail-row"
                  disabled={!item.file}
                  title={item.file ? `跳到 ${item.file}:${item.line ?? 1}` : item.label}
                  onClick={() => {
                    if (!item.file) return;
                    onSource(item.file, item.line ?? 1);
                  }}
                >
                  <span className="detail-label">{shortPath(item.label, 42)}</span>
                  {item.note && <span className="detail-note tabular">{item.note}</span>}
                </button>
              ))}
            </div>
          ))}
          {value?.type === "evidence" && (
            <EvidenceTree
              view={value.view}
              activeEdgeId={activeEvidenceEdgeId}
              relationFilter={relationFilter}
              onSource={(file, line, edgeId) => {
                if (evidenceView) setSelectedEvidence({ view: evidenceView, edgeId });
                onSource(file, line);
                setTab("source");
              }}
            />
          )}
          {value?.type === "edge" && (
            <div className="reference-list">
              <div className="section-title tabular">全部关系 · {value.links.length}</div>
              <div className="reference-context" title={value.title}>{value.title}</div>
              {value.links.map((link, index) => (
                <RelationCard
                  key={`${link.src}-${link.dst}-${link.file}-${link.line}-${index}`}
                  link={link}
                  active={sourceRequest !== null && sourceRequest.file === link.file && sourceRequest.line === link.line}
                  onSource={onSource}
                />
              ))}
              {value.links.length === 0 && <div className="empty-state">此聚合边没有位置证据。</div>}
            </div>
          )}
          {value?.type === "rule" && (
            <div className="reference-list rule-inspector">
              <div className="section-title tabular">规则原文</div>
              <div className="reference-context" title={`${value.title} · 规则允许但代码里没有这条依赖`}>
                {absentRuleLine(value.rule)}
              </div>
              <div className="definition-card inspector-object-card">
                <div className="dependency-summary tabular">
                  <span>from <code>{value.rule.from}</code></span>
                  <span>to <code>{value.rule.to}</code></span>
                </div>
                <div className="dependency-summary tabular">
                  <span title="规则允许的依赖关系类型">relations <code>{absentRuleRelations(value.rule)}</code></span>
                </div>
                {value.rule.reason && (
                  <div className="scope-card">reason <code>{value.rule.reason}</code></div>
                )}
                <div className="dependency-hint tone-neutral">
                  <span aria-hidden="true">ⓘ</span>
                  <span>{ABSENT_RULE_HINT}</span>
                </div>
              </div>
            </div>
          )}
          {showTabs && (
            <div className="inspector-tabs" role="tablist" aria-label="源码与引用">
              <button
                type="button"
                role="tab"
                aria-selected={tab === "source"}
                className={tab === "source" ? "active" : ""}
                onClick={() => setTab("source")}
              >源码</button>
              <button
                type="button"
                role="tab"
                aria-selected={tab === "refs"}
                className={tab === "refs" ? "active" : ""}
                onClick={() => setTab("refs")}
              >引用 ({referenceCount})</button>
            </div>
          )}
          {selectedNode && canContext && tab === "refs" && (
            <div className="reference-list">
              {showDegrees && (
                <div className="context-filter-hint">
                  此处展示完整 1 跳上下游引用（不受当前视图过滤或 Top N 折叠影响）。
                </div>
              )}
              {contextLoading && <div className="source-loading"><span className="spinner" />读取 1 跳上下游引用…</div>}
              {contextError && <div className="source-error">1 跳引用加载失败：{contextError}</div>}
              <div className="section-title tabular">上游被引用 / 调用方（{references.inbound.length}）</div>
              {references.inbound.length === 0 && !contextLoading && <div className="empty-state">没有上游引用。</div>}
              {references.inbound.map((link, index) => (
                <RelationCard
                  key={`in-${link.src}-${link.dst}-${link.file}-${link.line}-${index}`}
                  link={link}
                  active={sourceRequest !== null && sourceRequest.file === link.file && sourceRequest.line === link.line}
                  onSource={(file, line) => {
                    onSource(file, line);
                    setTab("source");
                  }}
                />
              ))}
              <div className="section-title tabular">下游依赖目标（{references.outbound.length}）</div>
              {references.outbound.length === 0 && !contextLoading && <div className="empty-state">没有下游依赖。</div>}
              {references.outbound.map((link, index) => (
                <RelationCard
                  key={`out-${link.src}-${link.dst}-${link.file}-${link.line}-${index}`}
                  link={link}
                  active={sourceRequest !== null && sourceRequest.file === link.file && sourceRequest.line === link.line}
                  onSource={(file, line) => {
                    onSource(file, line);
                    setTab("source");
                  }}
                />
              ))}
            </div>
          )}
        </section>

        {showSource && (
          <section className="inspector-section inspector-source" aria-label="源码预览">
            {sourcePreview}
          </section>
        )}
      </div>
      )}
    </aside>
  );
}
