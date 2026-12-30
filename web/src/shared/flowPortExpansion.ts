/**
 * 非 URL 的流程结构展开状态：右栏「展开/收起全部出入参」与 L3 画布共享。
 * 仅保存一次全局动作及版本号，不持久化，不进入 recipe / URL。
 */
type Listener = () => void;

let allExpanded = false;
let version = 0;
const listeners = new Set<Listener>();

function emit(): void {
  version += 1;
  for (const listener of listeners) listener();
}

export function subscribeFlowPortExpansion(listener: Listener): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function getFlowPortExpansionVersion(): number {
  return version;
}

export function flowPortExpansionAll(): boolean {
  return allExpanded;
}

export function setFlowPortExpansionAll(next: boolean): void {
  allExpanded = next;
  emit();
}

export function resetFlowPortExpansionAll(): void {
  allExpanded = false;
  emit();
}
