/**
 * 低置信 / 冲突域归属的审计队列（Phase 2 Step 10）。
 *
 * 本文件包含:
 * - [`DomainAuditQueue`] —按优先级排序的队列、五信号贡献条、人工动作与暂存修订;
 * - [`DomainAuditDetail`] —选中条目的逐项证据（`file:line` 可跳源码）;
 * - [`DiffDrawer`] —Unified Diff 抽屉：`--allow-write` 下带 `If-Match` 直写，
 *   否则只允许复制 / 下载 `karta.arch.toml`，不做任何静默落盘。
 *
 * 硬约束:
 * - 队列内容、置信度、泄露标记全部来自 core 投影（`DomainGovernanceView.audit_queue`），
 *   前端不重新判定归属，也不把「推测」当「事实」;
 * - 人工动作只生成纯数据 [`DomainAssignment`]：TOML 文本由 `archSpec.ts`（离线）或 Bridge
 *   `POST /api/arch/spec/preview-diff` 生成，前端不复刻 `toml_edit`;
 * - 写回必须带当前原文 ETag（`If-Match`），冲突（412）时如实报错并要求重新预览;
 * - 五信号证据只截真正的哈希（40/64 位 hex 或 `commit:`/`sha:` 前缀摘要），路由、
 *   调用路径等文本保持完整、由 CSS 省略，`title`/`aria-label` 保留可读全文。
 */

import { useCallback, useEffect, useMemo, useState } from "react";
import type {
  ArchDiffPreview,
  ArchSpecResponse,
  DataClient,
  DomainAuditItem,
  DomainGovernanceView as DomainGovernanceProjection,
  DomainFile,
  ViewFilters,
} from "../../api/types";
import type { DomainAssignment } from "../../api/archSpec";
import { Button } from "../../components/base/Button";
import type { InspectorNode } from "../../shared/ui";
import {
  AUDIT_PRIORITY_LABELS,
  DOMAIN_ROLE_LABELS,
  PROVENANCE_BADGES,
  UNASSIGNED_ID,
  assignmentTargets,
  auditPriority,
  auditReasonLabels,
  confidencePercent,
  confidenceTone,
  confirmAssignment,
  displayableDomains,
  entropyPercent,
  inspectorFromDomainFile,
  pendingCount,
  signalBars,
  sortAuditQueue,
  stageAssignment,
} from "../../shared/domainGovernanceShared";

interface Props {
  client: DataClient;
  view: DomainGovernanceProjection | null;
  filters: ViewFilters;
  selectedFile: string | null;
  onSelectFile(file: string): void;
  onSource(file: string, line: number): void;
  onNode(node: InspectorNode): void;
  /** 写回成功后通知视图重新拉取投影（同时刷新四态反射）。 */
  onApplied(): void;
}

/** 摘要展示前缀长度；其余全文交给 `title` / `aria-label`，不牺牲可解释性。 */
const DIGEST_HEAD = 8;

