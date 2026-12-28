# 轻层级领域模型与 Alluvial 错放判定设计文档

> 本文档给出 **karta** 在多 crate 架构（`karta-model` → `karta-index` → `karta-analysis` → `karta-view`）下，关于逻辑域层级与物理—逻辑对齐的长期稳定设计方案，解决以下两类问题：
> 1. **领域配置与缩放层级**：`karta.arch.toml` v2 扁平模型带来的物理—逻辑粒度错位与规则膨胀；
> 2. **Alluvial 对齐视图误报**：单容器多子域时整片标红与根目录混放连坐。
>
> **边界说明**：物理/代码级门面封装（`via_facade` 链接期事实、`ArchView` 门面收拢与 Hover 双向穿透高亮）属于正交的独立优化，已拆分至 [facade-routing-and-hover-spec.md](facade-routing-and-hover-spec.md)。
>
> 相关文档：[domain-view-unification-spec.md](domain-view-unification-spec.md)、[workbench-layout-spec.md](workbench-layout-spec.md)、[cleanup-and-refactor-tasks.md](cleanup-and-refactor-tasks.md)、[facade-routing-and-hover-spec.md](facade-routing-and-hover-spec.md)。

---

## 一、背景与根因分析

### 1.1 物理—逻辑 Alluvial 视图误报标红

对照重构前的 `crates/karta-view/src/domain/alignment.rs` 与 `karta.arch.toml`，`web` 整片标红来自三个叠加缺陷：

1. **全局视角跳过多子域容器豁免**：`physical_group()` 在 `scope = None` 分支将 `container_path` 置为 `None`，且 `scoped_directories` 仅收集 `DomainAlignmentNodeKind::Directory`（不含 `TopDir` 与 `Package`）。结果在全局视图中，`top_dir:web` 直接退回单主域判定——只有文件数最多的一条流带正常，其余流带全被标为 `is_misplaced = true`。
2. **单层 `child_domains` 无法覆盖多层嵌套**：旧豁免只按直接子目录分桶。一旦进入 `web` 或 `web/src`，其直接子目录 `web/src` 与 `web/src/views` 下仍然各自包含多个子域，依然触发 `domains.len() > 1`。
3. **容器级布尔判定产生连坐传染**：`karta.arch.toml` 中 `web/` 根目录同时包含 `web/package.json`、`web/tsconfig.json`（归 `web`）和 `web/vite.config.ts`、`web/vite.mcp.config.ts`（命中 `tooling` 的 `web/*.ts`）。容器级一票否决会把根目录配置混放传染给底下全部纯净子目录。

### 1.2 扁平 `karta.arch.toml` 的长期瓶颈

改造前仓库的 `karta.arch.toml` 包含 **30 个扁平域** 与 **68 条 `[[forbid]]` 规则**：

- 物理树天然分层（包 → 目录 → 文件），但逻辑域处于同一平面（如 `crates/karta-view` 与 `web/src/views/dsm` 并列），导致全局视图粒度失配；
- 仅围绕 6 个语言解析器（`rust` / `js` / `python` / `go` / `java` / `cpp`）就存在 **48 条** 高度重复的 `[[forbid]]` 规则（两两互禁 `6 × 5 = 30` 条 + 禁 `artifacts` 6 条 + `viz_web` 禁解析器 6 条 + `treesitter` 禁解析器 6 条）；
- 随着业务模块增长，扁平配置与视图难以按大域收敛。

---

## 二、设计目标与边界（避免过度设计）

| 维度 | 纳入稳定骨架 | 明确不做 |
|---|---|---|
| **配置结构** | 保留扁平 `[domains.<id>]` 表，仅增加可选字段 `parent: Option<String>`，维持 `version = 2` 向后兼容 | 不改为嵌套表名 `[domains.web.arch]`（避免调整层级时改变 ID，连带破坏基线、URL 与 diff） |
| **封装边界** | 复用既有 `exported_api_globs` + `::api` 作为唯一逻辑封装边界 | 不新增 `visibility = "public" \| "internal"`（避免与 `exported_api_globs` 形成两套重叠语义） |
| **规则继承** | 规则支持**目标/来源子树展开**，消除重复 `[[forbid]]` 与多目标授权 | 不做 `allowed_dependencies` 隐式向下继承（避免长期演进后难以排查权限来源） |
| **层级维度** | 单一包含树（实践建议 2 层，最多 3 层） | 不引入多维标签矩阵（`tags` / `scope:*`）或独立 `[groups.*]` 表 |
| **底层事实** | 归属、反射边、PPR 传播与违规基线继续保持叶子 `domain_id` 扁平存储 | 不改造 `ArchBaseline`、`PprState` 或自动聚类/MDL 压缩算法为树结构 |
| **正交解耦** | 逻辑域层级（`DomainTree`）与物理/代码门面收拢分离演进 | 不在 Alluvial 或 `DomainGovernanceView` 中耦合链接期 `via_facade` 收拢逻辑 |

