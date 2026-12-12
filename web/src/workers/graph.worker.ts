/**
 * Graph Worker 入口：`VizEngine` 的加载与全部视图投影都在这个线程里。
 *
 * 本文件包含:
 * - 把 `self.onmessage` 接到 [`createGraphHandler`] 上（全部逻辑在同目录 `graphHandler.ts`）;
 * - 引擎装载走 [`loadVizEngine`]（抓 `graph.json` + 动态 import wasm-bindgen 模块）。
 *
 * 约束:
 * - 主线程只通过 `GraphWorkerClient` 发纯数据消息，**从不 import 本文件之外还执行 WASM 的模块**;
 * - 大图投影（`arch`/`dsm`/`events`…）在这里算完才回传 JSON，主线程只负责解析与渲染，
 *   仓库级 `graph.json` 的长任务不再阻塞主线程;
 * - 竞态隔离与错误序列化由 `graphHandler.ts` 负责，这里保持零业务逻辑（避免两处规则漂移）。
 */

import type { GraphRequest } from "../api/graphProtocol";
import { createGraphHandler, loadVizEngine } from "./graphHandler";

const scope = self as unknown as DedicatedWorkerGlobalScope;

const handler = createGraphHandler({
  load: loadVizEngine,
  post: (response) => scope.postMessage(response),
});

scope.onmessage = (event: MessageEvent<GraphRequest>) => {
  handler.handle(event.data);
};