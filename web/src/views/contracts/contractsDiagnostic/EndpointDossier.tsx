import { useEffect, useRef, useState } from "react";
import type { ContractEndpointCard, ContractsView } from "../../../api/types";
import { kindIcon, nodeKindLabel, shortPath, type InspectorNode } from "../../../shared/ui";
import { contractProtocolLabel, inspectorFromEndpoint } from "../../../shared/contractsShared";
import {
  UNRESOLVED_SIGNATURE,
  cleanSignature,
  contractEffectModalityLabel,
  contractHealthText,
  contractHealthTone,
  contractMethodToken,
  endpointEvidenceKinds,
  shortSymbolLabel,
} from "./catalog";
import {
  contractCallerEvidence,
  contractEventIdForResource,
  contractTableIdForResource,
  contractTestCallerEvidence,
  firstFlowHandler,
  inspectorFromCallerEvidence,
  inspectorFromTestCallerEvidence,
  inspectorFromTypeRef,
} from "./navigation";

const CONTRACT_TYPE_ROLE_ORDER = ["request", "response", "error", "reference"] as const;
type ContractTypeRoleGroupKey = (typeof CONTRACT_TYPE_ROLE_ORDER)[number];

const CONTRACT_TYPE_ROLE_LABELS: Record<ContractTypeRoleGroupKey, string> = {
  request: "入参",
  response: "返回",
  error: "错误",
  reference: "引用",
};

/** 旧数据可能缺少 role 字段：无法判定时统一归入「引用」，绝不按名字猜角色。 */
function effectiveTypeRole(role: unknown): ContractTypeRoleGroupKey {
  return role === "request" || role === "response" || role === "error" || role === "reference"
    ? role
    : "reference";
}

// ---------------------------------------------------------------------------
// 右栏组件：接口档案
// ---------------------------------------------------------------------------

export interface ContractEndpointDossierProps {
  endpoint: ContractEndpointCard;
  view: ContractsView;
  onNode(node: InspectorNode): void;
  onExpandFlow(handlerId: string): void;
  onSelectEndpoint?(endpointId: string): void;
  /** L3 底部「← 返回分组共享下游图」；L2 原地锁定态不使用。 */
  onBackGroup?(): void;
  /** L2 锁定选中接口：顶部显示 ← 分组档案 与 单接口契约图 →，且隐藏底部 L3 返回按钮。 */
  lockedInGroup?: boolean | undefined;
  onBackToGroup?: (() => void) | undefined;
  onOpenEndpointFlow?: (() => void) | undefined;
  onOpenTable?(tableId: string): void;
  onOpenEvent?(eventId: string): void;
}

function humanResourceLabel(resource: string): string {
  return resource.trim().replace(/^(table|event):/, "");
}

function effectResourceLabel(
  endpoint: ContractEndpointCard,
  targetId: string | null,
  fallbackResource: string,
): string {
  if (targetId !== null) {
    const node = endpoint.flow.nodes.find((candidate) => candidate.id === targetId && candidate.label.trim().length > 0);
    if (node) return humanResourceLabel(node.label);
  }
  return humanResourceLabel(fallbackResource);
}

function compactSymbolLabel(raw: string): string {
  const short = shortSymbolLabel(raw).trim();
  if (short.includes("/")) return short.split("/").filter(Boolean).at(-1) ?? short;
  const parts = short.split("::");
  return parts.length > 2 ? parts.slice(-2).join("::") : short;
}

function crossDomainActionLabel(relation: string): string {
  if (relation.includes("write")) return "跨业务域写表";
  if (relation.includes("read")) return "跨业务域读取";
  return "跨业务域资源访问";
}

/** 只在完整 view.endpoints 精确命中时给出真实目标；未命中仅用 overlap 的人类标签降级，不泄露 endpoint_id。 */
function resolveOverlapTarget(
  overlap: ContractEndpointCard["signals"]["similar_endpoints"][number],
  endpoints: readonly ContractEndpointCard[],
): { matched: ContractEndpointCard | null; token: { label: string; className: string }; path: string } {
  const matched = endpoints.find((endpoint) => endpoint.id === overlap.endpoint_id) ?? null;
  if (matched) {
    const token = contractMethodToken(matched.protocol, matched.method);
    return { matched, token, path: matched.path };
  }
  const trimmed = overlap.label.trim();
  const httpMatch = /^([A-Z]+)\s+(\/.*)$/.exec(trimmed);
  if (httpMatch) {
    const method = httpMatch[1]!;
    const token = contractMethodToken("http", method);
    return { matched: null, token, path: httpMatch[2]! };
  }
  if (trimmed.startsWith("/")) {
    return { matched: null, token: contractMethodToken("http", undefined), path: trimmed };
  }
  // overlap.label 本身若是 endpoint:... 或内部符号 ID，绝不放进可见文本/title。
  return { matched: null, token: contractMethodToken("http", undefined), path: "未在当前投影中的相似接口" };
}

