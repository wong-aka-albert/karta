import { useEffect, useRef, useState } from "react";
import type { ElkNode } from "elkjs/lib/elk-api";
import { LatestRequest } from "../workers/race";
import type { LayoutEdgeRoute, LayoutFailure, LayoutPosition, LayoutSuccess } from "./types";

interface LayoutState {
  /** 已完成/进行中布局对应的结构指纹；undefined 表示尚未为当前输入启动布局。 */
  inputKey: string | null | undefined;
  positions: Record<string, LayoutPosition>;
  edges: Record<string, LayoutEdgeRoute>;
  loading: boolean;
  error: string | null;
}

// 空结果必须是稳定引用：调用方常把 positions/edges 放进 useMemo 依赖，
// 每次渲染返回新 `{}` 会让派生图节点/边反复重建，甚至触发 React Flow 更新风暴。
const EMPTY_POSITIONS: Record<string, LayoutPosition> = {};
const EMPTY_EDGES: Record<string, LayoutEdgeRoute> = {};

/**
 * 布局输入的结构指纹。
 *
 * 调用方会在每次父级渲染时重建 `ElkNode`/`options` 字面量（回调闭包、选中、悬停、
 * Inspector 开关等都可能触发父级渲染）；若按对象引用判定，相同图也会反复重跑 ELK、
 * 卸载画布并重新 fit，表现为“点一下整张图就重新定位”。这里只认实际参与布局的
 * 结构内容：图或选项真的变化才重新布局，等价的新对象直接复用上一次坐标。
 */
export function layoutInputKey(graph: ElkNode | null, options: Record<string, string>): string | null {
  if (graph === null) return null;
  return JSON.stringify([options, graph]);
}

export function useElkLayout(
  graph: ElkNode | null,
  options: Record<string, string>,
): Omit<LayoutState, "inputKey"> {
  const workerRef = useRef<Worker | null>(null);
  const latestRef = useRef(new LatestRequest());
  const inputKey = layoutInputKey(graph, options);
  const keyRef = useRef<string | null | undefined>(undefined);
  const graphRef = useRef<ElkNode | null>(graph);
  const optionsRef = useRef<Record<string, string>>(options);
  if (keyRef.current !== inputKey) {
    keyRef.current = inputKey;
    graphRef.current = graph;
    optionsRef.current = options;
  }
  const [state, setState] = useState<LayoutState>({
    inputKey: undefined,
    positions: EMPTY_POSITIONS,
    edges: EMPTY_EDGES,
    loading: graph !== null,
    error: null,
  });

  useEffect(() => {
    const worker = new Worker(new URL("./elk.worker.ts", import.meta.url), { type: "module" });
    workerRef.current = worker;
    worker.onmessage = (event: MessageEvent<LayoutSuccess | LayoutFailure>) => {
      const response = event.data;
      if (!latestRef.current.isLatest(response.requestId)) return;
      if ("error" in response) {
        setState({ inputKey: keyRef.current, positions: EMPTY_POSITIONS, edges: EMPTY_EDGES, loading: false, error: response.error });
      } else {
        setState({
          inputKey: keyRef.current,
          positions: response.positions,
          edges: response.edges,
          loading: false,
          error: null,
        });
      }
    };
    worker.onerror = (event) => {
      latestRef.current.invalidate();
      setState({
        inputKey: keyRef.current,
        positions: EMPTY_POSITIONS,
        edges: EMPTY_EDGES,
        loading: false,
        error: event.message,
      });
    };
    return () => {
      latestRef.current.invalidate();
      worker.terminate();
      workerRef.current = null;
    };
  }, []);

  useEffect(() => {
    const currentGraph = graphRef.current;
    const currentOptions = optionsRef.current;
    const requestId = latestRef.current.begin();
    if (!currentGraph) {
      setState({ inputKey: keyRef.current, positions: EMPTY_POSITIONS, edges: EMPTY_EDGES, loading: false, error: null });
      return;
    }
    // 加载态不绑定任何 key：等当前请求完成后按最新 key 结算，避免旧结果被误当成新布局。
    setState({ inputKey: undefined, positions: EMPTY_POSITIONS, edges: EMPTY_EDGES, loading: true, error: null });
    workerRef.current?.postMessage({ requestId, graph: currentGraph, options: currentOptions });
  }, [inputKey]);

  if (state.inputKey === inputKey) {
    return {
      positions: state.positions,
      edges: state.edges,
      loading: state.loading,
      error: state.error,
    };
  }
  return { positions: EMPTY_POSITIONS, edges: EMPTY_EDGES, loading: graph !== null, error: null };
}
