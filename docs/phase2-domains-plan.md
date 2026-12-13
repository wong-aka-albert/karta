# Karta Phase 2 实施计划：图 2 业务领域与治理闭环

> 状态：已实施完成（Batch 2A → 2D，4 批次 × 10 个 Step），并完成落地审查报告
> P1/P2/P3 及二轮 `R2-1`～`R2-6` 全量回归收口。Rust workspace 858 项测试、`domain_eval` 8 项门禁、前端 63 文件
> 457 项测试（2 skipped）、真实 WASM（968.3 KiB）/生产构建、本仓全量自举（301 文件 /
> 5,606 节点 / 18,558 边；11,745 条边审计双 100%；15 域 / 29 一致 / 0 违规 / 0 缺失 /
> 0 未归档）均已通过。
> 设计依赖：[three-core-views-design.md](three-core-views-design.md) §5 已锁定的架构决策（ADR-1～ADR-7），以及 Phase 1 已落地基座（Graph Schema v3、`FileGraph` 双 CSR、`HierarchyModel`、`graph.worker.ts` 与三大核心工作台导航）。
> v1 / ADR-5 决策：不保留 `karta.arch.toml` v1（`[[modules]]` / `[[allow]]`）历史兼容层；直接升级至领域一等公民 Schema `version = 2`（`[domains.<id>]` + `[discovery]` + `[[forbid]]`），并同步迁移本仓 [karta.arch.toml](../karta.arch.toml)、[arch_toml.rs](../crates/karta-core/src/view/arch_toml.rs)、[reflexion.rs](../crates/karta-core/src/view/reflexion.rs)、[arch_cmd.rs](../crates/karta-cli/src/arch_cmd.rs) 与 [archSpec.ts](../web/src/state/archSpec.ts)。
> 范围：
> 1. **配置与演化基座**：`karta.arch.toml` v2 升级、六级去噪流式 Git 共变挖掘与纯数据 `CochangeSnapshot`、SArF Dedication 生产作用域亲和图、四类业务资产锚点与 ZBR 分区加权稀疏词法通道；
> 2. **五信号归属与底座剥离**：通道行归一化融合 + 阻尼 PPR（稀疏 Top-4 + ACL 局部 Push）+ 确定性 Leiden（CPM）兜底、双阶段 `SharedKernel` / `SharedContract` / `Infra` 剥离与三道防过剥离护栏；
> 3. **边界角色、错位度量与全端对齐**：六语言四类边界角色分类与封装泄露检出、V-measure / Eaddy DoS-DoF / TurboMQ / Martin $I/A/D$ 异味量化、图 1 逻辑域事实源统一、MDL Glob 归并压缩与 `toml_edit` 无损 Diff/落盘；
> 4. **三形态治理闭环与消融验收**：`domains` 工作台（四角色分区边界图 / 双视角 Treemap / 物理-逻辑 Alluvial 映射图）、右栏低置信审计队列、`--allow-write` 安全回写 API、MCP `query_domain_files`、多语料消融回归门禁。
> 不纳入 Phase 2 的边界：多仓库 `Project ↔ Project` 联合索引（ADR-4 待办）、请求管道 IR / 按需 Business ICFG / Outcome Matrix（Phase 3）、`karta-scip` 与 OTel/AppMap 对齐（Phase 4）。

---

## 1. 进度总览（4 批次 × 10 个原子 Step）

| 批次 | Step | 核心交付内容 | 依赖前置 |
|---|---|---|---|
| **Batch 2A** | Step 1 | `karta.arch.toml` Schema `version = 2` 升级：纯数据 `ArchSpec` / `Reflexion`、`"domain::api"` 细粒度封装授权、CLI `arch` 全链与本仓 `karta.arch.toml` 迁移（不兼容 v1） | 无 |
| **Batch 2A** | Step 2 | 六级去噪流式 Git 共变挖掘与纯数据 `CochangeSnapshot`（`cochange.rs`、`GraphFile` / `Graph` 可选挂载、Native 默认采集 + `--no-git`、WASM 无快照降级） | 无 |
| **Batch 2A** | Step 3 | SArF Dedication 生产亲和图（复用 `FileGraph` 双 CSR）、四类业务资产锚点提取与 ZBR 分区加权稀疏词法通道（`domain_engine/{mod,weights,anchors,lexical}.rs`） | Step 1, Step 2 |
| **Batch 2B** | Step 4 | 五信号融合、阻尼 PPR（稀疏 Top-4 + ACL 局部 Push 增量接口）、确定性 Leiden（CPM）兜底与可审计 `Provenance`/Margin/熵/`conflict` 输出（`domain_engine/{ppr,leiden_cpm}.rs`） | Step 1, Step 3 |
| **Batch 2B** | Step 5 | 双阶段 `SharedKernel` / `SharedContract` / `Infra` 剥离与三道防过剥离护栏（分桶 $P_{85}$ + 跨候选域香农熵 + HITS + 锚点/纯类型/共变保护，`domain_engine/guardrail.rs`） | Step 3, Step 4 |
| **Batch 2C** | Step 6 | 六语言四类边界角色识别（`Entrypoint` / `ExportedApi` / `DataAccess` / `Internal`）、封装泄露与胖控制器检出、V-measure & Eaddy DoS/DoF 错位度量，并切换图 1 `LogicalDomain` 共享事实源（`domain_engine/{roles,metrics}.rs`、`arch.rs`、`reflexion.rs`） | Step 4, Step 5 |
| **Batch 2C** | Step 7 | MDL Glob 归并压缩器、`toml_edit` 无损编辑 + SHA-256 `If-Match` + Unified Diff、`arch_init_draft` v2、双视角 Treemap 与物理-逻辑 Alluvial 投影（`mdl.rs`、`arch_toml.rs`、`treemap.rs`、`alignment.rs`），同步修订 `AGENTS.md §3` 与 `docs/design.md §4`/附录 | Step 1, Step 6 |
| **Batch 2C** | Step 8 | Bridge `--allow-write` 回写端点与 `If-Match`、CLI `karta viz --allow-write`、WASM Worker 新增纯内存投影与离线 Diff 预览、MCP `query_domain_files` 与 `query_architecture_check` 升级、同步 `docs/protocol.md` | Step 7 |
| **Batch 2D** | Step 9 | 前端 `archSpec.ts` v2、四角色 ELK 分区边界图 + Shared Dock、双视角 Treemap（Distribution Map / 逻辑热点）与 `DomainAlignmentView.tsx` Alluvial 映射图 | Step 8 |
| **Batch 2D** | Step 10 | 右栏低置信/冲突审计队列（`DomainAuditQueue.tsx`）与交互改派回写闭环、多语料 L0→L6 消融回归基准（`domain_eval.rs`）、前端 Vitest 几何与行为测试、全量 DoD 验收 | Step 6, Step 9 |

---

## 2. 依赖边界与架构红线（严守 [AGENTS.md](../AGENTS.md) §3 & ADR-1/ADR-5）

1. **`karta-core` 与 `karta-viz-web` 的 `fs`/WASM 隔离不可突破**：
   - `toml`、`toml_edit` 以及基于 `std::process::Command("git")` 的流式演化采集必须全部置于 `#[cfg(feature = "fs")]` 门控之后（`arch_toml.rs`、`cochange.rs` 的 Git 读取子模块）。
   - `karta-viz-web` 继续以 `--no-default-features` 编译，依赖树中**严禁**出现 `toml`、`toml_edit`、`git2`、`sqlparser`、`oxc_resolver`、tree-sitter、`ignore` 或系统时钟读取。
   - **不引入 `git2`（libgit2 C 绑定）与加密哈希 crate**：Git 共变采用流式 `git log`（Native `fs`）；`arch_toml.rs` 的 `If-Match` SHA-256 ETag 用约 60 行纯 Rust FIPS 180-4 标准库实现。
2. **与现有模块职责严格对账，绝不破坏既有类型图语义**：
   - 保留 [domain.rs](../crates/karta-core/src/view/domain.rs) 的**领域类型模型图**（`DomainModelView`、`DomainRole::Port/Adapter/StateEnum/Alias/Entity`）；
   - 新建 **`crates/karta-core/src/view/domain_engine/`** 承载图 2 的文件级**业务域归属、底座剥离、边界角色（`BoundaryRole`）、错位异味与治理投影**（对外投影类型统一用 `DomainGovernanceView` / `DomainBoundaryRole` 等清晰命名，避免与 `domain.rs` 的类型角色名冲突）。
   - 原 `arch.rs` 中 `HierarchyTreeMode::LogicalDomain` 临时桥接旧 `cluster_view` 的逻辑，在 Step 6 切换为消费 `domain_engine` 的共享事实源（含 `[domains.<id>]` 锁定规则、`SharedKernel`/`Infra` 停靠区与归属结果），保证图 1（逻辑树视角）与图 2 对“一个业务域包含哪些文件”的回答字节级一致。
3. **词法通道与共变通道铁律**：
   - ZBR TF-IDF 词法边与 Git 共变边**只参与业务域亲和融合与自动命名**，绝不物化为图 1 架构依赖边，也绝不触发 `karta arch check` 违规或假循环告警。