---

## 三、轻层级领域模型（`parent` + `DomainTree`）

### 3.1 配置模型增量（`karta.arch.toml`）

在 `crates/karta-view/src/domain/shared/arch_spec.rs` 的 `ArchDomain` 中仅新增一个可选字段：

```rust
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArchDomain {
    pub id: String,
    pub label: String,
    /// 可选父域 ID；缺省表示顶层域。不改表名，调整层级时 ID 保持稳定。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub kind: ArchDomainKind,
    pub locked: bool,
    // 其余字段（include_globs / exclude_globs / pinned_files /
    // exported_api_globs / anchors / allowed_dependencies）保持原样
}
```

#### 迁移示意（以本仓为例）

```toml
# 纯分组容器：不写 include_globs / pinned_files，仅用于规则聚合与视图折叠
[domains.core]
label = "核心图引擎"
kind = "closed"

[domains.model]
parent = "core"
label = "领域模型与纯数据契约"
kind = "closed"
locked = true
include_globs = ["crates/karta-model/**"]
exclude_globs = ["**/tests/**"]

[domains.index]
parent = "core"
include_globs = ["crates/karta-index/**"]
allowed_dependencies = ["model"]
# analysis / view 同理挂 parent = "core"

[domains.parsers]
label = "语言解析器"
kind = "closed"

[domains.rust]
parent = "parsers"
include_globs = ["crates/karta-rust/**"]
# 保留精准白名单：语言解析器禁止依赖 karta-view，不写粗粒度 "core"
allowed_dependencies = ["model", "index", "analysis", "treesitter"]
# js / python / go / java / cpp 同理

[domains.mcp]
include_globs = ["crates/karta-mcp/**"]
# 宿主原本即消费 core 四层，收敛为 "core" 完全等价
allowed_dependencies = ["core"]

# 混合容器：父域保留装配壳文件，子域细管各功能目录
[domains.web]
label = "React 工作台"
kind = "closed"
locked = true
include_globs = [
  "web/src/App.tsx",
  "web/src/main.tsx",
  "web/src/styles.css",
  "web/src/styles/**",
  "web/src/mcp/**",
  "web/package.json",
  "web/tsconfig.json",
]
allowed_dependencies = ["web_api", "web_state", "web_shell", "web_arch", "web_dsm", "web_explore", "web_domains"]

[domains.web_api]
parent = "web"
include_globs = ["web/src/api/**"]
exported_api_globs = ["web/src/api/**"]
allowed_dependencies = ["viz_server"]

[domains.web_arch]
parent = "web"
include_globs = ["web/src/views/arch/**"]
allowed_dependencies = ["web_state", "web_layout", "web_shell"]

# 48 条解析器相关重复 [[forbid]] 规则收敛为 4 条，再加 1 条 parsers → view 双保险（全仓 68 条 → 25 条）：
[[forbid]]
from = "parsers"
to = "parsers"
reason = "语言解析器平权，彼此不得相互依赖"

[[forbid]]
from = "parsers"
to = "artifacts"
reason = "语言解析器不得依赖制品提取层"

[[forbid]]
from = "parsers"
to = "view"
reason = "语言解析器只依赖 model/index/analysis/treesitter，不得依赖视图层 karta-view"

[[forbid]]
from = "viz_web"
to = "parsers"
reason = "karta-viz-web 只能依赖 karta-view:WASM 包体里不允许出现语言解析器"

[[forbid]]
from = "treesitter"
to = "parsers"
reason = "薄工具层不得知道任何语言、制品或宿主:它只依赖 karta-model 与 tree-sitter 本体"
```

**注意事项**：

- 对 `web` 这类“父域自身持有壳文件、且依赖子域”的混合容器，不要编写 `[[forbid]] from = "web", to = "web"`，否则会拦截壳文件到子域的合法依赖。视图域互不引用继续交给 `allowlist` 约束。
- 只有当来源域合法依赖目标容器的**全部子域**时（如 `mcp` / `viz_server` / `viz_web` / `cli` 依赖 `core`），才应写父容器目标；部分依赖（如语言解析器只依赖 `model`/`index`/`analysis`、不依赖 `view`）应保持精准子域列表，避免静默放宽架构红线。

