/**
 * 顶栏「导出 ▾」纯导出下拉菜单（固定宽 240px，position: fixed 不占文档流）。
 *
 * 本文件包含:
 * - [`ExportMenuItems`] —纯导出选项：Mermaid / D2 / LikeC4 同行「复制 / 下载」+ 分割线 + 占满行宽的「复制 Markdown 围栏」；
 * - [`ExportMenu`] —顶栏下拉按钮与浮层宿主：点击外部 / Esc / 切换视图自动关闭；不渲染任何非导出操作或冗余说明小字。
 *
 * 约束:
 * - 内容全部来自 Bridge `GET /api/export`，前端不改写/不重排 DSL；
 * - 只在用户点击时发请求（零后台轮询）；
 * - 复制失败时退化为下载并明确告知，绝不假装成功。
 */

import { useCallback, useEffect, useRef, useState } from "react";
import type { DataClient, ExportFormat } from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import {
  EXPORT_EXTENSIONS,
  EXPORT_FORMATS,
  EXPORT_FORMAT_LABELS,
  exportDegradationNotice,
  exportParams,
  markdownFence,
  withExportNotice,
} from "../../state/exportParams";

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  /** 复制/下载完成后通知宿主；菜单可据此保留或关闭。 */
  onDone?(): void;
}

export function ExportMenuItems({ client, recipe, onDone }: Props) {
  const [busy, setBusy] = useState<ExportFormat | null>(null);
  const [status, setStatus] = useState<string | null>(null);

  useEffect(() => {
    if (status === null) return;
    const timer = window.setTimeout(() => setStatus(null), 4_000);
    return () => window.clearTimeout(timer);
  }, [status]);

  const run = async (format: ExportFormat, action: "copy" | "fence" | "download") => {
    setBusy(format);
    setStatus(null);
    try {
      const document = await client.exportDiagram(exportParams(recipe, format));
      const notice = exportDegradationNotice(recipe);
      const text = action === "fence"
        ? markdownFence(recipe, format, document.content)
        : withExportNotice(format, document.content, notice);
      const label = `${EXPORT_FORMAT_LABELS[format]} · ${document.node_count} 节点 / ${document.edge_count} 边`;
      if (action === "download") {
        download(`${document.view}.${EXPORT_EXTENSIONS[format]}`, text);
        setStatus(`已下载 ${label}`);
      } else if (action === "copy" && await copy(text)) {
        setStatus(`已复制 ${label}`);
      } else if (action === "fence" && await copy(text)) {
        setStatus(`已复制 Markdown 围栏(${label})`);
      } else {
        download(`${document.view}.${EXPORT_EXTENSIONS[format]}`, text);
        setStatus("剪贴板不可用，已改为下载文件");
      }
      if (document.truncated) {
        setStatus((current) => `${current ?? ""} · 已按预算截断`.trim());
      }
      if (notice) {
        setStatus((current) => `${current ?? ""} · ${notice}`.trim());
      }
      onDone?.();
    } catch (error) {
      setStatus(`导出失败：${error instanceof Error ? error.message : String(error)}`);
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="export-options">
      {EXPORT_FORMATS.map((format) => (
        <div className="export-row" key={format}>
          <span className="export-name">{EXPORT_FORMAT_LABELS[format]}</span>
          <button
            type="button"
            role="menuitem"
            disabled={busy !== null}
            title={`复制 ${EXPORT_FORMAT_LABELS[format]} DSL`}
            onClick={() => void run(format, "copy")}
          >复制</button>
          <button
            type="button"
            role="menuitem"
            disabled={busy !== null}
            title={`下载 ${EXPORT_FORMAT_LABELS[format]} 文件`}
            onClick={() => void run(format, "download")}
          >下载</button>
        </div>
      ))}
      <div className="export-separator" role="separator" />
      <button
        type="button"
        className="export-fence"
        role="menuitem"
        disabled={busy !== null}
        title="复制可直接粘进设计文档、且能被 `karta export --sync` 校对的围栏"
        onClick={() => void run("mermaid", "fence")}
      >复制 Markdown 围栏</button>
      {status && <span className="export-status" role="status">{status}</span>}
    </div>
  );
}

/**
 * 顶栏右侧第 2 组：`导出 ▾` 下拉按钮。
 *
 * 浮层用 `position: fixed` 贴按钮下方，不改变 44px 顶栏高度，也不占用文档流。
 */
export function ExportMenu({ client, recipe }: Props) {
  const [open, setOpen] = useState(false);
  const [anchor, setAnchor] = useState<{ top: number; right: number } | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);

  const close = useCallback((restoreFocus = false) => {
    setOpen(false);
    if (restoreFocus) triggerRef.current?.focus();
  }, []);

  // 切换视图/配方身份变化：菜单立即关闭。
  useEffect(() => {
    setOpen(false);
    setAnchor(null);
  }, [recipe]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      const root = rootRef.current;
      if (root && event.target instanceof Node && !root.contains(event.target)) close();
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      close(true);
    };
    const onResize = () => close();
    window.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("resize", onResize);
    };
  }, [open, close]);

  const toggle = () => {
    if (open) {
      setOpen(false);
      return;
    }
    const rect = triggerRef.current?.getBoundingClientRect();
    const top = Math.round((rect?.bottom ?? 38) + 6);
    const right = Math.round(Math.max(8, window.innerWidth - (rect?.right ?? window.innerWidth - 12)));
    setAnchor({ top, right });
    setOpen(true);
  };

  return (
    <div className="export-menu topbar-export" ref={rootRef}>
      <button
        ref={triggerRef}
        type="button"
        className={`topbar-export-toggle${open ? " open active" : ""}`}
        aria-haspopup="menu"
        aria-expanded={open}
        title="导出当前视图为图表"
        onClick={toggle}
      >导出 ▾</button>
      {open && anchor && (
        <div
          className="topbar-export-menu export-dropdown"
          role="menu"
          aria-label="导出图表"
          style={{ top: `${anchor.top}px`, right: `${anchor.right}px` }}
        >
          <ExportMenuItems client={client} recipe={recipe} />
        </div>
      )}
    </div>
  );
}

async function copy(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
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