4. **`karta-viz-server` 默认只读 + 显式 `--allow-write` 边界（ADR-1）**：
   - 默认无 `--allow-write` 时，`PUT /api/arch/spec` 固定返回 `403 Forbidden`，100% 维持现行只读与回环监听契约；
   - 仅当 CLI `karta viz --allow-write` 显式启动时允许回环写回工作区根 `karta.arch.toml`（强制校验目标路径位于 canonical `root` 内且文件名固定为 `karta.arch.toml` + `If-Match` SHA-256 防并发覆盖 + `toml_edit` 无损编辑 + 写后原子替换与内存重加载）。落地 Step 7 时同步修订 [AGENTS.md](../AGENTS.md) §3 与 [design.md](design.md) §4 说明。
5. **前端不引入重型布局库**：
   - `DomainAlignmentView.tsx`（Alluvial / Sankey 映射图）采用纯 TypeScript 实现双向重心扫（Barycentric Sweep）交叉最小化布局（约 120 行），不引入 `d3-sankey` 或 d3 运行时依赖；
   - 角色分区边界图复用现有 `elk.worker.ts`（`elkjs 0.11.x`），启用 `elk.partitioning.activate: true` 并为卡片设置 `partition: 1..4`，延续 Phase 1 已验证铁律：**复合图不启用会触发 `0.11.1` 崩溃的 `considerModelOrder` 选项**，并通过真实 ELK Vitest 几何测试锁死分区顺序与坐标语义。
6. **严守 [AGENTS.md](../AGENTS.md) §5 / §7**：生产代码 0 `unwrap()`/`expect()`、`#![forbid(unsafe_code)]`、中文注释与顶部结构说明、禁止出现任何私有参考仓库名称或路径；`toml_edit` 若新增 workspace 依赖需验证 MSRV 1.88 并在 [design.md](design.md) 附录登记 MIT/Apache-2.0 许可证。

---

## 3. 批间并行依赖图

```mermaid
flowchart LR
  subgraph B2A["Batch 2A：配置 v2、共变快照与亲和底座"]
    S1["Step 1：ArchSpec v2 与本仓迁移"]
    S2["Step 2：流式 Git 共变 + CochangeSnapshot"]
    S3["Step 3：SArF 亲和图 + 业务锚点 + ZBR 词法"]
  end

  subgraph B2B["Batch 2B：五信号归属与底座剥离"]
    S4["Step 4：多视图融合 + PPR + Leiden CPM"]
    S5["Step 5：双阶段 SharedKernel/Infra 剥离与三护栏"]
  end

  subgraph B2C["Batch 2C：角色度量、回写与宿主协议"]
    S6["Step 6：四边界角色 + V-measure/DoS + 图1事实对齐"]
    S7["Step 7：MDL + toml_edit + 双Treemap + Alluvial"]
    S8["Step 8：Bridge 回写 + WASM + MCP query_domain_files"]
  end

  subgraph B2D["Batch 2D：三形态视图、审计回写与消融验收"]
    S9["Step 9：archSpec v2 + 三形态工作台 UI"]
    S10["Step 10：审计队列 + L0-L6 消融基准 + DoD 验收"]
  end

  S1 --> S3
  S2 --> S3
  S3 --> S4
  S4 --> S5
  S1 --> S4
  S5 --> S6
  S4 --> S6
  S1 --> S7
  S6 --> S7
  S7 --> S8
  S8 --> S9
  S6 --> S10
  S9 --> S10
```

> 并行提示：Batch 2A 内 **Step 1** 与 **Step 2** 可完全并行开发；进入 Batch 2C 后 **Step 6** 完成后即可并行推进 **Step 7（前端视图核心投影/无损 TOML）** 与 **Step 10 中的消融基准夹具搭建**。

---

## 4. 逐 Step 详细技术规格

### Batch 2A：配置契约 v2、Git 共变快照与亲和底座

#### Step 1：`karta.arch.toml` Schema `version = 2` 与全链迁移

- **改动文件**：
  - [crates/karta-core/src/view/reflexion.rs](../crates/karta-core/src/view/reflexion.rs)
  - [crates/karta-core/src/view/arch_toml.rs](../crates/karta-core/src/view/arch_toml.rs)
  - [crates/karta-core/src/view/mod.rs](../crates/karta-core/src/view/mod.rs)
  - [crates/karta-core/src/view/arch_sarif.rs](../crates/karta-core/src/view/arch_sarif.rs)
  - [crates/karta-cli/src/arch_cmd.rs](../crates/karta-cli/src/arch_cmd.rs)
  - [karta.arch.toml](../karta.arch.toml)（同步更新引用本配置的测试夹具）
- **数据结构与语义（ADR-5，不兼容 v1）**：
  - `pub const ARCH_SPEC_VERSION: u32 = 2;`（加载 `version != 2` 直接在 `validate()` 报明确升级错误信息，不做 v1 隐式回退）。
  - 核心模型：
    ```rust
    pub struct ArchSpec {
        pub version: u32, // 必须为 2
        pub mode: ArchMode, // allowlist | denylist
        pub discovery: DiscoveryConfig,
        /// 显式按插入/配置顺序保持，用于重叠匹配仲裁与确定性输出
        pub domains: Vec<ArchDomain>, // 从 TOML `[domains.<id>]` 解析为有序列表
        pub forbid: Vec<ArchRule>,
    }

    pub struct DiscoveryConfig {
        pub struct_weight: f64,   // 默认 0.55
        pub lexical_weight: f64,  // 默认 0.25
        pub cochange_weight: f64, // 默认 0.20
        pub cochange_half_life_days: u32, // 默认 180
        pub sarf_beta: f64,       // 默认 1.0
        pub ppr_alpha: f64,       // 默认 0.25
        pub leiden_gamma: f64,    // CPM 分辨率，默认 0.05（与 0.01..=0.5 夹紧）
    }

    pub enum ArchDomainKind {
        Closed, // 普通业务域
        Open,   // 开放底座（SharedKernel / Infra：允许被任意域依赖）
    }

    pub struct DomainAnchors {
        pub tables: Vec<String>,
        pub route_prefixes: Vec<String>,
        pub topics: Vec<String>,
    }

    pub struct AllowedDepSpec {
        pub target: String,      // "domain_id" 或 "domain_id::api"
        pub relations: Vec<String>, // 空 = 全部关系
    }

    pub struct ArchDomain {
        pub id: String,
        pub label: String,
        pub kind: ArchDomainKind,
        pub locked: bool, // true 时作为 P0 不可覆盖吸收态种子
        pub include_globs: Vec<String>,
        pub exclude_globs: Vec<String>,
        pub pinned_files: Vec<String>,      // 精确工作区相对路径，优先级高于 glob
        pub exported_api_globs: Vec<String>,// 显式对外门面 glob（仅允许被 `"<id>::api"` 或允许访问的外部域引用）
        pub anchors: DomainAnchors,
        pub allowed_dependencies: Vec<AllowedDepSpec>,
    }
    ```
  - **兼容字符串/对象简写语法**：`allowed_dependencies` 支持 `"core"`、`"order::api"`（反序列化自动解析出 `relations = []`），也支持精细对象形式 `{ target = "order::api", relations = ["calls", "references"] }`；`forbid` 仍保留 `from` / `to`（支持 `"*"` 通配）/ `relations` / `reason`。
  - **确定性规则与解析顺序**：
    1. `[domains.<id>]` 解析为 `Vec<ArchDomain>` 时，由于 TOML 解析表是有序/映射结构，`arch_toml.rs` 在读取文本时记录 `[domains.<id>]` 的声明顺序或以 `BTreeMap` 解析后写入 `id` 字段（注意：声明顺序决定重叠优先级时应在解析阶段按 `toml::Table` 保序提取，若无保序需求则按 `pinned_files` 先于 `include_globs` 精确匹配、同路径同时命中多个域的 `include_globs` 时以声明序最先且报 `overlapping_domains` 告警）。本步选用 `toml` 解析 + 按原文出现顺序保持 `domains` 顺序（或 `IndexMap` 替代可通过 `Vec` + 小型词法段扫描提取顺序）。
    2. 关系校验：`allowed_dependencies` 中若声明 `"target_domain::api"` 且目标域存在 `exported_api_globs`（或导出 API 边界角色），当源域依赖目标域内部非 API 文件时判定为 `Divergent`（封装违例）。Step 1 先完成完整 Schema 与基础域依赖映射，Step 6 联动边界角色后激活 `::api` 全量语义校验。
  - **本仓自举迁移**：将 [karta.arch.toml](../karta.arch.toml) 全量改写为 `version = 2`：15 个单元按 `[domains.<id>]` 声明，`core` 与 `treesitter` 可分别设为 `kind = "open"` 或保留严格 `closed` + `allowed_dependencies`（注意保留 `core` 被全仓合法依赖的 `allowed_dependencies` 口径，使当前自举 `karta arch check` 继续满足 `违规 0 · 缺失 0 · 未归档 0`）。
