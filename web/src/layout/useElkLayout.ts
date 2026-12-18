import { useEffect, useRef, useState } from "react";
import type { ElkNode } from "elkjs/lib/elk-api";
import { LatestRequest } from "../workers/race";
import type { LayoutEdgeRoute, LayoutFailure, LayoutPosition, LayoutSuccess } from "./types";

interface LayoutInput {
  graph: ElkNode | null;
  options: Record<string, string>;
}

interface LayoutState {
  /** 结果对应的精确输入身份；新数据尚未完成布局时不能复用旧坐标。 */
  input: LayoutInput | null;
  positions: Record<string, LayoutPosition>;
  edges: Record<string, LayoutEdgeRoute>;
  loading: boolean;
  error: string | null;
}

// 空结果必须是稳定引用：调用方常把 positions/edges 放进 useMemo 依赖，
// 每次渲染返回新 `{}` 会让派生图节点/边反复重建，甚至触发 React Flow 更新风暴。
const EMPTY_POSITIONS: Record<string, LayoutPosition> = {};
const EMPTY_EDGES: Record<string, LayoutEdgeRoute> = {};

export function useElkLayout(
  graph: ElkNode | null,
  options: Record<string, string>,
): Omit<LayoutState, "input"> {
  const workerRef = useRef<Worker | null>(null);
  const latestRef = useRef(new LatestRequest());
  const activeInputRef = useRef<LayoutInput | null>(null);
  const [state, setState] = useState<LayoutState>({
    input: null,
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
        setState({ input: activeInputRef.current, positions: EMPTY_POSITIONS, edges: EMPTY_EDGES, loading: false, error: response.error });
      } else {
        setState({
          input: activeInputRef.current,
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
        input: activeInputRef.current,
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
    const input = { graph, options };
    activeInputRef.current = input;
    const requestId = latestRef.current.begin();
    if (!graph) {
      setState({ input, positions: EMPTY_POSITIONS, edges: EMPTY_EDGES, loading: false, error: null });
      return;
    }
    setState({ input: null, positions: EMPTY_POSITIONS, edges: EMPTY_EDGES, loading: true, error: null });
    workerRef.current?.postMessage({ requestId, graph, options });
  }, [graph, options]);

  if (state.input?.graph === graph && state.input.options === options) {
    return {
      positions: state.positions,
      edges: state.edges,
      loading: state.loading,
      error: state.error,
    };
  }
  return { positions: EMPTY_POSITIONS, edges: EMPTY_EDGES, loading: graph !== null, error: null };
}