### 3.2 `ArchSpec::validate()` 与 `warnings()` 规则

**硬错误（阻断加载）**：

1. `parent` 指向不存在的域 ID，或 `parent == Some(id)`（自指向）；
2. `parent` 链存在环（使用 visited 集合逐域上溯检测）；
3. 空域校验放宽为：`include_globs.is_empty() && pinned_files.is_empty() && kind != ArchDomainKind::Open && !tree.has_children(&domain.id)` 才报错，使纯分组容器合法。

**非阻断提醒（`warnings()`）**：

1. 任意域层级深度超过 3 层时提醒“建议保持 2–3 层以维持视图可读性”；
2. 纯分组容器（无 `include_globs`、无 `pinned_files` 且有子节点）声明了 `allowed_dependencies` 时提醒“授权不会自动被子域继承”。

### 3.3 唯一真源：`DomainTree`

在 `crates/karta-view/src/domain/shared/arch_spec.rs` 中新增纯内存索引结构 `DomainTree<'a>`（按需从 `&[ArchDomain]` 构造，不落盘、不序列化）：

```rust
pub struct DomainTree<'a> {
    by_id: BTreeMap<&'a str, &'a ArchDomain>,
    children: BTreeMap<&'a str, Vec<&'a str>>,
}

impl<'a> DomainTree<'a> {
    pub fn build(domains: &'a [ArchDomain]) -> Self;
    pub fn get(&self, id: &str) -> Option<&'a ArchDomain>;
    pub fn parent(&self, id: &str) -> Option<&'a str>;
    pub fn depth(&self, id: &str) -> usize;
    pub fn has_children(&self, id: &str) -> bool;
    pub fn root_of<'b>(&'b self, id: &'b str) -> &'b str;
    /// 判断 `id` 是否位于 `ancestor` 子树内（含自身）。
    pub fn in_subtree(&self, id: &str, ancestor: &str) -> bool;
    /// 判断两域是否处于同一祖孙链（用于区分“子域细化”与“跨域重叠”）。
    pub fn is_same_lineage(&self, a: &str, b: &str) -> bool;
    /// 按“叶子域 → 沿 parent 链上溯至 target”顺序校验显式导出 API 门面。
    pub fn api_surface_result(&self, leaf_id: &str, target_ancestor: &str, file: &str) -> ApiSurfaceCheck;
}

pub enum ApiSurfaceCheck {
    /// 链上存在显式 `exported_api_globs` 且命中目标文件。
    Matched,
    /// 链上存在显式 `exported_api_globs` 但未命中（拒绝访问）。
    Rejected,
    /// 链上皆未显式配置 `exported_api_globs`（允许回退语言级门面约定）。
    Unconfigured,
}
```

### 3.4 四条长期不变纪律

1. **文件归属（单叶子互斥）**
   - 优先级固定为：**全局精确 `pinned_files` > 最深 `locked` 命中 > 最深 `matches` 命中 > 声明顺序**。
   - `engine.rs` 的全量种子锁定与 `incremental.rs` 的 `locked_domain()` 必须共同复用 `spec.domain_of()`，确保全量管线、增量 ACL 改派与 `reflexion_view()` 的归属结论完全一致。
   - `reflexion_view()` 的重叠警告仅对不同分支发出（`!tree.is_same_lineage(a, b)`）；父域覆盖 `web/**`、子域细化 `web/src/views/arch/**` 视为合法细化，不再报重叠警告。

2. **规则匹配（目标/来源展开，禁止优先）**
   - `[[forbid]]`：`(rule.from == "*" || tree.in_subtree(&src, &rule.from)) && (rule.to == "*" || tree.in_subtree(&dst, &rule.to))`；保留既有 `if src == dst { continue; }`，因此 `from = "parsers", to = "parsers"` 自然表达“解析器子域间禁止互引”。
   - `allowed_dependencies`：仅对声明它的来源域自身生效（不做隐式向下继承）；目标端按 `tree.in_subtree(&dst, dependency.target_domain())` 判定。
   - `Absent` 判定：`explicit_rules()` 生成的每条规则 `rule` 在图上存在任意一条真实边满足 `edge.src == rule.from && tree.in_subtree(&edge.dst, &rule.to)` 且关系匹配时，即视为已落地，避免 `mcp → core` 这类指向纯容器的规则被永久误报为 `Absent`。
   - `crates/karta-view/src/governance/reflexion.rs` 中的 `pair_allowed()`、`suggested_bridges()` 与 `check_proposed_dependency()` 统一调用 `DomainTree`，消除两套规则引擎分叉。

