/**
 * `karta.arch.toml` 草案弹窗（业务域边界顶栏「生成 arch 草案」）。
 *
 * 只读预览 / 复制 / 下载：草案由 core 的 `arch_init_draft` 生成（Bridge 与离线 WASM 同形状），
 * 前端不解析、不改写、不落盘；真正写回工作区仍走 `karta arch init` 或审计队列的预览写回。
 */

import { useState } from "react";
import type { ArchDraft } from "../../api/types";

export const ARCH_DRAFT_FILENAME = "karta.arch.toml";

export function ArchDraftDialog({ draft, onClose }: { draft: ArchDraft; onClose(): void }) {
  const [copied, setCopied] = useState(false);
  const copy = () => {
    if (!navigator.clipboard) return;
    void navigator.clipboard.writeText(draft.content)
      .then(() => setCopied(true))
      .catch(() => setCopied(false));
  };
  const download = () => {
    const blob = new Blob([draft.content], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = ARCH_DRAFT_FILENAME;
    anchor.click();
    URL.revokeObjectURL(url);
  };
  return (
    <>
      <div className="draft-scrim" aria-hidden="true" onClick={onClose} />
      <div className="draft-dialog" role="dialog" aria-modal="true" aria-label={ARCH_DRAFT_FILENAME}>
        <div className="draft-dialog-head">
          <strong>{ARCH_DRAFT_FILENAME} 草案</strong>
          <span className="tabular">{draft.modules} 个模块</span>
          <button type="button" onClick={onClose} aria-label="关闭">×</button>
        </div>
        <pre className="draft-dialog-body">{draft.content}</pre>
        <div className="draft-dialog-actions">
          <button type="button" className="summary-pill" onClick={copy}>{copied ? "已复制" : "复制"}</button>
          <button type="button" className="summary-pill" onClick={download}>下载</button>
        </div>
      </div>
    </>
  );
}
