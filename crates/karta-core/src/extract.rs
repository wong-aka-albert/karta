//! 解析器接口:语言识别、单文件抽取结果与注册表。
//!
//! 本文件包含:
//! - [`Language`] —按扩展名识别的语言;
//! - [`SourceFile`] —交给解析器的单文件输入;
//! - [`UnresolvedRef`] —解析器没能就地确定目标的引用(交给链接阶段);
//! - [`FileFragment`] —单文件产出的节点/边分片 + 未解析引用;
//! - [`Extractor`] —语言解析器 trait;
//! - [`ExtractorRegistry`] —语言 → 解析器的注册表;
//! - [`ArtifactFileKind`]/[`ArtifactExtractor`]/[`ArtifactRegistry`] —非 AST 制品
//!   (`.sql`/`.proto`/`.prisma`/OpenAPI JSON)的识别、抽取与源码补充扫描;
//! - 规范 ID 辅助函数 —端点(`endpoint:`)/表(`table:`)的跨语言身份协议与归一化。
//!
//! 解析器只看得到单个文件,看不到整个工作区。因此接口分两段:
//! 1. 解析器产出确定的事实(节点、`contains` 等)和"我知道目标名字但不知道是哪一个"的
//!    引用([`UnresolvedRef`]);
//! 2. [`crate::link`] 在图合并后按"同名唯一 / 导入收窄"把这些引用落成 `INFERRED` 边,
//!    多义时丢弃而不是猜。
//!
//! 具体语言解析器在独立的 provider crate 里实现,核心不绑定语法。

mod builder;

pub use builder::{
    DeclaredItem, FragmentBuilder, LocalBindings, QualifierPolicy, dir_of, make_symbol_id,
    strip_quotes,
};

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::graph::{Confidence, Edge, EdgeScope, Node, NodeId, NodeKind, Provenance, Relation};

/// 支持/预留的语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Rust。
    Rust,
    /// TypeScript(`.ts`/`.tsx`)。
    TypeScript,
    /// JavaScript(`.js`/`.jsx`/`.mjs`/`.cjs`)。
    JavaScript,
    /// Python。
    Python,
    /// Go。
    Go,
    /// C/C++(`.c`/`.h`/`.cc`/`.cpp`/`.cxx`/`.hpp`/`.hh`/`.hxx`)。
    Cpp,
    /// Java。
    Java,
    /// 其他(暂不抽取)。
    Other,
}

impl Language {
    /// 展示/配置用短名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::JavaScript => "javascript",
            Self::Python => "python",
            Self::Go => "go",
            Self::Cpp => "cpp",
            Self::Java => "java",
            Self::Other => "other",
        }
    }

    /// 按扩展名识别;未知扩展名返回 `None`。
    pub fn from_path(path: &str) -> Option<Self> {
        let extension = path.rsplit('.').next()?.to_ascii_lowercase();
        match extension.as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "tsx" => Some(Self::TypeScript),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "py" => Some(Self::Python),
            "go" => Some(Self::Go),
            "c" | "h" | "cc" | "cpp" | "cxx" | "c++" | "hh" | "hpp" | "hxx" => Some(Self::Cpp),
            "java" => Some(Self::Java),
            _ => None,
        }
    }

    /// 认得出是代码、但还没有解析器的扩展名。
    ///
    /// 这些文件会作为**文件节点**进图,并在 `status.coverage` 里以 `extracted: 0` 出现——
    /// "没接入解析器"必须能被看见,否则 `find_symbol` 的空结果会被误读成"代码里没有"。
    pub fn code_tag(path: &str) -> Option<&'static str> {
        let extension = path.rsplit('.').next()?.to_ascii_lowercase();
        Some(match extension.as_str() {
            "php" | "phtml" => "php",
            "cs" | "csx" => "csharp",
            "rb" | "rake" | "gemspec" => "ruby",
            "swift" => "swift",
            "kt" | "kts" => "kotlin",
            "scala" | "sc" => "scala",
            "lua" => "lua",
            "dart" => "dart",
            "vue" => "vue",
            "svelte" => "svelte",
            "ex" | "exs" => "elixir",
            "erl" | "hrl" => "erlang",
            "hs" | "lhs" => "haskell",
            "ml" | "mli" => "ocaml",
            "fs" | "fsi" | "fsx" => "fsharp",
            "r" => "r",
            "jl" => "julia",
            "clj" | "cljs" | "cljc" => "clojure",
            "groovy" | "gradle" => "groovy",
            "pl" | "pm" => "perl",
            "sh" | "bash" | "zsh" => "shell",
            "ps1" | "psm1" => "powershell",
            "sql" => "sql",
            "m" | "mm" => "objc",
            "asm" | "s" => "assembly",
            "zig" => "zig",
            "nim" => "nim",
            "d" => "d",
            "proto" => "protobuf",
            "graphql" | "gql" => "graphql",
            "tf" | "tfvars" => "terraform",
            "vb" => "vbnet",
            "sol" => "solidity",
            "v" => "verilog",
            "sv" | "svh" => "systemverilog",
            "vhd" | "vhdl" => "vhdl",
            "f" | "f90" | "f95" => "fortran",
            "cob" | "cbl" => "cobol",
            "pas" => "pascal",
            "tcl" => "tcl",
            "awk" => "awk",
            "cmake" => "cmake",
            _ => return None,
        })
    }

    /// 宽容解析配置里的语言名。
    pub fn from_token(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "rust" | "rs" => Some(Self::Rust),
            "typescript" | "ts" | "tsx" => Some(Self::TypeScript),
            "javascript" | "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "python" | "py" => Some(Self::Python),
            "go" | "golang" => Some(Self::Go),
            "cpp" | "c++" | "c" => Some(Self::Cpp),
            "java" => Some(Self::Java),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

/// 单文件输入。
pub struct SourceFile<'a> {
    /// 工作区相对路径,`/` 分隔。
    pub path: &'a str,
    /// 文件文本。
    pub source: &'a str,
    /// 已识别的语言。
    pub language: Language,
}

/// 单文件抽取结果。
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct FileFragment {
    /// 本文件产出的节点。
    pub nodes: Vec<Node>,
    /// 本文件产出的边(两端节点必须已在本分片或已知文件节点里;否则由索引丢弃)。
    pub edges: Vec<Edge>,
    /// 目标没能在本文件唯一确定的引用;由 [`crate::link`] 在图合并后解析。
    pub unresolved: Vec<UnresolvedRef>,
    /// 请求管道、DI、异常与直接副作用事实；随单文件分片增量复用。
    #[serde(default)]
    pub flow_facts: crate::pipeline::FlowFileFacts,
    /// 跨文件的**路由挂载**事实(`.nest("/api", routes::public::router())`)。
    ///
    /// 只有制品解析器会填:被挂载的 router 函数在别的文件里,单文件视野只能记下
    /// "谁挂在哪个前缀下",由 [`crate::mount`] 在全图合并后把前缀落到端点上。
    pub mounts: Vec<Mount>,
}

