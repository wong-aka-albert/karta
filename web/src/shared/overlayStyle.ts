import type { AuditOverlay, ImpactOverlay } from "../api/types";

/** 审计/影响面在画布上的聚光高亮口径；纯数据契约，供 hooks 与各视图共用。 */
export interface OverlaySpotlight {
  mode: "audit" | "impact";
  highlightedNodeIds: ReadonlySet<string>;
}

function groupOf(file: string): string {
  const parts = file.split("/").filter(Boolean);
  if (parts[0] === "crates" && parts[1]) return `crates/${parts[1]}`;
  if (parts[0] === "plugins" && parts[1]) return `plugins/${parts[1]}`;
  return parts.length > 1 ? parts[0]! : "(root)";
}

export function impactDepth(
  overlay: ImpactOverlay | null,
  id: string,
  file: string | null,
  path: string,
): number | null {
  if (!overlay) return null;
  const depths = overlay.nodes
    .filter((node) => {
      if (node.id === id) return true;
      if (file && node.file === file) return true;
      return !file && (groupOf(node.file) === path || node.file.startsWith(`${path}/`));
    })
    .map((node) => node.depth);
  return depths.length ? Math.min(...depths) : null;
}

export function auditCount(
  overlay: AuditOverlay | null,
  id: string,
  file: string | null,
  path: string,
): number {
  if (!overlay) return 0;
  const matches = (candidate: string): boolean => file
    ? candidate === file
    : groupOf(candidate) === path || candidate.startsWith(`${path}/`);
  return overlay.unresolved.filter((ref) => ref.src === id || matches(ref.file)).length
    + overlay.isolated_symbols.filter((node) => node.id === id || matches(node.file)).length;
}

export function auditFlag(
  overlay: AuditOverlay | null,
  id: string,
  file: string | null,
  path: string,
): boolean {
  return auditCount(overlay, id, file, path) > 0;
}

export function impactClass(depth: number | null): string {
  return depth === null ? "" : `impact-${Math.min(3, depth)}`;
}

export function impactLabel(depth: number | null): string | null {
  if (depth === null) return null;
  return depth === 0 ? "震源" : `d=${Math.min(3, depth)}`;
}

export function impactColor(depth: number, theme: "dark" | "light" = "dark"): string {
  const idx = Math.min(3, depth);
  if (theme === "dark") {
    return ["#6B251E", "#6F3D19", "#5C4716", "#16445B"][idx] ?? "#16445B";
  }
  return ["#f3c2cb", "#f9dce1", "#fde7d4", "#fff1c7"][idx] ?? "#fff1c7";
}

export function initialImpactTargets(
  selected: string | null,
  focus: string | null,
  diff: { files: string[]; available: boolean },
): string[] {
  if (selected) return [selected];
  if (diff.available && diff.files.length > 0) return diff.files.map((file) => `file:${file}`);
  return focus ? [focus] : [];
}

export function buildOverlaySpotlight(
  audit: AuditOverlay | null,
  impact: ImpactOverlay | null,
  candidates: Array<{ nodeId: string; matchId: string; file: string | null; path: string; hasCycle?: boolean }>,
): OverlaySpotlight | null {
  if (impact) {
    const highlighted = new Set<string>();
    for (const item of candidates) {
      if (impactDepth(impact, item.matchId, item.file, item.path) !== null) {
        highlighted.add(item.nodeId);
      }
    }
    // 当前画布没有任何命中（例如切到与 diff 无关的目录）时不做降噪，
    // 否则整张图会被统一压到 0.18 变成一片灰。
    return highlighted.size > 0 ? { mode: "impact", highlightedNodeIds: highlighted } : null;
  }
  if (audit) {
    const highlighted = new Set<string>();
    for (const item of candidates) {
      if (item.hasCycle || auditFlag(audit, item.matchId, item.file, item.path)) {
        highlighted.add(item.nodeId);
      }
    }
    return highlighted.size > 0 ? { mode: "audit", highlightedNodeIds: highlighted } : null;
  }
  return null;
}