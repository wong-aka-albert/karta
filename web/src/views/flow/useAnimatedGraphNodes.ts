import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { Node } from "@xyflow/react";
import { layoutSignature } from "../../hooks/useInteractiveGraph";

export interface AnimatedGraphNodes<N extends Node> {
  nodes: N[];
  /** 正在从旧布局平滑过渡到新布局（期间边缘改走动态正交回退）。 */
  animating: boolean;
}

interface NodeAnimation<N extends Node> {
  from: Map<string, { x: number; y: number }>;
  target: N[];
  targetSignature: string;
  seed: string;
  start: number;
  duration: number;
  entering: ReadonlySet<string>;
}

interface CommittedNodes<N extends Node> {
  seed: string;
  signature: string;
  nodes: N[];
}

const DEFAULT_DURATION_MS = 220;
const useIsomorphicLayoutEffect = typeof window === "undefined" ? useEffect : useLayoutEffect;

function easeOutCubic(progress: number): number {
  return 1 - (1 - progress) ** 3;
}

/**
 * 图布局变化时保留上一帧画布并对节点坐标做短促缓动。
 *
 * - `targetNodes=null`（ELK 正在计算）时继续返回上一次提交的节点，配合上层不卸载画布，
 *   不会出现 spinner 白闪；
 * - 同一 seed 内坐标/节点集合变化（展开/收起函数）从旧坐标补间到新坐标；
 * - 新增节点标记 `flow-node-entering` 做淡入，已有节点不做透明度闪烁；
 * - seed 变化（入口/方向/过滤变化）直接采用新布局并重置基线。
 */
export function useAnimatedGraphNodes<N extends Node>(
  targetNodes: N[] | null,
  seed: string,
  duration = DEFAULT_DURATION_MS,
): AnimatedGraphNodes<N> {
  const signature = targetNodes ? layoutSignature(targetNodes) : null;
  const committedRef = useRef<CommittedNodes<N> | null>(null);
  const animationRef = useRef<NodeAnimation<N> | null>(null);
  const [tick, setTick] = useState(0);

  useIsomorphicLayoutEffect(() => {
    if (!targetNodes || !signature) return;
    const committed = committedRef.current;
    if (!committed || committed.seed !== seed) {
      committedRef.current = { seed, signature, nodes: targetNodes };
      animationRef.current = null;
      setTick((value) => value + 1);
      return;
    }
    if (committed.signature === signature) return;
    if (animationRef.current?.targetSignature === signature) return;

    const prior = animationRef.current;
    const from = new Map<string, { x: number; y: number }>();
    if (prior) {
      // 上一次缓动还没走完就再次展开/收起：从当前插值位置接续，不回跳。
      const elapsed = Math.min(1, Math.max(0, (performance.now() - prior.start) / prior.duration));
      const eased = easeOutCubic(elapsed);
      for (const node of prior.target) {
        const start = prior.from.get(node.id);
        from.set(node.id, start
          ? { x: start.x + (node.position.x - start.x) * eased, y: start.y + (node.position.y - start.y) * eased }
          : { x: node.position.x, y: node.position.y });
      }
    } else {
      for (const node of committed.nodes) {
        from.set(node.id, { x: node.position.x, y: node.position.y });
      }
    }
    const entering = new Set(targetNodes.filter((node) => !from.has(node.id)).map((node) => node.id));
    const animation: NodeAnimation<N> = {
      from,
      target: targetNodes,
      targetSignature: signature,
      seed,
      start: performance.now(),
      duration,
      entering,
    };
    animationRef.current = animation;
    setTick((value) => value + 1);

    let raf = 0;
    const step = () => {
      const current = animationRef.current;
      if (!current) return;
      if (performance.now() - current.start >= current.duration) {
        animationRef.current = null;
        committedRef.current = {
          seed: current.seed,
          signature: current.targetSignature,
          nodes: current.target,
        };
        setTick((value) => value + 1);
        return;
      }
      setTick((value) => value + 1);
      raf = requestAnimationFrame(step);
    };
    raf = requestAnimationFrame(step);
    return () => cancelAnimationFrame(raf);
    // targetNodes is read from the render that produced this signature.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [duration, seed, signature]);

  // 同一 tick 内必须返回稳定引用：useInteractiveGraph 会对 baseNodes 的每次新引用做一次
  // 受控同步，若这里每渲染都 map 出新数组会触发“同步 → 重渲染 → 再同步”的深度更新环。
  return useMemo<AnimatedGraphNodes<N>>(() => {
    const committed = committedRef.current;
    if (!targetNodes || !signature) {
      return { nodes: committed?.nodes ?? [], animating: !!animationRef.current };
    }
    if (!committed || committed.seed !== seed) {
      return { nodes: targetNodes, animating: false };
    }
    const animation = animationRef.current;
    if (animation && animation.targetSignature === signature) {
      const progress = Math.min(1, Math.max(0, (performance.now() - animation.start) / animation.duration));
      const eased = easeOutCubic(progress);
      const nodes = animation.target.map((node) => {
        const from = animation.from.get(node.id);
        if (!from) {
          const className = node.className ? `${node.className} flow-node-entering` : "flow-node-entering";
          return { ...node, className };
        }
        const x = from.x + (node.position.x - from.x) * eased;
        const y = from.y + (node.position.y - from.y) * eased;
        if (Math.abs(x - node.position.x) < 0.01 && Math.abs(y - node.position.y) < 0.01) return node;
        return { ...node, position: { x, y } };
      });
      return { nodes, animating: progress < 1 };
    }
    if (committed.signature === signature) {
      return { nodes: targetNodes, animating: false };
    }
    // 新布局已到、effect 尚未启动动画：先保持旧画布，避免一帧闪现最终坐标。
    return { nodes: committed.nodes, animating: true };
  }, [seed, signature, targetNodes, tick]);
}