/// 一条路由挂载事实:某个 router 函数被挂在某个前缀下。
///
/// 只有 `prefix` 是静态字面量时才可能是 `Some`;动态拼接(`nest(cfg.prefix, r)`)
/// 记 `None`,链接阶段据此**不猜**,只在警告里留痕。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Mount {
    /// 静态前缀(空串 = 挂在根上,Halo 里 `.merge(…)` 就是这种);`None` = 动态/多义。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// 被挂载的路由函数路径文本,如 `routes::public::router`。
    pub target: String,
    /// 挂载动作所在的函数(同一文件内),用于把前缀沿 router 树往下传:
    /// `lib.rs` 把 `/api` 挂在 `public::router` 上,而 `public::router` 又
    /// `.merge(posts::router())` —— 前缀要沿着 `merge` 继续传下去。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// 挂载发生处(工作区相对路径)。
    pub file: String,
    /// 挂载发生行(1 基)。
    pub line: u32,
}

/// 一条"知道名字、不知道身份"的引用。
///
/// 解析器只在单文件内工作,跨文件目标只能记名字交给链接阶段。链接阶段要么落成
/// `INFERRED` 边,要么丢弃并计数;**永远不会**按"第一个匹配"猜。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UnresolvedRef {
    /// 引用方节点 ID(调用者/引用者/实现者);必须是图中已有的节点。
    pub src: NodeId,
    /// 关系种类;链接阶段只会输出 `calls`/`references`/`has_field`/`implements`/`inherits`。
    pub relation: Relation,
    /// 目标名字(路径最后一段),例如 `run`。
    pub name: String,
    /// 路径限定,例如 `crate::agent::Agent`;空 = 无限定。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub qualifier: String,
    /// 引用发生处(工作区相对路径,`/` 分隔)。
    pub file: String,
    /// 引用发生行(1 基)。
    pub line: u32,
    /// 生产、测试、类型或构建期使用场景。
    #[serde(default)]
    pub scope: EdgeScope,
    /// 静态解析来源与精度。
    #[serde(default)]
    pub provenance: Provenance,
}

impl UnresolvedRef {
    /// 按目标节点 ID 落成一条 `INFERRED` 边。
    pub fn into_edge(&self, dst: NodeId) -> Edge {
        Edge {
            src: self.src.clone(),
            dst,
            relation: self.relation,
            confidence: Confidence::Inferred,
            file: Some(self.file.clone()),
            line: self.line,
            scope: self.scope,
            provenance: self.provenance,
        }
    }
}

/// 索引期解析器命中的一个本地模块目标。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ModuleResolution {
    /// 引用方文件节点 ID（`file:<path>`）。
    pub importer: String,
    /// 原始模块说明符。
    pub specifier: String,
    /// 工作区相对目标文件或目录（目录以 `/` 结尾；工作区根包是 `./`，落成 `dir:.`）。
    pub target: String,
    /// 编译数据库为 `exact_compiler`，静态模块规则为 `static_normalized`。
    pub provenance: Provenance,
}

/// 语言解析器。
///
/// 实现者只负责"一段源码 → 节点/边分片";文件发现、缓存、合并、落盘都在
/// [`crate::index`] 里,解析器不碰 I/O,也不打印。
pub trait Extractor: Send + Sync {
    /// 本解析器负责的语言。
    fn language(&self) -> Language;

    /// 解析一段源码。
    fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment>;
}

/// 语言 → 解析器注册表。
#[derive(Default)]
pub struct ExtractorRegistry {
    extractors: HashMap<Language, Box<dyn Extractor>>,
}

impl ExtractorRegistry {
    /// 空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册(同语言后注册者覆盖先注册者)。
    pub fn register(&mut self, extractor: Box<dyn Extractor>) {
        self.extractors.insert(extractor.language(), extractor);
    }

    /// 按语言取解析器。
    pub fn get(&self, language: Language) -> Option<&dyn Extractor> {
        self.extractors.get(&language).map(AsRef::as_ref)
    }

    /// 是否一个解析器都没有(v0.1 的默认状态)。
    pub fn is_empty(&self) -> bool {
        self.extractors.is_empty()
    }

    /// 已注册的语言数量。
    pub fn len(&self) -> usize {
        self.extractors.len()
    }

    /// 已注册的语言(按名字排序,供清单/状态展示)。
    pub fn languages(&self) -> Vec<Language> {
        let mut languages: Vec<Language> = self.extractors.keys().copied().collect();
        languages.sort_by_key(|language| language.as_str());
        languages
    }
}

/// 「接口端点」规范 ID 的前缀。
pub const ENDPOINT_ID_PREFIX: &str = "endpoint:";
/// 「数据库表」规范 ID 的前缀。
pub const TABLE_ID_PREFIX: &str = "table:";
/// 「异步事件通道」规范 ID 的前缀。
pub const EVENT_ID_PREFIX: &str = "event:";

/// 允许出现在 `<broker>` 段的协议家族(禁止带入 SDK 名)。
pub const EVENT_BROKERS: [&str; 5] = ["kafka", "amqp", "nats", "redis", "bus"];

/// 只有调用方、仓库里找不到端点定义时物化占位节点的 `signature`(契约漂移)。
pub const UNRESOLVED_ENDPOINT_SIGNATURE: &str = "unresolved_endpoint";
/// 只有读写方、仓库里找不到 DDL/ORM 定义时物化占位节点的 `signature`(隐式表)。
pub const IMPLICIT_TABLE_SIGNATURE: &str = "implicit_table";
/// 只有发布/订阅方、仓库里没有 AsyncAPI 定义时物化占位节点的 `signature`(未声明事件)。
pub const UNRESOLVED_EVENT_SIGNATURE: &str = "unresolved_event";

/// 路径参数归一后的占位段。
const CANONICAL_PARAM_SEGMENT: &str = "{param}";

/// 工程清单文件的独立白名单。
///
/// 清单只交给索引期 `ManifestProvider`，绝不放入通用 OpenAPI/JSON 制品扫描。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManifestFileKind {
    /// Rust Cargo 清单。
    CargoToml,
    /// JS/TS 包清单。
    PackageJson,
    /// Go 工作区或模块清单。
    GoWork,
    GoMod,
    /// Java Maven/Gradle 清单。
    PomXml,
    SettingsGradle,
    /// Python 项目清单。
    PyprojectToml,
    /// TS 路径解析上下文。
    TsconfigJson,
    /// C/C++ 编译数据库。
    CompileCommandsJson,
}