const SIMILAR_COLLAPSE_LIMIT = 3;
const SIMILAR_CHIP_LIMIT = 4;

/** 单接口档案扁平文档流（放入右栏「接口档案」Tab）。 */
export function ContractEndpointDossier({
  endpoint,
  view,
  onNode,
  onExpandFlow,
  onSelectEndpoint,
  onBackGroup,
  lockedInGroup = false,
  onBackToGroup,
  onOpenEndpointFlow,
  onOpenTable,
  onOpenEvent,
}: ContractEndpointDossierProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const [showAllSimilar, setShowAllSimilar] = useState(false);
  useEffect(() => {
    setShowAllSimilar(false);
    const scroller = scrollRef.current?.closest(".right-detail-tab");
    if (scroller) scroller.scrollTop = 0;
  }, [endpoint.id]);

  const handler = firstFlowHandler(endpoint.flow);
  const healthTone = contractHealthTone(endpoint.health);
  const token = contractMethodToken(endpoint.protocol, endpoint.method);
  const callerEvidence = contractCallerEvidence(view, endpoint.id);
  const testCallerEvidence = contractTestCallerEvidence(endpoint);
  const referencedTypes = endpoint.referenced_types ?? [];
  // L3 画布已直接渲染 DTO 字段/枚举/表卡，右栏 Tab 1 不再复读类型清单；
  // 仅 L2 原地锁定态（画布没有 DTO 节点）保留为补充信息。
  const showTypeReferences = lockedInGroup === true;
  const typeGroups = showTypeReferences
    ? CONTRACT_TYPE_ROLE_ORDER.map((role) => ({
      role,
      label: CONTRACT_TYPE_ROLE_LABELS[role],
      items: referencedTypes.filter((type) => effectiveTypeRole((type as { role?: unknown }).role) === role),
    })).filter((group) => group.items.length > 0)
    : [];
  const hasCallerDimension = endpoint.caller_count > 0
    || callerEvidence.length > 0
    || endpoint.test_caller_count > 0
    || testCallerEvidence.length > 0;
  const alertKinds = endpointEvidenceKinds(endpoint).filter((kind) => kind !== "overlap");
  const similarEndpoints = endpoint.signals.similar_endpoints;
  const shownSimilar = showAllSimilar
    ? similarEndpoints
    : similarEndpoints.slice(0, SIMILAR_COLLAPSE_LIMIT);
  const effects = endpoint.effects;
  const effectGroups: ReadonlyArray<{
    key: string;
    label: string;
    toneClass: string;
    items: typeof effects.reads_tables;
  }> = [
    { key: "reads", label: "读表", toneClass: "reads", items: effects.reads_tables },
    { key: "writes", label: "写表", toneClass: "writes", items: effects.writes_tables },
    { key: "events", label: "发事件", toneClass: "events", items: effects.emits_events },
    { key: "external", label: "外调", toneClass: "external", items: effects.external_calls },
  ];
  const nonEmptyEffects = effectGroups.filter((group) => group.items.length > 0);
  const writeModality = endpoint.signals.read_method_has_write_effect;
  const endpointSig = cleanSignature(endpoint.signature);
  const hasRealSource = endpoint.file.trim().length > 0 && endpoint.signature !== UNRESOLVED_SIGNATURE;
  const hasSignatureSources = endpoint.handler_signatures.length > 0 || endpointSig !== null;
  // L3 只由真实签名源码决定签名节是否存在；仅有 referenced_types 不再造空节。
  const hasSignatureSection = lockedInGroup
    ? hasSignatureSources || referencedTypes.length > 0
    : hasSignatureSources;

  return (
    <article className={`contract-dossier${lockedInGroup ? " is-locked-in-group" : ""}`} aria-label="接口档案" ref={scrollRef}>
      <header className="contract-detail-head">
        {lockedInGroup && (
          <div className="contract-locked-actions" role="group" aria-label="锁定接口操作">
            <button
              type="button"
              className="contract-locked-back"
              onClick={() => onBackToGroup?.()}
            >← 分组档案</button>
            <button
              type="button"
              className="contract-locked-flow"
              onClick={() => onOpenEndpointFlow?.()}
            >单接口契约图 →</button>
          </div>
        )}
        <div className="contract-dossier-title">
          <span className={`contract-method-tag ${token.className}`}>{token.label}</span>
          <code>{endpoint.path}</code>
        </div>
        <div className="contract-dossier-actions">
          <span
            className={`contract-health-tag tone-${healthTone}`}
            title={
              endpoint.health === "orphan_server"
                ? "仓内未检测到静态调用，可能为对外暴露的 API"
                : undefined
            }
          >
            {contractHealthText(endpoint.health)}
          </span>
          {handler && (
            <button
              type="button"
              className="contract-expand-flow"
              title={`以 ${handler.label} 为入口展开执行流`}
              onClick={() => onExpandFlow(handler.id)}
            >展开执行流 →</button>
          )}
        </div>
        <div className="contract-dossier-meta">
          <span>{contractProtocolLabel(endpoint.protocol)}</span>
          {hasRealSource && (
            <>
              <span>·</span>
              <button
                type="button"
                className="contract-link"
                title={`${endpoint.file}:${endpoint.line}`}
                onClick={() => onNode(inspectorFromEndpoint(endpoint))}
              >{shortPath(endpoint.file, 36)}:{endpoint.line}</button>
            </>
          )}
          <span>·</span>
          <span className="tabular">{endpoint.handler_count} 处理方</span>
          <span>·</span>
          <span className="tabular">{endpoint.caller_count} 仓内调用</span>
          {endpoint.test_caller_count > 0 && (
            <>
              <span>·</span>
              <span className="tabular">{endpoint.test_caller_count} 测试</span>
            </>
          )}
        </div>
        {endpoint.doc && <p className="contract-doc">{endpoint.doc}</p>}
      </header>

      {alertKinds.length > 0 && (
        <section className="contract-section" data-dim="evidence">
          <h3 className="contract-section-title">异常与越界</h3>
          <div className="contract-evidence-stack">
            {alertKinds.includes("dangling") && (
              <div className="contract-evidence-item danger">
                <strong>悬空调用</strong>
                <p>存在仓内调用，但未解析到对应的服务端处理实现。</p>
              </div>
            )}
            {alertKinds.includes("read_write") && writeModality !== null && (
              <div className="contract-evidence-item warn">
                <strong>
                  {endpoint.method ?? "GET / HEAD"} 下游存在写副作用（{contractEffectModalityLabel(writeModality)}）
                </strong>
                {effects.writes_tables.length > 0 && (
                  <p>
                    写表：
                    {effects.writes_tables.map((item) => `${item.resource}（${contractEffectModalityLabel(item.modality)}）`).join("、")}
                  </p>
                )}
              </div>
            )}
            {alertKinds.includes("cross_domain") && (
              <div className="contract-evidence-item warn">
                <strong>跨域越界</strong>
                <ul className="contract-overlap-list">
                  {endpoint.signals.cross_domain_drift.map((drift, index) => (
                    <li key={`${drift.resource}:${drift.relation}:${index}`}>
                      <span>{crossDomainActionLabel(drift.relation)}</span>
                      <small>{humanResourceLabel(drift.resource)}</small>
                    </li>
                  ))}
                </ul>
              </div>
            )}
            {alertKinds.includes("deprecated") && (
              <div className="contract-evidence-item muted">
                <strong>已废弃</strong>
                {endpoint.doc && <p>{endpoint.doc}</p>}
              </div>
            )}
          </div>
        </section>
      )}

      {hasSignatureSection && (
        <section className="contract-section" data-dim="signature">
          <h3 className="contract-section-title">{lockedInGroup ? "处理函数与出入参" : "原始签名"}</h3>
          {endpointSig && endpoint.handler_signatures.length === 0 && (
            <code className="contract-signature">{endpointSig}</code>
          )}
          {endpoint.handler_signatures.length > 0 && (
            <div className="contract-signatures">
              {endpoint.handler_signatures.map((signature, index) => (
                <code key={`${index}:${signature}`} className="contract-signature">{signature}</code>
              ))}
            </div>
          )}
          {lockedInGroup && typeGroups.length > 0 && (
            <div className="contract-type-groups">
              {typeGroups.map((group) => (
                <div className={`contract-type-group role-${group.role}`} key={group.role}>
                  <span className="contract-type-group-label">{group.label}</span>
                  <div className="contract-type-list">
                    {group.items.map((type) => {
                      const summary = type.summary?.trim();
                      return (
                        <button
                          key={type.id}
                          type="button"
                          className="contract-type-chip"
                          title={`${type.file}:${type.line}`}
                          onClick={() => onNode(inspectorFromTypeRef(type))}
                        >
                          <span aria-hidden="true">{kindIcon(type.kind)}</span>
                          <span>{type.label}</span>
                          <span className="contract-type-kind">{nodeKindLabel(type.kind)}</span>
                          {summary && <small className="contract-type-summary" title={summary}>{summary}</small>}
                        </button>
                      );
                    })}
                  </div>
                </div>
              ))}
            </div>
          )}
        </section>
      )}

      {hasCallerDimension && (
        <section className="contract-section" data-dim="callers">
          <h3 className="contract-section-title">
            调用方与测试引用
            {endpoint.caller_count > 0 && (
              <span className="contract-section-count tabular">{endpoint.caller_count}</span>
            )}
            {endpoint.test_caller_count > 0 && (
              <span className="contract-section-count tabular">{endpoint.test_caller_count} 测试</span>
            )}
          </h3>
          {(endpoint.caller_count > 0 || callerEvidence.length > 0) && (
            <div className="contract-caller-group is-production">
              <h4 className="contract-caller-group-title">生产调用方</h4>
              {callerEvidence.length > 0 ? (
                <ul className="contract-callers">
                  {callerEvidence.map((item) => (
                    <li key={`${item.party.id}:${item.file}:${item.line}:${item.confidence}`}>
                      <button
                        type="button"
                        className="contract-caller"
                        title={`${item.file}:${item.line}`}
                        onClick={() => onNode(inspectorFromCallerEvidence(item))}
                      >
                        <span className="contract-caller-module">{item.moduleLabel}</span>
                        <strong>{item.party.label}</strong>
                        <small>
                          {shortPath(item.file, 24)}:{item.line}
                          {item.confidence === "INFERRED" ? " · 推断" : ""}
                        </small>
                      </button>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="contract-fact">调用方存在，对应调用边超出当前边输出上限。</p>
              )}
            </div>
          )}
          {(endpoint.test_caller_count > 0 || testCallerEvidence.length > 0) && (
            <div className="contract-caller-group is-test-group">
              <h4 className="contract-caller-group-title">测试引用</h4>
              {testCallerEvidence.length > 0 ? (
                <ul className="contract-callers">
                  {testCallerEvidence.map((item) => (
                    <li key={`${item.caller.id}:${item.file ?? ""}:${item.line}`}>
                      <button
                        type="button"
                        className="contract-caller is-test-caller"
                        title={item.file ? `${item.file}:${item.line}` : "无源码位置"}
                        onClick={() => onNode(inspectorFromTestCallerEvidence(item))}
                      >
                        <span className="contract-caller-module contract-test-tag">测试</span>
                        <strong>{item.caller.label}</strong>
                        <small>
                          {item.file ? `${shortPath(item.file, 24)}:${item.line}` : "无源码位置"}
                        </small>
                      </button>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="contract-fact">测试引用存在，但当前局部流向未包含对应测试调用边。</p>
              )}
            </div>
          )}
        </section>
      )}

      {nonEmptyEffects.length > 0 && (
        <section className="contract-section" data-dim="effects">
          <h3 className="contract-section-title">数据去向</h3>
          <div className="contract-effect-groups">
            {nonEmptyEffects.map((group) => (
              <div key={group.key} className="contract-effect-row">
                <span className="contract-effect-label">{group.label}</span>
                <span className="contract-effect-items">
                  {group.items.map((item) => {
                    const isTable = group.key === "reads" || group.key === "writes";
                    const isEvent = group.key === "events";
                    const targetId = isTable
                      ? contractTableIdForResource(endpoint, item.resource)
                      : isEvent
                        ? contractEventIdForResource(endpoint, item.resource)
                        : null;
                    const onOpen = isTable ? onOpenTable : isEvent ? onOpenEvent : undefined;
                    const displayName = effectResourceLabel(endpoint, targetId, item.resource);
                    const body = (
                      <>
                        <code>{displayName}</code>
                        <span className="contract-effect-modality">{contractEffectModalityLabel(item.modality)}</span>
                      </>
                    );
                    if (targetId !== null && onOpen) {
                      return (
                        <button
                          key={`${item.resource}:${item.modality}`}
                          type="button"
                          className={`contract-effect-item is-link ${group.toneClass}`}
                          title={isTable
                            ? `在数据模型中查看 ${displayName}`
                            : `在异步事件中查看 ${displayName}`}
                          onClick={() => onOpen(targetId)}
                        >
                          {body}
                        </button>
                      );
                    }
                    return (
                      <span
                        key={`${item.resource}:${item.modality}`}
                        className={`contract-effect-item ${group.toneClass}`}
                      >
                        {body}
                      </span>
                    );
                  })}
                </span>
              </div>
            ))}
          </div>
        </section>
      )}

      {similarEndpoints.length > 0 && (
        <section className="contract-section" data-dim="similar">
          <h3 className="contract-section-title">
            相似接口
            <span className="contract-section-count tabular">{similarEndpoints.length}</span>
          </h3>
          <ul className="contract-similar-list">
            {shownSimilar.map((overlap, overlapIndex) => {
              const target = resolveOverlapTarget(overlap, view.endpoints);
              const targetEndpoint = target.matched;
              const canNavigate = targetEndpoint !== null && onSelectEndpoint !== undefined;
              const chips = [
                ...overlap.shared_tables.map((name) => ({ label: `表 ${humanResourceLabel(name)}`, kind: "table" })),
                ...overlap.shared_calls.map((id) => ({ label: compactSymbolLabel(id), kind: "call" })),
                ...overlap.shared_types.map((id) => ({ label: compactSymbolLabel(id), kind: "type" })),
              ];
              const shownChips = chips.slice(0, SIMILAR_CHIP_LIMIT);
              const extraCount = chips.length - shownChips.length;
              return (
                <li key={`${overlapIndex}:${overlap.endpoint_id}`} className="contract-similar-item">
                  <div className="contract-similar-head">
                    <span className={`contract-method-tag ${target.token.className}`}>{target.token.label}</span>
                    {canNavigate ? (
                      <button
                        type="button"
                        className="contract-similar-path"
                        title={`查看接口 ${target.token.label} ${target.path}`}
                        onClick={() => {
                          if (targetEndpoint) onSelectEndpoint(targetEndpoint.id);
                        }}
                      >{target.path}</button>
                    ) : (
                      <span
                        className="contract-similar-path"
                        title={targetEndpoint ? target.path : "该相似接口不在当前契约投影中，暂不可直接跳转"}
                      >{target.path}</span>
                    )}
                    <span className="contract-similar-pct tabular">{Math.round(overlap.jaccard_bps / 100)}%</span>
                  </div>
                  {shownChips.length > 0 && (
                    <div className="contract-similar-chips">
                      {shownChips.map((chip, idx) => (
                        <span key={`${chip.kind}:${chip.label}:${idx}`} className="contract-similar-chip" title={chip.label}>
                          {chip.label}
                        </span>
                      ))}
                      {extraCount > 0 && (
                        <span
                          className="contract-similar-chip is-more"
                          title={chips.slice(SIMILAR_CHIP_LIMIT).map((c) => c.label).join("、")}
                        >+{extraCount}</span>
                      )}
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
          {similarEndpoints.length > SIMILAR_COLLAPSE_LIMIT && (
            <button
              type="button"
              className="contract-link contract-similar-toggle"
              onClick={() => setShowAllSimilar((prev) => !prev)}
            >
              {showAllSimilar ? "收起" : `展开其余 ${similarEndpoints.length - SIMILAR_COLLAPSE_LIMIT} 个`}
            </button>
          )}
        </section>
      )}
      {onBackGroup && !lockedInGroup && (
        <button type="button" className="contract-back-group" onClick={onBackGroup}>
          ← 返回分组共享下游图
        </button>
      )}
    </article>
  );
}