- **单测 / 验收点**：
  - `arch_toml` 单测覆盖 v2 合法解析、拒绝 v1 报错、`"domain::api"` 语法、重复/未知 target 报错与 `DiscoveryConfig` 默认值；
  - `karta arch check` 与 `karta arch sarif` 在本仓自举跑通且 `违规 0 · 缺失 0 · 未归档 0`。

---

#### Step 2：六级去噪流式 Git 共变挖掘与 `CochangeSnapshot`

- **新建 / 改动文件**：
  - 新建 `crates/karta-core/src/cochange.rs`
  - [crates/karta-core/src/lib.rs](../crates/karta-core/src/lib.rs)
  - [crates/karta-core/src/store.rs](../crates/karta-core/src/store.rs)
  - [crates/karta-core/src/graph.rs](../crates/karta-core/src/graph.rs)
  - [crates/karta-core/src/index.rs](../crates/karta-core/src/index.rs)
  - [crates/karta-cli/src/main.rs](../crates/karta-cli/src/main.rs)（`index` 增加 `--no-git` 与可选 `--git-days <N>`）
- **数据结构与算法规格**：
  - **纯数据快照结构（`cochange.rs`，无 `fs` 也可反序列化，全量进 WASM）**：
    ```rust
    pub struct CochangeSnapshot {
        pub window_days: u32,         // 默认 365（覆盖近 12 个月，上限可调至 540）
        pub half_life_days: u32,      // 默认 180
        pub valid_commits: usize,     // 经过六级去噪后保留的多文件有效提交数
        /// 下标对应按路径字典序排列的文件表（只存有效文件），避免重复存路径字符串
        pub files: Vec<String>,
        /// 每文件的衰减加权修订总数
        pub file_revs: Vec<f32>,
        /// 每对无向边（a < b），每文件按归一化权重仅保留 Top-12，保证体积紧凑
        pub pairs: Vec<CochangePair>,
        /// 仅单文件热点摘要（用于逻辑域 Treemap 变更热点着色），与 files 对齐
        pub churn_score: Vec<f32>,
    }

    pub struct CochangePair {
        pub a: u32,
        pub b: u32,
        pub support: f32, // Σ w_decay(c) / |files(c)|
        pub weight: f32,  // 对称归一化耦合度 support / ((revs[a] + revs[b]) / 2.0)
        pub shared_commits: u32,
        pub sample_commit: String, // 最近一次共变短哈希（7位），用于审计证据展示
    }
    ```
  - **载体约定（不破坏 `SCHEMA_VERSION = 3`）**：在 `GraphFile`（`store.rs`）与 `Graph`（`graph.rs`）增加 `#[serde(default, skip_serializing_if = "Option::is_none")] pub cochange: Option<CochangeSnapshot>`。无 Git、增量复用旧图未传新快照、或传入 `--no-git` 时保持 `None`，旧工具路径零影响。
  - **六级去噪管线（仅 `#[cfg(feature = "fs")]`）**：
    1. **跳过合并提交 & 流式读取**：执行 `git -C <root> log --no-merges --numstat --no-renames --after=<YYYY-MM-DD> --format=@@@%H|%ct|%an|%ae`（不传任何仓内可执行 hook，Windows 使用 `display_path` 规范路径并统一替换 `\` 为 `/`；处理 Git C-quote 转义路径或跳过非 UTF-8 噪路径）。若目录非 Git 仓或无 `git` 可执行文件，记录非致命 warning 并返回 `Ok(None)`，**绝不中断索引**。
    2. **机器人提交过滤**：作者名或邮箱（不区分大小写）匹配 `[bot]`、`dependabot`、`renovate`、`github-actions`、`semantic-release` 时跳过整次提交。
    3. **格式化历史跳过（`.git-blame-ignore-revs`）**：若工作区根存在 `.git-blame-ignore-revs`，读取有效 40 位 SHA 前缀集合，跳过对应格式化/批量整理提交。
    4. **产物过滤与去重**：按单次提交内文件去重并剔除锁文件（`Cargo.lock`、`package-lock.json`、`pnpm-lock.yaml`、`yarn.lock`、`go.sum`、`poetry.lock`）、构建产物及未进入图 `files` 集合的文件；对仍能识别为纯生成代码路径的文件同样剔除。
    5. **大规模重构硬阈值与逆规模加权**：一次提交触及有效源码文件数 $k = 1$（无跨文件共变，仅计入单文件 `file_revs`/`churn_score`）或 $k > \text{max\_changeset\_size}$（大仓默认 50，中小仓 30；按源码总数 $\ge 500$ 自适应切换）时**丢弃共变配对**；对 $2 \le k \le 50$ 的提交，单对贡献按 $1 / k$ 逆规模加权，抑制 20–50 文件提交拉偏耦合度。
    6. **时间衰减与最小门限**：以采集时最新有效提交时间戳为基准时间 $t_{\max}$，单次提交衰减因子 $w_{\text{decay}}(c) = \exp(-\ln 2 \cdot \Delta\text{days} / H)$（$H = 180$ 天）。当 `valid_commits < 50`（或总文件数 $< 10$）时，记录“有效共变样本不足，共变通道自动降级”，不强行产边；否则按双档门限（中小仓 `min_shared_revs = 3`, `min_coupling = 0.30`；大仓 `min_shared_revs = 5`, `min_coupling = 0.35`）生成每文件 Top-12 对称耦合边并稳定排序。
  - **Index 集成与增量缓存边界**：`karta index` 默认尝试提取 `CochangeSnapshot` 并写入 `GraphFile`（可通过 `IndexOptions::collect_cochange: bool` 控制，CLI 默认开启、提供 `--no-git` 关闭；单元测试中 `IndexOptions::default()` 关闭或自动检测 `.git` 目录不存在时零开销返回 `None`，避免拖慢 300+ 纯内存单测）。
- **单测 / 验收点**：
  - 纯函数流式解析器测试（喂入构造的多提交 `--numstat` 文本）：验证合并提交跳过、`[bot]` 跳过、`.git-blame-ignore-revs` 跳过、锁文件剔除、$> 50$ 文件提交硬过滤、180 天半衰期数值与 Top-12 裁剪及 `valid_commits < 50` 降级；
  - 真实临时 `git init` 仓库集成测试（Windows 上路径含 `/` 归一验证）确认快照写入 `graph.json` 并在 `karta-viz-web` 无 `fs` 特性下可完整反序列化消费。

---

#### Step 3：SArF Dedication 亲和图、四类业务锚点与 ZBR 稀疏词法通道

- **新建 / 改动文件**：
  - 新建目录 `crates/karta-core/src/view/domain_engine/`：
    - `mod.rs`（引擎总控类型、对外共享缓存结构 `DomainEngineOutput`）
    - `weights.rs`（生产作用域过滤、SArF Dedication 边权与语义通道矩阵 $W_{\text{struct}}$）
    - `anchors.rs`（四类高信噪比业务资产锚点抽取与锚点合并）
    - `lexical.rs`（纯 Rust ZBR 分区加权切词、去技术分层停用词、Top-8 局部间隙截断与域命名词元提炼）
  - 改动 [crates/karta-core/src/view/mod.rs](../crates/karta-core/src/view/mod.rs) 注册 `domain_engine` 模块
- **核心算法规格**：
  1. **确定性文件字典与生产作用域过滤（`weights.rs`）**：
     - 直接构建基于 `FileGraph::build(graph, &prod_filters)` 的紧凑邻接结构（`prod_filters`: `hide_tests = true`, `include_type_only = true`, `include_build_dev = false`，但在计算图内权重时精确读取原边 `scope` 与 `relation`）；同时保留测试文件到生产文件的映射（记录每个测试文件对哪些生产文件有最高引用数，后续供测试文件直接继承主域）。
     - **SArF Dedication 软降权（阶段 A）**：
       - 对每个文件节点 $v$ 统计**生产作用域**下的去重上游文件数 $\text{in\_deg}_{\text{prod}}(v)$（注意：仅计入 `Production` 边，不计 `Test` / `TypeOnly` / `BuildDev`）。
       - 对边 $u \to v$ 计算原始语义基础分：
         - `WritesTable`（含事务共写文件对诱导关联）：`3.0`；
         - `ApiEndpoint -> HandledBy -> Handler` 锚定或直连：`2.5`；
         - `Calls`：`1.5 × ded(v)`（乘以来源精度折扣：`ExactCompiler/ContractAnchored = 1.0`, `StaticNormalized = 0.90`, `HeuristicAst = 0.70`, `Speculative = 0.0`）；
         - `Implements` / `Inherits` / `HasField`：`1.2 × ded(v)`；
         - `ReadsTable` / `PublishesEvent`：`1.0`（若同一张 `table:` 被 $> 3$ 个独立锚点候选群读取，降至 `0.3`）；
         - `Imports`（非 `TypeOnly`）：`0.6 × ded(v)`；
         - `TypeOnly`：`0.2`；
         - `SubscribesEvent` 与 `EdgeScope::Test` / `Generated`：`0.0`（防止异步订阅端被强拉入发布域，亦防止测试污染生产聚簇）。
       - 其中 SArF 衰减因子 $\text{ded}(v) = 1.0 / \max(1, \text{in\_deg}_{\text{prod}}(v))^\beta$（$\beta$ 默认 `1.0`）。
       - 对结构图保留**非对称双向传递权重**（正向 $1.0$ + 反向 $0.6$，确保 Controller → Service → Repository 上下游可互达扩散）。
  2. **四类高信噪比业务资产锚点（`anchors.rs`）**：
     - 显式从 `Graph` 的跨边界节点（零磁盘读取、`wasm32` 全兼容）抽取并生成候选锚点种子群：
       1. **DB 表写操作锚点（权威度最高）**：收集 `table:*` 节点的 `WritesTable` 上游文件；同一表被单文件独占写或 2–3 个密集共写文件操作时强绑定到该规范表资源名（如 `table:order_items` → 规范根 `order` / 表族合并）；
       2. **HTTP 路由前缀锚点**：解析 `endpoint:http:<METHOD>:<path>`，剥离 `/api`、`/api/v1`、`/v2`、`/internal` 等通用前缀后取首段静态业务资源段（如 `/api/v1/users/{param}` → `users`），经 `HandledBy` 绑定至 Handler 文件；
       3. **RPC / MCP 契约锚点**：从 `endpoint:rpc:<Pkg.Service/Method>` 取服务名段，从 `endpoint:mcp:<tool>` 提取工具域前缀；
       4. **异步事件发布锚点**：从 `event:<broker>:<topic>` 的 `PublishesEvent` 上游绑定发布者文件（显式排除 `SubscribesEvent` 作为域拉偏种子）。
     - **互斥种子合并**：当共享同一底层表写入、存在直接 `Calls` 链或显式在 `karta.arch.toml` 的 `[domains.<id>].anchors` 中声明命中时，将同名或同簇锚点合并为统一的候选种子集 $S_k$。
  3. **ZBR 分区加权 + 去分层停用词 TF-IDF 词法通道（`lexical.rs`）**：
     - **语料来源（零源码读盘，全量兼容 WASM）**：仅复用内存 `Graph` 中每文件已有的节点信息——相对路径目录与文件名词元（权 `1.5`）、`Struct`/`Enum`/`Trait` 名与跨端 `table:`/路由段词元（权 `3.0`）、文件内导出或顶层 `Function`/`Method` 名与签名标识符（权 `2.0`）、局部成员/字段类型与引用名（权 `0.8`）。
     - **多语言切词与去技术分层停用词**：按 CamelCase / snake_case / kebab-case 拆词并小写化；剔除 6 语言关键字、单字母词与**技术分层停用词表**（`controller`, `controllers`, `service`, `services`, `handler`, `handlers`, `repo`, `repository`, `repositories`, `model`, `models`, `entity`, `entities`, `dto`, `dtos`, `vo`, `util`, `utils`, `helper`, `helpers`, `impl`, `manager`, `common`, `base`, `api`, `rest`, `http`, `rpc`, `client`, `server`, `test`, `tests`, `spec`, `mod`, `lib`, `index`, `main`）。
     - **稀疏构建与命名**：计算 TF-IDF 稀疏向量（按逆文档频次降噪通用业务动词），倒排表仅遍历同词元倒排桶求余弦相似度；每文件仅保留 $\text{cos} \ge 0.25$ 的 **Top-8** 最近邻并施加**局部间隙截断**（若排序后相邻相似度跌幅 $> 50\%$ 且高于阈值时在断崖处截断，防止噪声拖尾）。同时提供函数提取每个域内聚合 TF-IDF 最高的前 2–3 个领域词元用于无规则新域的可读命名。
- **单测 / 验收点**：
  - 构造“全局日志工具被 4 组共 16 个文件调用”夹具，断言经过 SArF Dedication 后同组业务边权严格远大于连向公共日志的边权；
  - 构造 `controllers/order_controller.rs` 与 `controllers/user_controller.rs`（含共享路径/技术词），断言剔除分层停用词后两者余弦相似度接近 0，而 `controllers/order_controller.rs` 与 `services/order_service.rs` 高度相似；
  - 验证多语言 `WritesTable` / HTTP `/api/v1/orders/*` / `PublishesEvent` / `SubscribesEvent` 的锚点绑定与订阅隔离语义。

---

### Batch 2B：五信号归属引擎与双阶段底座剥离

#### Step 4：多视图融合、阻尼 PPR 与确定性 Leiden CPM 兜底

- **新建文件**：
  - `crates/karta-core/src/view/domain_engine/ppr.rs`
  - `crates/karta-core/src/view/domain_engine/leiden_cpm.rs`
- **核心算法规格**：
  1. **五信号分级接入**：
     - **S1（P0 硬锁定，置信度 1.00）**：来自 `ArchSpec` 中 `locked = true` 或命中 `pinned_files` 的域文件，构成锁定集 $L$。在迭代传播中，属于锁定集 $L$ 的节点作为**吸收态边界条件**（每次传播后强行重置为独热种子向量 $e_{d(v)}$，绝不被后续迭代覆盖）。
     - **S2（业务锚点，上限 0.95）**：`anchors.rs` 产出的互斥多域种子；对显式写入 `[domains.<id>].anchors` 命中的文件注入对应已知域种子。
     - **S3 / S4 / S5 行归一化与通道融合**：
       - 对任意文件 $u$，先对三个稀疏通道各自按出边和进行行归一化（无出边或通道为空时行权重记 0，仅保留有效通道权重并重归一化分母）：
         $$W(u, v) = \frac{w_s \tilde{W}_{\text{struct}}(u,v) + w_l \tilde{W}_{\text{lex}}(u,v) + w_g \tilde{W}_{\text{git}}(u,v)}{w_s \mathbb{1}_{\text{struct}(u)} + w_l \mathbb{1}_{\text{lex}(u)} + w_g \mathbb{1}_{\text{git}(u)}}$$
         默认权重 $(w_s, w_l, w_g) = (0.55, 0.25, 0.20)$（无 Git 快照或无效通道时自动平滑退化为 $0.69 / 0.31 / 0.00$）。
  2. **阻尼 PPR + 稀疏 Top-4 剪枝 + ACL 局部 Push 增量接口（`ppr.rs`）**：
     - **全局初始传播**：对非孤立且非测试文件集合，初始传播矩阵迭代 $T = 25$ 轮（或最大变化 $< 10^{-5}$ 收敛）：
       $$P^{(t+1)}(v) = \alpha \cdot S(v) + (1 - \alpha) \sum_{u \to v} W_{\text{norm}}(u, v) \cdot P^{(t)}(u)$$
       （默认阻尼重启 $\alpha = 0.25$，并在无向/非对称双向归一化邻接矩阵上同时支持下游反向回溯与上游扩散）；每轮更新后仅保留每个节点得分最高的 **Top-4 候选域**稀疏列表（内存复杂度 $O(4 \cdot |V|)$ 而非 $O(|V| \cdot |D|)$，保证 5 万–10 万文件规模百域仓库下稳健控制在预算内）。
     - **ACL 局部 Push（增量改派接口）**：提供 `incremental_recompute_around(changed_files: &[FileId], state: &mut PprState)`，以残差队列按 Andersen–Chung–Lang（$\epsilon = 10^{-4}$）仅对受改派或锁定文件影响到的 2–3 跳邻域执行局部残差推送，供前端审阅队列/WASM Worker 实现亚百毫秒局部预览。
  3. **确定性 Leiden（CPM）无监督兜底与 ACDC Orphan Adoption（`leiden_cpm.rs`）**：
     - 对总扩散得分低于覆盖阈值（$\max_d P(v, d) < \theta_{\text{cov}}$，默认 `0.08`）或完全无锚点的生产文件子图（如纯引擎算法仓 `karta-core`），在融合无向化亲和图上执行**确定性 Leiden CPM** 优化：
       $$\mathcal{H}_{\text{CPM}} = \sum_c \left( e_c - \gamma \binom{n_c}{2} \right)$$
       彻底消除 Modularity 在大仓吞并小业务域、在小仓过度碎裂的分辨率极限（Resolution Limit）；复用确定性排序字典序平局裁决与连通分量细化阶段（保证输出每个新发现候选域均为连通子图，零断连伪社区）。
     - **新文件与孤儿接纳**：结合 ACDC Orphan Adoption 思想，对被过滤出的低度数文件检查其唯一/主关联社区；仍无任何结构/词法/共变连边的文件归入 `Unassigned` 组。
     - **测试文件归属继承**：未命中 `EdgeScope::Production` 传播的测试文件，统计其引用/测试的目标生产文件所属主域的众数（平局按字典序），直接继承对应主域，不单独拉偏生产聚类。
  4. **可审计 Provenance、Margin 与冲突告警**：
     - 每个文件计算归一化成员分布 $p_d(v)$，输出：
       - `primary_domain`: 主域 ID；
       - `secondary_domain`: 若 $p_2(v) \ge 0.20$，记录次域 ID；
       - `margin = p_1(v) - p_2(v)`，归一化归属熵 $H(v) = -\sum p_d \ln p_d / \ln k$；
       - `provenance_tier`（决定封顶上限）：`ExplicitRule (1.00)` / `AnchorDirect (0.95)` / `MultiSignalConsensus (0.90)` / `SingleSignalPropagated (0.75)` / `UnsupervisedCluster (0.65)`；
       - 综合置信度：`confidence = min(Cap, 0.50 * p_1 + 0.30 * margin + 0.20 * (1.0 - H))`；
       - `conflict: bool`：当两个以上强通道（`struct` / `lex` / `cochange` / `anchor`）指向不同主域且 `margin < 0.15` 时置 `true`；
       - `signals: [SignalBreakdown; 5]`：精确记录结构、锚点、词法、Git 共变、P0 规则各自的贡献百分比与 Top-3 依据摘要（关键跨文件引用、表/路由名、共享词元、最近共变 commit）。
- **单测 / 验收点**：
  - 100% 确定性测试：打乱输入图节点与边顺序列，重算输出的每个文件 `primary_domain`、`confidence`、`margin` 与 `signals` 逐字节一致；
  - 稀疏 Top-4 与 ACL 局部 Push 测试：对比局部 Push 与全量重算在 2-hop 邻域内主要结论一致且耗时显著更低；
  - Leiden CPM 连通性不变量测试：断言任何发现的候选域在融合亲和图上必为单个连通分量；
  - 分层单体合成图（3 个独立业务域共写各自表、按 `controllers/`+`services/`+`repos/` 目录放置）测试：验证锚点 PPR 彻底打破目录错位，准确率显著高于目录基线。

---

#### Step 5：双阶段 `SharedKernel` / `SharedContract` / `Infra` 剥离与三道防过剥离护栏

- **新建文件**：
  - `crates/karta-core/src/view/domain_engine/guardrail.rs`
- **核心算法规格**：
  - 本步在 Step 4 初算候选域完成之后运行（阶段 B），仅审查未在 `karta.arch.toml` 中被 `locked = true` 或 `kind = "closed"` `pinned_files` 硬锁定的生产文件（显式配置为 `kind = "open"` 的模块直接进入共享底座区）。
  - **三项正向条件（必须同时满足）**：
    1. **分语言分桶扇入底线**：按文件所属主语言分桶计算 $\text{in\_deg}_{\text{prod}}(v)$ 的 85 分位数 $P_{85}(\text{lang})$（避免 Go 编译器精确图与动态语言启发式图混算时发生跨语言扇入偏斜）；要求 $\text{in\_deg}_{\text{prod}}(v) \ge \max(4, P_{85}(\text{lang}))$；
    2. **跨候选域归一化香农熵与广度**：统计生产作用域上游文件分布在各个初步候选域的数量 $c_1, \dots, c_m$（排除 `Unassigned`），令 $q_k = c_k / \sum c_j$，计算：
       $$H_{\text{norm}}(v) = \frac{-\sum_{k=1}^m q_k \ln q_k}{\ln m}$$
       要求 $m \ge \min(3, \text{total\_candidate\_domains})$（至少覆盖 3 个独立候选域或 $\ge 40\%$ 候选域）且 $H_{\text{norm}}(v) \ge 0.70$——一票拦截“单域内被 30 个文件高频调用的核心聚合根”；
    3. **HITS Hub / Authority 供给侧形态**：在生产作用域文件级有向图上运行 15 轮纯 Rust 幂迭代 HITS（L2 归一化），要求符合供给侧特征 $\text{Auth}(v) > \text{Hub}(v)$（高 Authority、低 Hub；或出度主要指向外部库/已知底层，几乎不调度多个业务域逻辑），将底层无状态工具与高层业务编排器彻底分离。
  - **三道防过剥离护栏（命中任一即拦截剥离并留存归属域）**：
    1. **护栏 1 — 业务资产锚点保护**：若文件独占定义或写入业务 `table:*`（`WritesTable`）、挂载业务路由入口（`HandledBy`），或发布特定领域 `event:*`，**绝对禁止自动剥离**，保留在其所属业务域内（待 Step 6 自动标为 `ExportedApi` / `Entrypoint`）；
    2. **护栏 2 — 纯类型契约识别**：若文件生产跨域入边中 $> 70\%$ 为 `EdgeScope::TypeOnly`（或仅由接口/结构体/类型别名/Proto 导出组成且含领域词元），将其转归 **`SharedContract`**（共享领域契约/DTO 停靠桶），不混入纯技术 `Infra`；
    3. **护栏 3 — Git 演化同步保护**：当存在有效 `CochangeSnapshot` 时，计算该文件与各个候选域内文件的共变权重占比；若与单一业务域的共变耦合占比 $> 60\%$，说明其随单一业务长期同步演进，**拦截剥离并保留在该业务域**。
  - **底座二级细分（`Infra` vs `SharedKernel`）**：通过正向条件且未被护栏拦截的文件，若几乎零领域词汇且出度主要涉及基础 I/O/日志/配置/错误处理/编码原语（或路径命中工具原语特征），标为 **`Infra`**；其余携带领域共享原语或跨域通用模型者标为 **`SharedKernel`**（二者在 UI 底部共同停靠在 `Shared Dock` 并带明确分类徽章）。
- **单测 / 验收点**：
  - 高扇入核心实体保护测试：构造 `domain/order.rs` 被 Order 域内 25 个文件高频引用 + 1 个外部文件引用（$H_{\text{norm}} \approx 0.23$），以及 `models/user.rs` 写入 `table:users` 且被 4 域读取（触发护栏 1），断言**误剥离率为 0%**；
  - 真实工具识别测试：`utils/logger.rs` 被 4 个域均匀引用（$H_{\text{norm}} \approx 1.0$、高 Authority / 低 Hub），断言精确落入 `Infra`；
  - 纯 DTO 契约识别测试：`contracts/order_dto.ts` 被 4 域以 `EdgeScope::TypeOnly` 导入，断言落入 `SharedContract`。

---

### Batch 2C：边界角色、错位异味、无损回写与宿主/MCP/WASM 协议

#### Step 6：四类边界角色分类、错位异味度量与图 1 事实源对齐

- **新建 / 改动文件**：
  - 新建 `crates/karta-core/src/view/domain_engine/roles.rs`
  - 新建 `crates/karta-core/src/view/domain_engine/metrics.rs`
  - 改动 [crates/karta-core/src/audit.rs](../crates/karta-core/src/audit.rs)（复核并补充领域错位/异味统计接口，保持既有 `verify` 精度审计完全不受干扰）
  - 改动 [crates/karta-core/src/view/arch.rs](../crates/karta-core/src/view/arch.rs)（`HierarchyTreeMode::LogicalDomain` 消费 `domain_engine` 共享结果）
  - 改动 [crates/karta-core/src/view/reflexion.rs](../crates/karta-core/src/view/reflexion.rs)（接入 `::api` 封装违例校验）
- **核心算法规格**：
  1. **四类边界角色（`DomainBoundaryRole`，`roles.rs`）**：
     - 对归入业务域（非底座 dock）的每个文件，结合图节点与跨边界边判定：
       - **`Entrypoint`**：挂载 `ApiEndpoint`（`HandledBy`）或 `EventChannel`（`SubscribesEvent`）或 `main`/CLI 入口函数，且域外无其他代码文件直接 `Imports`/`Calls` 它；
       - **`ExportedApi`**：满足以下任一条件：① 存在**生产作用域跨域扇入 $> 0$** 且具备显式公开门面可见性（命中 `exported_api_globs`、Rust `lib.rs` / `pub use` 重导出入口、TS/JS 域根 `index.ts` barrel、Go 非 `internal/` 包、Python `__init__.py`、C++ `include/` 头文件、OpenAPI/Proto 定义方）；② 在 `karta.arch.toml` v2 中显式声明为 `exported_api_globs`；
       - **`DataAccess`**：文件内含 `ReadsTable` / `WritesTable`、ORM/Schema 节点、下游 `CallsEndpoint`（对外 HTTP/RPC 客户端）或 `PublishesEvent`；
       - **`Internal`**：默认域内私有业务逻辑（跨域扇入 $= 0$ 或明确位于语言级私有边界内如 Go `internal/`、`*.internal.*`、Rust 私有子模块）。
     - **主角色落位优先级 + 次标签与违例检出**：
       - 主角色优先级：`Entrypoint` > `ExportedApi` > `DataAccess` > `Internal`；
       - **`MixedDirectDbAccess`（胖控制器告警）**：若 `Entrypoint` 文件同时触发 `DataAccess`（例如 Controller/Handler 直接执行 `WritesTable` 跳过业务服务层），保留其 `Entrypoint` 主位并附带次标签 `MixedDirectDbAccess` 与具体表名行号；
       - **`EncapsulationLeak`（封装泄露高危告警）**：若文件按显式语言私有边界（Go `internal/`、Java `*.internal.*`、配置 `exclude` 导出之外、未通过配置域的 `exported_api_globs` 放行）应属 `Internal`，却存在域外生产代码直接 `Imports` / `Calls` / `References` 入边，直接打上 **`EncapsulationLeak`** 标记并携带精确跨越 `file:line` 证据！
     - **联动 `reflexion.rs`**：当源域 `allowed_dependencies` 配置了 `"target::api"`（如 `"order::api"`）时，所有指向 `order` 域但目标文件不属于 `ExportedApi`（未命中 `exported_api_globs` 且非公开门面）的跨界依赖，一律判定为 `ReflexionState::Divergent` 并标出封装违例 reason。
  2. **错位与异味度量体系（`metrics.rs`）**：
     - **全仓对齐度量**：构建「逻辑域 $C$ × 物理顶层组/包 $K$」列联表 $A_{ck}$：
       - **同质性 $h$**（$1 - H(C|K)/H(C)$，衡量物理目录有多纯粹）；
       - **完整性 $c$**（$1 - H(K|C)/H(K)$，衡量逻辑域是否被分散到多个目录）；
       - **V-measure**：$V = \frac{2hc}{h+c} \in [0, 1]$（越大物理-逻辑越一致）；
       - **Eaddy 关注点散射度 DoS** 与 **目录聚焦度 DoF**（加权条件熵归一化形式）、**目录纯度**。
     - **文件与域级异味**：
       - `CrossDomainTangled`：归属熵 $H \ge 0.70$ 且 `margin < 0.15` 且非底座桶；
       - `TestOnlyDead`：无生产作用域入边、仅被 `EdgeScope::Test` 引用、且非 `Entrypoint` 与非 `ExportedApi`；
       - `GodDomain`（文件占比 $> 35\%$ 且内部割裂）与 `AnemicDomain`（文件数 $\le 2$ 或 TurboMQ 内聚因子 $CF_i < 0.20$）；
       - 域级 **Robert Martin $I = C_e / (C_a + C_e)$** 与不稳定依赖告警（$I_{\text{src}} < I_{\text{dst}} - 0.15$）。
  3. **图 1 共享事实源对齐（`arch.rs`）**：
     - 升级 [arch.rs](../crates/karta-core/src/view/arch.rs) 的 `logical_domains()`（当 `tree_mode == HierarchyTreeMode::LogicalDomain`）：若宿主提供已加载的 `ArchSpec`（v2）则结合配置+引擎推导，无配置时直接跑 `domain_engine::compute_domains(graph, &options)`；把文件精确挂入 `domain:<id>`、`dock:shared_kernel`、`dock:shared_contract`、`dock:infra`、`dock:unassigned`，并同步更新 `contributing_view` 的反向解析。
- **单测 / 验收点**：
  - 6 语言角色识别单测：Rust `pub use` 门面 + `routes.rs`、Go `internal/` 泄露、TS `index.ts` barrel、Java `*.internal.*`、Python `__init__.py`、C++ `include/`；
  - 胖控制器与封装泄露精确告警定位测试；
  - V-measure 数学对照测试：验证垂直业务切片（$V = 1.0$）、经典技术分层（$V \approx 0$）与漂移单体（目录纯度 $0.75$ 时 $V \approx 0.43$）数值变化趋势；
  - 图 1 与图 2 一致性测试：同一个仓在 `architecture_view(LogicalDomain)` 下的域文件集与 `domain_governance_view` 100% 一致。

---

#### Step 7：MDL Glob 归并压缩、`toml_edit` 无损编辑、双视角 Treemap 与 Alluvial 投影

- **新建 / 改动文件**：
  - 新建 `crates/karta-core/src/view/domain_engine/mdl.rs`
  - 新建 `crates/karta-core/src/view/alignment.rs`
  - 改动 [crates/karta-core/src/view/treemap.rs](../crates/karta-core/src/view/treemap.rs)
  - 改动 [crates/karta-core/src/view/arch_toml.rs](../crates/karta-core/src/view/arch_toml.rs) & [Cargo.toml](../Cargo.toml) & [crates/karta-core/Cargo.toml](../crates/karta-core/Cargo.toml)（在 `[features] fs` 下可选依赖 `toml_edit`）
  - 改动 [crates/karta-core/src/view/reflexion.rs](../crates/karta-core/src/view/reflexion.rs)（`arch_init_draft` 升级生成 v2 草案）
  - 同步修订 [AGENTS.md](../AGENTS.md) §3 与 [docs/design.md](design.md) §4 & 附录依赖表
- **核心设计规格**：
  1. **MDL Glob 归并压缩（`mdl.rs`，纯 Rust、`wasm32` 兼容）**：
     - 输入为期望的文件 → 域（或 `SharedKernel`/`Infra`）完整分配表；
     - 自底向上遍历目录前缀：若某非空目录下已分配给域 $d$ 的文件数占比 $\ge 85\%$（且至少 2 个文件），将该目录折叠为 `include_globs = ["<dir>/**"]`，例外少数文件放入该域 `exclude_globs` 并写入目标域的 `pinned_files`；对技术分层混合目录（单域占比 $< 85\%$），尝试前缀模式提取（如 `*_order.*`）或保留紧凑排序的 `pinned_files`；
     - 产出纯数据 `ArchPatchPlan`（新增/修改的 `[domains.<id>]` 的 `include_globs`、`exclude_globs`、`pinned_files`、`locked`、`kind` 等）。
  2. **`toml_edit` 无损编辑与 SHA-256 `If-Match`（`arch_toml.rs`，仅 `#[cfg(feature = "fs")]`）**：
     - 在根 `Cargo.toml` 加入 `toml_edit = { version = "0.22", default-features = false, features = ["parse", "display"] }`（**执行验证时确认与 workspace MSRV 1.88 兼容的准确版本号，如 0.22.x**，并在 `docs/design.md` 依赖表登记 MIT/Apache-2.0）；在 `karta-core/Cargo.toml` 设为 `optional = true` 并挂到 `fs = ["dep:ignore", "dep:toml", "dep:toml_edit"]`。
     - 用约 60 行标准库实现纯 Rust `sha256_hex(bytes: &[u8]) -> String` 计算原文件弱/强 ETag。
     - `preview_arch_patch(current_toml: Option<&str>, patch: &ArchPatchPlan) -> Result<ArchDiffPreview>`：
       - 若文件存在，使用 `toml_edit::DocumentMut::from_str` 解析并只原地更新/插入涉及到的 `[domains.<id>]` 表项、数组项，**100% 保留未改动域、顶部与行内 `#` 注释、空行与原有键序**；
       - 生成紧凑双栏/Unified Diff 文本、原文本 SHA-256（空文件固定 `"new"` token）与更新后经 `parse_arch_spec` 验证合法的完整 TOML 文本；
     - `apply_arch_patch_atomic(spec_path: &Path, expected_sha256: &str, patch: &ArchPatchPlan) -> Result<ApplyArchResult>`：读取盘上现状比对 SHA-256，不一致返回冲突错误（供 Bridge 映射为 `412 Precondition Failed`）；验证新配置合法后原子写回（先写临时文件再替换）。
     - 升级 `arch_init_draft`：基于五信号域归属 + MDL 压缩直接生成可提交的 `karta.arch.toml` v2 草案，附带检测出的 `[[forbid]]` / `allowed_dependencies`。
  3. **双视角 Treemap（`treemap.rs`）**：
     - `TreemapMode`: `PhysicalDistribution`（视角 A：按物理目录嵌套、叶子携带 `domain_id`/`domain_label`/`confidence`/`entropy`/`churn_score`/`boundary_role` 供按域着色）与 `LogicalDomainHotspot`（视角 B：按逻辑业务域 + `SharedKernel`/`SharedContract`/`Infra` 嵌套、面积支持 LOC / 修订数、颜色支持置信度 / 归属熵 / 变更热点）。
  4. **物理-逻辑 Alluvial 投影（`alignment.rs`）**：
     - 输出 `DomainAlignmentView`：左列物理 `Package / TopDir`（按总文件/LOC 与跨度排序）、右列逻辑 `Domain / SharedKernel / SharedContract / Infra / Unassigned`、流带 `AlignmentRibbon { left_id, right_id, file_count, loc, is_misplaced, sample_files }`，以及全局汇总 `v_measure`, `homogeneity`, `completeness`, `mean_dos`, `mean_dof`, `directory_purity`。
- **文档同步（ADR-1）**：
  - 更新 `AGENTS.md §3` 对 `karta-viz-server` 的条款：“默认只读监听回环；仅在显式启动参数 `--allow-write` 下开放局部工作区 `karta.arch.toml` 的 `If-Match` 校验与 `toml_edit` 无损回写”；同步修订 `docs/design.md §4` 与附录依赖表。
- **单测 / 验收点**：
  - MDL 压缩单测：验证 9/10 文件同域目录自动折叠为 `include_globs` + 1 条 `exclude_globs` + 目标域 `pinned_files`；
  - `toml_edit` 保真测试：原 TOML 含多处中文注释、空行与自定义顺序，修改单个域后断言原注释与无关键序 100% 原样保留；并发模拟（修改原文件后再用旧 SHA-256 调用）返回冲突错误；
  - `arch_init_draft` 自举产出直接通过 `parse_arch_spec` v2 校验；
  - 双视角 Treemap 与 Alluvial 测试验证所有叶子文件总和守恒、无漏计。

---

#### Step 8：Bridge 安全回写 API、WASM Worker 投影与 MCP `query_domain_files`

- **改动文件**：
  - [crates/karta-viz-server/src/server.rs](../crates/karta-viz-server/src/server.rs) & [crates/karta-viz-server/src/lib.rs](../crates/karta-viz-server/src/lib.rs) & [crates/karta-viz-server/src/api.rs](../crates/karta-viz-server/src/api.rs)
  - [crates/karta-cli/src/main.rs](../crates/karta-cli/src/main.rs)（`Command::Viz` 新增 `#[arg(long)] allow_write: bool`）
  - [crates/karta-viz-web/src/lib.rs](../crates/karta-viz-web/src/lib.rs)
  - [crates/karta-mcp/src/tools/views.rs](../crates/karta-mcp/src/tools/views.rs) & [crates/karta-mcp/src/tools.rs](../crates/karta-mcp/src/tools.rs)
  - [docs/protocol.md](protocol.md)
- **接口契约与安全约束**：
  1. **`karta-viz-server` 改动**：
     - `server.rs` 抽取出请求头 `If-Match`（兼容去除首尾双引号与 `W/` 前缀）并传递给 `Bridge` 处理函数（只允许 `GET`/`POST`/`PUT` 对应明确路由）。
     - `Bridge` 新增 `allow_write: bool`（默认 `false`；新增 `Bridge::with_allow_write(self, allow: bool)`，CLI `karta viz --allow-write` 开启）。
     - 内部以轻量读写锁保护运行时配置状态（`spec` 写回成功后立即同步刷新内存 `ArchSpec` 供后续 `reflexion` / `domains` / `alignment` 请求即时生效）。
     - **新增只读视图端点**：
       - `GET /api/view/domains`：返回 `DomainGovernanceView`（域清单、每域四角色分组文件、底座 Dock、边界告警、`audit_queue` 低置信/冲突候选队列、全局 V-measure / DoS / DoF，以及可选与当前 `karta.arch.toml` 的四态反射叠加）；
       - `GET /api/view/alignment`：返回 `DomainAlignmentView`；
       - `GET /api/view/treemap`：支持 `?mode=physical|logical`；
       - `GET /api/arch/spec`：返回当前工作区 `karta.arch.toml` 原文、解析后的 v2 `ArchSpec` JSON、`sha256` ETag 与 `writable: bool`（告知前端写回是否解锁）；
     - **新增预览与受控写回端点**：
       - `POST /api/arch/spec/preview-diff`（**只读也可用**，不改盘）：接收人工改派决策列表（支持先经 MDL 压缩），返回 Unified Diff、`next_toml`、`sha256`；
       - `PUT /api/arch/spec`：
         - `!self.allow_write` → `403 Forbidden`（明确提示启动命令需加 `--allow-write`）；
         - 检查 `If-Match` 头缺失 → `428 Precondition Required`；SHA-256 不匹配 → `412 Precondition Failed`；
         - 固定目标路径 `<canonical_root>/karta.arch.toml` 并校验无符号链接逃逸，执行 `apply_arch_patch_atomic`，写入前自动校验新配置无语法与结构错误（非法返回 `400`），成功返回 `{ sha256, bytes, spec }`（`200 OK`）。
  2. **`karta-viz-web` WASM 扩展**：
     - **零 `toml` / `toml_edit` 依赖**：新增 `domains(spec_json, options_json)`、`alignment(spec_json, options_json)`、`treemap(options_json)` 升级（支持可选 `spec_json`）、`preview_mdl_patch(spec_json, assignments_json)`（纯数据结构输出压缩后的 `ArchPatchPlan` JSON；最终 TOML 文本差异渲染由前端 TS `archSpec.ts` 完成，避免把 `toml_edit` 编进 WASM）。
     - 确保 `graph.worker.ts` 代理并缓存 `DomainGovernanceView` 与 `DomainAlignmentView`，在 ACL 局部改派时直接向 Worker 发送 `recomputeDomainIncremental` 避免阻塞 UI 主线程。
  3. **`karta-mcp` 协议升级（同步 `docs/protocol.md`）**：
     - **新增 `query_domain_files`** 工具：入参 `{ domain?: string, include_roles?: bool, include_shared?: bool, limit?: number }`。若传 `domain` 返回该业务域的全部文件列表、四边界角色分类（`Entrypoint` / `ExportedApi` / `DataAccess` / `Internal`）、置信度、Provenance 摘要、封装泄露与推荐读入口；未传 `domain` 返回全部域摘要、V-measure 与底座文件数（严格预算化控制 Token）。
     - **升级 `query_architecture_check`**：基于 v2 `ArchSpec` 与新引擎输出四态校验、低置信错位文件提示与 `EncapsulationLeak` 违规详情。
- **单测 / 验收点**：
  - `karta-viz-server` 集成测试：`allow_write = false` 下 `PUT /api/arch/spec` 返回 `403`；`allow_write = true` 下缺 `If-Match` 返回 `428`、错误 ETag 返回 `412`、正确 ETag 原子写入保留原注释并返回 `200` 且立即反映到下一次 `GET /api/view/domains`；
  - `karta-viz-web` WASM 编译检查（`--target wasm32-unknown-unknown --no-default-features`）零错误且单测覆盖无 `CochangeSnapshot` 时的降级；
  - `karta-mcp` 工具单测验证 `query_domain_files` 结构、排序确定性与预算截断。

---

### Batch 2D：前端三形态工作台、审计回写闭环与消融终验收

#### Step 9：前端 `archSpec.ts` v2 与 `domains` 三形态协同工作台

- **新建 / 改动文件**：
  - 改动 [web/src/state/archSpec.ts](../web/src/state/archSpec.ts) & [web/src/state/navCategories.ts](../web/src/state/navCategories.ts) & [web/src/state/recipe.ts](../web/src/state/recipe.ts)
  - 改动 [web/src/api/types.ts](../web/src/api/types.ts) & [web/src/api/client.ts](../web/src/api/client.ts) & [web/src/api/graphWorkerClient.ts](../web/src/api/graphWorkerClient.ts) & [web/src/workers/graph.worker.ts](../web/src/workers/graph.worker.ts)
  - 新建纯布局模块 `web/src/layout/domainPartitionLayout.ts` 与 `web/src/layout/alluvialLayout.ts`
  - 升级 [web/src/views/DomainView.tsx](../web/src/views/DomainView.tsx)（或整合重构 `domains` 默认形态）、[web/src/views/TreemapView.tsx](../web/src/views/TreemapView.tsx) & [web/src/views/treemapLayout.ts](../web/src/views/treemapLayout.ts)
  - 新建 `web/src/views/DomainAlignmentView.tsx`
- **前端设计与信息架构细节**：
  1. **工作台形态收敛（严格遵守 ADR-2 与 `navCategories.ts` 协议）**：
     - 在 `domains` 工作台顶层子视图保持清晰切换（默认首项为升级后的业务域边界主视图 `domain_governance` 或直接升级现有 `reflexion`/`domains` 主入口并合并：**默认显示四角色分区边界图 + 可一键叠加四态规则反射徽章与箭头**；支持切换 **Treemap（双视角）** 与 **Alluvial 对齐映射**；既有符号级 **领域类型模型（`domain`）** 保留为域内类型下钻模式/子形态，避免丢失原类图能力）。
  2. **`archSpec.ts` v2（离线零依赖 TS 解析与补丁生成）**：
     - 不保留 v1 兼容：仅解析 `version = 2`、`mode`、`[discovery]`、`[domains.<id>]` 与 `[[forbid]]`；
     - 离线 WASM 模式下提供纯 TS 生成 Diff 文本预览与「复制 / 下载 `karta.arch.toml` 补丁」功能（不写 `localStorage` 作为假落盘）。
  3. **形态 1：角色分区边界图（默认主视图，ELK Web Worker）**：
     - 单个/聚焦业务域内部使用 `elk.partitioning.activate: true`，按四列分区排布：`1=Entrypoint` → `2=ExportedApi` / `3=Internal` → `4=DataAccess`；**不启用 `considerModelOrder`** 规避 `elkjs 0.11.1` 嵌套崩溃；
     - 域底部渲染独立的 **`SharedKernel / SharedContract / Infra Dock`**（停靠区），避免高扇入公共底座连线贯穿业务层；
     - 文件卡片展示：边界角色角标、置信度进度条、来源微徽章（`explicit` / `anchor` / `multi` / `cochange` / `leiden`）、胖控制器次标签与 `EncapsulationLeak` 红框；
     - 顶栏开关可直接在域间边与卡片上叠加 `Convergent` / `Divergent` / `Absent` 四态架构规则校验结果。
  4. **形态 2：双视角 Treemap（`TreemapView.tsx`）**：
     - 工具栏一键切换：
       - **视角 A（Kuhn Distribution Map）**：外框按物理目录嵌套、内部文件块按逻辑域着色（同域统一分配高区分度确定性色板，目录内颜色碎片直观暴露分层错位）；
       - **视角 B（逻辑域热点图）**：外框按逻辑域 + Dock 嵌套，面积切替 `LOC` / `修订数`，着色切换 `置信度` / `归属熵` / `Git 变更热点` / `封装泄露`。
  5. **形态 3：物理-逻辑 Alluvial / Sankey 映射图（`DomainAlignmentView.tsx` + `alluvialLayout.ts`）**：
     - 纯 TS 5 轮双向重心法（Barycentric Heuristic）交叉最小化重排左右节点序列；
     - 左列物理 Crate / 顶层目录 ↔ 右列逻辑域 + `SharedKernel`/`SharedContract`/`Infra`/`Unassigned`，异常细支流带高亮提示并支持点击筛选错放文件；顶部状态栏常驻 `V-measure`、`Mean DoS`、`Mean DoF` 与目录纯度指标。
- **单测 / 验收点**：
  - `archSpec.test.ts`：覆盖 v2 TOML（含 `[domains.<id>]`、`anchors`、`allowed_dependencies`、`[[forbid]]`）与拒绝 v1 报错；
  - `domainPartitionLayout.test.ts`：**必须跑真实 ELK Worker/引擎布局断言**，验证同一域内 4 个 `partition` 列的水平坐标单调递增（`Entrypoint.x < ExportedApi.x`、`Internal.x < DataAccess.x`）、节点零重叠、且复合容器 `edgeCoords` 坐标正确无跨层错乱；
  - `alluvialLayout.test.ts`：验证节点总高度守恒、交叉最小化输出确定性且流带端口不重叠；
  - `boundary.test.ts`：确保主线程依然零直接导入 WASM 执行模块。

---

#### Step 10：审计队列回写闭环、L0→L6 消融回归与终验收

- **新建 / 改动文件**：
  - 新建 `web/src/components/DomainAuditQueue.tsx` 并集成至 [web/src/components/RightInspector.tsx](../web/src/components/RightInspector.tsx) & [web/src/App.tsx](../web/src/App.tsx)
  - 新建 `crates/karta-core/tests/domain_eval.rs`（可作为独立集成回归门禁）
- **交互闭环与评测规格**：
  1. **低置信 / 冲突审计队列（`DomainAuditQueue.tsx`）**：
     - 按优先级排序展示：`conflict == true` > `EncapsulationLeak` 违例 > `confidence < 0.70` 低置信文件 > `Unassigned` 未归属孤儿；
     - 选中条目后在检视器展示：**五信号逐项贡献条**（结构 / 锚点 / 词法 / 共变 / P0 规则）、关键 `file:line` 源码预览跳行、关联表/路由/共变短哈希；
     - 提供工作流动作：**确认当前归属（锁定为 P0）** / **改派至指定域** / **标为 `SharedKernel` 或 `Infra`**；
     - 支持批量暂存修订：先调用 Worker 局部 ACL Push 预览改动影响与新 V-measure，点击「预览并应用到 `karta.arch.toml`」调用 `POST /api/arch/spec/preview-diff`（WASM 模式走 `preview_mdl_patch` + `archSpec.ts`），弹出 Unified Diff 抽屉：
       - 若 Bridge `writable == true`（`--allow-write`）→ 带 `If-Match` 调用 `PUT /api/arch/spec`，成功写入后刷新全仓四态反射与域视图；
       - 若 `writable == false` 或 WASM 离线模式 → 明确提示以 `karta viz --allow-write` 启动可直写，同时提供一键复制 / 下载 `karta.arch.toml`（严禁任何静默覆盖）。
  2. **多语料消融回归与基准评测（`crates/karta-core/tests/domain_eval.rs`）**：
     - **纯 Rust 实现评测指标函数**：`mojofm`（含底座 & 剔除底座双口径）、`c2c_coverage(@33 / @50 / @66)`、`adjusted_rand_index (ARI)`、`v_measure`、`eaddy_dos_dof` 与 **`false_strip_rate`（高扇入核心业务实体误剥离率）**；
     - **内建三类确定性合成/自举基准夹具**（不依赖外网、不执行被测仓脚本）：
       1. *技术分层单体黄金对照夹具*（同一套 `order` / `inventory` / `payment` 业务按 `controllers/` + `services/` + `repositories/` + `models/` 混合分包，物理目录 $V \approx 0$，含共用 `logger`/`error` 工具与高频 `Order` 写表实体 + `OrderDto` 纯类型文件）；
       2. *多语言混合 + 封装泄露夹具*（Go `internal/` 泄露、TS `index.ts` barrel 导出与 `import type`、Rust `pub use`、Python/Java ORM 实体、构造好的去噪 Git 共变快照）；
       3. *Karta 本仓自举*（以迁移后的 `karta.arch.toml` v2 15 个单元作为参照基准）。
     - **L0 → L6 逐层消融矩阵断言**（见 §5）：硬性断言加入 `SharedKernel` 护栏（L1）、业务锚点 PPR（L2）、Leiden CPM（L3）、ZBR 词法（L4）、去噪共变（L5）后每阶段综合指标不回退且显著超越仅目录/原始计数基线 L0，且 **高扇入核心业务实体误剥离率必须为 `0.0%`**。

---

## 5. Phase 2 性能预算与消融基准矩阵

### 5.1 资源与计算延迟预算（文件级归属管线）

| 仓库规模 | 核心内存占用上限 | Native CLI 计算耗时 | 浏览器 WASM Worker 全量计算 | 交互期局部 ACL Push 改派 |
|---|---|---|---|---|
| **1,000 文件** | $\le 2\text{ MB}$ | $< 40\text{ ms}$ | $< 100\text{ ms}$ | $< 10\text{ ms}$ |
| **10,000 文件** | $\le 15\text{ MB}$ | $< 500\text{ ms}$ | $< 1,000\text{ ms}$ | $< 50\text{ ms}$ |
| **50,000 文件** | $\le 45\text{ MB}$ | $< 2.5\text{ s}$ | 建议加载 CLI 快照 / $< 4\text{ s}$ | $< 100\text{ ms}$ |

> 保障机制：1) `FileGraph` 双 CSR 零指针邻接；2) PPR 稀疏每文件 **Top-4 候选域**剪枝；3) 词法构建基于倒排词桶 + 余弦 $\ge 0.25$ Top-8；4) 共变快照每文件限 Top-12；5) `graph.worker.ts` 异步代理彻底隔离主线程 UI。

### 5.2 L0 → L6 消融回归矩阵（`crates/karta-core/tests/domain_eval.rs`）

| 消融档位 | 启用信号与机制 | `domain_eval` 必须通过的定量回归门槛 |
|---|---|---|
| **L0（现状基线）** | 目录前缀 + 原始计数无护栏聚类 | 记录基线得分：预期在技术分层夹具中 V-measure / c2c@50 明显失真 |
| **L1（+ 底座护栏）** | 生产作用域过滤 + SArF Dedication + 三条件/三护栏 | **高扇入核心实体误剥离率 $= 0\%$**；`logger`/`utils` 召回为 `Infra`，DTO 归入 `SharedContract` |
| **L2（+ 业务锚点 PPR）** | DB 写表 / 路由 / Proto / 事件发布锚点 + 阻尼 PPR | 技术分层夹具 `MoJoFM` 与 `ARI` 较 L0 实现决定性跃升（$\ge 0.85$） |
| **L3（+ Leiden CPM）** | 无锚点区域确定性 Leiden（CPM） | 彻底消除断连社区；在本仓无锚点库（`karta-core`/`karta-treesitter`）准确聚拢 |
| **L4（+ ZBR 词法）** | 剔除技术分层停用词的 ZBR Top-8 稀疏 TF-IDF | 无静态直连的接口解耦文件 `c2c@66` 进一步提升，且不生成任何假依赖边 |
| **L5（+ 去噪共变）** | 六级去噪 `CochangeSnapshot`（Native & 快照；无快照降级） | 跨语言隐式共变召回提升；移除快照后平滑重配权重无崩溃、结果稳定 |
| **L6（+ 人机回写闭环）** | 锁定 5%–10% 低置信/边界样本 → MDL 压缩 → `toml_edit` 回写 | 回写 TOML 100% 保留原有注释与键序，重算后 `margin` 与一致度单调提升 |

---

## 6. Phase 2 终验收清单（Definition of Done）

所有改动合并前必须在本仓根目录逐项通过以下命令并录得全绿输出：

```powershell
# 1. Rust 工作区四项硬门禁
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p karta-core --test domain_eval

# 2. WASM 零 I/O / 零 TOML 依赖隔离门禁
cargo check -p karta-viz-web --target wasm32-unknown-unknown --no-default-features

# 3. 前端与 Worker / ELK 几何门禁
pnpm --dir web run typecheck
pnpm --dir web test
pnpm --dir web run build:wasm
pnpm --dir web run build

# 4. 本仓自举与 v2 规则门禁（临时图不污染工作区 `.karta`；路径可按平台替换）
$out = Join-Path $env:TEMP 'phase2_check.json'
cargo run -p karta-cli -- index . --full --out $out
cargo run -p karta-cli -- verify --graph $out
cargo run -p karta-cli -- arch check --graph $out
cargo run -p karta-cli -- export --graph $out --sync docs/design.md --check
```
