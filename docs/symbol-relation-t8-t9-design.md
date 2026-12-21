# 符号关系 T8/T9：侧别无损投影与公共画布收敛设计

> 状态：已实施（T9 → T8），验证结果见 §11  
> 范围：`cleanup-and-refactor-tasks.md` 的 T8、T9；覆盖 `karta-view`、图导出、Bridge/WASM 共用的数据契约，以及 Web 的邻域 / 路径两种模式。  
> 实施顺序：先完成 T9 的正确性修复，再完成 T8 的画布外壳收敛。

## 1. 背景与问题定性

「符号关系」当前由 `ButterflyView` 统一承载两种查询：

- **邻域模式**：以一个符号为焦点，左侧展示入向上下文，中间展示焦点，右侧展示出向上下文；
- **路径模式**：在两个符号之间查询预算化简单路径，并允许切换当前高亮路径。

走查发现两类相互独立的问题：

1. **T9 是数据与交互正确性问题**：同一裸节点 ID 同时出现在入向和出向时，边端点存在歧义；高扇入会耗尽共享预算；Type / Trait 镜头口径不一致；Pin、图例和单侧 0 跳交互不符合规范。
2. **T8 是工程一致性问题**：邻域和路径仍分别手写 `ReactFlow` 外壳，未复用 `GraphStage` 的背景、图例、控制岛、空格平移与布局适配控制器。

这两项工作只修复已有符号关系视图，不新增顶层视图，也不试图借技术改造证明该视图具有不可替代性。

## 2. 目标与非目标

### 2.1 目标

- 节点与边都以 `(side, node_id)` 确定画布身份；同一节点双侧出现时不再错连。
- 保留原始 `src/dst/relation/confidence/file:line` 证据，不用画布复合 ID 覆盖原始事实。
- 入向和出向拥有独立节点选择配额；高扇入不得饿死出向，反之亦然。
- 保持 `limit` 与 `max_visited` 的**总预算**语义，不把默认渲染量翻倍。
- 候选入选顺序确定：`EXTRACTED` 优先，其次全图节点度数，最后按原始边稳定排序。
- 邻域与路径都使用 `GraphStage`；hover、选中、Pin、路径高亮变化不得触发重新 Fit。
- Bridge、WASM、Web 与 Mermaid / D2 / LikeC4 导出共享同一投影语义。

### 2.2 非目标

- 不修改路径搜索算法、关系集合或路径数量预算。
- 不修改 MCP `symbol_context`；它与 `karta-view::butterfly_view` 是不同查询协议。
- 不为 `export_diagram` 额外开放单侧 0 跳；本轮 0 跳只收敛工作台邻域 UI / URL / Bridge / WASM 已有能力。
- 不引入新的 `uses_type` 图关系。当前真实关系是 `uses`，`type_only` 是 `EdgeScope`，二者不能混为一个枚举。
- 不改动无关的未提交文件，不回退现有「符号关系 / 路径模式收敛」工作。

## 3. 当前实现证据

### 3.1 后端

`crates/karta-view/src/flow/butterfly.rs` 当前存在以下行为：

- 入向队列先于出向队列，所有节点共享 `result.nodes.len() >= limit`；
- 候选边主要按 `src/dst` 字典序排列，`confidence` 排在最后；
- `seen` 以 `(side, id)` 区分节点，但最终边只按裸 ID 集合生成诱导子图；
- `is_type_model` 只含 `Struct/Enum/Trait/Impl`，遗漏 `TypeAlias`。

### 3.2 Web

`web/src/views/explore/ButterflyView.tsx` 当前存在以下行为：

- ELK 与 React Flow 都用裸 ID `.find()` 推断侧别；双侧同 ID 时只能取到第一张卡片；
- 推荐列表再次用另一套 `typeKinds` 过滤，与后端类型集合不一致；
- 非类型焦点开启 Type / Trait 镜头后没有明确空态；
- 每张卡片都渲染同一个全局 `pinned` 状态；
- 邻域和 `PathQueryPane.tsx` 各自维护 `ReactFlow`、背景、图例和控制岛。

