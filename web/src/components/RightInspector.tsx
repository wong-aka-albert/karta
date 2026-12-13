import { useEffect, useRef, useState, type ReactNode } from "react";
import type { ContributingView, DataClient, PathEdge, SourceLine, SourceResponse } from "../api/types";
import { httpStatusClass } from "../views/flowShared";
import { canQuerySymbolContext, isExecutableSymbol, splitNodeReferences } from "./inspectorContext";
import {
  edgeScopeLabel,
  endpointPresentation,
  highlightCodeLine,
  initialSourceWindow,
  kindIcon,
  nodeKindLabel,
  provenanceLabel,
  PROVENANCE_HINTS,
  relationPresentation,
  relationShortLabel,
  shortPath,
  visibilityOf,
  type InspectorValue,
  type SourceRequest,
} from "./ui";

interface Props {
  client: DataClient;
  root: string;
  value: InspectorValue | null;
  sourceRequest: SourceRequest | null;
  onSource(file: string, line: number): void;
  onClose(): void;
  /**
   * 域审计队列（Phase 2）：由 App 注入同一份 `DomainGovernanceView` 投影。
   *
   * 检视器仍是单一滚动列：队列在头部之下、源码之上，点条目只换选中与明细，
   * 不会把当前源码面板挤掉。
   */
  auditPanel?: ReactNode;
  /** 跨视图跳转枢纽：把当前符号带到蝴蝶流/爆炸半径/执行流。 */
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

/**
 * v1 证据树：Package → FilePair → file:line。
 *
 * 行点击复用检视器既有的源码打开能力（`onSource`），因此 DSM 单元格与架构聚合边
 * 都能一路点到真实代码行；来源精度与作用域直接标在行上，不做二次猜测。
 */
function EvidenceTree({
  view,
  activeFile,
  activeLine,
  onSource,
}: {
  view: ContributingView;
  activeFile: string | null;
  activeLine: number | null;
  onSource(file: string, line: number): void;
}) {
  const filePairs = view.packages.reduce((sum, pkg) => sum + pkg.file_pairs.length, 0);
  return (
    <div className="evidence-tree">
      <div className="evidence-summary tabular">
        <span>{view.total} 调用点</span>
        <span>{view.packages.length} 包对 / {filePairs} 文件对</span>
        {view.truncated && <span className="dsm-truncated">已截断</span>}
      </div>
      {view.packages.length === 0 && (
        <div className="empty-state">此耦合没有文件级证据：可能是清单声明、间接可达，或后端未返回证据树。</div>
      )}
      {view.packages.map((pkg) => (
        <section className="evidence-package" key={pkg.id}>
          <header className="evidence-package-head" title={pkg.id}>
            <strong>{pkg.src_package}</strong>
            <span aria-hidden="true">→</span>
            <strong>{pkg.dst_package}</strong>
            <span className="tabular">{pkg.file_pairs.length} 文件对</span>
          </header>
          {pkg.file_pairs.map((pair) => (
            <div className="evidence-pair" key={`${pair.src_file}→${pair.dst_file}`}>
              <div className="evidence-pair-head">
                <code title={pair.src_file}>{shortPath(pair.src_file, 34)}</code>
                <span aria-hidden="true">→</span>
                <code title={pair.dst_file}>{shortPath(pair.dst_file, 34)}</code>
              </div>
              {pair.callsites.map((site) => {
                const active = activeFile !== null && site.file === activeFile && site.line === activeLine;
                return (
                  <button
                    key={`${site.edge_id}:${site.file ?? ""}:${site.line}:${site.relation}`}
                    type="button"
                    className={`evidence-row${active ? " active" : ""}`}
                    disabled={!site.file}
                    title={site.file ? `跳到 ${site.file}:${site.line}` : "该关系没有位置证据"}
                    onClick={() => {
                      if (site.file) onSource(site.file, site.line);
                    }}
                  >
                    <span className="evidence-relation">{relationShortLabel(site.relation)}</span>
                    <span className="evidence-location tabular">
                      {site.file ? `${shortPath(site.file, 30)}:${site.line}` : "无位置"}
                    </span>
                    <span
                      className={`provenance-badge prov-${site.provenance}`}
                      title={PROVENANCE_HINTS[site.provenance]}
                    >{provenanceLabel(site.provenance)}</span>
                    <span className="evidence-scope">{edgeScopeLabel(site.scope)}</span>
                    <span className="evidence-edge-id tabular" title={`原始边 #${site.edge_id}`}>#{site.edge_id}</span>
                  </button>
                );
              })}
            </div>
          ))}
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

export function RightInspector({
  client,
  root,
  value,
  sourceRequest,
  onSource,
  onClose,
  auditPanel,
  onFocusButterfly,
  onBlast,
  onTraceFlow,
  onExpandPure,
}: Props) {
  const [source, setSource] = useState<SourceResponse | null>(null);
  const [loading, setLoading] = useState(false);
  const [loadingMore, setLoadingMore] = useState<"up" | "down" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [expandedKey, setExpandedKey] = useState<string | null>(null);
  /** 节点模式的双标签：边模式固定看引用，节点模式默认看源码。 */
  const [tab, setTab] = useState<"source" | "refs">(value?.type === "edge" ? "refs" : "source");
  const [wrapLines, setWrapLines] = useState(false);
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
  const currentSourceKey = `${file ?? ""}:${line}:${endLine}:${symbolKind ?? ""}:${evidenceMode ? "e" : "s"}`;
  const expandedFull = expandedKey === currentSourceKey;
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
      ? "源码定义"
      : sourceMode === "evidence"
        ? "命中源码"
        : shortPath(source.file)
    : "";
  const sourcePreview = <>
    {editorLink && <a className="editor-link" href={editorLink}>在 VS Code 中打开 ↗</a>}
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
              title="长注释与宽签名在窄栏里折行显示"
              onClick={() => setWrapLines((previous) => !previous)}
            >折行</button>
            {!isComplete && sourceMode !== "full" && (
              <button
                type="button"
                className="source-action"
                onClick={() => setExpandedKey(currentSourceKey)}
              >查看完整文件</button>
            )}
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
  /** 跨视图流转：只对真实符号显示，端口按 props 是否接好决定。 */
  const actions: { label: string; run: () => void }[] = [];
  if (selectedNode && canContext) {
    if (onFocusButterfly) actions.push({ label: "聚焦蝴蝶流", run: () => onFocusButterfly(selectedNode.id) });
    if (onBlast) actions.push({ label: "查看爆炸半径", run: () => onBlast(selectedNode.id) });
  }
  if (selectedNode && canTrace && onTraceFlow) {
    actions.push({ label: "追踪执行流", run: () => onTraceFlow(selectedNode.id) });
  }

  return (
    <aside className={`right-inspector panel ${value?.type === "edge" ? "edge-mode" : value?.type === "evidence" ? "evidence-mode" : "node-mode"}`}>
      <div className="panel-heading">
        <strong>{value?.type === "evidence" ? "证据与源码" : "源码与引用"}</strong>
        <div className="heading-actions">
          <button className="panel-close" title="收起检视器 (快捷键 ])" aria-label="收起检视器" onClick={onClose}>×</button>
        </div>
      </div>
      {auditPanel}
      {!value && <div className="empty-state inspector-empty">点击节点查看定义，点击边查看精确引用行。</div>}
      {selectedNode && (
        <div className="definition-card">
          <div className="definition-title">
            <span className="kind-icon">{kindIcon(selectedNode.kind)}</span>
            <strong>{selectedNode.label}</strong>
            {visibility && <span className={`vis-dot vis-${visibility}`} title={`可见性: ${visibility}`} />}
            <span className="kind-badge" title={selectedNode.kind}>{nodeKindLabel(selectedNode.kind)}</span>
          </div>
          {selectedNode.parent_scope && <div className="scope-card">作用域 · {selectedNode.parent_scope}</div>}
          {selectedNode.file && <div className="location-card tabular">{selectedNode.file}:{selectedNode.line}–{selectedNode.end_line}</div>}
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
                <button key={action.label} type="button" onClick={action.run}>{action.label}</button>
              ))}
            </div>
          )}
          {selectedNode && !canContext && (
            <div className="context-filter-hint">
              {selectedNode.kind === "domain"
                ? "这是整个业务域，不是某个函数或文件，所以没有「谁引用了它」的清单；域和域之间的连线在画布上看。"
                : "这是模块/目录分组节点，没有符号级引用；跨组依赖请点画布上的聚合边查看明细。"}
            </div>
          )}
        </div>
      )}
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
      {value?.type === "edge" && sourcePreview}
      {value?.type === "evidence" && sourcePreview}
      {value?.type === "evidence" && (
        <EvidenceTree
          view={value.view}
          activeFile={sourceRequest?.file ?? null}
          activeLine={sourceRequest?.line ?? null}
          onSource={(file, line) => {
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
      {canContext && (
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
      {value?.type !== "edge" && (selectedNode === null || !canContext || tab === "source") && sourcePreview}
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
    </aside>
  );
}