3. **封装边界（复用 `::api` 与 `exported_api_globs`）**
   - `allows_file_dependency()` / `reflexion_view()` 遇到 `target::api` 时，调用 `tree.api_surface_result(dst_leaf_id, target, target_file)`：
     - 优先使用文件所属叶子域自身的 `exported_api_globs`；
     - 叶子域未配置时沿 `parent` 链向上查找至 `target`（含 `target`）为止；
     - 若整条链皆返回 `Unconfigured`，再回退 `is_public_facade(target_file)` 语言约定。
   - `crates/karta-view/src/domain/domain_engine/roles.rs` 计算 `configured_export` 与 `explicit_facade_boundary` 时复用同一上溯语义，保证 `ExportedApi` 角色、`encapsulation_leak` 与 `::api` 反射校验口径一致。

4. **底层事实保持扁平与纯容器展示契约**
   - `DomainFile.domain_id`、`DomainGovernanceEdge`、`ReflexionEdge`、`BaselineEntry`（`.karta/arch-baseline.json`）继续使用叶子 `domain_id`；`crates/karta-view/src/governance/arch_baseline.rs` 无需修改。
   - 后端 `DomainGovernanceView.domains` 保留显式纯分组容器（0 文件、有子域）并透出 `parent: Option<String>`，供 `alignment.rs` 构建父链映射和读取父域展示名，无需修改 `domain_alignment_view_scoped(governance, scope)` 签名。
   - 前端展示与交互层通过 `displayableDomains()` 过滤掉 `file_count === 0 && hasChildren` 的纯分组容器，使 `DomainGovernanceView` 画布、`DomainOutline` 左栏大纲与 `DomainAuditQueue` 人工改派下拉框均不出现空壳节点。

### 3.5 前端解析与补丁兼容性

- `web/src/api/types.ts`：`DomainGovernanceDomain` 增加可选 `parent?: string | null`。
- `web/src/api/archSpec.ts`：
  - `ArchDomainJson` 增加可选 `parent?: string`；
  - `applyDomain()` 支持解析 `parent` 字段；
  - `validateSpec()` 同步校验 `parent` 存在、非自指向、无环；
  - `stringifyArchSpec()` 在存在 `parent` 时输出对应行；
  - `ArchPatchPlan` / `arch_toml.rs` 的 `preview_arch_patch()` 暂不自动猜测或改写 `parent`，并保持 `domain_declaration_order()` 原样工作（扁平 `[domains.<id>]` 表头扫描不受影响）。

---

## 四、Alluvial 物理—逻辑对齐与错放判定

### 4.1 为什么对齐判定改为三类互斥语义（取代旧的 `parent_dir` 纯度）

`DomainTree` 解决右列的展示粒度；但“同一物理目录里谁的文件数少”不能证明一个文件放错了：

1. **下钻层必然出现 1:N**：全局层（`scope = None`）右列折叠为 L1；下钻到 `scope = "web/src"` 时右列展开为 `web_arch`、`web_dsm`、`web_contracts` 等叶子域，展示粒度不应成为归属事实。
2. **纯入口门面会被扇入剥离成少数派**：`crates/market/src/lib.rs` 只有 `mod`/`pub use`，跨 crate 扇入高，但它不是共享内核，只是 market 的同包门面；把它标红是错误的。
3. **共享内核热点不是错放**：`fin-types/src/{date,symbol}.rs` 被多个业务域反复引用，它们是中性共享底座，应该以“共享 N 文件”透明展示而不是计入错放率。
4. **真错放需要依赖证据**：只有文件被分到异域 L，且它与同包实现几乎没有内聚、跨包业务耦合又高度集中在 L，才说明它实际只属于 L。共享底座/契约/基础设施的耦合是中性依赖，不能当作“依赖另一个业务域”。

### 4.2 投影与判定算法（`crates/karta-view/src/domain/alignment.rs`）

1. **构建 `parent_map`**：从 `governance.domains` 收集 `id -> parent`（仅当 `parent` 指向 `governance.domains` 中已存在节点且无环时生效），提供 `root_of(domain_id)`；Dock ID（`shared_kernel` / `shared_contract` / `infra` / `unassigned`）以及无 `parent` 的域映射为自身。
2. **确定当前视角右列域 `projected_domain(file)`**：
   - `scope = None`（全局）：`projected_domain = root_of(&file.domain_id)`；
   - `scope = Some(_)`（下钻）：`projected_domain = file.domain_id`；
   - 下钻只裁剪当前展示，物理包 `group_of(file)` 与分类都基于完整治理数据。
