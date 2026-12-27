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

/** 接口契约：三段连线、健康态与截断口径。 */
export const CONTRACTS_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "solid", color: "var(--sem-fn)", label: "调用端点 · 客户端发起" },
  { swatch: "solid", color: "var(--sem-trait)", label: "路由绑定 · 处理方实现" },
  { swatch: "text", symbol: "✓", color: "var(--sem-trait)", label: "已连通：有调用方也有处理方" },
  { swatch: "text", symbol: "⚠", color: "var(--sem-risk)", label: "悬空客户端：有调用无实现" },
  { swatch: "text", symbol: "○", color: "var(--sem-external)", label: "孤立服务端：有实现无调用" },
  { swatch: "text", symbol: "·", label: "左 = 调用方模块 · 中 = 契约端点 · 右 = 处理方模块" },
];

/** 事件流：发布/订阅方向、健康态与协议家族。 */
export const EVENTS_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "solid", color: "var(--sem-fn)", label: "发布方 → 事件通道" },
  { swatch: "solid", color: "var(--sem-trait)", label: "事件通道 → 消费方" },
  { swatch: "text", symbol: "✓", color: "var(--sem-trait)", label: "已连通：既有发布也有消费" },
  { swatch: "text", symbol: "⚠", color: "var(--sem-risk)", label: "无人消费：只有发布方" },
  { swatch: "text", symbol: "○", color: "var(--sem-external)", label: "孤立消费：通道未识别到发布" },
  { swatch: "text", symbol: "·", label: "虚线 = 启发式精度；协议家族仅 Kafka / AMQP / NATS / Redis / Bus" },
];

/** 数据模型：表所有权、读写方向、外键、局部 ERD 与共写告警。 */
export const DATA_MODEL_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "solid", color: "var(--data-write)", label: "写：真实函数写入表" },
  { swatch: "dashed", color: "var(--data-read)", label: "读：真实函数读取表" },
  { swatch: "solid", color: "var(--data-fk)", label: "FK：Schema 外键列级实线" },
  { swatch: "solid", color: "var(--data-read)", label: "JOIN：源码 SQL 等值列级实线" },
  { swatch: "dashed", color: "var(--text-muted)", label: "同事务 / 协同 · N 函数：推断虚线（仅无显式关系表对）" },
  { swatch: "text", symbol: "⚠", color: "var(--sem-risk)", label: "多域共写：≥2 个顶层分组写入同一张表" },
];

/** 蝴蝶流：双向调用上下文的方向与线型。 */
export const BUTTERFLY_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "solid", label: "实线 = 函数调用（calls）" },
  { swatch: "dashed", color: "var(--sem-trait)", label: "虚线 = 接口实现 / 类型继承（implements / inherits）" },
  { swatch: "text", symbol: "┄", color: "var(--edge-ref)", label: "点线 = 导入 / 引用 / 弱使用（imports / references / uses）" },
  { swatch: "text", symbol: "┄", color: "var(--sem-struct)", label: "点线 = 字段组合（has_field）" },
  { swatch: "text", symbol: "←", label: "左 = 调用方（上游）· 中 = 焦点 · 右 = 被调方（下游）" },
];

/** 路径追踪：激活路径与边编号。 */
/** 方向切换时保持方位说明与 ELK / Handle 一致。 */
export function butterflyLegendItems(direction: "DOWN" | "RIGHT"): readonly LegendItem[] {
  return [
    ...BUTTERFLY_LEGEND_ITEMS.slice(0, -1),
    {
      swatch: "text",
      symbol: direction === "RIGHT" ? "←" : "↑",
      label: direction === "RIGHT"
        ? "左 = 调用方（上游）· 中 = 焦点 · 右 = 被调方（下游）"
        : "上 = 调用方（上游）· 中 = 焦点 · 下 = 被调方（下游）",
    },
  ];
}

export const PATH_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "solid", color: "var(--sem-struct)", label: "蓝色粗线 = 当前选中路径" },
  { swatch: "solid", color: "var(--edge-default)", label: "灰线 = 其余可达边" },
  { swatch: "text", symbol: "→", label: "出 = 橙 · 入 = 青（激活路径方向色）" },
  { swatch: "text", symbol: "①", label: "边标签编号 = 路径步序；卡片标示起点 IN / 终点 OUT" },
];

/** DSM 局部拓扑：固定坐标文件对子图，走公共 GraphStage。 */
export const LOCAL_TOPOLOGY_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "solid", color: "var(--edge-default)", label: "实线 = 文件级依赖，线宽随引用数增加" },
  { swatch: "dashed", color: "var(--sem-risk)", label: "红色虚线 = 双向文件对（局部循环）" },
  { swatch: "text", symbol: "↗", label: "单击文件卡跳到第一条源码证据" },
];

/** Treemap：矩形权重、红框与双击钻取。 */
export const TREEMAP_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "solid", label: "面积 = 当前投影度量；矩形越大权重越高" },
  { swatch: "solid", color: "var(--sem-risk)", label: "红框 = Audit 标记或封装泄露" },
  { swatch: "text", symbol: "↘", label: "单击目录放大/返回；单击文件看详情；双击文件钻取蝴蝶流" },
  { swatch: "text", symbol: "·", label: "色阶 / 域色板见下方；无域元数据的旧快照退化度量热力色" },
];

/** 领域模型：四种结构关系。 */
export const DOMAIN_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "diamond", color: "var(--sem-struct)", label: "字段组合" },
  { swatch: "hollow", color: "var(--sem-trait)", label: "接口实现" },
  { swatch: "hollow", color: "var(--sem-mod)", label: "类型继承" },
  { swatch: "text", symbol: "⋯", color: "var(--text-muted)", label: "签名引用" },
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
  { swatch: "text", symbol: "↘", label: "滚轮缩放；中键或空格+左键拖动平移；单击格看证据，双击格看局部拓扑，双击行头下钻" },
];