impl ManifestFileKind {
    /// 仅按文件名识别，大小写不敏感；`package-lock.json` 等不会被认领。
    pub fn from_path(path: &str) -> Option<Self> {
        let name = path
            .replace('\\', "/")
            .rsplit('/')
            .next()
            .unwrap_or(path)
            .to_ascii_lowercase();
        match name.as_str() {
            "cargo.toml" => Some(Self::CargoToml),
            "package.json" => Some(Self::PackageJson),
            "go.work" => Some(Self::GoWork),
            "go.mod" => Some(Self::GoMod),
            "pom.xml" => Some(Self::PomXml),
            "settings.gradle" | "settings.gradle.kts" => Some(Self::SettingsGradle),
            "pyproject.toml" => Some(Self::PyprojectToml),
            "tsconfig.json" => Some(Self::TsconfigJson),
            "compile_commands.json" => Some(Self::CompileCommandsJson),
            _ => None,
        }
    }
}

/// 非 AST 制品文件的种类。
///
/// 这些文件不是"某门语言的源码",但能产出跨端契约与数据模型分片,由
/// [`ArtifactExtractor`] 处理。识别**只看文件名白名单**:通用 `.json` 一律不碰,
/// 否则 `package-lock.json`/`tsconfig.json`/`graph.json` 会被当 OpenAPI 扫。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactFileKind {
    /// `.proto`(gRPC/Protobuf IDL)。
    Proto,
    /// `.sql`(DDL/迁移脚本)。
    Sql,
    /// `.prisma`(Prisma Schema)。
    Prisma,
    /// OpenAPI/Swagger JSON(文件名在白名单内)。
    OpenApiJson,
    /// AsyncAPI JSON(`asyncapi*.json` / `*.asyncapi.json`),事件通道的权威定义。
    AsyncApiJson,
}

impl ArtifactFileKind {
    /// 展示/覆盖度用的短名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proto => "proto",
            Self::Sql => "sql",
            Self::Prisma => "prisma",
            Self::OpenApiJson => "openapi",
            Self::AsyncApiJson => "asyncapi",
        }
    }

    /// 按路径识别制品种类;非制品返回 `None`。
    ///
    /// 白名单(大小写不敏感):
    /// - 扩展名 `.proto` / `.sql` / `.prisma`;
    /// - `.json` 且文件名是 `openapi.json`、`swagger.json`、`openapi.*.json`、
    ///   `*.openapi.json`、`swagger.*.json`、`*.swagger.json`、
    ///   `asyncapi.json`、`asyncapi.*.json`、`*.asyncapi.json` 之一。
    ///
    /// 因此 `openapi.yaml`、`myopenapi.json`、`package-lock.json` 都不会被认领。
    pub fn from_path(path: &str) -> Option<Self> {
        let normalized = path.replace('\\', "/");
        let name = normalized.rsplit('/').next().unwrap_or(normalized.as_str());
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".proto") {
            return Some(Self::Proto);
        }
        if lower.ends_with(".sql") {
            return Some(Self::Sql);
        }
        if lower.ends_with(".prisma") {
            return Some(Self::Prisma);
        }
        if is_openapi_file_name(&lower) {
            return Some(Self::OpenApiJson);
        }
        if is_asyncapi_file_name(&lower) {
            return Some(Self::AsyncApiJson);
        }
        None
    }
}

/// AsyncAPI 文件名白名单(入参已转小写)。
fn is_asyncapi_file_name(lower: &str) -> bool {
    let Some(stem) = lower.strip_suffix(".json") else {
        return false;
    };
    if stem.is_empty() {
        return false;
    }
    stem == "asyncapi" || stem.ends_with(".asyncapi") || stem.starts_with("asyncapi.")
}

/// OpenAPI/Swagger 文件名白名单(入参已转小写)。
fn is_openapi_file_name(lower: &str) -> bool {
    let Some(stem) = lower.strip_suffix(".json") else {
        return false;
    };
    if stem.is_empty() {
        return false;
    }
    stem == "openapi"
        || stem == "swagger"
        || stem.ends_with(".openapi")
        || stem.ends_with(".swagger")
        || (stem.starts_with("openapi.") && stem.len() > "openapi.".len())
        || (stem.starts_with("swagger.") && stem.len() > "swagger.".len())
}

/// 非 AST 制品解析器。
///
/// 实现者只做"一个制品/一段源码 → 节点/边/引用分片",不做文件发现、缓存、落盘或
/// 打印:这些都在 [`crate::index`] 里。三类入口分工:
/// 1. [`ArtifactExtractor::detect_artifact`] 认领独立制品文件;
/// 2. [`ArtifactExtractor::extract_artifact`] 解析独立制品文件;
/// 3. [`ArtifactExtractor::enrich_source`] 在已解析源码的分片上补充契约/读写信息。
pub trait ArtifactExtractor: Send + Sync {
    /// 稳定名字(进清单、参与增量缓存口径),同类只该注册一个。
    fn name(&self) -> &'static str;

    /// 识别独立非 AST 制品文件(`.sql` / `.proto` / `.prisma` / `openapi*.json`)。
    ///
    /// 返回 `None` 表示"这个文件不归我";返回种类即认领,索引层随后调用
    /// [`ArtifactExtractor::extract_artifact`]。
    fn detect_artifact(&self, path: &str) -> Option<ArtifactFileKind>;

    /// 解析独立制品文件,产出该文件的完整分片。
    fn extract_artifact(&self, path: &str, source: &str) -> Result<FileFragment>;

    /// 在已解析源码文件的既有分片基础上补充契约或表读写分片。
    ///
    /// 只读源码与已有节点列表,**不得**修改/删除 AST 已有节点;返回的分片会被索引层
    /// 追加合并(同 ID 节点保留既有者),因此增量复用逻辑无需特殊处理。
    fn enrich_source(&self, file: &SourceFile<'_>, existing: &FileFragment)
    -> Result<FileFragment>;
}

/// 制品解析器注册表(保持注册顺序,`names()` 输出排序)。
#[derive(Default)]
pub struct ArtifactRegistry {
    extractors: Vec<Box<dyn ArtifactExtractor>>,
}

impl ArtifactRegistry {
    /// 空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册;同名解析器原位覆盖(后注册者生效),保证同一 ID 只有一份实现。
    pub fn register(&mut self, extractor: Box<dyn ArtifactExtractor>) {
        let name = extractor.name();
        if let Some(slot) = self
            .extractors
            .iter_mut()
            .find(|existing| existing.name() == name)
        {
            *slot = extractor;
            return;
        }
        self.extractors.push(extractor);
    }

    /// 是否一个解析器都没有。
    pub fn is_empty(&self) -> bool {
        self.extractors.is_empty()
    }

    /// 已注册的解析器数量。
    pub fn len(&self) -> usize {
        self.extractors.len()
    }

    /// 已注册的解析器名字(排序,供清单/状态展示)。
    pub fn names(&self) -> Vec<&'static str> {
        let mut names: Vec<&'static str> = self
            .extractors
            .iter()
            .map(|extractor| extractor.name())
            .collect();
        names.sort_unstable();
        names
    }

    /// 按注册顺序找出认领该文件的解析器。
    pub fn artifact_for(&self, path: &str) -> Option<(&dyn ArtifactExtractor, ArtifactFileKind)> {
        self.extractors.iter().find_map(|extractor| {
            extractor
                .detect_artifact(path)
                .map(|kind| (extractor.as_ref(), kind))
        })
    }