`web/src/state/recipe.ts` 当前把两个跳数都钳制到 `1..=3`，掩盖了后端已经支持的单侧 0 跳。

### 3.3 导出

`crates/karta-view/src/export/common.rs::from_butterfly` 当前直接把裸节点 ID 写入 `DiagramNode::raw_id`。如果 Web 已修复而导出仍沿用裸 ID，双侧节点会在 DSL ID 分配阶段再次合并，因此导出必须纳入同一正确性修复。

## 4. 核心不变量

1. **焦点唯一**：每个有焦点结果最多一个 `(focus, target)`。
2. **侧内节点唯一**：同一侧同一裸 ID 最多一个节点；不同侧可以各有一个。
3. **端点必存在**：每条投影边的 `(src_side, src)` 与 `(dst_side, dst)` 必须能在输出节点集合中找到。
4. **证据不改写**：边仍保留原图的裸 `src/dst` 和精确来源位置；侧别是附加的画布路由信息。
5. **总预算守恒**：焦点之外，入向与出向节点数之和不超过 `limit`；两侧访问状态之和不超过 `max_visited`。
6. **单跳方向不被预算反转**：`hops_in=0` 只关闭入向，`hops_out=0` 只关闭出向；禁用侧不占节点或访问配额。
7. **输出确定**：同一份图和选项必须得到逐字节一致的 JSON 与 DSL。
8. **适配只看布局**：`fitIdentity` 只由查询身份和 ELK 布局坐标组成，不含 hover、选中、Pin、LOD 或当前高亮路径。

## 5. T9：后端侧别无损投影

### 5.1 数据契约

新增 `ButterflyEdge`，不修改共享的 `PathEdge`，避免把邻域特有的侧别泄漏到路径、影响面等协议：

```rust
pub struct ButterflyEdge {
    pub src: NodeId,
    pub dst: NodeId,
    pub relation: Relation,
    pub confidence: Confidence,
    pub file: Option<String>,
    pub line: u32,
    pub src_side: ContextSide,
    pub dst_side: ContextSide,
}
```

`ButterflyView.edges` 改为 `Vec<ButterflyEdge>`。JSON 是原字段的**增量扩展**：

```json
{
  "src": "src/a.rs::run",
  "dst": "src/main.rs::main",
  "relation": "calls",
  "confidence": "EXTRACTED",
  "file": "src/a.rs",
  "line": 12,
  "src_side": "inbound",
  "dst_side": "focus"
}
```

TypeScript 同步新增 `ButterflyEdge extends PathEdge`，只有 `ButterflyView.edges` 改用该类型。`PathQueryPane` 继续消费 `PathEdge`。

### 5.2 双向独立 BFS

将当前单队列遍历拆成纯数据辅助函数 `walk_side`，分别计算入向和出向：

- 每侧独立维护 `queue`、`seen`、`visited_states` 与节点配额；
- 焦点只作为该侧 BFS 的起点，不重复加入该侧结果节点；
- 节点类型与边关系仍统一经过 `FilterOptions`；Type / Trait 镜头只覆盖关系集合和类型节点判定；
- 最终再按 `side → depth → id` 合并排序。

### 5.3 总预算拆分

两侧都启用时：

```text
inbound_budget  = ceil(total / 2)
outbound_budget = floor(total / 2)
```

只启用一侧时，该侧获得全部预算；0 跳侧不保留无效配额。

同一拆分函数同时用于：

- `limit`：焦点之外的邻居节点总数；
- `max_visited`：按 `(side, id)` 计的访问状态总数。

`limit=1` 且双侧同时启用时，不可能同时展示两个邻居；确定性地给入向 1 个、出向 0 个，并通过 `truncated` 表示出向候选被预算裁掉。默认 `limit=50` 时两侧各 25，不会把上限扩成 100。

