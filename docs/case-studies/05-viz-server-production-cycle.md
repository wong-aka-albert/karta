# 案例 05：`karta-viz-server` 生产代码三角真环（`lib.rs ↔ api.rs ↔ server.rs`）

> 发现方式：在 `karta viz` **物理分层架构（`ArchView`）** 开启 **「隐藏测试」** 后展开 `karta-viz-server`，直接看到生产文件 `server.rs`、`api.rs`、`lib.rs` 全部标红为 `循环`。  
> 复现版本：`51c0c35380290b30398e4dde10c2a96c62bc7cee`（`51c0c35`）  
> 发现时间：2026-12-17

---

## 1. 现象与截图

在 **依赖全景 → 分层架构** 开启「隐藏测试」（仅看生产代码）并展开 `karta-viz-server` 后，`server.rs`、`api.rs`、`lib.rs` 三个核心生产文件全部处于 **L1** 并被标红为 **`循环`**，彼此之间存在双向引用与 MFAS 剪枝拆环标记（`✂ ×1`）。

![karta-viz-server 生产三角真环截图](assets/viz-server-cycle.png)

---

## 2. 原因与代码证据

该环完全由**生产代码**构成，核心原因是：**crate 根门面 `lib.rs` 既承担了 `mod api; mod server;` 对外导出与启动入口，又直接持有 `Bridge` 主结构体与快照状态，而 `impl Bridge` 路由方法和 HTTP 循环又拆到了 `api.rs` 与 `server.rs`**，导致下层子模块反向依赖 `crate::Bridge`：

1. **`lib.rs → api.rs / server.rs`（门面声明与调用）**：
   * `crates/karta-viz-server/src/lib.rs`（[L42-L43](file:///e:/Projects/rust/codegraph/crates/karta-viz-server/src/lib.rs#L42-L43)、[L57-L58](file:///e:/Projects/rust/codegraph/crates/karta-viz-server/src/lib.rs#L57-L58)）声明 `mod api; mod server;`，对外重导出 `ApiResponse` 与 `ServerHandle`，并调用 `server::serve` / `server::spawn`。
2. **`api.rs → lib.rs`（路由反向依赖根门面状态）**：
   * `crates/karta-viz-server/src/api.rs`（[L29](file:///e:/Projects/rust/codegraph/crates/karta-viz-server/src/api.rs#L29)）反向导入 `use crate::{Bridge, CachedArchSpec, VizSnapshot, flow_source_stale_warning};`，并直接为 `lib.rs` 中定义的 `Bridge` 编写 `impl Bridge` 路由分发逻辑。
3. **`server.rs → lib.rs + api.rs`（HTTP 循环反向依赖根门面与路由响应）**：
   * `crates/karta-viz-server/src/server.rs`（[L12-L13](file:///e:/Projects/rust/codegraph/crates/karta-viz-server/src/server.rs#L12-L13)）同时导入 `crate::api::ApiResponse` 与 `crate::{Bridge, BridgeError}`，并在 [L110](file:///e:/Projects/rust/codegraph/crates/karta-viz-server/src/server.rs#L110) 调用 `bridge.handle_with_headers(...)`。

由此形成 **`lib.rs ↔ api.rs ↔ server.rs`** 三角强连通环（SCC）。

---

## 3. 分析

1. 与案例 04（内联单测引起的测试回环）不同，本案例在开启「隐藏测试」后依然存在，属于**纯生产代码分层耦合**。
2. 在 Rust 项目中，“把大结构体留在 `lib.rs`，用多个子文件写 `impl Struct` 并互相 `use crate::Struct`”是最容易制造 crate 内部文件循环的常见反模式。
3. 此外，在 `api.rs` 顶部定义了 `ApiResponse` 而 `server.rs` 需要消费它，同时 `lib.rs` 又 `pub use api::ApiResponse`，进一步加剧了三方互锁。

---

## 4. 期望结果

将状态载体下沉后，`karta-viz-server` 内部应形成清晰的**0 环单向分层 DAG**：

```text
lib.rs (L0 门面：仅做 mod 声明、pub use 与入口转发)
  ├──► server.rs (L1 HTTP 监听与请求循环) ──► api.rs (L2 路由分发与参数解析)
  │                                               │
  └───────────────────────────────────────────────▼
                                              bridge.rs (L3 Bridge 状态、seqlock 快照与 ApiResponse)
```

* 任何子模块均不再 `use crate::Bridge` 反向指向 `lib.rs`；
* `karta-viz-server` 展开后无任何红框 `循环` 节点。

---

## 5. 修正建议

1. **状态结构体下沉**：将 `Bridge`、`BridgeError`、`VizSnapshot`、`CachedArchSpec` 及 seqlock 热重载与源码安全读取逻辑从 `lib.rs` 移入独立模块 `crates/karta-viz-server/src/bridge.rs`（并将 `ApiResponse` 一并放入 `bridge.rs` 或 `types.rs`）。
2. **门面瘦身**：`lib.rs` 仅保留 `mod bridge; mod api; mod server;` 与 `pub use` 导出，切断 `api.rs → lib.rs` 与 `server.rs → lib.rs` 的反向边。
3. **验证方式**：重构后运行 `cargo test -p karta-viz-server` 与 `karta index .`，在 `karta viz` 中再次展开 `karta-viz-server` 验证 `0 环`。

---

## 6. 修复与验收状态

- **状态**：已修复并验收通过（2026-12-17；提交 `7c0adc7`）
- **落地改动**：
  - 新增 `crates/karta-viz-server/src/bridge.rs`，将 `Bridge`、`BridgeError`、`VizSnapshot`、`CachedArchSpec`、seqlock 热重载与 `ApiResponse` 从 `lib.rs`/`api.rs` 下沉至 `bridge.rs`；
  - `lib.rs` 瘦身为纯门面，`api.rs` 与 `server.rs` 仅单向依赖 `bridge.rs`。
- **验收结果**：
  - `cargo clippy --workspace --all-targets -- -D warnings` 零警告通过；`cargo test -p karta-viz-server` **48 / 48 通过**；
  - `karta index .` 重建索引后，实测 `crates/karta-viz-server/src` 在 `hide_tests=true` 与 `hide_tests=false` 下均为 **`0 环`**（`cycle_edges = 0`）：`api.rs` / `lib.rs` / `server.rs`（L0）→ `bridge.rs`（L1）。
