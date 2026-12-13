/**
 * 三个画布的只读图例文案。
 *
 * 约定：`LegendItem.label` 只写语义，**不要**在开头重复拼 swatch 已经渲染的图形/符号
 * （`◆`、`△`、`↺`、`↗`…），否则界面上会出现 `◆ ◆ 字段组合` 这样的双图标。
 */

import type { LegendItem } from "./CanvasLegend";

/** 分层架构：方向、线型、精度、MFAS 拆环与选中/环回配色。 */
export const ARCH_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "text", symbol: "→", label: "指向 = 被依赖方（A → B 即 A 依赖 B）" },
  { swatch: "solid", label: "实线 = 高置信源码 / 契约 / 清单直连" },
  { swatch: "dashed", label: "虚线 = 跨端运行期通道或启发式精度（不是源码直连）" },
  { swatch: "text", symbol: "·", color: "var(--sem-manifest)", label: "紫色 = 清单声明依赖" },
  { swatch: "text", symbol: "·", color: "var(--accent)", label: "徽章（代码·HTTP·表…）= 同对容器折叠的多通道" },
  { swatch: "dashed", color: "var(--mfas-break)", label: "橙色虚线 ✂ = MFAS 建议拆环" },
  { swatch: "solid", color: "var(--sem-fn)", label: "橙色 = 选中出边" },
  { swatch: "solid", color: "var(--sem-trait)", label: "青色 = 选中入边" },
  // 循环依赖在画布上是红色边框/红线，用红色实线色条而不是 ↺ 符号。
  { swatch: "solid", color: "var(--sem-risk)", label: "红色 = 循环依赖" },
];

/**
 * 业务流程与状态（四形态共用）：泳道、分支、早退胶囊与副作用语义。
 *
 * 形状/颜色由 `views-flow.css` 的 `.flow-*` / `.tone-*` 类实现，图例只描述语义。
 */
export const FLOW_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "solid", color: "var(--accent)", label: "蓝色实线 = 主干调用（ICFG 必经路径）" },
  { swatch: "dashed", color: "var(--sem-external)", label: "虚线 = 启发式/未消解目标或回滚后仍提交" },
  { swatch: "text", symbol: "◇", color: "var(--sem-mod)", label: "分支菱形 = 决定终态的守卫谓词" },
  { swatch: "solid", color: "var(--sem-risk)", label: "红色 = 早退终态胶囊（401 / 404 / 429 / 500）" },
  { swatch: "cycle", color: "var(--sem-risk)", label: "环回 / 递归回边" },
  { swatch: "text", symbol: "●", color: "var(--data-read)", label: "蓝点 = 读（DB / 缓存 / 外部只读）" },
  { swatch: "text", symbol: "●", color: "var(--data-write)", label: "琥珀点 = 写（DB / 缓存 / 事件）" },
  { swatch: "text", symbol: "⚠", color: "var(--sem-risk)", label: "回滚后仍已提交的一致性风险" },
];

/** 领域模型：四种结构关系。 */
export const DOMAIN_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "diamond", color: "var(--sem-struct)", label: "字段组合" },
  { swatch: "hollow", color: "var(--sem-trait)", label: "接口实现" },
  { swatch: "hollow", color: "var(--sem-mod)", label: "类型继承" },
  { swatch: "text", symbol: "⋯", color: "var(--text-muted)", label: "签名引用" },
];
/** 业务域聚类：节点含义、边粗细分、内聚条与「可能放错」角标。 */
export const CLUSTER_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "text", symbol: "▭", label: "节点 = 一个业务域（文件多的排前面）" },
  { swatch: "solid", label: "实线 = 跨域依赖，越粗引用越多" },
  { swatch: "text", symbol: "▬", color: "var(--sem-fn)", label: "内聚 = 域内部权重占比" },
  { swatch: "text", symbol: "⚠", color: "var(--sem-risk)", label: "可能放错目录的文件数" },
];

/** 逻辑反射：三种四态线型。 */
export const REFLEX_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "solid", color: "var(--sem-trait)", label: "青色 = 一致（规则允许的依赖）" },
  { swatch: "solid", color: "var(--sem-risk)", label: "红色 = 违规越界（带 file:line 证据）" },
  { swatch: "dashed", color: "var(--sem-external)", label: "虚线 = 缺失（规则允许但代码里没有）" },
];

/** 依赖矩阵：编号口径、方向配色、SCC/MFAS、排序与下钻手势。 */
export const DSM_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "text", symbol: "↕", label: "编号 = 拓扑序：被依赖的在前，同环成员连号" },
  { swatch: "solid", color: "var(--dsm-blue)", label: "蓝色 = 列依赖行（列项使用行项）" },
  { swatch: "solid", color: "var(--dsm-green)", label: "绿色 = 行依赖列（行项使用列项）" },
  { swatch: "solid", color: "var(--dsm-mutual)", label: "黑色 = 互依或传递闭包可达（Indirect）" },
  { swatch: "text", symbol: "▣", color: "var(--sem-risk)", label: "对角红框 = 循环依赖（互相依赖；Rust 纯 mod 声明不算）" },
  { swatch: "text", symbol: "✂", color: "var(--mfas-break)", label: "橙色角标 = MFAS 建议拆环" },
  { swatch: "text", symbol: "⇅", label: "排序 = Lattix 分区 / AEAP 底座沉底 / ALAP 底座靠前" },
  { swatch: "text", symbol: "↘", label: "单击格 = 证据树；双击格 = 局部拓扑；双击行头 = 下钻" },
];
