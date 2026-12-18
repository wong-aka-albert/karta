import ELK from "elkjs/lib/elk-api";
import { LatestRequest } from "../workers/race";
import type { LayoutFailure, LayoutRequest, LayoutSuccess } from "./types";
import { extractElkLayout } from "./routes";

// elk.bundled 的伪 Worker 在真实 Worker 中会接管 onmessage 而不导出构造器。
// 因此外层只运行官方 API，算法由独立嵌套 Worker 执行，避免任何主线程布局。
const elk = new ELK({
  workerFactory: () => new Worker(new URL("./elk-engine.worker.ts", import.meta.url), { type: "module" }),
});
const latest = new LatestRequest();
const scope = self as unknown as DedicatedWorkerGlobalScope;

scope.onmessage = (event: MessageEvent<LayoutRequest>) => {
  const request = event.data;
  latest.start(request.requestId);
  void elk
    .layout(request.graph, { layoutOptions: request.options })
    .then((layout) => {
      if (!latest.isLatest(request.requestId)) return;
      const { positions, edges } = extractElkLayout(layout);
      const response: LayoutSuccess = { requestId: request.requestId, positions, edges };
      scope.postMessage(response);
    })
    .catch((error: unknown) => {
      if (!latest.isLatest(request.requestId)) return;
      const response: LayoutFailure = {
        requestId: request.requestId,
        error: error instanceof Error ? (error.stack ?? error.message) : String(error),
      };
      scope.postMessage(response);
    });
};