/** 40 位 Git SHA-1 或 64 位 SHA-256：只有这种真正的内容摘要才值得截断。 */
const BARE_DIGEST = /\b(?:[0-9a-f]{40}|[0-9a-f]{64})\b/gi;
/** 明确标注的提交/摘要前缀（`commit:`、`sha=`、`etag#`…），短哈希保持原样。 */
const PREFIXED_DIGEST = /\b(commit|sha1|sha256|sha|hash|etag|rev)([:=# ])([0-9a-f]{9,64})\b/gi;

function shortenDigest(value: string): string {
  return value.length > DIGEST_HEAD ? `${value.slice(0, DIGEST_HEAD)}…` : value;
}

/** ETag、新写入摘要等单个哈希值：只留前 8 位并显式标记截断。 */
function shortHash(value: string): string {
  return shortenDigest(value);
}

/**
 * 五信号证据里只截真正的哈希，路由、调用路径、词元等技术文本保持完整，
 * 由 CSS `text-overflow: ellipsis` 省略；悬停 `title` 与读屏 `aria-label` 保留全文。
 */
function abbreviateEvidence(text: string): string {
  return text
    .replace(
      PREFIXED_DIGEST,
      (_match, prefix: string, separator: string, digest: string) =>
        `${prefix}${separator}${shortenDigest(digest)}`,
    )
    .replace(BARE_DIGEST, (digest) => shortenDigest(digest));
}

/** 五信号贡献条：缺项补 0，最大项高亮。 */
function SignalBars({ file }: { file: DomainFile }) {
  const bars = signalBars(file);
  return (
    <div className="audit-signals">
      {bars.map((bar) => (
        <div key={bar.kind} className={`audit-signal${bar.dominant ? " dominant" : ""}`}>
          <span className="audit-signal-label" title={bar.evidence.join(" · ")}>{bar.label}</span>
          <span className="audit-signal-track">
            <span style={{ width: `${Math.round(bar.value * 100)}%` }} />
          </span>
          <span className="audit-signal-value tabular">{Math.round(bar.value * 100)}%</span>
          {bar.evidence.length > 0 && (
            <span
              className="audit-signal-evidence"
              title={bar.evidence.join(" · ")}
              aria-label={bar.evidence.join(" · ")}
            >
              {bar.evidence.slice(0, 2).map(abbreviateEvidence).join(" · ")}
            </span>
          )}
        </div>
      ))}
    </div>
  );
}

function DomainAuditDetail({
  item,
  targets,
  onAssign,
  onConfirm,
  onSource,
  staged,
}: {
  item: DomainAuditItem;
  targets: Array<{ id: string; label: string }>;
  onAssign(target: string): void;
  onConfirm(): void;
  onSource(file: string, line: number): void;
  staged: DomainAssignment | undefined;
}) {
  return (
    <div className="audit-detail">
      <header>
        <strong title={item.file}>{item.file}</strong>
        <span className={`audit-confidence ${confidenceTone(item.confidence)}`}>
          {confidencePercent(item.confidence)}
        </span>
      </header>
      <div className="audit-detail-meta tabular">
        <span>角色 {DOMAIN_ROLE_LABELS[item.boundary_role]}</span>
        <span>来源 {PROVENANCE_BADGES[item.provenance_tier].short}</span>
        <span title="领域归属熵">熵 {entropyPercent(item.entropy)}</span>
        <span>{item.loc} LOC</span>
        {item.revision_count > 0 && <span>{item.revision_count} 修订</span>}
        {item.domain_label && <span>现属 {item.domain_label}</span>}
      </div>
      <ul className="audit-reasons">
        {auditReasonLabels(item).map((reason) => <li key={reason}>{reason}</li>)}
      </ul>
      <SignalBars file={item} />
      {item.leak_evidence.length > 0 && (
        <div className="audit-leaks">
          <strong>封装泄露证据</strong>
          <ul>
            {item.leak_evidence.slice(0, 6).map((evidence) => (
              <li key={`${evidence.file}:${evidence.line}`}>
                <button type="button" onClick={() => onSource(evidence.file, evidence.line)}>
                  {`${evidence.file}:${evidence.line}`}
                </button>
                {(evidence.label ?? evidence.target) && <span className="muted">{evidence.label ?? evidence.target}</span>}
              </li>
            ))}
          </ul>
        </div>
      )}
      <div className="audit-actions">
        <button
          type="button"
          className="summary-pill"
          disabled={item.domain_id === UNASSIGNED_ID}
          title={item.domain_id === UNASSIGNED_ID
            ? "未归属文件没有「当前归属」可确认，请直接改派"
            : "确认当前归属并锁定为 P0（人工决定优先于所有信号）"}
          onClick={onConfirm}
        >确认当前归属（锁定 P0）</button>
        <label className="audit-assign">
          改派至
          <select
            value={staged?.target ?? ""}
            onChange={(event) => {
              if (event.target.value !== "") onAssign(event.target.value);
            }}
          >
            <option value="">选择目标域…</option>
            {targets.map((target) => <option key={target.id} value={target.id}>{target.label}</option>)}
          </select>
        </label>
        <button type="button" className="summary-pill" onClick={() => onAssign("shared_kernel")}>标为 SharedKernel</button>
        <button type="button" className="summary-pill" onClick={() => onAssign("infra")}>标为 Infra</button>
      </div>
      {staged && (
        <p className="audit-staged" role="status">
          已暂存：<strong>{staged.file}</strong> → <strong>{staged.target}</strong>
          {staged.locked ? "（锁定 P0）" : ""}
        </p>
      )}
    </div>
  );
}

function DiffDrawer({
  preview,
  spec,
  busy,
  status,
  error,
  onClose,
  onApply,
  onCopy,
  onDownload,
}: {
  preview: ArchDiffPreview;
  spec: ArchSpecResponse | null;
  busy: boolean;
  status: string | null;
  error: string | null;
  onClose(): void;
  onApply(): void;
  onCopy(): void;
  onDownload(): void;
}) {
  const writable = spec?.writable === true;
  return (
    <>
      <div className="draft-scrim" role="presentation" onClick={onClose} />
      <div className="draft-dialog domain-diff-dialog" role="dialog" aria-modal="true" aria-label="karta.arch.toml 补丁预览">
        <div className="draft-dialog-head">
          <strong>karta.arch.toml 补丁预览</strong>
          <span className="muted tabular">
            ETag {preview.sha256 === "" ? "—" : shortHash(preview.sha256)}
          </span>
          <button type="button" onClick={onClose}>关闭</button>
        </div>
        <pre className="domain-diff-body" aria-label="Unified Diff">{preview.diff.trim() === "" ? "（没有差异）" : preview.diff}</pre>
        <div className="draft-dialog-actions">
          <button type="button" className="summary-pill" onClick={onCopy}>复制完整 TOML</button>
          <button type="button" className="summary-pill" onClick={onDownload}>下载 karta.arch.toml</button>
          <Button
            variant="primary"
            disabled={!writable || busy || preview.diff.trim() === ""}
            title={writable
              ? "带 If-Match 写回工作区根的 karta.arch.toml（原子替换，保留注释）"
              : "当前 Bridge 未开启 --allow-write：只能复制或下载，不会静默覆盖任何文件"}
            onClick={onApply}
          >{busy ? "写入中…" : "写入 karta.arch.toml"}</Button>
          {!writable && (
            <span className="warning">
              只读：以 <code>karta viz --allow-write</code> 启动 Bridge 才能直写；离线 WASM 模式请下载后自行提交。
            </span>
          )}
          {status && <span className="muted" role="status">{status}</span>}
          {error && <span className="error" role="alert">{error}</span>}
        </div>
      </div>
    </>
  );
}

export function DomainAuditQueue({
  client,
  view,
  filters,
  selectedFile,
  onSelectFile,
  onSource,
  onNode,
  onApplied,
}: Props) {
  const queue = useMemo(() => sortAuditQueue(view?.audit_queue ?? []), [view]);
  const [staged, setStaged] = useState<DomainAssignment[]>([]);
  const [spec, setSpec] = useState<ArchSpecResponse | null>(null);
  const [specError, setSpecError] = useState<string | null>(null);
  const [preview, setPreview] = useState<ArchDiffPreview | null>(null);
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [impact, setImpact] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    setSpecError(null);
    void client.archSpec().then((value) => {
      if (active) setSpec(value);
    }).catch((reason: unknown) => {
      if (active) setSpecError(reason instanceof Error ? reason.message : String(reason));
    });
    return () => {
      active = false;
    };
  }, [client]);

  // 队列换了（重新投影/切换过滤）就丢掉上一轮暂存，避免把过期决策应用到新配置上。
  useEffect(() => {
    setStaged([]);
    setPreview(null);
  }, [view]);

  const selected = queue.find((item) => item.file === selectedFile) ?? null;
  const targets = useMemo(
    () => assignmentTargets(displayableDomains(view?.domains ?? [])),
    [view],
  );

  const assign = useCallback((item: DomainAuditItem, target: string) => {
    setStaged((previous) => stageAssignment(previous, item.file, target, true));
    setStatus(null);
    setError(null);
  }, []);

  const confirm = useCallback((item: DomainAuditItem) => {
    setStaged((previous) => confirmAssignment(previous, item));
    setStatus(null);
  }, []);

  const stale = staged.length > 0 && view !== null
    && staged.some((assignment) => {
      const file = view.audit_queue.find((item) => item.file === assignment.file);
      return file === undefined;
    });

  /**
   * 预览：先问 Worker 要「局部 ACL Push」影响（仅 WASM 提供），再取补丁。
   *
   * Bridge 没有局部 Push 时如实说明「只做全量预览」，而不是假装算过新 V-measure。
   */
  const runPreview = async () => {
    if (staged.length === 0) return;
    setBusy(true);
    setError(null);
    setStatus(null);
    setImpact(null);
    try {
      try {
        const next = await client.recomputeDomainIncremental(staged, filters);
        const previousV = view?.metrics.v_measure ?? 0;
        setImpact(
          `局部 Push 预览：V-measure ${(previousV * 100).toFixed(1)}% → ${(next.metrics.v_measure * 100).toFixed(1)}%，`
          + `审计队列 ${view?.audit_queue.length ?? 0} → ${next.audit_queue.length} 条`,
        );
      } catch (reason: unknown) {
        setImpact(`局部 Push 不可用（${reason instanceof Error ? reason.message : String(reason)}）——以下为全量预览。`);
      }
      const nextPreview = await client.previewArchDiff(staged);
      setPreview(nextPreview);
      setStatus("已生成 Unified Diff");
    } catch (reason: unknown) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  };

  const apply = async () => {
    if (!preview) return;
    setBusy(true);
    setError(null);
    try {
      const result = await client.applyArchSpec(staged, preview.sha256);
      setStatus(`已写入 ${result.bytes} 字节 · 新 ETag ${shortHash(result.sha256)}`);
      setPreview(null);
      setStaged([]);
      setImpact(null);
      onApplied();
    } catch (reason: unknown) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  };

  const copy = async () => {
    if (!preview) return;
    try {
      await navigator.clipboard.writeText(preview.next_toml);
      setStatus("已复制完整 karta.arch.toml（不是 diff）");
    } catch {
      download("karta.arch.toml", preview.next_toml);
      setStatus("剪贴板不可用，已改为下载文件");
    }
  };

  const downloadToml = () => {
    if (!preview) return;
    download("karta.arch.toml", preview.next_toml);
    setStatus("已下载 karta.arch.toml");
  };

  return (
    <section className="domain-audit-queue" aria-label="域归属审计队列">
      <header className="audit-head">
        <strong>域审计队列</strong>
        <span className="tabular muted">{queue.length} 条</span>
        <span className="audit-head-spacer" />
        {staged.length > 0 && (
          <button type="button" className="summary-pill" disabled={busy} onClick={() => setStaged([])}>
            清空暂存（{pendingCount(staged)}）
          </button>
        )}
        <Button
          variant="primary"
          disabled={busy || staged.length === 0}
          title={staged.length === 0 ? "先确认/改派至少一个文件" : "生成 Unified Diff 预览"}
          onClick={() => void runPreview()}
        >预览并应用…</Button>
      </header>
      {specError && <p className="error">读取 karta.arch.toml 失败：{specError}</p>}
      {spec && (
        <p className="audit-spec-state muted">
          {spec.writable
            ? "Bridge 已开启 --allow-write：预览后可直接带 If-Match 写回。"
            : "当前只读（离线 WASM 或未加 --allow-write）：只能复制 / 下载补丁。"}
        </p>
      )}
      {stale && <p className="warning">有暂存决策指向已不在队列里的文件：重新预览会按最新投影生成补丁。</p>}
      {impact && <p className="audit-impact" role="status">{impact}</p>}
      {status && <p className="audit-status" role="status">{status}</p>}
      {error && <p className="error" role="alert">{error}</p>}
      {queue.length === 0 ? (
        <p className="muted">没有低置信或冲突文件：当前规则下每个文件的归属都很确定。</p>
      ) : (
        <>
          <ul className="audit-list">
            {queue.slice(0, 60).map((item) => {
              const priority = auditPriority(item);
              const stagedItem = staged.find((assignment) => assignment.file === item.file);
              return (
                <li key={item.file}>
                  <button
                    type="button"
                    className={`audit-row${item.file === selectedFile ? " selected" : ""}${priority <= 1 ? " severe" : ""}`}
                    onClick={() => {
                      onSelectFile(item.file);
                      // 共享映射：检视器里能直接读到五信号与泄露证据，而不是只有一个文件名。
                      onNode(inspectorFromDomainFile(item));
                    }}
                  >
                    <span className={`audit-priority p${priority}`}>{AUDIT_PRIORITY_LABELS[priority] ?? "其它"}</span>
                    <span className="audit-row-file" title={item.file}>{item.file}</span>
                    <span className={`audit-confidence ${confidenceTone(item.confidence)}`}>
                      {confidencePercent(item.confidence)}
                    </span>
                    <span className="audit-row-reasons muted">{auditReasonLabels(item).slice(0, 2).join(" · ")}</span>
                    {stagedItem && <span className="audit-row-staged">已暂存 → {stagedItem.target}</span>}
                  </button>
                </li>
              );
            })}
          </ul>
          {queue.length > 60 && <p className="muted">仅显示前 60 条（优先级已排序）。</p>}
          {selected && (
            <DomainAuditDetail
              item={selected}
              targets={targets}
              staged={staged.find((assignment) => assignment.file === selected.file)}
              onAssign={(target) => assign(selected, target)}
              onConfirm={() => confirm(selected)}
              onSource={onSource}
            />
          )}
        </>
      )}
      <p className="audit-foot muted">
        五信号 = 结构 / 锚点 / 词法 / 共变 / P0 规则；写回走 `karta viz --allow-write` 的
        `PUT /api/arch/spec`（缺 If-Match 返回 428，ETag 不匹配返回 412）。
      </p>
      {preview && (
        <DiffDrawer
          preview={preview}
          spec={spec}
          busy={busy}
          status={status}
          error={error}
          onClose={() => setPreview(null)}
          onApply={() => void apply()}
          onCopy={() => void copy()}
          onDownload={downloadToml}
        />
      )}
      {!spec && !specError && <p className="muted">正在读取 karta.arch.toml…</p>}
      {spec?.spec.domains.length === 0 && (
        <p className="muted">
          当前 karta.arch.toml 还没有声明任何 `[domains.&lt;id&gt;]`：改派会自动追加目标域。
        </p>
      )}
    </section>
  );
}

function download(name: string, text: string) {
  const blob = new Blob([text], { type: "text/plain;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = name;
  anchor.click();
  URL.revokeObjectURL(url);
}