# 案例 10：`karta-viz-server/src/api.rs` 上帝分发函数 `Bridge::api` 导致 23 条路由沙漏耦合与读写边界污染

> 状态：**已修复（修复结果与 After 证据见 §5）**  
> 发现方式：在 `karta viz` **接口契约（`contracts`）** 视图打开 `crates/karta-viz-server/src/api.rs` 的 **L2 分组共享下游去重图**，配合左栏 `GET 写` 异常芯片与右栏「分组档案」的共享下游资源 / 同组共性差异分析定位  
> 复现版本：`e8dbbbcacea412481a2dfbfe7f78d7e2f21e6b25`（`e8dbbbc`）  
> 发现时间：2026-12-23  
> 修复时间：2026-12-24

---

## 1. 现象与证据

在 **结构与依赖 → 接口契约** 进入修复前 `crates/karta-viz-server/src/api.rs`（26 条 HTTP 路由）的 L2 分组共享下游去重图后，画布直接呈现一张鲜明的**「同框对照」X 光片**：

- **上方**：23 条内联路由全部收敛进唯一节点 `Bridge::api`，再由它扇出到数十个彼此无关的下游投影服务，形成典型沙漏瓶颈；
- **下方**：同文件里已经抽成独立方法调用的 3 条路由（`GET /api/source`、`GET /api/view/flow`、`POST /api/view/flow/batch-snapshots`）各自走独立直线，清晰脱离沙漏。

![Before：karta-viz-server api.rs L2 分组共享下游沙漏图](assets/viz-server-api-god-dispatcher.png)

基于修复前索引（`457` 文件 · `9,937` 节点 · `34,483` 边）实测得到的四项核心证据如下。

### 1.1 23 条路由汇聚单点 `Bridge::api`（与 3 条已拆路由同框对照）

| 处理函数节点 | 挂载端点数 | 对应路由 |
| --- | ---: | --- |
| `Bridge::api` | **23** | 其余全部内联 `match` 分支（含 20 条 `GET`、2 条 `POST`、1 条 `PUT`） |
| `Bridge::source` | 1 | `GET /api/source` |
| `Bridge::flow_view` | 1 | `GET /api/view/flow` |
| `Bridge::flow_batch_snapshots` | 1 | `POST /api/view/flow/batch-snapshots` |

L2 画布顶部胶囊显示 **`26 接口 · 83 去重节点`**：`26` 个端点、`4` 个处理方节点（`Bridge::api` 加 3 个独立方法）与 `53` 个下游服务。

### 1.2 读写边界污染：`GET 写 21` 把 23 条路由的副作用摘要焊在一起

左栏异常芯片亮起 **`GET 写 21`**：

- **20 条**是挂在 `Bridge::api` 下的纯只读 `GET` 路由。23 个内联分支共享同一个处理方节点，静态效应分析因而把各分支及下游的 `StateMut` 摘要聚合到全部 20 条 `GET` 上；
- **1 条**是已独立出来的 `GET /api/view/flow`，它保留自身及业务流下游的 `StateMut` 摘要；
- **唯一没有该标记的只读对照**是已拆出的 `GET /api/source`，其 handler 没有写类副作用摘要。

