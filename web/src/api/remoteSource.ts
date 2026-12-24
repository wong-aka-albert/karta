import type { SourceLine, SourceResponse } from "./types";

/** 与 Bridge `/api/source` 对齐的单次窗口上限（`api/system.rs` 的 `MAX_SOURCE_WINDOW_LINES`）。 */
export const MAX_SOURCE_WINDOW_LINES = 2_000;
/** 远端源码的体积上限：超过即放弃内联，不做「只给窗口」的半状态。 */
export const DEFAULT_MAX_SOURCE_BYTES = 2 * 1024 * 1024;
/** 窗口切片缓存条数；每条只有几十行，按条数封顶就够，不必按字节。 */
const SOURCE_CACHE_ENTRIES = 32;

/** 归一化 `?src=` 模板：必须含 `{path}`，否则每个文件都会指向同一份内容。 */
export function normalizeSourceTemplate(raw: string | null | undefined): string | null {
  const template = raw?.trim() ?? "";
  return template.includes("{path}") ? template : null;
}

/** 把 graph 里的 `file` 填进模板。保留 `/`，`#`/`?` 必须转义，否则 URL 被截断。 */
export function remoteSourceUrl(template: string, file: string): string {
  const normalized = file.replace(/\\/g, "/");
  const encoded = encodeURI(normalized).replace(/#/g, "%23").replace(/\?/g, "%3F");
  return template.replaceAll("{path}", encoded);
}

/** 未配置源站或读取失败的统一降级结果：UI 显示「无源码」，不是报错。 */
export function unavailableSource(file: string, start: number): SourceResponse {
  return {
    available: false,
    file,
    start,
    end: start - 1,
    total_lines: 0,
    truncated: false,
    lines: [],
    text: "",
  };
}

/** 对齐 Rust `str::lines()`：按 `\n`（容忍 `\r\n`）切，结尾换行不多算一行。 */
export function splitLines(text: string): string[] {
  const lines = text.split(/\r?\n/);
  if (lines[lines.length - 1] === "") lines.pop();
  return lines;
}

/** 与 Bridge `api/system.rs::get_source` 逐字段对齐的窗口切片。 */
export function sliceWindow(
  file: string,
  allLines: string[],
  requestedStart: number,
  requestedEnd: number,
): SourceResponse {
  const total = allLines.length;
  const start = Math.max(1, requestedStart);
  const defaultEnd = start + MAX_SOURCE_WINDOW_LINES - 1;
  const end = Math.min(Math.max(requestedEnd, start), defaultEnd);
  const firstIndex = Math.min(start - 1, total);
  const endIndex = Math.max(firstIndex, Math.min(end, total));
  const window = allLines.slice(firstIndex, endIndex);
  const lines: SourceLine[] = window.map((text, index) => ({
    number: firstIndex + index + 1,
    text,
  }));
  const actualEnd = lines.length === 0 ? firstIndex : firstIndex + lines.length;
  return {
    available: true,
    file,
    start,
    end: actualEnd,
    total_lines: total,
    truncated: actualEnd < total,
    lines,
    text: window.join("\n"),
  };
}

/**
 * 纯浏览器环境的远端源码读取（源站只需支持 CORS，通常是 `raw.githubusercontent.com`）。
 *
 * 两条约束来自 UI 契约（`SourceEvidencePanel` 的 `loadEarlier` / `loadLater` / 查看完整文件）：
 * 1. `total_lines` 必须真实——它决定「下方还有没有行」，所以整份读取，不流式掐断；
 * 2. 翻上下文不该重复下载——当前文件全文留一个槽，窗口切换只是字符串切片。
 *
 * 由此推出：超过体积上限的文件**不能**做「只给窗口但给真实总行数」的半状态
 * （那等于每翻一次窗口就重下一遍），直接 `available: false`，交给源站链接。
 *
 * 持有量：当前文件全文一份（≤ `maxBytes`）+ 32 条窗口切片。
 */
export class RemoteSource {
  private currentKey: string | null = null;
  private currentLines: string[] = [];
  private readonly cache = new Map<string, SourceResponse>();

  constructor(
    private readonly template: string,
    private readonly maxBytes: number = DEFAULT_MAX_SOURCE_BYTES,
    private readonly fetchImpl: typeof fetch = fetch,
  ) {}

  async source(file: string, start: number, end: number): Promise<SourceResponse> {
    const key = `${file}\u0000${start}:${end}`;
    const hit = this.cache.get(key);
    if (hit) {
      this.remember(key, hit);
      return hit;
    }
    let result: SourceResponse;
    try {
      const lines = await this.linesOf(file);
      result = sliceWindow(file, lines, start, end);
    } catch {
      // 失败不进缓存：网络抖动或临时 404 之后必须允许重试。
      return unavailableSource(file, start);
    }
    this.remember(key, result);
    return result;
  }

  /** 当前文件全文；同一份文件的后续窗口不再发请求。 */
  private async linesOf(file: string): Promise<string[]> {
    if (this.currentKey === file) return this.currentLines;
    // 以普通函数调用，避免浏览器里 `this` 绑定到实例导致 Illegal invocation。
    const doFetch = this.fetchImpl;
    const response = await doFetch(remoteSourceUrl(this.template, file), {
      credentials: "omit",
    });
    if (!response.ok) throw new Error(`源码不可达: HTTP ${response.status}`);
    const declared = Number(response.headers.get("content-length") ?? 0);
    if (declared > this.maxBytes) {
      await response.body?.cancel();
      throw new Error("源码超过内联上限");
    }
    const text = await response.text();
    // UTF-8 下字符数不超过字节数，这里用字符数封顶，偏保守但不会漏放。
    if (text.length > this.maxBytes) throw new Error("源码超过内联上限");
    const lines = splitLines(text);
    this.currentKey = file;
    this.currentLines = lines;
    return lines;
  }

  private remember(key: string, value: SourceResponse): void {
    this.cache.delete(key);
    this.cache.set(key, value);
    if (this.cache.size > SOURCE_CACHE_ENTRIES) {
      const oldest = this.cache.keys().next().value;
      if (oldest !== undefined) this.cache.delete(oldest);
    }
  }
}
