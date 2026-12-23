import { useState } from "react";
import type { DataClient, GraphNode } from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import { IconButton } from "../../components/base/Button";
import { PathEndpointTreeDialog } from "../../components/shell/PathEndpointTreeDialog";
import { shortPath } from "../../shared/ui";
import { pathWithEndpoint, pathWithSwappedEndpoints, type PathEndpointKey } from "../../shared/viewShortcuts";

export interface PathEndpointFieldsProps {
  client?: DataClient | undefined;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
}

export function endpointFallback(id: string): { label: string; file: string } {
  const separator = id.indexOf("::");
  if (separator < 0) return { label: id, file: id };
  const file = id.slice(0, separator);
  const qualified = id.slice(separator + 2);
  return { label: qualified.split("::").pop() || qualified || id, file };
}

function kindLabel(kind: string): string | null {
  switch (kind) {
    case "function": return "函数";
    case "method": return "方法";
    case "struct": return "结构体";
    case "enum": return "枚举";
    case "class": return "类";
    case "trait":
    case "interface": return "接口";
    default: return null;
  }
}

interface EndpointCardOptions {
  endpoint: PathEndpointKey;
  value: string | null;
  hit: GraphNode | null;
  disabled: boolean;
  onPick(): void;
  onClear(): void;
}

function renderEndpointCard({ endpoint, value, hit, disabled, onPick, onClear }: EndpointCardOptions) {
  const label = endpoint === "from" ? "起点 A" : "终点 B";
  const fallback = value ? endpointFallback(value) : null;
  const displayLabel = hit?.label ?? fallback?.label ?? "选择符号";
  const displayFile = hit?.file ?? fallback?.file;
  const badge = hit ? kindLabel(hit.kind) : null;
  return (
    <div className="path-endpoint" data-endpoint={endpoint}>
      <span className="filter-label">{label}</span>
      <div className="path-endpoint-value">
        <button
          type="button"
          className={`path-endpoint-trigger ${value ? "has-value" : ""}`}
          aria-label={`${value ? "更改" : "选择"}${label}`}
          aria-haspopup="dialog"
          disabled={disabled}
          title={value ?? `从目录树选择${label}`}
          onClick={onPick}
        >
          <span className="path-endpoint-marker" aria-hidden="true">{endpoint === "from" ? "A" : "B"}</span>
          <span className="path-endpoint-copy">
            <strong>{displayLabel}</strong>
            {displayFile && <small>{shortPath(displayFile, 38)}{hit ? `:${hit.line}` : ""}</small>}
          </span>
          {badge && <span className="kind-badge">{badge}</span>}
          <span className="path-endpoint-open" aria-hidden="true">›</span>
        </button>
        {value && <IconButton label={`清除${label}`} onClick={onClear} />}
      </div>
    </div>
  );
}

/** 路径起点 A / 终点 B 的可读卡片、树选择对话框、清空与对调。 */
export function PathEndpointFields({ client, recipe, onRecipe }: PathEndpointFieldsProps) {
  const [picking, setPicking] = useState<PathEndpointKey | null>(null);
  const [selectedHits, setSelectedHits] = useState<Partial<Record<PathEndpointKey, GraphNode>>>({});
  const fromHit = selectedHits.from?.id === recipe.from ? selectedHits.from : null;
  const toHit = selectedHits.to?.id === recipe.to ? selectedHits.to : null;
  const choose = (node: GraphNode) => {
    if (!picking) return;
    const endpoint = picking;
    setSelectedHits((previous) => ({ ...previous, [endpoint]: node }));
    onRecipe(pathWithEndpoint(recipe, endpoint, node.id));
    // 首次选完起点后留在同一棵树中继续选终点；已有终点或改选完成后关闭。
    if (endpoint === "from" && !recipe.to) setPicking("to");
    else setPicking(null);
  };
  const swap = () => {
    setSelectedHits((previous) => ({
      ...(previous.to ? { from: previous.to } : {}),
      ...(previous.from ? { to: previous.from } : {}),
    }));
    onRecipe(pathWithSwappedEndpoints(recipe));
  };
  return (
    <div className="sidebar-endpoint-picker" role="group" aria-label="路径端点选择">
      {renderEndpointCard({
        endpoint: "from",
        value: recipe.from,
        hit: fromHit,
        disabled: !client,
        onPick: () => setPicking("from"),
        onClear: () => onRecipe(pathWithEndpoint(recipe, "from", null)),
      })}
      <button
        type="button"
        className="path-swap"
        title="对调起点与终点"
        disabled={!recipe.from && !recipe.to}
        onClick={swap}
      >⇄ 对调端点</button>
      {renderEndpointCard({
        endpoint: "to",
        value: recipe.to,
        hit: toHit,
        disabled: !client,
        onPick: () => setPicking("to"),
        onClear: () => onRecipe(pathWithEndpoint(recipe, "to", null)),
      })}
      {client && picking && (
        <PathEndpointTreeDialog
          client={client}
          endpoint={picking}
          from={recipe.from}
          to={recipe.to}
          onEndpointChange={setPicking}
          onClose={() => setPicking(null)}
          onSelect={choose}
        />
      )}
    </div>
  );
}