这里的 `GET 写` 是契约视图对 `EffectKind::is_write()` 的信号展示，**不等于 21 条路由都写磁盘**。修复前 `Bridge::api` 的写位来自 `StateMut`（另有 `TxSavepoint` 位），并非 `ExternalWrite`。代码层面唯一的架构配置磁盘写回入口是 [`PUT /api/arch/spec`](https://github.com/wong-aka-albert/karta/blob/e8dbbbcacea412481a2dfbfe7f78d7e2f21e6b25/crates/karta-viz-server/src/api.rs#L702-L733)，但 `GET 写` 芯片本身不能直接当作磁盘写证明。

### 1.3 下游共享度失真与 `43` 条假「同组共性差异」

按 L2 模型的代表性节点口径，26 条端点涉及 `53` 个 `service` 角色节点：

| 命中频次 | 服务数 | 性质判定 |
| --- | ---: | --- |
| `26/26` | 1 | 真正全组公共底座（`ApiResponse::json`） |
| `24/26` | 1 | 被主分发器放大的参数辅助（`non_empty`） |
| **`23/26`** | **42** | **被 `Bridge::api` 连坐染色的业务/投影函数（占全部服务的 79.2%）** |
| `2/26` | 2 | 局部共享（`Bridge::resolve_entry`、`Bridge::build_flow_view`） |
| `1/26` | 7 | 单接口专属（全部来自已拆出的 3 条路由） |

右栏「分组档案」因此显示 **`26 条接口 · 46 个共享下游资源`**，并刷出 **`同组共性差异 43`**：42 个 `23/26` 服务加上 `24/26` 的 `non_empty`。`apply_arch_patch_atomic`、`arch_init_draft`、`audit_overlay`、`butterfly_view`、`cached_domain_view` 等专属函数全被描述成“23 个接口调用，仅另外 3 个接口未调用”，真正公共底座与专属业务完全不可区分。

### 1.4 文件体量与改动爆炸半径

- 修复前 [`crates/karta-viz-server/src/api.rs`](https://github.com/wong-aka-albert/karta/blob/e8dbbbcacea412481a2dfbfe7f78d7e2f21e6b25/crates/karta-viz-server/src/api.rs) 全长 **5,190 行**（生产代码 **1,601 行** + 单元测试 **3,589 行**）；
- 单个分发函数 [`Bridge::api`](https://github.com/wong-aka-albert/karta/blob/e8dbbbcacea412481a2dfbfe7f78d7e2f21e6b25/crates/karta-viz-server/src/api.rs#L286-L879) 跨度 **594 行**，内联承载 23 条路由的参数校验、业务逻辑、响应封装与错误处理；
- 以 `crates/karta-viz-server/src/api.rs::Bridge::api` 为震源跑 `POST /api/overlay/impact`：
  - **`depth = 1`**：波及 **24 个直接节点**（23 条 `api_endpoint` + `Bridge::handle_with_headers`）；
  - **`depth = 2`**：波及 **49 个节点**（含震源自身），跨 **2 个文件**（`api.rs` 25 处 + `web/src/api/client.ts` **23 处**前端调用方）。

---

## 2. 原因分析

1. **演进式堆砌形成「上帝分发函数」**：`karta-viz-server` 采用手写回环 HTTP 路由（`match (method, path)`）。早期只有少数端点时内联在 `Bridge::api` 中很顺手，但随着视图、架构配置读写、Overlay 与导出能力逐步合入，只有较晚加入且逻辑较复杂的 `flow_view`、`flow_batch_snapshots` 与 `source` 抽出了独立方法，其余 23 条一直留在主 `match` 分支里。
2. **与案例 05（文件级三角环）的本质不同**：案例 05 解环后，`karta-viz-server/src` 在文件级已实现 `0 环`；但**无环不代表内聚**——单函数级耦合把 23 条路由的上下文、依赖与副作用全部焊死在一起，这是文件级分层视图不易直接暴露、而契约 L2 共享下游图能直接暴露的盲区。
3. **对人类评审与 AI Coding Agent 的双重代价**：
   - 修改任意 1 个视图的参数或错误码时，评审者与 Agent 都必须加载近 600 行无关分发逻辑作为上下文；
   - 影响面分析无法把改动隔离到单条接口，读写隔离依赖人工自律而非函数边界。

---

## 3. 拆分方案

### 3.1 目标模块结构

将 `crates/karta-viz-server/src/api.rs` 拆分为 `crates/karta-viz-server/src/api/` 目录，保持 26 条 HTTP 路径、查询参数、响应与 `Bridge::handle_with_headers` 入口行为不变：

```text
lib.rs (L0 根门面)
  ├──► server.rs (L1 HTTP 监听与请求循环)
  │         │
  │         ▼
  └──► api/mod.rs (L1 路由门面：26 条单行直接转发，零内联业务)
            ├──► api/system.rs           (5 条：status / search / symbol-tree / git-diff / source)
            ├──► api/views_arch.rs       (6 条：arch / dsm / treemap / butterfly / path / contributing)
            ├──► api/views_boundaries.rs (3 条：contracts / data / events)
            ├──► api/domains.rs          (3 条：domain / domains / alignment)
            ├──► api/arch_spec.rs        (4 条：arch/spec GET·POST·PUT / arch/draft)
            ├──► api/export.rs           (1 条：全部视图的统一导出)
            ├──► api/flow.rs             (2 条：view/flow / flow/batch-snapshots)
            ├──► api/overlay.rs          (2 条：overlay/audit / overlay/impact)
            │         │
            │         ▼
            └──► api/params.rs           (L2 共享叶：Query / filters / 路径与目标解析)
                      │
                      ▼
                 bridge.rs               (L3 Bridge 状态、ApiError、配置缓存、seqlock 快照与 ApiResponse)

api/tests.rs（#[cfg(test)] 独立测试文件）
```

### 3.2 设计约束

1. **共享原语各归其层**：`Query` / `filters` / 路径与目标解析收在 `api/params.rs`；`ApiError` 与 `current_spec` / `cached_spec` / `store_spec` / `clear_spec` 和 `arch_spec` 字段一起收在下层 `bridge.rs`，业务子模块只向下依赖，不横向调用配置写回模块；
2. **领域视图独立于配置读写**：`domains.rs` 持有领域投影与增量缓存，`arch_spec.rs` 只保留配置相关的 4 条 HTTP handler 与写回边界，不再混放共享缓存实现或“领域投影”注释；
3. **`api/mod.rs` 只做直接转发**：26 条路由每条都是 `("METHOD", "/path") => self.<handler>(...)`，参数校验、业务逻辑、响应封装与错误处理全部归入 handler；路由函数使用 `#[rustfmt::skip]` 保持长分支也是单行完整 RHS，让静态契约提取始终绑定具名 handler；
4. **具名 handler 统一命名**：使用 `get_status`、`get_view_arch`、`get_view_flow`、`post_view_flow_batch_snapshots`、`get_source`、`put_arch_spec` 等唯一名称，消除跨文件链接歧义；
5. **导出独立成域**：全部 11 种视图的 `get_export` 收在 `api/export.rs`，`ExportView::Reflexion` 与其它需要配置的路径统一复用 `self.current_spec()`，不再重复 `find_arch_spec` + `load_arch_spec`；
6. **集中隔离写盘边界**：仅 `arch_spec.rs::put_arch_spec` 持有 `arch_write` 写锁与 `apply_arch_patch_atomic` 磁盘写回逻辑。

---

## 4. 修复结果

### 4.1 单文件上帝分发器已消失

原 `api.rs` 已替换为 10 个生产模块和 1 个独立测试模块：

| 文件 | 职责 | 行数 |
| --- | --- | ---: |
| `api/mod.rs` | 请求入口与 26 条纯转发路由 | 95 |
| `api/system.rs` | 系统状态、检索、Git、源码与静态资源 | 275 |
| `api/views_arch.rs` | 架构、DSM、Treemap 与调用关系视图 | 240 |
| `api/views_boundaries.rs` | Contracts、Data 与 Events | 258 |
| `api/domains.rs` | 领域投影、治理与 Alluvial | 115 |
| `api/arch_spec.rs` | 配置预览、写回与草案 | 155 |
| `api/export.rs` | 全部视图的统一导出 | 70 |
| `api/flow.rs` | 业务流与快照 | 323 |
| `api/overlay.rs` | 审计与影响面 Overlay | 57 |
| `api/params.rs` | 共享参数、路径与目标解析 | 182 |
| `api/tests.rs` | API 回归测试独立归位 | 3,598 |

生产代码合计 **1,770 行**。`ApiError` 与配置缓存实现另收在下层 `bridge.rs`。最大的 API 生产模块为 **323 行**，`Bridge::api` 只剩 **42 行**参数解析与路由表，且不再包含任何路由业务分支。

### 4.2 26 条路由全部直达 26 个独立 handler

After 索引实测：

- `26` 条 `handled_by` 边分别指向 `26` 个不同的具名 handler；
- `Bridge::api` 到这 26 个 handler 的 `self.get_*()` / `self.post_*()` / `self.put_*()` 共有 26 条真实 `INFERRED calls` 边，与路由契约边共同构成完整调用链；
- 指向 `crates/karta-viz-server/src/api/mod.rs::Bridge::api` 的端点边为 **0**；
- 3 条旧 handler 也统一更名为 `get_view_flow`、`post_view_flow_batch_snapshots`、`get_source`，不再保留过渡命名；
- `artifacts_self_bootstrap` 改为索引真实 `api/` 目录并逐路由断言目标文件与方法，禁止任何端点回退到分发器；
- `flow_self_bootstrap` 改为直接展开 `get_export` / `get_status`，继续验证参数分支、终态、预算与兄弟路由隔离。

### 4.3 文件级依赖保持单向无环

After 物理架构视图实测：

| 作用域 | 口径 | 节点 · 边 | SCC / feedback / MFAS |
| --- | --- | ---: | --- |
| `crates/karta-viz-server/src` | 隐藏测试 | 4 · 6 | 0 / 0 / 0 |
| `crates/karta-viz-server/src` | 显示测试 | 4 · 6 | 0 / 0 / 0 |
| `crates/karta-viz-server/src/api` | 隐藏测试 | 10 · 17 | 0 / 0 / 0 |
| `crates/karta-viz-server/src/api` | 显示测试 | 11 · 22 | 0 / 0 / 0 |

`api/mod.rs` 只向下调用 handler；共享参数、配置缓存与 Bridge 状态位于下层；`domains`、`views_arch`、`views_boundaries` 不横向依赖 `arch_spec`。按完整调用边口径，以上作用域均无环。

---

## 5. After 对比与回归验证

### 5.1 同分辨率 After 图

![After：26 条路由分别进入独立 handler，共享下游恢复真实频次](assets/viz-server-api-god-dispatcher-after.png)

After 画布顶部为 **`26 接口 · 106 去重节点`**：`26` 个端点 + `26` 个独立处理方 + `54` 个下游服务。节点数从 83 增至 106，是因为原先被压成一个点的 23 条路由处理方全部独立展开，下游调用也按真实频次呈现；它代表**结构分辨率提高**，不是依赖膨胀或沙漏回潮。

### 5.2 Before / After 核心指标

| 指标 | Before（`e8dbbbc` 实测） | After（实测） |
| --- | ---: | ---: |
| `Bridge::api` 内联业务路由数 | **23** | **0** |
| 独立具名 handler 数 | 3 | **26** |
| 指向 `Bridge::api` 的端点数 | **23** | **0** |
| `23/26` 被连坐服务数 | **42** | **0** |
| 同组共性差异 | **43** | **0** |
| 共享下游资源 | 46 | **17**（只保留真实共享） |
| `GET 写` 芯片 | 21 | **10**（均为明确的 Bridge 配置缓存共享写路径） |
| 单一路由处理方影响面（`depth=2`） | **49 节点 / 2 文件** | **5 节点 / 3 文件**（以 `get_view_arch` 为例） |
| `src` 与 `api/` 环数 | 0 | **0 / 0 / 0（SCC / feedback / MFAS）** |

After 的 `get_view_arch` 影响面只含 handler 自身、路由门面 `Bridge::api` / `handle_with_headers`、`GET /api/view/arch` 端点与 `HttpBridgeClient::arch`，落在路由门面、handler 与前端客户端 3 个文件；不再把另外 22 条接口及前端调用方法连坐进来。

### 5.3 共享频次与读写信号恢复真实口径

After 共有 `17` 个真实共享资源：

- `26/26`：`ApiResponse::json`；
- `12/26`：`Query::usize`；`11/26`：`Query::get`；`9/26`：`filters`；
- `7/26`：`current_spec`；`6/26`：`Query::flag`；`5/26`：`Query::required`；
- `4/26`：`non_empty`；
- `3/26`：`Query::flag_or`、`Bridge::resolve`；
- `2/26`：`build_flow_view`、`cached_domain_view`、`domain_options`、`human_patch`、`parse_assignments`、`resolve_entry`、`store_spec`。

这些服务要么全组共用，要么只被少数接口真实复用；没有任何服务再呈现虚假的 `23/26` 命中，也没有满足阈值却缺失部分接口的「共性差异」。

当前 `GET 写 10` 分别是 `/api/arch/spec`、`/api/export`、`/api/view/alignment`、`/api/view/arch`、`/api/view/contracts`、`/api/view/contributing`、`/api/view/data`、`/api/view/domain`、`/api/view/domains`、`/api/view/treemap`。`GET /api/arch/spec` 直接调用 `store_spec`，其余路径经由 `current_spec` 调用锥触达同一份 `Bridge.arch_spec` 缓存。它们提示的是**共享内存配置缓存写**，不是 10 个磁盘写入口；`PUT /api/arch/spec` 的磁盘写锁和原子写回仍单独收在 `put_arch_spec`。

### 5.4 回归门禁

以下门禁均已通过：

- `cargo fmt --all -- --check`；
- `cargo clippy --workspace --all-targets -- -D warnings`；
- `cargo test --workspace`；
- `cargo run -p karta-cli -- index . --full`：After 为 **467 文件 · 9,991 节点 · 35,623 边**，全量重解析 466 · 复用 0 · 失败 0；
- `cargo run -p karta-cli -- arch check --fail-on-unmapped`：**模块 33 · 文件 335 · 一致 97 · 违规 0 · 缺失 0 · 未归档 0**；
- `cargo run -p karta-cli -- verify --min-precision 0.99`：审计 **23,314 条边**，位置精度与身份可解释率均 **100%**；
- `cargo run -p karta-cli -- export --sync docs/design.md --check`：自动架构围栏一致；
- `pnpm --dir web typecheck`、`pnpm --dir web test -- --run`、`pnpm --dir web build`：全部通过。