3. **三类逐文件互斥判定**（优先级：门面 → 共享热点 → 真错放 → 正常）：
   - **同包纯门面**：领域引擎 `FacadeIndex` 标记 `DomainFile.is_pure_facade`；必须是标准入口文件名、没有独立符号定义（允许 `Module`）、生产/TypeOnly 的 `imports`/`references` 非空且全部指向同一物理包；`manifest_dep` 不算转发。护栏在初判后把纯门面恢复到转发实现的统一归属（同域随域、同 Dock 同坞，混合/无目标/锁定保持原判）。对齐视图只按事实标记计数 `facade_file_count`，不单独变色、不计错放。
   - **共享内核热点**：非门面、`projected_domain = "shared_kernel"`，且来自**其他物理包**的外部入边源文件归属覆盖至少 3 个不同业务域（排除 Dock）。计入 `shared_hotspot_file_count`，视图用 `--sem-external` 中性灰，不计错放。
   - **真错放**：非门面、归属业务域 L（非 Dock），L 不是该物理包主域（同名业务域优先，否则包内非门面业务文件多数，并列按域 ID 字典序）；由 `file_edges.ref_count` 构造文件与同包其他文件的内部耦合 `internal`，以及与其他物理包业务域文件的入/出耦合分桶 `external`（Dock 文件不计入）。要求 `internal + Σexternal > 0`、`2 * internal < internal + Σexternal`（内聚 < 50%）、`external[L] * 100 >= Σexternal * 70`（集中 ≥ 70%）才成立。计入 `misplaced_file_count` 并令 `is_misplaced = true`。
4. **流带级聚合、样本排序与比例口径**：
   - `AlignmentRibbon`：`misplaced_file_count`、`facade_file_count`、`shared_hotspot_file_count`（均 `#[serde(default)]`）；视图顶层另有 `facade_file_count`、`shared_hotspot_file_count` 总数。
   - `is_misplaced = misplaced_file_count > 0`；
   - `sample_files`（最多 5 个）按真错放 → 共享热点 → 同包门面 → 正常的顺序填充；
   - 前端 `alluvialLayout.ts` 的 `misplacedRatio` 只按真错放 `misplaced_file_count` 精确计算（`loc` 口径按 `value * (misplacedFileCount / ribbon.file_count)` 折算）；共享热点与门面绝不进入分子。顶栏单独显示“共享 N 文件”。
5. **指标口径与缓存复用**：
   - `v_measure` / `homogeneity` / `completeness` / `mean_dos` / `mean_dof` 在当前 `scope` 的 `(projected_domain, left_group_id)` 列联表上复用 `v_measure_from_contingency()`；
   - `karta-viz-server` 的 `Bridge` 通过 `IncrementalDomainCache` 在 `/api/view/domains` 与 `/api/view/alignment` 间复用领域发现投影，切换 `scope` 仅重算轻量 Alluvial 分组。

---

## 五、代码改动落点总表

