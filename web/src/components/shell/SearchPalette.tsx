import { useEffect, useRef, useState } from "react";
import type { DataClient, SymbolHit } from "../../api/types";
import { kindIcon, shortPath } from "../../shared/ui";

interface Props {
  open: boolean;
  client: DataClient;
  onClose(): void;
  onSelect(hit: SymbolHit): void;
}

export function SearchPalette({ open, client, onClose, onSelect }: Props) {
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<SymbolHit[]>([]);
  const [selected, setSelected] = useState(0);
  const [loading, setLoading] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) return;
    inputRef.current?.focus();
    const normalized = query.trim();
    if (!normalized) {
      setHits([]);
      setLoading(false);
      return;
    }
    let active = true;
    setLoading(true);
    const timer = window.setTimeout(() => {
      void client.search(normalized, undefined, 30)
        .then((result) => {
          if (active) {
            setHits(result.hits);
            setSelected(0);
          }
        })
        .catch(() => {
          if (active) setHits([]);
        })
        .finally(() => {
          if (active) setLoading(false);
        });
    }, 120);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [open, query, client]);

  if (!open) return null;
  const choose = (hit: SymbolHit) => {
    onSelect(hit);
    onClose();
  };

  return (
    <div className="palette-backdrop" onClick={onClose}>
      <section
        className="palette"
        role="dialog"
        aria-modal="true"
        aria-label="全局符号搜索"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="palette-input-wrap">
          <span>⌘K</span>
          <input
            ref={inputRef}
            value={query}
            placeholder="搜索符号、文件或路径…"
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape") onClose();
              if (event.key === "ArrowDown") {
                event.preventDefault();
                setSelected((value) => Math.min(value + 1, Math.max(0, hits.length - 1)));
              }
              if (event.key === "ArrowUp") {
                event.preventDefault();
                setSelected((value) => Math.max(0, value - 1));
              }
              if (event.key === "Enter") {
                const hit = hits[selected];
                if (hit) choose(hit);
              }
            }}
          />
          {loading && <span className="spinner" />}
        </div>
        <div className="palette-results" role="listbox">
          {hits.map((hit, index) => (
            <button
              className={`search-hit ${index === selected ? "selected" : ""}`}
              key={hit.id}
              onMouseEnter={() => setSelected(index)}
              onClick={() => choose(hit)}
              role="option"
              aria-selected={index === selected}
            >
              <span className="kind-icon">{kindIcon(hit.kind)}</span>
              <span className="search-hit-main">
                <strong>{hit.label}</strong>
                <small>{shortPath(hit.file)}:{hit.line}</small>
              </span>
              <span className="kind-badge">{hit.kind}</span>
            </button>
          ))}
          {!loading && query.trim() && hits.length === 0 && (
            <div className="empty-state">没有唯一匹配；可尝试更完整的路径或符号名。</div>
          )}
          {!query.trim() && <div className="empty-state">输入名称；↑↓ 选择，Enter 进入蝴蝶流。</div>}
        </div>
      </section>
    </div>
  );
}