任一侧发现未入选候选、达到节点配额或访问配额时，将全局 `truncated` 置为 `true`；显式设置 0 跳本身不算截断。

### 5.4 候选排序

对当前节点等待展开的邻接边按以下顺序排序：

1. `confidence`：`EXTRACTED` 在 `INFERRED` 前；
2. 邻接节点的全图 `in_degree + out_degree` 降序；
3. 原 `src/dst/relation/file/line/confidence` 稳定字典序。

度数只用于决定有限预算下谁先入图，不改写 `ContextNode` 中已有的真实全图度数。

### 5.5 侧别感知边投影

节点选定后，不再对裸 ID 集合生成一份混合诱导子图。改为分别生成：

| 原始边条件 | 输出端点 |
|---|---|
| `src == dst == target` | 一条 `focus → focus` 自环 |
| `dst == target` 且 `src` 在入向结果中 | `inbound:src → focus:target` |
| `src`、`dst` 都在入向结果中 | `inbound:src → inbound:dst` |
| `src == target` 且 `dst` 在出向结果中 | `focus:target → outbound:dst` |
| `src`、`dst` 都在出向结果中 | `outbound:src → outbound:dst` |

规则按入向、出向分别判断；同一原始边若在两侧都有确定含义，可以产生两条侧别不同的视觉边。所有保留边继续经过相同的边过滤器。

**有意剪枝**：不输出从入向卡片直接跨到出向卡片的边，也不猜测无法确定侧别的焦点回边。它们会把三栏布局重新变成跨栏蛛网，且不能由裸 ID 唯一恢复画布端点。每侧内部已选节点之间的边、焦点直连边和焦点自环必须保留。

边最终按 `src_side/dst_side → 原始证据字段` 排序并去重。

## 6. T9：Type / Trait、跳数与前端交互

### 6.1 类型镜头

- `is_type_model` 增加 `NodeKind::TypeAlias`；完整集合为 `Struct/Enum/Trait/Impl/TypeAlias`。
- 后端推荐列表继续按同一函数过滤；前端删除重复的 `typeKinds` 集合。
- 当查询成功但节点为空且类型镜头开启时，显示明确空态：当前焦点不是可展示的类型符号，应关闭镜头或改选类型。
- 空结果不再送入 ELK，避免用空白画布冒充正常结果。

### 6.2 单侧 0 跳

- `normalizeRecipe` 把两个字段分别钳制到 `0..=3`；
- 保留 `(0,1)`、`(1,0)` 以及所有和大于 0 的组合；
- 非法 `(0,0)` 确定性地归一化为 `(0,1)`；
- 左栏两个 `RangeFilter` 的 `min` 均改为 0；
- Bridge 与 WASM 继续透传数值，不在适配层另造一套纠偏规则。

### 6.3 Pin 与展开

- 只有焦点卡片显示 Pin / 取消 Pin；
- 入向和出向卡片不再重复渲染全局 Pin 状态；
- 固定焦点后，其他卡片的「展开」禁用并说明原因；取消固定后才允许把该符号设为下一个焦点；
- 焦点变化时仍清除固定状态。

### 6.4 图例与线型

图例使用中文语义，括号中保留真实协议 token：

| 关系 | 视觉 |
|---|---|
| `calls` | 默认色实线 |
| `implements` / `inherits` | Trait 色长虚线 |
| `imports` / `references` / `uses` | 引用色点线 |
| `has_field` | 结构色点线 |

不实现不存在的 `uses_type` 分支；`workbench-layout-spec.md §5.2` 同步把该行改为真实的 `uses` 弱使用语义。

## 7. T9：导出一致性

`from_butterfly` 使用与 Web 相同的复合身份：

```text
(side, node_id) → "<side>:<node_id>"
```

