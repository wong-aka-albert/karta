import { useEffect, useRef, useState, type ReactNode } from "react";
import type { DataClient } from "../../api/types";
import type { InspectorValue, SourceRequest } from "../../shared/ui";
import { IconButton } from "../base/Button";
import { SourceEvidencePanel } from "../panels/SourceEvidencePanel";

export interface RightShellDetail {
  /** 专用档案标签标题（如「接口档案」「表档案」「域审计」）。 */
  label: string;
  /** 专用档案面板正文。 */
  node: ReactNode;
  /** 初始是否激活专用档案标签；缺省 false（先显示「证据与源码」）。 */
  initiallyActive?: boolean;
}

export interface RightShellProps {
  client: DataClient;
  root: string;
  value: InspectorValue | null;
  sourceRequest: SourceRequest | null;
  onSource(file: string, line: number): void;
  onClose(): void;
  /** 可选视图专属档案；不传时不渲染主 Tab，直接固定承载 SourceEvidencePanel。 */
  detail?: RightShellDetail | undefined;
  /** 递增令牌：画布主动选中对象或点击代码行时请求切回「证据与源码」。 */
  evidenceFocusToken?: number | undefined;
  /** 递增令牌：外部（如左栏目录选中端点）请求切到专用档案标签。 */
  detailFocusToken?: number | undefined;
  /** 外壳 40px 标题栏标题，缺省「详情」。 */
  title?: string | undefined;
  onFocusButterfly?: ((id: string) => void) | undefined;
  onBlast?: ((id: string) => void) | undefined;
  onTraceFlow?: ((id: string) => void) | undefined;
  /** 业务流程：把被折叠的纯工具节点展开（切到「显示纯工具节点」）。 */
  onExpandPure?: (() => void) | undefined;
}

/**
 * 纯右栏外壳：只负责 40px 标题与关闭、可选双 Tab（专用档案 | 证据与源码）及标签切换。
 * 通用对象头、证据树与唯一源码预览全部委托给共享积木 `SourceEvidencePanel`。
 */
export function RightShell({
  client,
  root,
  value,
  sourceRequest,
  onSource,
  onClose,
  detail,
  evidenceFocusToken,
  detailFocusToken,
  title = "详情",
  onFocusButterfly,
  onBlast,
  onTraceFlow,
  onExpandPure,
}: RightShellProps) {
  const hasDetail = detail !== undefined && detail !== null;
  const detailKey = hasDetail ? detail.label : null;
  const detailInitiallyActive = detail?.initiallyActive ?? false;
  const [mainTab, setMainTab] = useState<"detail" | "evidence">(
    () => (detailInitiallyActive && hasDetail ? "detail" : "evidence"),
  );
  const showingDetail = hasDetail && mainTab === "detail";

  // 视图切换导致 detail 或 initiallyActive 变化时，按新视图的初始档案意图归位一次。
  const detailIntentRef = useRef({ key: detailKey, initiallyActive: detailInitiallyActive });
  useEffect(() => {
    const prev = detailIntentRef.current;
    if (prev.key === detailKey && prev.initiallyActive === detailInitiallyActive) return;
    detailIntentRef.current = { key: detailKey, initiallyActive: detailInitiallyActive };
    if (detailKey !== null && detailInitiallyActive) setMainTab("detail");
    else if (detailKey === null) setMainTab("evidence");
  }, [detailKey, detailInitiallyActive]);

  const evidenceFocusRef = useRef(evidenceFocusToken ?? 0);
  const detailFocusRef = useRef(detailFocusToken ?? 0);
  useEffect(() => {
    if (evidenceFocusToken === undefined || evidenceFocusToken === evidenceFocusRef.current) return;
    evidenceFocusRef.current = evidenceFocusToken;
    setMainTab("evidence");
  }, [evidenceFocusToken]);
  useEffect(() => {
    if (detailFocusToken === undefined || detailFocusToken === detailFocusRef.current) return;
    detailFocusRef.current = detailFocusToken;
    if (hasDetail) setMainTab("detail");
  }, [detailFocusToken, hasDetail]);

  const modeClass = value?.type === "edge"
    ? "edge-mode"
    : value?.type === "evidence"
      ? "evidence-mode"
      : value?.type === "rule"
        ? "rule-mode"
        : "node-mode";

  return (
    <aside className={`right-shell right-inspector panel ${showingDetail ? "detail-mode" : modeClass}`}>
      <div className="panel-heading">
        <strong className="panel-heading-title">{title}</strong>
        <div className="heading-actions">
          <IconButton className="panel-close" label="收起检视器" title="收起检视器 (快捷键 ])" onClick={onClose} />
        </div>
      </div>
      {hasDetail && detail && (
        <div className="inspector-main-tabs right-shell-tabs" role="tablist" aria-label="右栏视图">
          <button
            type="button"
            role="tab"
            aria-selected={showingDetail}
            className={showingDetail ? "active" : ""}
            onClick={() => setMainTab("detail")}
          >{detail.label}</button>
          <button
            type="button"
            role="tab"
            aria-selected={!showingDetail}
            className={!showingDetail ? "active" : ""}
            onClick={() => setMainTab("evidence")}
          >证据与源码</button>
        </div>
      )}
      {showingDetail && detail ? (
        <div className="inspector-sections right-detail-tab" role="tabpanel" aria-label={detail.label}>
          {detail.node}
        </div>
      ) : (
        <SourceEvidencePanel
          client={client}
          root={root}
          value={value}
          sourceRequest={sourceRequest}
          onSource={onSource}
          onFocusButterfly={onFocusButterfly}
          onBlast={onBlast}
          onTraceFlow={onTraceFlow}
          onExpandPure={onExpandPure}
        />
      )}
    </aside>
  );
}