| 阶段 | 文件路径 | 改动摘要 |
|---|---|---|
| PR 1 | `crates/karta-view/src/domain/alignment.rs` | 移除 `scoped_directories` 与单层 `child_domains`；现行版本改为按“纯门面 / 共享热点 / 真错放”三类逐文件判定，`misplaced_file_count` 只计真错放，并输出 `facade_file_count`、`shared_hotspot_file_count` 与排序后的样本 |
| PR 1 | `crates/karta-viz-server/src/{api,bridge}.rs`、`crates/karta-viz-web/src/lib.rs` | `alignment` 透传可选 `scope`；Bridge 复用 `IncrementalDomainCache` 加速下钻 |
| PR 1 | `web/src/api/{types,client}.ts`、`web/src/layout/alluvialLayout.ts`、`web/src/views/domains/DomainAlignmentView.tsx`、`web/src/shared/domainGovernanceShared.ts`、`web/src/components/shell/RightInspector.tsx` | 透传 `scope` 与 `misplaced_file_count`；`misplacedRatio` 与右栏口径对齐；支持单击检视、双击下钻与右栏「错放明细」标签复用 |
| PR 2 | `crates/karta-view/src/domain/shared/arch_spec.rs` | `ArchDomain` 增加 `parent: Option<String>`；实现 `DomainTree` 与 `ApiSurfaceCheck`；接入 `validate()` / `warnings()` / `domain_of()` / `allows_file_dependency()` / `reflexion_view()` |
| PR 2 | `crates/karta-view/src/domain/domain_engine/{engine,incremental,roles,types}.rs` | `DomainGovernanceDomain` 透出 `parent`；全量 `discover_state` 与增量 `locked_domain` 统一复用 `spec.domain_of()`；`roles.rs` 按 `parent` 链上溯查询导出门面 |
| PR 2 | `crates/karta-view/src/governance/reflexion.rs` | `pair_allowed()`、`suggested_bridges()`、`check_proposed_dependency()` 统一接入 `DomainTree` |
| PR 2 | `crates/karta-view/src/domain/alignment.rs` | 从 `governance.domains` 建父链映射；`scope = None` 按 `root_of` 折叠右列并将纯度比较口径切换为 `projected_domain` |
| PR 2 | `web/src/api/{archSpec,types}.ts`、`web/src/shared/domainGovernanceShared.ts`、`web/src/views/domains/{DomainGovernanceView,DomainOutline,DomainAuditQueue}.tsx` | 解析、校验、序列化可选 `parent`；`displayableDomains()` 过滤画布、大纲与改派下拉框中的纯分组空容器 |
| PR 2 | `karta.arch.toml`、`docs/protocol.md` | 收敛出 `core` / `parsers` / `web` 层级，68 条 `[[forbid]]` 压至 25 条，语言解析器保持精准四层白名单 + `parsers → view` 禁止 |
| 后续收敛 | `crates/karta-view/src/domain/domain_engine/{facade,guardrail,roles,types,engine}.rs`、`crates/karta-view/src/domain/alignment.rs`、`web/src/views/domains/DomainAlignmentView.tsx`、`web/src/shared/domainGovernanceShared.ts`、`web/src/layout/alluvialLayout.ts` | 新增 `FacadeIndex` 与 `DomainFile.is_pure_facade`；纯门面护栏后对齐；Alluvial 三类语义与中性共享展示，真错放才计入错放率 |
| **零改动** | `arch_baseline.rs`、`mdl.rs`、`ppr.rs`、`arch_toml.rs`（表头扫描） | 保持底层事实扁平，不修改 `GraphFile`（维持 `SCHEMA_VERSION = 3`） |

---

## 六、验收标准

### Alluvial 三类语义与下钻体验
- 同包纯入口门面（如 `market/src/lib.rs`）与物理包绑定，不计入 `misplaced_file_count`；非标准入口、跨包重导出、含独立定义或仅有 `manifest_dep` 的不算门面；
- 非门面 `shared_kernel` 文件来自 ≥3 个不同业务域的外部入边才计为共享热点，中性展示并单独汇总“共享 N 文件”；只有两个域引用时不算热点；
- 非门面异域文件只有在同包内聚 <50% 且跨包业务耦合 ≥70% 集中在逻辑归属域时才标红并计入错放率；使用共享底座不构成外部业务依赖；
- 真错放仍能精确检出并被 `sample_files` 优先列出；`error.rs`/`pool.rs` 这类正常同包实现不被误伤；
- 全局折叠与下钻作用域都不改变类别所依据的完整文件事实；无 `parent` 的扁平夹具与既有 `scope` 下钻用例全部通过。

### PR 2：轻层级领域模型（`parent` + `DomainTree`）与本仓配置收敛
- `validate()` 拦截不存在的 `parent`、自指向与 `parent` 环；纯分组容器允许无 `include_globs`；
- 归属优先级验证：全局 `pinned_files` > 最深 `locked` > 最深 `matches` > 声明序；`engine.rs`、`incremental.rs` 与 `reflexion_view()` 三方一致；
- 规则展开验证：`from = "parsers", to = "parsers"` 拦住互引、`from = "parsers", to = "view"` 与精准白名单拦住解析器依赖视图层、`mcp → core` 覆盖子域且不误报 `Absent`、`allowed_dependencies` 不隐式向下继承；
- `::api` 上溯验证：子域未配 `exported_api_globs` 时正确继承父域配置；子域显式配置时以子域为准；
- 前端展示层过滤 `core` / `parsers` 纯分组容器，画布、大纲与审计改派下拉均无空壳项；
- 本机工程门禁全绿：
  ```bash
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  cargo run -p karta-cli -- arch check --fail-on-unmapped
  pnpm --dir web typecheck && pnpm --dir web test && pnpm --dir web build
  ```