- `DiagramNode.raw_id` 使用复合身份；
- `DiagramEdge.src/dst` 使用 `ButterflyEdge` 的 `src_side/dst_side` 还原复合身份；
- 节点显示标签仍为原始 `label`，复合身份只用于 DSL 内部映射；
- Mermaid / D2 / LikeC4 继续复用现有稳定 ID 分配、转义和出口预算，不新增格式特判。

## 8. T8：迁移到 `GraphStage`

### 8.1 邻域模式

`NeighborhoodPane` 直接渲染 `GraphStage<CardNode, ButterflyFlowEdge>`：

- 删除本地 `ReactFlow`、`Background`、`CanvasLegend`、`FlowCanvasControlIsland` 和 `useSpacePan`；
- 透传 `interaction`、`edgeTypes`、`elevateEdgesOnSelect`、`fitView`、`onMove`、`direction` 与 `onToggleDirection`；默认 `RIGHT`，可切换 `DOWN`，与分层架构共用完整控制岛；
- ELK 方向、卡片 Handle、边路由、图例方位和 Fit 共用同一方向状态；节点超过 6 个时按公共宽度规则显示缩略图；
- `fitIdentity`：

```text
butterfly:<target>:<direction>:<layoutSignature(baseNodes)>
```

- `layoutSignature` 使用 ELK 原始布局节点，而不是用户拖拽后的 `interaction.nodes`；拖拽不触发自动 Fit；
- `onMove` 只更新 LOD，`onInit` 初始化 LOD；
- 保留 `minZoom=0.15`、`maxZoom=1.8`，Fit padding 统一为 `0.12`。

### 8.2 路径模式

`PathQueryPane` 同样渲染 `GraphStage<PathNode, PathFlowEdge>`：

- 路径选择浮层仍位于舞台外的 `.path-canvas-wrap`，不参与 React Flow 节点布局；
- `fitIdentity`：

```text
path:<from>:<to>:<direction>:<layoutSignature(baseNodes)>
```

- `selectedPath` 只改变节点 / 边高亮，不进入 `fitIdentity`；
- 使用公共缩放、Fit、方向切换、重置布局控制岛；移除旧 `showZoom=false` 特例，Handle 与 ELK 同步切换方向，节点超过 6 个时显示缩略图；
- Fit padding 统一为 `0.12`，保留路径原有缩放上下限；
- 路径默认 `depth=0` 不限跳数，不再显示深度滑块；结果条数与 `max_visited` 仍作为安全预算，旧 URL 的 1..=3 跳保留显式上限，旧默认 4 自动迁移为不限深度，导出透传同一深度值。

### 8.3 尺寸与交互

符号关系的「当前筛选」页按操作依赖排序：先显示「投影与分组」中的邻域 / 路径模式开关，再显示当前焦点或路径端点选择器；切到「目录大纲」时仍保持目录优先，其他视图顺序不变。

路径端点采用两个可点击的 GUI 符号卡片，不使用自由文本 ID。点击起点 A / 终点 B 打开 `PathEndpointTreeDialog`：**目录树与符号搜索并存**，默认按 **目录 → 文件 → 文件内符号** 逐层展开，也可在顶部搜索符号并直接选择；清空搜索返回已展开的目录树。两种入口只提交真实节点 ID。目录树由 core `symbol_tree` 按层提供，物理文件不受架构图连通性 / 展开投影影响；Bridge 与 WASM 共用该投影。首次选完起点且没有终点时保留当前树 / 搜索结果并切到终点 B；两端齐全即自动查询。单独清空和对调都原子写回 `recipe.from/to`，不保留与画布脱节的本地草稿。URL / 历史恢复时，卡片从 ID 提供可读的名称和文件回退；目录或搜索失败都显示真实错误，目录各层可单独重试。

邻域画布头与分层架构一致采用层级面包屑：无焦点时根项 `枢纽候选` 作为当前项常态显示，有焦点时展示 `枢纽候选 / 当前焦点`。根段只清空焦点并回到本视图候选，不使用 `← 返回`，也不读取或回退全局配方历史；筛选、焦点和来源视图互不充当隐式导航目标。

