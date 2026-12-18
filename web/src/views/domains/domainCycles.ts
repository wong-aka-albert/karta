/**
 * 域间依赖查环（业务领域与治理 · 业务域边界全景）。
 *
 * 输入只使用 core 已给出的域列表与域间边（`DomainGovernanceView.domains/edges`），
 * 不猜边、不补边：端点不在当前域集合里的边直接忽略，与全景「缺端点不绘制」同口径。
 * 结果按稳定顺序输出，同一份投影永远得到同一组环编号。
 */
export interface DomainCycleGroup {
  /** 1 起的稳定环编号，供卡片/边标注与右侧标题共用。 */
  index: number;
  /** 环内域 ID（按字典序升序）。 */
  nodes: string[];
}

export interface DomainCycleAnalysis {
  cycles: DomainCycleGroup[];
  /** 域 ID → 所属环编号（1 起）；不在任何环内则缺省。 */
  nodeCycle: Record<string, number>;
  /** `edges` 原数组下标 → 所属环编号（1 起）；非环边则缺省。 */
  edgeCycle: Record<number, number>;
}

export function analyzeDomainCycles(
  domains: readonly { id: string }[],
  edges: readonly { src: string; dst: string }[],
): DomainCycleAnalysis {
  const domainIds = new Set(domains.map((domain) => domain.id));
  const ordered = [...domainIds].sort((left, right) => left.localeCompare(right));
  const adjacency = new Map<string, string[]>();
  for (const id of ordered) adjacency.set(id, []);
  const selfLoops = new Set<string>();
  for (const edge of edges) {
    if (!domainIds.has(edge.src) || !domainIds.has(edge.dst)) continue;
    if (edge.src === edge.dst) selfLoops.add(edge.src);
    const next = adjacency.get(edge.src);
    if (next && !next.includes(edge.dst)) next.push(edge.dst);
  }
  for (const next of adjacency.values()) next.sort((left, right) => left.localeCompare(right));

  // Tarjan 强连通分量：迭代次序固定（节点、邻接均已排序），输出确定。
  let visitIndex = 0;
  const indices = new Map<string, number>();
  const lowLinks = new Map<string, number>();
  const stack: string[] = [];
  const onStack = new Set<string>();
  const components: string[][] = [];
  const strongConnect = (node: string): void => {
    indices.set(node, visitIndex);
    lowLinks.set(node, visitIndex);
    visitIndex += 1;
    stack.push(node);
    onStack.add(node);
    for (const next of adjacency.get(node) ?? []) {
      if (!indices.has(next)) {
        strongConnect(next);
        lowLinks.set(node, Math.min(lowLinks.get(node)!, lowLinks.get(next)!));
      } else if (onStack.has(next)) {
        lowLinks.set(node, Math.min(lowLinks.get(node)!, indices.get(next)!));
      }
    }
    if (lowLinks.get(node) !== indices.get(node)) return;
    const component: string[] = [];
    while (stack.length > 0) {
      const current = stack.pop()!;
      onStack.delete(current);
      component.push(current);
      if (current === node) break;
    }
    components.push(component);
  };
  for (const id of ordered) {
    if (!indices.has(id)) strongConnect(id);
  }

  const cyclic = components
    .filter((component) => component.length > 1 || (component.length === 1 && selfLoops.has(component[0]!)))
    .map((component) => [...component].sort((left, right) => left.localeCompare(right)))
    .sort((left, right) => left[0]!.localeCompare(right[0]!));

  const cycles: DomainCycleGroup[] = cyclic.map((nodes, offset) => ({ index: offset + 1, nodes }));
  const nodeCycle: Record<string, number> = Object.create(null) as Record<string, number>;
  for (const cycle of cycles) {
    for (const node of cycle.nodes) nodeCycle[node] = cycle.index;
  }
  const edgeCycle: Record<number, number> = Object.create(null) as Record<number, number>;
  edges.forEach((edge, edgeIndex) => {
    if (!domainIds.has(edge.src) || !domainIds.has(edge.dst)) return;
    const cycleIndex = nodeCycle[edge.src];
    if (cycleIndex !== undefined && cycleIndex === nodeCycle[edge.dst]) {
      edgeCycle[edgeIndex] = cycleIndex;
    }
  });
  return { cycles, nodeCycle, edgeCycle };
}