    /// 按注册顺序遍历(源码补充扫描用)。
    pub fn extractors(&self) -> impl Iterator<Item = &dyn ArtifactExtractor> {
        self.extractors.iter().map(AsRef::as_ref)
    }
}

/// 把补充分片合并进基础分片。
///
/// 合并口径:
/// - 节点按 ID 去重,**基础分片(主语言 AST)优先**,补充方不能覆盖已有节点;
/// - 边与未解析引用追加去重(完全相同才去重),保持追加顺序,输出确定。
pub fn merge_fragment(base: &mut FileFragment, extra: FileFragment) {
    let mut node_ids: HashSet<NodeId> = base.nodes.iter().map(|node| node.id.clone()).collect();
    for node in extra.nodes {
        if node_ids.insert(node.id.clone()) {
            base.nodes.push(node);
        }
    }
    let mut edge_keys: HashSet<Edge> = base.edges.iter().cloned().collect();
    for edge in extra.edges {
        if edge_keys.insert(edge.clone()) {
            base.edges.push(edge);
        }
    }
    let mut ref_keys: HashSet<UnresolvedRef> = base.unresolved.iter().cloned().collect();
    for reference in extra.unresolved {
        if ref_keys.insert(reference.clone()) {
            base.unresolved.push(reference);
        }
    }
    let mut mount_keys: HashSet<Mount> = base.mounts.iter().cloned().collect();
    for mount in extra.mounts {
        if mount_keys.insert(mount.clone()) {
            base.mounts.push(mount);
        }
    }
    base.flow_facts.merge(extra.flow_facts);
}

/// 规范化 HTTP 方法:`GET`/`get`/` Post ` → `GET`;非法返回 `None`。
///
/// 只接受 1–16 位 ASCII 字母(允许 `PROPFIND` 这类扩展方法),避免把表达式或空串
/// 塞进规范 ID。
pub fn normalize_http_method(method: &str) -> Option<String> {
    let trimmed = method.trim();
    if trimmed.is_empty() || trimmed.len() > 16 {
        return None;
    }
    if !trimmed.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    Some(trimmed.to_ascii_uppercase())
}

/// 规范化 HTTP 路径。
///
/// 规则(保守,宁返回 `None` 也不猜):
/// - 去首尾空白与包裹引号/反引号;必须以 `/` 开头;
/// - 去掉 `?query` 与 `#fragment`(模板串 `` `/api/x?${q}` `` 只留 `/api/x`);
/// - 路径参数 `:id` / `{userId}` / `{id:int}` / `<int:id>` / `${expr}` 一律归一为
///   `{param}`;
/// - 合并重复斜杠、去掉多余尾斜杠(根路径仍是 `/`);
/// - 含空白、控制字符、`"`、`'`、`` ` ``、`\`、`{`/`}`/`<`/`>`(非完整参数段)或
///   `..` 段时返回 `None`;
/// - 全部段都是参数(如 `/:id`)时返回 `None`:这种路径无法核实、也无法区分端点。
pub fn canonical_http_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
    if trimmed.is_empty() {
        return None;
    }
    let end = trimmed.find(['?', '#']).unwrap_or(trimmed.len());
    let path = &trimmed[..end];
    if !path.starts_with('/') {
        return None;
    }
    let mut segments: Vec<&str> = Vec::new();
    for raw_segment in path.split('/') {
        if raw_segment.is_empty() {
            continue;
        }
        if raw_segment == ".." || raw_segment == "." {
            return None;
        }
        let segment = canonical_path_segment(raw_segment)?;
        segments.push(segment);
    }
    if segments.is_empty() {
        return Some("/".to_string());
    }
    if segments
        .iter()
        .all(|segment| *segment == CANONICAL_PARAM_SEGMENT)
    {
        return None;
    }
    Some(format!("/{}", segments.join("/")))
}

/// 单段路径归一;返回值只有两种:静态段本身,或 [`CANONICAL_PARAM_SEGMENT`]。
fn canonical_path_segment(segment: &str) -> Option<&str> {
    let is_braced = segment.len() > 2
        && ((segment.starts_with('{') && segment.ends_with('}'))
            || (segment.starts_with('<') && segment.ends_with('>')));
    let is_template = segment.len() > 3 && segment.starts_with("${") && segment.ends_with('}');
    let is_colon = segment.len() > 1
        && segment.starts_with(':')
        && segment[1..]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_');
    if is_braced || is_template || is_colon {
        return Some(CANONICAL_PARAM_SEGMENT);
    }
    // 静态段里残留任何参数写法/不可见字符都说明这条路径是拼出来的,保守丢弃。
    if segment.chars().any(|c| {
        c.is_control()
            || c.is_whitespace()
            || matches!(c, '"' | '\'' | '`' | '\\' | '{' | '}' | '<' | '>')
    }) {
        return None;
    }
    Some(segment)
}

/// 规范化端点 ID:`endpoint:http:<METHOD>:<canonical_path>`。
pub fn http_endpoint_id(method: &str, raw_path: &str) -> Option<String> {
    let method = normalize_http_method(method)?;
    let path = canonical_http_path(raw_path)?;
    Some(format!("{ENDPOINT_ID_PREFIX}http:{method}:{path}"))
}

/// 拆解 HTTP 端点 ID:`endpoint:http:GET:/users/{param}` → (`GET`, `/users/{param}`)。
///
/// 方法与路径都按本模块的规范口径重新归一:外部导入图里的 ID 若写成 `get`、带尾斜杠
/// 或重复斜杠,也能与本仓定义落进同一个 method 桶和同一段序列(段匹配用它查全仓路由)。
/// 非 HTTP 端点(`endpoint:rpc:*`/`endpoint:mcp:*`)或读不全时返回 `None`。
pub fn http_endpoint_parts(id: &str) -> Option<(String, String)> {
    let rest = id.strip_prefix(ENDPOINT_ID_PREFIX)?.strip_prefix("http:")?;
    let (method, path) = rest.split_once(':')?;
    let method = normalize_http_method(method)?;
    let path = canonical_http_path(path)?;
    Some((method, path))
}

/// 规范化 RPC 端点 ID:`endpoint:rpc:<Package.Service/Method>`。
///
/// `service` 可带包前缀(`pkg.Service`);两侧都只接受字母数字/`_`/`.`。
pub fn rpc_endpoint_id(service: &str, method: &str) -> Option<String> {
    let service = service.trim();
    let method = method.trim();
    if service.is_empty() || method.is_empty() {
        return None;
    }
    let valid = |value: &str| {
        value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
    };
    if !valid(service) || !valid(method) {
        return None;
    }
    Some(format!("{ENDPOINT_ID_PREFIX}rpc:{service}/{method}"))
}