公共 `.graph-stage` 已提供 `width/height: 100%` 和 `min-width/min-height: 0`。现有 `.view-canvas-wrap` / `.path-canvas-wrap` 继续负责 flex 高度，不再依赖直接子元素必须是 `.react-flow` 的选择器。

节点与边的选择由 `GraphStage` 统一调用 `interaction.selectNode/selectEdge`；视图只保留打开检视器或证据树的业务动作，不重复选择一次。

## 9. 测试设计

### 9.1 Rust 投影测试

在小型人工图上覆盖：

1. **双侧同 ID**：`X → F` 与 `F → X` 同时存在，输出包含 `(inbound,X)`、`(outbound,X)`、`(focus,F)`；焦点直边分别绑定正确侧别，所有端点均存在。
2. **双侧视觉边去重**：同一裸 ID 在两侧时，侧别不同的视觉边不被错误 `dedup`。
3. **独立预算**：入向候选超过配额时，出向仍出现；总邻居数不超过 `limit`，`truncated=true`。
4. **排序**：低置信高字典优先候选不得挤掉 `EXTRACTED`；同置信时全图度数高者优先。
5. **单侧 0 跳**：`(0,1)` 只给出向，`(1,0)` 只给入向；核心函数允许 `(0,0)` 返回焦点自身，UI 层负责禁止该配方。
6. **TypeAlias**：可作为类型镜头焦点；普通函数在该镜头下返回明确可识别的空结果。
7. **不限深度路径**：`depth=0` 能找到 6 跳链，正整数 4 仍保留显式上限；访问预算截断且未命中时不得声称确定不可达。

### 9.2 导出测试

构造同一符号双侧出现的图，断言：

- 中间图包含三个不同的 `raw_id`；
- 每条导出边的端点都存在于节点集合；
- 三种 DSL 均可生成且保持确定性。

### 9.3 Web 测试

- 纯函数把 `ButterflyEdge` 映射为 `(side,id)` 端点，且所有端点都能匹配节点；
- 真实 `has_field` / `uses` 与既有关系获得正确线型；
- URL / 配方保留 `(0,1)`、`(1,0)`，把 `(0,0)` 归一化为 `(0,1)`；
- 左栏邻域控件最小值为 0；
- 静态契约断言邻域和路径都渲染 `GraphStage`，不再直接渲染 `ReactFlow`；两种模式都接入方向切换、动态 Handle、ELK 方向与按需缩略图；
- `fitIdentity` 不含 hover、选中、Pin 或 `selectedPath`，但包含会影响布局的方向；
- 路径端点目录树的 dialog / 双端点切换语义、core 的目录→文件→符号逐层投影、Bridge / WASM 协议，以及端点选择、清空、对调的纯配方变换均有回归测试。

### 9.4 项目门禁

实施后运行：

```bash
CARGO_TARGET_DIR=/tmp/karta-target cargo fmt --all -- --check
CARGO_TARGET_DIR=/tmp/karta-target cargo test -p karta-view
CARGO_TARGET_DIR=/tmp/karta-target cargo clippy -p karta-view --all-targets -- -D warnings
CARGO_TARGET_DIR=/tmp/karta-target cargo check -p karta-viz-web --target wasm32-unknown-unknown --no-default-features
pnpm --dir web typecheck
pnpm --dir web test
pnpm --dir web build
```

如共享适配层或公共协议有改动，再运行相关 `karta-viz-server`、`karta-viz-web` 测试及 workspace 级检查。不得用局部成功替代失败门禁。

## 10. 实施步骤与回滚边界

1. 新增 `ButterflyEdge` 与双向独立预算，完成 Rust 单测；
2. 修改导出复合身份并补三种格式回归；
3. 修改 TypeScript 契约、侧别映射、类型空态、Pin、图例和 0 跳；
4. 迁移邻域与路径到 `GraphStage`，补静态契约；
5. 更新任务状态和设计 / 协议说明，运行完整门禁。

