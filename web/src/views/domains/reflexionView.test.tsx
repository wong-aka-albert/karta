import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { ClusterView, DataClient, ReflexionResponse } from "../../api/types";
import { defaultRecipe } from "../../state/recipe";
import { ReflexionView } from "./ReflexionView";

const noop = () => {};

const clusterView: ClusterView = {
  clusters: [],
  edges: [],
  isolated_files: [],
  omitted_files: [],
  summary: {
    file_count: 0,
    edge_count: 0,
    cluster_count: 0,
    modularity: 0,
    isolated_count: 0,
    omitted_cluster_count: 0,
    omitted_file_count: 0,
    resolution: 1,
    iterations: 1,
  },
  hints: ["当前过滤口径下没有文件,无法聚类"],
};

const offline: ReflexionResponse = {
  configured: false,
  config_path: "karta.arch.toml",
  view: null,
  error: null,
  hints: ["离线 WASM 模式不读取工作区文件"],
};

describe("视图 10 渲染", () => {
  it("加载中只渲染进度提示，不渲染空的 ReactFlow 假装成功", () => {
    const client = {
      cluster: async () => clusterView,
      reflexion: async () => offline,
    } as unknown as DataClient;
    const html = renderToStaticMarkup(
      <ReflexionView
        client={client}
        recipe={{ ...defaultRecipe(), view: "reflexion" }}
        onRecipe={noop}
        onNode={noop}
        onEdge={noop}
        onBusinessEmpty={noop}
      />,
    );
    expect(html).toContain("reflexion-view");
    expect(html).toContain("业务域聚类与逻辑反射");
    expect(html).toContain("正在投影业务域");
    expect(html).not.toContain("react-flow");
  });

  it("逻辑反射模式在加载时同样只给进度提示", () => {
    const client = {
      cluster: async () => clusterView,
      reflexion: async () => offline,
    } as unknown as DataClient;
    const html = renderToStaticMarkup(
      <ReflexionView
        client={client}
        recipe={{ ...defaultRecipe(), view: "reflexion", reflexionMode: "reflect" }}
        onRecipe={noop}
        onNode={noop}
        onEdge={noop}
        onBusinessEmpty={noop}
      />,
    );
    expect(html).toContain("逻辑反射");
    expect(html).not.toContain("react-flow");
  });
});