/// 规范化 MCP 工具端点 ID:`endpoint:mcp:<tool_name>`。
///
/// 工具名必须与 `tools/list` 注册名严格一致,因此只做空白收敛,不做大小写折叠。
pub fn mcp_endpoint_id(tool: &str) -> Option<String> {
    let tool = tool.trim();
    if tool.is_empty() {
        return None;
    }
    if !tool
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return None;
    }
    Some(format!("{ENDPOINT_ID_PREFIX}mcp:{tool}"))
}

/// 由规范端点 ID 派生展示名。
///
/// - `endpoint:http:GET:/api/x` → `GET /api/x`;
/// - `endpoint:rpc:pkg.Svc/M` → `pkg.Svc/M`;
/// - `endpoint:mcp:query_map` → `query_map`。
pub fn endpoint_label_from_id(id: &str) -> Option<String> {
    let rest = id.strip_prefix(ENDPOINT_ID_PREFIX)?;
    if rest.is_empty() {
        return None;
    }
    if let Some(http) = rest.strip_prefix("http:") {
        let (method, path) = http.split_once(':')?;
        if method.is_empty() || path.is_empty() {
            return None;
        }
        return Some(format!("{method} {path}"));
    }
    if let Some(rpc) = rest.strip_prefix("rpc:") {
        return (!rpc.is_empty()).then(|| rpc.to_string());
    }
    if let Some(mcp) = rest.strip_prefix("mcp:") {
        return (!mcp.is_empty()).then(|| mcp.to_string());
    }
    Some(rest.to_string())
}

/// 规范化表名:去引号/反引号/方括号、取短名(丢弃显式 schema 前缀)、转小写。
///
/// `public."Users"` → `users`,`[dbo].[Order]` → `order`,`\`orders\`` → `orders`。
/// 含空白、连字符或除首段之外的怪字符时返回 `None`,由调用方保守跳过。
///
/// 注意:入参必须是**表名**(ORM 的 `__tablename__`/`@@map` 或 DDL 里的表标识符),
/// 不要传 `table.column` —— 点号会被当成 schema 分隔符。
pub fn canonical_table_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let last = trimmed.rsplit('.').next().unwrap_or(trimmed);
    let name = last
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '`' | '[' | ']'));
    if name.is_empty() {
        return None;
    }
    let name = name.to_ascii_lowercase();
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$'))
    {
        return None;
    }
    Some(name)
}

/// 规范化表节点 ID:`table:<normalized_name>`。
pub fn table_id(raw: &str) -> Option<String> {
    canonical_table_name(raw).map(|name| format!("{TABLE_ID_PREFIX}{name}"))
}

/// 由规范表 ID 派生展示名:`table:users` → `users`。
pub fn table_label_from_id(id: &str) -> Option<String> {
    let name = id.strip_prefix(TABLE_ID_PREFIX)?;
    (!name.is_empty()).then(|| name.to_string())
}

/// 归一化 Broker 到协议家族:`rdkafka`/`kafkajs`/`KafkaTemplate` 都是 `kafka`。
///
/// `<broker>` 段只允许 [`EVENT_BROKERS`] 里的五个值:把 SDK 名写进 ID 会让
/// 「Rust `rdkafka` 发、TS `kafkajs` 收」这类同一条消息永远汇合不到一起。
pub fn canonical_event_broker(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().trim_matches('"').to_ascii_lowercase();
    let family = match lower.as_str() {
        "kafka" | "rdkafka" | "kafkajs" | "confluent" | "confluent_kafka" | "aiokafka"
        | "sarama" | "kafka-go" | "kafkatemplate" | "kafkalistener" => "kafka",
        "amqp" | "rabbitmq" | "rabbit" | "pika" | "amqplib" | "rabbitlistener" => "amqp",
        "nats" | "nats.io" | "natsclient" => "nats",
        "redis" | "redispubsub" | "redis-py" | "ioredis" => "redis",
        "bus" | "eventbus" | "event_bus" | "inprocess" | "in_process" => "bus",
        other => EVENT_BROKERS
            .iter()
            .copied()
            .find(|known| *known == other)?,
    };
    EVENT_BROKERS.iter().copied().find(|known| *known == family)
}

/// 归一化事件 topic/exchange/channel 名。
///
/// 规则:去引号与首尾空白、转小写,只保留字母数字与 `.` `_` `-` `:`。
/// 含 `${...}`/`format!`/`*`/`#` 等动态拼接或通配模式的一律返回 `None`——
/// 宁可漏边,也不把「未知 channel」造成一个假通道把两端硬连起来。
pub fn canonical_event_topic(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim_matches(|c: char| c.is_whitespace() || c == '"' || c == '`' || c == char::from(39))
        .trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':'))
    {
        return None;
    }
    if lower.trim_matches(['.', '_', '-', ':']).is_empty() {
        return None;
    }
    Some(lower)
}

/// 规范化事件通道 ID:`event:<broker>:<canonical_topic>`。
pub fn event_channel_id(broker: &str, topic: &str) -> Option<String> {
    let broker = canonical_event_broker(broker)?;
    let topic = canonical_event_topic(topic)?;
    Some(format!("{EVENT_ID_PREFIX}{broker}:{topic}"))
}

/// 由规范事件 ID 派生展示名:`event:kafka:order.created` → `kafka:order.created`。
pub fn event_label_from_id(id: &str) -> Option<String> {
    let rest = id.strip_prefix(EVENT_ID_PREFIX)?;
    let (broker, topic) = rest.split_once(':')?;
    if broker.is_empty() || topic.is_empty() {
        return None;
    }
    Some(rest.to_string())
}

/// 由规范事件 ID 取 topic 段:`event:kafka:order.created` → `order.created`。
pub fn event_topic_from_id(id: &str) -> Option<&str> {
    let rest = id.strip_prefix(EVENT_ID_PREFIX)?;
    let (_broker, topic) = rest.split_once(':')?;
    (!topic.is_empty()).then_some(topic)
}

/// 规范引用(完整 ID)对应的中间节点种类。
///
/// `endpoint:...` → [`NodeKind::ApiEndpoint`];`table:...` → [`NodeKind::DbTable`];
/// `event:...` → [`NodeKind::EventChannel`]。
/// 链接阶段靠它识别"这个引用要跨语言按 ID 精确汇合"。
pub fn canonical_ref_kind(name: &str) -> Option<NodeKind> {
    if name
        .strip_prefix(ENDPOINT_ID_PREFIX)
        .is_some_and(|rest| !rest.is_empty())
    {
        return Some(NodeKind::ApiEndpoint);
    }
    if name
        .strip_prefix(TABLE_ID_PREFIX)
        .is_some_and(|rest| !rest.is_empty())
    {
        return Some(NodeKind::DbTable);
    }
    if event_label_from_id(name).is_some() {
        return Some(NodeKind::EventChannel);
    }
    None
}