回滚边界按上述顺序保持清晰：T8 是纯前端外壳改造，可独立回滚而不影响 T9 数据修复；T9 的 Rust 投影、TypeScript 镜像和导出必须作为同一契约单元回滚，不能只回滚其中一端。

## 11. 实施结果与验证记录

实施已按 T9 → T8 完成：

- 后端新增 `ButterflyEdge`，双向 BFS 使用独立配额，候选按置信度与全图度数排序；侧内诱导边、焦点直边和焦点自环保留确定侧别。
- Mermaid / D2 / LikeC4 导出使用 `(side,id)` 内部身份；Bridge 与 WASM 增加真实序列化回归。
- Web 删除裸 ID 端点推断与第二套类型白名单，补齐 `TypeAlias`、非类型焦点空态、焦点 Pin、真实关系图例和单侧 0 跳。
- 邻域与路径均迁入 `GraphStage`；路径选择浮层保留，Fit 不跟随 hover、选中、Pin 或 `selectedPath`。
- 路径并入符号关系后的导航计数同步收敛为 `6 / 3 / 1`，不再保留独立 `path` 形态断言。
- 路径端点改为目录 → 文件 → 符号的 GUI 目录树；选中、清空、对调直接同步配方，两端齐全后自动查询。

最终验证结果：

- `cargo test -p karta-view -p karta-viz-server -p karta-viz-web`：通过；其中 lib 测试分别为 253、49、13 个。目录树与不限深度追加验证后，`karta-analysis` 为 67 个 lib 测试，`karta-viz-server` / `karta-viz-web` 分别为 49 / 13 个，均通过。
- `cargo test --workspace`：完整通过。首次执行仅因旧服务占用 `karta.exe` 而在链接阶段失败，停止旧服务后原命令重跑通过，没有跳过失败套件。
- `cargo fmt --all -- --check`：通过。
- 受影响三个 Rust crate 的 `cargo clippy --all-targets -- -D warnings`：通过。
- `cargo check -p karta-viz-web --target wasm32-unknown-unknown --no-default-features`：通过。
- `pnpm --dir web typecheck`：通过。
- `pnpm --dir web test`：79 个文件通过，692 个测试通过、2 个跳过。
- `pnpm --dir web build`：Web 与 MCP 两个生产构建均通过；只有既有的大 chunk 提示。
- 新二进制服务已在 `127.0.0.1:5173` 恢复，`/api/status` 为 `ready`。以 `crates/karta-model/src/graph.rs::Graph::new` 为焦点的真实 Bridge 查询返回 5 节点 / 4 边，全部 `src_side/dst_side` 均能匹配 `(side,id)` 节点；同一焦点 `hops_in=0&hops_out=1` 无入向节点。
- 真实浏览器验收：无焦点时 `枢纽候选` 根项常驻；`canonical_graph` 邻域显示 11 节点与 1 个缩略图，控制岛完整包含缩放、Fit、`LR →` 和重置布局；切到 `TB ↓` 后 11 组 Handle 均变为上下方向。路径模式同样从 `LR →` 切换到 `TB ↓`，Handle 同步变化。根面包屑点击后只清空焦点并停留本视图，不进入全局历史。
- 路径端点选择器实测：目录树与顶部符号搜索同时存在；用鼠标依次展开 `crates / karta-model / src / graph.rs`，显示该文件 59 个符号。树内点击 `from_parts` 后同一面板切到终点 B，再点击 `new` 可得到 2 节点可达路径。另行验证搜索精确选择 `from_parts`、清空后返回保留展开状态的目录树、再搜索 `new` 作为终点，最终同样生成 2 节点路径，URL 两端与卡片标签一致。
- 不限深度实测：打开带旧 `depth=4` 的路径链接后，配方自动迁移并移除 URL `depth`，左栏无深度控件，实际 Bridge 请求为 `depth=0`，2 节点可达路径正常显示；核心人工链验证 6 跳路径完整返回。
