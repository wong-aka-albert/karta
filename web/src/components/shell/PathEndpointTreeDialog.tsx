import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { DataClient, GraphNode, SymbolHit, SymbolTreeEntry } from "../../api/types";
import { kindIcon } from "../../shared/ui";
import type { PathEndpointKey } from "../../shared/viewShortcuts";
import { IconButton } from "../base/Button";
import { SidebarTreeOutline, type SidebarTreeItem } from "./SidebarTreeOutline";

interface Props {
  client: DataClient;
  endpoint: PathEndpointKey;
  from: string | null;
  to: string | null;
  onEndpointChange(endpoint: PathEndpointKey): void;
  onSelect(node: GraphNode): void;
  onClose(): void;
}

function endpointName(endpoint: PathEndpointKey): string {
  return endpoint === "from" ? "起点 A" : "终点 B";
}

function idTail(id: string | null): string {
  if (!id) return "未选择";
  return id.split("::").pop() ?? id;
}

/** 路径端点选择器：物理目录树与符号搜索并存，两种入口提交同一真实节点 ID。 */
export function PathEndpointTreeDialog({
  client,
  endpoint,
  from,
  to,
  onEndpointChange,
  onSelect,
  onClose,
}: Props) {
  const [levels, setLevels] = useState<Record<string, readonly SymbolTreeEntry[]>>({});
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set());
  const [loading, setLoading] = useState<ReadonlySet<string>>(new Set([""]));
  const [errors, setErrors] = useState<Readonly<Record<string, string>>>({});
  const requests = useRef(new Map<string, number>());
  const dialogRef = useRef<HTMLElement>(null);
  const selectedId = endpoint === "from" ? from : to;
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<SymbolHit[]>([]);
  const [selectedHit, setSelectedHit] = useState(0);
  const [searching, setSearching] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    const normalized = query.trim();
    setHits([]);
    setSelectedHit(0);
    setSearchError(null);
    if (!normalized) {
      setSearching(false);
      return;
    }
    setSearching(true);
    const timer = window.setTimeout(() => {
      void client.search(normalized, undefined, 30).then((result) => {
        if (active) setHits(result.hits);
      }).catch((reason: unknown) => {
        if (active) setSearchError(reason instanceof Error ? reason.message : String(reason));
      }).finally(() => {
        if (active) setSearching(false);
      });
    }, 120);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [client, query]);

  const load = useCallback(async (path: string) => {
    const request = (requests.current.get(path) ?? 0) + 1;
    requests.current.set(path, request);
    setLoading((previous) => new Set(previous).add(path));
    setErrors((previous) => {
      const next = { ...previous };
      delete next[path];
      return next;
    });
    try {
      const level = await client.symbolTree(path === "" ? null : path);
      if (requests.current.get(path) !== request) return;
      setLevels((previous) => ({ ...previous, [path]: level.entries }));
    } catch (reason: unknown) {
      if (requests.current.get(path) !== request) return;
      setErrors((previous) => ({
        ...previous,
        [path]: reason instanceof Error ? reason.message : String(reason),
      }));
    } finally {
      if (requests.current.get(path) === request) {
        setLoading((previous) => {
          const next = new Set(previous);
          next.delete(path);
          return next;
        });
      }
    }
  }, [client]);

  useEffect(() => {
    dialogRef.current?.focus();
    void load("");
  }, [load]);

  const toggle = useCallback((path: string) => {
    if (expanded.has(path)) {
      setExpanded((previous) => {
        const next = new Set(previous);
        next.delete(path);
        return next;
      });
      return;
    }
    setExpanded((previous) => new Set(previous).add(path));
    if (levels[path] === undefined && !loading.has(path)) void load(path);
  }, [expanded, levels, loading, load]);

  const items = useMemo(() => {
    const childrenOf = (path: string): SidebarTreeItem[] => {
      if (loading.has(path)) {
        return [{ id: `${path}:loading`, label: "正在加载…", selectable: false, foldable: false }];
      }
      const error = errors[path];
      if (error) {
        return [{
          id: `${path}:error`,
          label: `加载失败：${error}（点击重试）`,
          selectable: true,
          foldable: false,
          className: "path-tree-error",
          onSelect: () => void load(path),
        }];
      }
      const entries = levels[path] ?? [];
      if (entries.length === 0) {
        return [{ id: `${path}:empty`, label: "没有可选内容", selectable: false, foldable: false }];
      }
      return entries.map((entry): SidebarTreeItem => {
        if (entry.entry_kind === "symbol") {
          return {
            id: entry.id,
            label: entry.label,
            title: `${entry.file}:${entry.line} · 设为${endpointName(endpoint)}`,
            leading: kindIcon(entry.kind),
            badge: { text: `${entry.kind} :${entry.line}`, tone: "muted" },
            selected: entry.id === selectedId,
            className: "path-tree-symbol",
            onSelect: () => onSelect(entry),
          };
        }
        const isOpen = expanded.has(entry.path);
        const foldable = entry.entry_kind === "directory" || entry.symbol_count > 0;
        return {
          id: entry.id,
          label: entry.label,
          title: entry.path,
          leading: entry.entry_kind === "directory" ? "▦" : "▤",
          leadingClassName: entry.entry_kind === "directory" ? "path-tree-directory" : "path-tree-file",
          count: entry.entry_kind === "directory"
            ? `${entry.file_count} 文件 · ${entry.symbol_count} 符号`
            : `${entry.symbol_count} 符号`,
          foldable,
          expanded: isOpen,
          selectable: foldable,
          ...(foldable ? {
            onSelect: () => toggle(entry.path),
            onToggleFold: () => toggle(entry.path),
          } : {}),
          children: isOpen ? childrenOf(entry.path) : [],
        };
      });
    };
    return childrenOf("");
  }, [endpoint, errors, expanded, levels, load, loading, onSelect, selectedId]);

  const rootError = errors[""];
  return (
    <div className="path-tree-backdrop" onClick={onClose}>
      <section
        ref={dialogRef}
        className="path-tree-dialog"
        role="dialog"
        aria-modal="true"
        aria-label="选择路径端点"
        tabIndex={-1}
        onClick={(event) => event.stopPropagation()}
        onKeyDown={(event) => {
          if (event.key === "Escape") onClose();
        }}
      >
        <header className="path-tree-heading">
          <div>
            <strong>选择路径端点</strong>
          </div>
          <IconButton label="关闭端点选择器" onClick={onClose} />
        </header>
        <div className="path-tree-endpoints" role="group" aria-label="正在设置的端点">
          {(["from", "to"] as const).map((key) => (
            <button
              key={key}
              type="button"
              className={endpoint === key ? "active" : ""}
              aria-pressed={endpoint === key}
              onClick={() => onEndpointChange(key)}
            >
              <span>{key === "from" ? "A" : "B"}</span>
              <strong>{endpointName(key)}</strong>
              <small title={key === "from" ? from ?? undefined : to ?? undefined}>{idTail(key === "from" ? from : to)}</small>
            </button>
          ))}
        </div>
        <div className="path-tree-search">
          <span aria-hidden="true">⌕</span>
          <input
            value={query}
            role="combobox"
            aria-label="搜索路径端点符号"
            aria-autocomplete="list"
            aria-expanded={Boolean(query.trim())}
            aria-controls="path-tree-search-results"
            aria-activedescendant={query.trim() && hits[selectedHit] ? `path-tree-search-hit-${selectedHit}` : undefined}
            placeholder="搜索符号"
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.stopPropagation();
                if (query) setQuery(""); else onClose();
              }
              if (event.key === "ArrowDown") {
                event.preventDefault();
                setSelectedHit((value) => Math.min(value + 1, Math.max(0, hits.length - 1)));
              }
              if (event.key === "ArrowUp") {
                event.preventDefault();
                setSelectedHit((value) => Math.max(0, value - 1));
              }
              if (event.key === "Enter") {
                event.preventDefault();
                const hit = hits[selectedHit];
                if (hit) onSelect(hit);
              }
            }}
          />
          {searching && <span className="spinner" aria-label="正在搜索" />}
          {query && <IconButton label="清空搜索并返回目录树" onClick={() => setQuery("")} />}
        </div>
        <div className="path-tree-body">
          {query.trim() ? (
            <div className="path-tree-search-results" id="path-tree-search-results" role="listbox" aria-label="路径端点搜索结果">
              {hits.map((hit, index) => (
                <button
                  id={`path-tree-search-hit-${index}`}
                  type="button"
                  key={hit.id}
                  className={`path-tree-search-hit ${index === selectedHit ? "selected" : ""}`}
                  role="option"
                  aria-selected={index === selectedHit}
                  title={`${hit.id} · 设为${endpointName(endpoint)}`}
                  onMouseEnter={() => setSelectedHit(index)}
                  onClick={() => onSelect(hit)}
                >
                  <span className="kind-icon">{kindIcon(hit.kind)}</span>
                  <span><strong>{hit.label}</strong><small>{hit.file}:{hit.line}</small></span>
                  <span className="kind-badge">{hit.kind}</span>
                </button>
              ))}
              {searchError && <div className="empty-state error" role="alert">搜索失败：{searchError}</div>}
              {!searching && !searchError && hits.length === 0 && <div className="empty-state">没有匹配符号</div>}
            </div>
          ) : rootError ? (
            <button type="button" className="path-tree-root-error" onClick={() => void load("")}>
              目录加载失败：{rootError}（点击重试）
            </button>
          ) : loading.has("") && levels[""] === undefined ? (
            <div className="empty-state"><span className="spinner" />正在加载仓库目录…</div>
          ) : (
            <SidebarTreeOutline
              ariaLabel="路径端点物理目录树"
              items={items}
              empty="当前索引没有可选择的文件或符号"
              className="path-endpoint-tree"
            />
          )}
        </div>
      </section>
    </div>
  );
}