/// 规范中间节点的占位签名(用于视图区分"有定义"与"契约漂移/隐式表")。
pub fn canonical_placeholder_signature(kind: NodeKind) -> Option<&'static str> {
    match kind {
        NodeKind::ApiEndpoint => Some(UNRESOLVED_ENDPOINT_SIGNATURE),
        NodeKind::DbTable => Some(IMPLICIT_TABLE_SIGNATURE),
        NodeKind::EventChannel => Some(UNRESOLVED_EVENT_SIGNATURE),
        _ => None,
    }
}

/// 规范中间节点的展示名(由 ID 派生,保证同一 ID 在任何宿主上同名)。
pub fn canonical_label(kind: NodeKind, id: &str) -> Option<String> {
    match kind {
        NodeKind::ApiEndpoint => endpoint_label_from_id(id),
        NodeKind::DbTable => table_label_from_id(id),
        NodeKind::EventChannel => event_label_from_id(id),
        _ => None,
    }
}

/// 构造语言无关的规范中间节点(端点/表)。
///
/// 定义方(路由/DDL/`.proto`/OpenAPI/MCP 注册)与链接阶段的占位物化共用同一口径:
/// ID 即身份,展示名由 ID 派生,`language` 恒为空。`kind` 不是规范中间节点、或 ID
/// 无法派生出展示名时返回 `None`(调用方应保守跳过,而不是造一个无从核实的节点)。
///
/// `signature` 用于标记来源:占位物化传
/// [`UNRESOLVED_ENDPOINT_SIGNATURE`]/[`IMPLICIT_TABLE_SIGNATURE`],真实定义可传
/// 路由指纹、列摘要等。
pub fn canonical_node(
    kind: NodeKind,
    id: &str,
    file: &str,
    line: u32,
    signature: Option<&str>,
) -> Option<Node> {
    let label = canonical_label(kind, id)?;
    Some(Node {
        id: id.to_string(),
        label,
        kind,
        file: file.to_string(),
        line,
        end_line: line,
        signature: signature.map(str::to_string),
        language: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_languages_by_extension() {
        assert_eq!(Language::from_path("src/lib.rs"), Some(Language::Rust));
        assert_eq!(
            Language::from_path("web/app.tsx"),
            Some(Language::TypeScript)
        );
        assert_eq!(
            Language::from_path("web/app.mjs"),
            Some(Language::JavaScript)
        );
        assert_eq!(Language::from_path("scripts/x.py"), Some(Language::Python));
        assert_eq!(Language::from_path("cmd/main.go"), Some(Language::Go));
        assert_eq!(Language::from_path("src/engine.cpp"), Some(Language::Cpp));
        assert_eq!(Language::from_path("src/engine.hpp"), Some(Language::Cpp));
        assert_eq!(
            Language::from_path("src/main/java/a/Store.java"),
            Some(Language::Java)
        );
        assert_eq!(Language::from_path("README.md"), None);
        assert_eq!(Language::from_path("Makefile"), None);
    }

    struct Fake;

    impl Extractor for Fake {
        fn language(&self) -> Language {
            Language::Rust
        }

        fn extract(&self, _file: &SourceFile<'_>) -> Result<FileFragment> {
            Ok(FileFragment::default())
        }
    }

    #[test]
    fn registry_returns_registered_extractor() {
        let mut registry = ExtractorRegistry::new();
        assert!(registry.is_empty());
        registry.register(Box::new(Fake));
        assert_eq!(registry.len(), 1);
        assert!(registry.get(Language::Rust).is_some());
        assert!(registry.get(Language::Go).is_none());
    }

    #[test]
    fn artifact_kinds_only_match_the_whitelist() {
        assert_eq!(
            ArtifactFileKind::from_path("api/routes.proto"),
            Some(ArtifactFileKind::Proto)
        );
        assert_eq!(
            ArtifactFileKind::from_path("db/migrations/001_init.SQL"),
            Some(ArtifactFileKind::Sql)
        );
        assert_eq!(
            ArtifactFileKind::from_path("prisma/schema.prisma"),
            Some(ArtifactFileKind::Prisma)
        );
        for path in [
            "openapi.json",
            "docs/openapi.json",
            "api/OpenAPI.json",
            "openapi.v1.json",
            "spec/codegen.openapi.json",
            "swagger.json",
            "swagger.v2.json",
            "spec/petstore.swagger.json",
        ] {
            assert_eq!(
                ArtifactFileKind::from_path(path),
                Some(ArtifactFileKind::OpenApiJson),
                "{path}"
            );
        }
        // 通用 JSON 一律不碰:白名单是这套机制的安全边界。
        for path in [
            "package-lock.json",
            "tsconfig.json",
            ".karta/graph.json",
            "public/i18n/zh.json",
            "myopenapi.json",
            "openapi.yaml",
            "openapi.json.bak",
            "openapix.json",
            "swagger.jsonc",
            "README.md",
            "src/lib.rs",
            ".json",
        ] {
            assert_eq!(ArtifactFileKind::from_path(path), None, "{path}");
        }
        assert_eq!(ArtifactFileKind::Sql.as_str(), "sql");
        assert_eq!(ArtifactFileKind::OpenApiJson.as_str(), "openapi");
    }

    #[test]
    fn http_paths_are_canonicalized() {
        for (raw, expected) in [
            ("/api/view/arch", "/api/view/arch"),
            ("  /api/view/arch  ", "/api/view/arch"),
            ("\"/api/view/arch\"", "/api/view/arch"),
            ("/api/users/:id", "/api/users/{param}"),
            ("/api/users/:userId/posts", "/api/users/{param}/posts"),
            ("/api/users/{userId}", "/api/users/{param}"),
            ("/api/users/{user_id:int}", "/api/users/{param}"),
            ("/a/<int:item_id>/b", "/a/{param}/b"),
            ("/api/users/${id}", "/api/users/{param}"),
            ("/api/view/arch?${queryString(params)}", "/api/view/arch"),
            ("/api/view/arch?limit=10#frag", "/api/view/arch"),
            ("/api//view///arch", "/api/view/arch"),
            ("/api/view/arch/", "/api/view/arch"),
            ("/", "/"),
            ("//", "/"),
        ] {
            assert_eq!(
                canonical_http_path(raw).as_deref(),
                Some(expected),
                "raw={raw}"
            );
        }
        for raw in [
            "",
            "   ",
            "api/view/arch",
            "/api/view/a b",
            "/api/view/arch${suffix}",
            "/api/../secret",
            "/{id}",
            "/:id",
            "/api/view/`arch`",
        ] {
            assert_eq!(canonical_http_path(raw), None, "raw={raw}");
        }
    }

    #[test]
    fn endpoint_ids_follow_the_naming_protocol() {
        assert_eq!(normalize_http_method("get").as_deref(), Some("GET"));
        assert_eq!(normalize_http_method(" Post ").as_deref(), Some("POST"));
        assert_eq!(
            normalize_http_method("propfind").as_deref(),
            Some("PROPFIND")
        );
        assert_eq!(normalize_http_method(""), None);
        assert_eq!(normalize_http_method("G3T"), None);
        assert_eq!(normalize_http_method("GET /x"), None);

        let http = http_endpoint_id("get", "/api/view/arch/${id}/").expect("规范 HTTP 端点");
        assert_eq!(http, "endpoint:http:GET:/api/view/arch/{param}");
        assert_eq!(
            canonical_ref_kind(&http),
            Some(NodeKind::ApiEndpoint),
            "规范端点 ID 应被识别为中间节点引用"
        );
        assert_eq!(
            endpoint_label_from_id(&http).as_deref(),
            Some("GET /api/view/arch/{param}")
        );
        assert_eq!(
            http_endpoint_id("GET", "api/no-slash"),
            None,
            "没有稳定前缀的路径不猜"
        );
        // 端点 ID 拆解:方法与路径都归一到同一套口径,段匹配据此分桶。
        assert_eq!(
            http_endpoint_parts("endpoint:http:GET:/api/view/arch/{param}"),
            Some(("GET".to_string(), "/api/view/arch/{param}".to_string()))
        );
        assert_eq!(
            http_endpoint_parts("endpoint:http:post:/api//view/arch/"),
            Some(("POST".to_string(), "/api/view/arch".to_string())),
            "外部图的非规范写法也要落到同一个 method 桶"
        );
        for raw in [
            "endpoint:rpc:karta.v1.Graph/FindSymbol",
            "endpoint:mcp:query_contracts",
            "endpoint:http:",
            "endpoint:http:GET",
            "table:users",
        ] {
            assert_eq!(http_endpoint_parts(raw), None, "raw={raw}");
        }

        let rpc = rpc_endpoint_id("karta.v1.Graph", "FindSymbol").expect("规范 RPC 端点");
        assert_eq!(rpc, "endpoint:rpc:karta.v1.Graph/FindSymbol");
        assert_eq!(
            endpoint_label_from_id(&rpc).as_deref(),
            Some("karta.v1.Graph/FindSymbol")
        );
        assert_eq!(rpc_endpoint_id("", "FindSymbol"), None);
        assert_eq!(rpc_endpoint_id("svc", "Method With Space"), None);

        let mcp = mcp_endpoint_id("query_contracts").expect("规范 MCP 端点");
        assert_eq!(mcp, "endpoint:mcp:query_contracts");
        assert_eq!(
            endpoint_label_from_id(&mcp).as_deref(),
            Some("query_contracts")
        );
        assert_eq!(mcp_endpoint_id("  "), None);
        assert_eq!(mcp_endpoint_id("bad tool"), None);

        assert_eq!(endpoint_label_from_id("table:users"), None);
        assert_eq!(canonical_ref_kind("users"), None);
        assert_eq!(canonical_ref_kind("endpoint:"), None);
        assert_eq!(canonical_ref_kind("table:"), None);
    }

    #[test]
    fn table_names_are_normalized_conservatively() {
        for (raw, expected) in [
            ("users", "users"),
            ("\"Users\"", "users"),
            ("`orders`", "orders"),
            ("[dbo].[Order]", "order"),
            ("public.\"Users\"", "users"),
            ("  audit_log  ", "audit_log"),
            ("schema_name.t_1", "t_1"),
        ] {
            assert_eq!(
                canonical_table_name(raw).as_deref(),
                Some(expected),
                "raw={raw}"
            );
        }
        for raw in [
            "",
            "   ",
            "\"\"",
            "user-table",
            "users; DROP TABLE x",
            "\"\"",
        ] {
            assert_eq!(canonical_table_name(raw), None, "raw={raw}");
        }

        let id = table_id("public.\"Users\"").expect("规范表 ID");
        assert_eq!(id, "table:users");
        assert_eq!(table_label_from_id(&id).as_deref(), Some("users"));
        assert_eq!(canonical_ref_kind(&id), Some(NodeKind::DbTable));
        assert_eq!(table_label_from_id("table:"), None);
    }

    #[test]
    fn event_ids_normalize_broker_family_and_topic() {
        // SDK 名归一到协议家族:同一 topic 必须精确汇合。
        for raw in ["rdkafka", "kafkajs", "KafkaTemplate", "kafka"] {
            assert_eq!(canonical_event_broker(raw), Some("kafka"), "raw={raw}");
        }
        for raw in ["RabbitMQ", "pika", "amqp"] {
            assert_eq!(canonical_event_broker(raw), Some("amqp"), "raw={raw}");
        }
        assert_eq!(canonical_event_broker("nats"), Some("nats"));
        assert_eq!(canonical_event_broker("redis"), Some("redis"));
        assert_eq!(canonical_event_broker("eventBus"), Some("bus"));
        assert_eq!(canonical_event_broker("sqs"), None);

        assert_eq!(
            event_channel_id("kafka", "Order.Created").as_deref(),
            Some("event:kafka:order.created")
        );
        assert_eq!(
            event_channel_id("rabbitmq", "  \"order.created\"  ").as_deref(),
            Some("event:amqp:order.created")
        );
        // 动态拼接与通配一律不猜。
        for topic in ["", "  ", "${TOPIC}", "order.*", "orders.#", "prefix_{id}"] {
            assert_eq!(event_channel_id("kafka", topic), None, "topic={topic}");
        }

        let id = "event:kafka:order.created";
        assert_eq!(
            event_label_from_id(id).as_deref(),
            Some("kafka:order.created")
        );
        assert_eq!(event_topic_from_id(id), Some("order.created"));
        assert_eq!(canonical_ref_kind(id), Some(NodeKind::EventChannel));
        assert_eq!(
            canonical_label(NodeKind::EventChannel, id).as_deref(),
            Some("kafka:order.created")
        );
        assert_eq!(
            canonical_placeholder_signature(NodeKind::EventChannel),
            Some(UNRESOLVED_EVENT_SIGNATURE)
        );
        assert_eq!(event_label_from_id("event:kafka:"), None);
        assert_eq!(event_topic_from_id("table:users"), None);
    }

    #[test]
    fn asyncapi_file_names_are_recognized_by_whitelist() {
        assert_eq!(
            ArtifactFileKind::from_path("docs/asyncapi.json"),
            Some(ArtifactFileKind::AsyncApiJson)
        );
        assert_eq!(
            ArtifactFileKind::from_path("api/orders.asyncapi.json"),
            Some(ArtifactFileKind::AsyncApiJson)
        );
        assert_eq!(
            ArtifactFileKind::from_path("asyncapi.prod.json"),
            Some(ArtifactFileKind::AsyncApiJson)
        );
        for path in ["asyncapi.yaml", "myasyncapi.json", "package-lock.json"] {
            assert_eq!(ArtifactFileKind::from_path(path), None, "path={path}");
        }
        assert_eq!(ArtifactFileKind::AsyncApiJson.as_str(), "asyncapi");
    }

    #[test]
    fn canonical_placeholder_signatures_are_stable() {
        assert_eq!(
            canonical_placeholder_signature(NodeKind::ApiEndpoint),
            Some(UNRESOLVED_ENDPOINT_SIGNATURE)
        );
        assert_eq!(
            canonical_placeholder_signature(NodeKind::DbTable),
            Some(IMPLICIT_TABLE_SIGNATURE)
        );
        assert_eq!(canonical_placeholder_signature(NodeKind::Function), None);
        assert_eq!(
            canonical_label(NodeKind::DbTable, "table:users").as_deref(),
            Some("users")
        );
        assert_eq!(canonical_label(NodeKind::Function, "a::b"), None);

        // 规范节点构造:语言恒为空,展示名由 ID 派生。
        let node = canonical_node(
            NodeKind::ApiEndpoint,
            "endpoint:http:GET:/api/view/arch",
            "crates/server/src/api.rs",
            40,
            Some(UNRESOLVED_ENDPOINT_SIGNATURE),
        )
        .expect("规范端点节点");
        assert_eq!(node.label, "GET /api/view/arch");
        assert_eq!(node.kind, NodeKind::ApiEndpoint);
        assert_eq!(node.file, "crates/server/src/api.rs");
        assert_eq!(node.line, 40);
        assert_eq!(node.end_line, 40);
        assert_eq!(
            node.signature.as_deref(),
            Some(UNRESOLVED_ENDPOINT_SIGNATURE)
        );
        assert_eq!(node.language, None);
        assert_eq!(
            canonical_node(NodeKind::DbTable, "table:users", "db/x.sql", 3, None)
                .map(|node| node.label),
            Some("users".to_string())
        );
        // 非规范种类 / 派生不出展示名的 ID 都不造节点。
        assert!(canonical_node(NodeKind::Function, "a::b", "a.rs", 1, None).is_none());
        assert!(
            canonical_node(NodeKind::ApiEndpoint, "endpoint:http:GET", "a.rs", 1, None).is_none()
        );
    }

    /// 测试用制品解析器:只认领 `.proto`,抽取 `rpc` 行。
    struct FakeArtifact;

    impl ArtifactExtractor for FakeArtifact {
        fn name(&self) -> &'static str {
            "fake-proto"
        }

        fn detect_artifact(&self, path: &str) -> Option<ArtifactFileKind> {
            path.ends_with(".proto").then_some(ArtifactFileKind::Proto)
        }

        fn extract_artifact(&self, path: &str, source: &str) -> Result<FileFragment> {
            let mut fragment = FileFragment::default();
            for (index, line) in source.lines().enumerate() {
                if let Some(method) = line.trim().strip_prefix("rpc ") {
                    let id = format!("endpoint:rpc:svc/{}", method.trim());
                    fragment.nodes.push(Node {
                        id: id.clone(),
                        label: method.trim().to_string(),
                        kind: NodeKind::ApiEndpoint,
                        file: path.to_string(),
                        line: index as u32 + 1,
                        end_line: index as u32 + 1,
                        signature: None,
                        language: None,
                    });
                    fragment.edges.push(Edge {
                        scope: Default::default(),
                        provenance: Default::default(),
                        src: format!("file:{path}"),
                        dst: id,
                        relation: Relation::Contains,
                        confidence: Confidence::Extracted,
                        file: Some(path.to_string()),
                        line: index as u32 + 1,
                    });
                }
            }
            Ok(fragment)
        }

        fn enrich_source(
            &self,
            _file: &SourceFile<'_>,
            _existing: &FileFragment,
        ) -> Result<FileFragment> {
            Ok(FileFragment::default())
        }
    }

    #[test]
    fn artifact_registry_detects_in_registration_order() {
        let mut registry = ArtifactRegistry::new();
        assert!(registry.is_empty());
        assert!(registry.artifact_for("api/routes.proto").is_none());

        registry.register(Box::new(FakeArtifact));
        registry.register(Box::new(FakeArtifact));
        assert_eq!(registry.len(), 1, "同名解析器原位覆盖,不重复注册");
        assert_eq!(registry.names(), vec!["fake-proto"]);

        let (extractor, kind) = registry
            .artifact_for("api/routes.proto")
            .expect("应认领 .proto");
        assert_eq!(extractor.name(), "fake-proto");
        assert_eq!(kind, ArtifactFileKind::Proto);
        assert!(registry.artifact_for("src/lib.rs").is_none());
        assert!(registry.artifact_for("package-lock.json").is_none());

        let fragment = extractor
            .extract_artifact("api/routes.proto", "service S {\n  rpc M\n}\n")
            .expect("制品解析");
        assert_eq!(fragment.nodes.len(), 1);
        assert_eq!(fragment.nodes[0].id, "endpoint:rpc:svc/M");
        assert_eq!(registry.extractors().count(), 1);
    }

    #[test]
    fn merge_fragment_keeps_ast_nodes_and_dedupes() {
        let mut base = FileFragment {
            nodes: vec![Node {
                id: "src/a.rs::run".into(),
                label: "run".into(),
                kind: NodeKind::Function,
                file: "src/a.rs".into(),
                line: 1,
                end_line: 2,
                signature: Some("fn run()".into()),
                language: Some("rust".into()),
            }],
            edges: Vec::new(),
            unresolved: Vec::new(),
            flow_facts: crate::pipeline::FlowFileFacts::default(),
            mounts: Vec::new(),
        };
        let shared_node = Node {
            id: "src/a.rs::run".into(),
            label: "覆盖者".into(),
            kind: NodeKind::Function,
            file: "src/a.rs".into(),
            line: 9,
            end_line: 9,
            signature: None,
            language: Some("rust".into()),
        };
        let table_node = Node {
            id: "table:users".into(),
            label: "users".into(),
            kind: NodeKind::DbTable,
            file: "src/a.rs".into(),
            line: 4,
            end_line: 4,
            signature: None,
            language: None,
        };
        let read_edge = Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "src/a.rs::run".into(),
            dst: "table:users".into(),
            relation: Relation::ReadsTable,
            confidence: Confidence::Extracted,
            file: Some("src/a.rs".into()),
            line: 4,
        };
        let reference = UnresolvedRef {
            scope: Default::default(),
            provenance: Default::default(),
            src: "src/a.rs::run".into(),
            relation: Relation::WritesTable,
            name: "table:orders".into(),
            qualifier: String::new(),
            file: "src/a.rs".into(),
            line: 5,
        };
        merge_fragment(
            &mut base,
            FileFragment {
                nodes: vec![shared_node, table_node.clone()],
                edges: vec![read_edge.clone()],
                unresolved: vec![reference.clone()],
                ..FileFragment::default()
            },
        );
        // 重复补充:边与引用不再追加。
        merge_fragment(
            &mut base,
            FileFragment {
                nodes: vec![table_node],
                edges: vec![read_edge],
                unresolved: vec![reference],
                ..FileFragment::default()
            },
        );

        assert_eq!(base.nodes.len(), 2);
        assert_eq!(base.nodes[0].label, "run", "已有 AST 节点不被覆盖");
        assert_eq!(base.edges.len(), 1);
        assert_eq!(base.unresolved.len(), 1);
    }
}
