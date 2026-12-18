//! 索引期模块解析(Phase 1 Step 4/5):把语言 crate 留下的**原始 import 说明符**
//! 解析成工作区内的真实文件 / 目录。
//!
//! ## 为什么不在 `extract()` 里做
//!
//! 单文件 `extract()` 的契约是「零磁盘 I/O」:它只能看到一份源码,拿不到
//! `tsconfig.json`/`package.json`/`compile_commands.json`/`go.mod` 这些跨文件的解析上下文。
//! 因此语言 crate 只保留原始说明符(进 `UnresolvedRef`),由宿主在索引装配阶段调用本模块
//! 统一解析,再落 `Relation::Imports` 边。本文件即该「索引期解析 Pass」的全部实现。
//!
//! ## 本文件包含
//!
//! - [`ModuleRequest`]/[`ModuleResolution`] —纯数据请求与结果(工作区相对路径、`/` 分隔);
//! - [`resolve_modules`] —一次性入口(读清单 → 建索引 → 解析);
//! - [`ModuleResolver`] —可复用的解析器:`new` 读一次清单,`resolve` 可反复解析;
//! - `MemoryFs` —`oxc_resolver::FileSystem` 的**纯内存**实现:只认 `root` 内已扫描的
//!   路径 + 读入的配置文本,绝不把 oxc 放到 OS 文件系统上;
//! - `Workspace` —工作区相对路径索引(文件/目录/配置文本/npm 包名 → 目录);
//! - `GoIndex` —`go.mod`/`go.work` 的 module 与 replace 前缀映射(内部类型);
//! - 路径归一化、tsconfig `extends`/`references` 闭包等内部工具。
//!
//! ## 输入白名单与读盘边界
//!
//! `root`/`manifests`/`source_files` 都是**扫描后的白名单**:本模块不遍历目录、不打开源码内容。
//! 读盘只发生在 [`ModuleResolver::new`],且只有两类:
//!
//! 1. `manifests` 里文件名命中 [`ManifestFileKind`] 白名单的清单(`tsconfig.json`/`package.json`/
//!    `go.mod`/`go.work`/`compile_commands.json` …),用于构造解析上下文;
//! 2. `tsconfig.json` 的 `extends`/`references` 链:`*.json`、必须在 `root` 内、单文件有大小上限、
//!    总数有上限(`MAX_CONFIG_FILES`)。不读其它扩展名,也不跟随符号链接逃出 `root`。
//!
//! `source_files` 的内容**一律不读**:它们只用来回答「这个路径存在吗」,源码是否为空不影响解析。
//! 本模块也不执行任何构建命令(`npm`/`tsc`/`go list`/`make` 全都不跑)。
//!
//! ## 解析口径
//!
//! | 语言 | 输入 | 命中规则 |
//! |---|---|---|
//! | TS/JS(`.ts/.tsx/.mts/.cts/.js/.jsx/.mjs/.cjs`) | `oxc_resolver` + 内存 FS | `tsconfig.json` 的 `paths`/`baseUrl`/`extends`/`references`(就近祖先发现)、`package.json#exports`、`.js` → `.ts/.tsx` 回溯、`node_modules` → 站内同名包 |
//! | C/C++(`.c/.h/.cc/.cpp/.hpp` …) | `parse_compile_options` | 该 importer 对应 compilation unit 的 `-iquote` → `-I` → `-isystem`,拼出的候选**必须**精确命中 `source_files` |
//! | Go(`.go`) | `go.mod`/`go.work` 静态文本 | `module` 前缀 + `replace`(站内目录 / 另一个 module),目标目录必须真的含扫描到的 `.go` 文件 |
//!
//! 结果口径:
//!
//! - 只返回**真实存在**且**在 root 内**的目标;路径工作区相对、`/` 分隔;
//! - 目录型目标(Go 包)带尾 `/`;工作区根包没有前缀可写,单列 [`WORKSPACE_ROOT_TARGET`]
//!   (`./`),主线据此落稳定包节点 `dir:.`;
//! - 站外/第三方包(解析不到站内文件)返回**空 `targets`**,绝不猜全仓同名文件;
//! - 相对说明符(TS/JS)同样解析(主要为了 `.js` → `.ts` 回溯),与语言 crate 的相对候选
//!   重合时主线可按相同字符串去重;C/C++/Go 的相对说明符直接返回空(交给语言 crate);
//! - 输出按 `(importer, specifier)` 排序去重,`targets` 内部排序去重,重复请求只保留一条。
//!
//! ## 与主线的对接
//!
//! 主线把 `UnresolvedRef(Relation::Imports)` 转成 [`ModuleRequest`] 后调用
//! [`resolve_modules`] 或 [`ModuleResolver::resolve`],把非空 `targets` 落成导入边;
//! 本模块不碰图、不写盘、不打印。
//!
//! 落边时的 `Provenance` 由主线决定:C/C++ 的搜索路径来自编译数据库,可标
//! `ExactCompiler`;TS/Go 仍是静态推断,标 `StaticNormalized`。本模块只提供
//! [`ModuleResolution::is_cpp_importer`] 这一个判定,不引入 `karta-index` 的 provenance 类型
//! (本 crate 的 [`ModuleResolution`] 与 core 的同名类型互相独立,字段以本文件为准)。

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use karta_index::ManifestFileKind;
use karta_model::{KartaError, Result};
use oxc_resolver::{
    FileMetadata, FileSystem, ResolveError, ResolveOptions, ResolverGeneric, TsconfigDiscovery,
};

use super::manifests::{CompileOptions, DEFAULT_MAX_MANIFEST_BYTES, parse_compile_options};

/// 解析器稳定名(主线记录来源/统计口径时可复用)。
pub const RESOLVER_NAME: &str = "module-resolver";

/// 工作区根目录的规范目标 token:目录型目标的「根」形态。
///
/// 目录型目标一律带尾 `/`(`pkg/util/`),而根目录没有可写的前缀——给 `/` 会和绝对路径
/// 撞车,给空串又和「没解析到」不可区分。所以根目录单列 `./` 这一个 token:主线
/// (`karta_index::index`)据此落稳定包节点 `dir:.`,并且只认这一个精确形态,不放宽其它
/// `.`/`..` 路径。
pub const WORKSPACE_ROOT_TARGET: &str = "./";

/// `tsconfig` `extends`/`references` 闭包最多读取的配置文件数(防止异常工程拖垮索引)。
const MAX_CONFIG_FILES: usize = 128;

/// TS/JS 解析扩展名(按源码优先顺序;`.ts` 在前,产物名在后)。
const TS_EXTENSIONS: [&str; 10] = [
    ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs", ".json", ".node",
];

/// `node_modules` 目录名(内存 FS 里作为站内包的虚拟挂载点)。
const NODE_MODULES: &str = "node_modules";

// ---------------------------------------------------------------------------
// 纯数据 API
// ---------------------------------------------------------------------------

/// 一次模块解析请求。
///
/// `importer` 与 `specifier` 都保持语言 crate 给出的原样:`importer` 是工作区相对路径,
/// `specifier` 是 `import`/`require`/`#include`/`import` 后面那串原始文本。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ModuleRequest {
    /// 发出引用的文件(工作区相对、`/` 分隔)。
    pub importer: String,
    /// 原始模块说明符。
    pub specifier: String,
}

impl ModuleRequest {
    /// 新建请求(参数原样保存,不做归一化;归一化在解析时做)。
    pub fn new(importer: impl Into<String>, specifier: impl Into<String>) -> Self {
        Self {
            importer: importer.into(),
            specifier: specifier.into(),
        }
    }
}

/// 一次模块解析结果。
///
/// `targets` 为空表示「没有站内目标」:可能是第三方包、内建模块、动态说明符,或当前批次
/// 没扫描到对应文件。主线只应为非空 `targets` 落边。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleResolution {
    /// 发出引用的文件(与请求一致)。
    pub importer: String,
    /// 原始模块说明符(与请求一致)。
    pub specifier: String,
    /// 站内目标:文件路径,或目录型目标(尾 `/`);工作区根包是 [`WORKSPACE_ROOT_TARGET`]
    /// (`./`)。已排序去重。
    ///
    /// 当前各生态在编译器语义下只取**首个精确命中**,所以这里通常 0 或 1 个元素;
    /// 保留 `Vec` 是为了将来增加候选解析器时不破坏接口。落边只需要一个目标时用
    /// [`ModuleResolution::target`]。
    pub targets: Vec<String>,
}

impl ModuleResolution {
    /// 是否解析到了站内目标。
    pub fn is_resolved(&self) -> bool {
        !self.targets.is_empty()
    }

    /// 首个(通常也是唯一)目标;空结果返回 `None`(与 core 的单 `target` 字段对接用)。
    pub fn target(&self) -> Option<&str> {
        self.targets.first().map(String::as_str)
    }

    /// importer 是否属于 C/C++。
    ///
    /// 主线落边时用它选 `Provenance`:C/C++ 的 include 搜索路径来自编译数据库,可标
    /// `ExactCompiler`;TS/Go 仍是静态推断,标 `StaticNormalized`。这里只提供**判定**,
    /// 不引入 `karta-index` 的 provenance 类型(本 crate 不依赖主线的新字段)。
    pub fn is_cpp_importer(&self) -> bool {
        matches!(ecosystem_of(&self.importer), Some(Ecosystem::Cpp))
    }
}

/// 一次性解析入口:读清单 → 建索引 → 解析全部请求。
///
/// - `root`:工作区根(宿主已确定的绝对/相对目录);不在 `root` 内的目标一律丢弃;
/// - `manifests`:扫描到的清单路径(绝对或相对 `root`);只认 [`ManifestFileKind`] 白名单文件名;
/// - `source_files`:扫描到的源码路径,用于回答「目标存在吗」,内容不读;
/// - `requests`:待解析的引用。
///
/// 返回按 `(importer, specifier)` 排序去重的结果;单个请求解析失败只意味着空 `targets`,
/// 不会让整批失败。只有 `root` 不可用(不存在/不是目录)才返回 `Err`。
pub fn resolve_modules(
    root: &Path,
    manifests: &[PathBuf],
    source_files: &[PathBuf],
    requests: &[ModuleRequest],
) -> Result<Vec<ModuleResolution>> {
    let resolver = ModuleResolver::new(root, manifests, source_files)?;
    Ok(resolver.resolve(requests))
}

/// 可复用的索引期解析器。
///
/// `new` 只读白名单清单一次;`resolve` 纯内存、可反复调用。宿主增量索引时可以在
/// 清单批次不变的前提下复用同一个实例。
#[derive(Debug)]
pub struct ModuleResolver {
    workspace: Arc<Workspace>,
    ts: TsResolvers,
    compile: CompileOptions,
    go: GoIndex,
}

impl ModuleResolver {
    /// 读入白名单清单,建立解析上下文。
    ///
    /// 参数口径见 [`resolve_modules`]。
    pub fn new(root: &Path, manifests: &[PathBuf], source_files: &[PathBuf]) -> Result<Self> {
        let canonical_root = fs::canonicalize(root).map_err(KartaError::Io)?;
        if !canonical_root.is_dir() {
            return Err(KartaError::NotFound(format!(
                "工作区根不是目录: {}",
                root.display()
            )));
        }
        // 内存 FS 与 oxc 都用「去掉 Windows `\\?\` 前缀」的绝对路径;IO 与包含性检查继续用
        // `canonicalize` 的原始形态(带 `\\?\` 才挡得住符号链接逃逸)。
        let lexical_root = PathBuf::from(strip_verbatim_prefix(&canonical_root.to_string_lossy()));
        let workspace = Arc::new(Workspace::build(
            &canonical_root,
            &lexical_root,
            root,
            manifests,
            source_files,
        ));
        let compile = build_compile_options(&workspace);
        let go = GoIndex::build(&workspace.texts);
        let ts = TsResolvers::new(Arc::clone(&workspace));
        Ok(Self {
            workspace,
            ts,
            compile,
            go,
        })
    }

    /// 本次解析使用的工作区根(规范化、已去掉 `\\?\` 前缀的绝对路径)。
    pub fn root(&self) -> &Path {
        &self.workspace.root
    }

    /// 解析一批请求(纯内存,不会失败)。
    pub fn resolve(&self, requests: &[ModuleRequest]) -> Vec<ModuleResolution> {
        let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
        let mut out: Vec<ModuleResolution> = Vec::new();
        for request in requests {
            let key = (request.importer.clone(), request.specifier.clone());
            if !seen.insert(key.clone()) {
                continue;
            }
            let targets = self.resolve_one(&key.0, &key.1);
            out.push(ModuleResolution {
                importer: key.0,
                specifier: key.1,
                targets,
            });
        }
        out.sort_by(|left, right| {
            (&left.importer, &left.specifier).cmp(&(&right.importer, &right.specifier))
        });
        out
    }

    /// 单条解析:按 importer 扩展名分派到 TS/C++/Go。
    fn resolve_one(&self, importer: &str, specifier: &str) -> Vec<String> {
        let Some(importer) = normalize_workspace_path(importer).filter(|path| !path.is_empty())
        else {
            return Vec::new();
        };
        let Some(specifier) = normalize_specifier(specifier) else {
            return Vec::new();
        };
        let mut targets = match ecosystem_of(&importer) {
            Some(Ecosystem::Ts) => self.resolve_ts(&importer, &specifier),
            Some(Ecosystem::Cpp) => self.resolve_cpp(&importer, &specifier),
            Some(Ecosystem::Go) => self.resolve_go(&importer, &specifier),
            None => Vec::new(),
        };
        targets.sort();
        targets.dedup();
        targets
    }

    /// TS/JS:走 `oxc_resolver`(内存 FS)。
    fn resolve_ts(&self, importer: &str, specifier: &str) -> Vec<String> {
        if specifier.contains('\\') {
            return Vec::new();
        }
        let file = self.workspace.abs_of(importer);
        for resolver in self.ts.all() {
            let Ok(resolution) = resolver.resolve_file(&file, specifier) else {
                continue;
            };
            if let Some(target) = self
                .workspace
                .source_of_abs(&resolution.path().to_string_lossy())
            {
                return vec![target];
            }
        }
        Vec::new()
    }

    /// C/C++:按 importer 找 compilation unit 的 include 搜索路径,精确命中 `source_files`。
    fn resolve_cpp(&self, importer: &str, specifier: &str) -> Vec<String> {
        let Some(unit) = self.compile.for_file(importer) else {
            return Vec::new();
        };
        // 站外绝对路径与越出工作区的 `..` 一律不认:搜索路径之外的候选不能猜。
        let Some(relative) = normalize_workspace_path(specifier) else {
            return Vec::new();
        };
        if relative.is_empty() {
            return Vec::new();
        }
        for directory in unit
            .quote_includes
            .iter()
            .chain(unit.includes.iter())
            .chain(unit.system_includes.iter())
        {
            let Some(base) = self.workspace.workspace_relative(directory) else {
                continue;
            };
            let Some(candidate) = join_workspace_path(&base, &relative) else {
                continue;
            };
            if self.workspace.sources.contains(&candidate) {
                return vec![candidate];
            }
        }
        Vec::new()
    }

    /// Go:module/replace 前缀映射 → 站内含 `.go` 文件的目录。
    fn resolve_go(&self, importer: &str, specifier: &str) -> Vec<String> {
        // 相对导入(legacy)与站外绝对路径不属于 module 解析口径。
        if specifier.starts_with('.')
            || specifier.starts_with('/')
            || is_windows_absolute(specifier)
        {
            return Vec::new();
        }
        let Some(directory) = self.go.lookup(importer, specifier) else {
            return Vec::new();
        };
        let directory = directory.trim_matches('/').to_string();
        if directory.is_empty() {
            // 工作区根包:目录归一化后是空串,不能当目标用(空串不是合法目标,也没法和
            // 「没有解析到」区分),改用显式根目录 token [`WORKSPACE_ROOT_TARGET`]。
            // 只有根目录里**真的有扫描到的 `.go` 源文件**时才认:`go.mod` 声明的根不是包。
            return if self.workspace.go_dirs.contains("") {
                vec![WORKSPACE_ROOT_TARGET.to_string()]
            } else {
                Vec::new()
            };
        }
        if !self.workspace.source_dirs.contains(&directory) {
            return Vec::new();
        }
        vec![format!("{directory}/")]
    }
}

/// 两套 oxc 解析器:带 `tsconfig` 自动发现的主解析器,以及一份「无 tsconfig」的兜底。
///
/// 兜底只用于主解析器**报错**的场景(`tsconfig` 非法、扩展名别名等):它只能让结果更保守,
/// 不会凭空造出站内目标。
#[derive(Debug)]
struct TsResolvers {
    with_tsconfig: ResolverGeneric<MemoryFs>,
    plain: ResolverGeneric<MemoryFs>,
}

impl TsResolvers {
    fn new(workspace: Arc<Workspace>) -> Self {
        Self {
            with_tsconfig: ResolverGeneric::new_with_file_system(
                MemoryFs(Arc::clone(&workspace)),
                ts_options(true),
            ),
            plain: ResolverGeneric::new_with_file_system(MemoryFs(workspace), ts_options(false)),
        }
    }

    fn all(&self) -> [&ResolverGeneric<MemoryFs>; 2] {
        [&self.with_tsconfig, &self.plain]
    }
}

/// oxc 解析选项:只开「索引期静态解析」需要的部分。
fn ts_options(with_tsconfig: bool) -> ResolveOptions {
    ResolveOptions {
        // 就近祖先发现 `tsconfig.json`,并原生支持 `references`/`extends`。
        tsconfig: with_tsconfig.then_some(TsconfigDiscovery::Auto),
        extensions: TS_EXTENSIONS.iter().map(|ext| (*ext).to_string()).collect(),
        // `.js` 说明符回溯到 `.ts/.tsx`:TS 的 ESM 写法在源码里就是 `./x.js`。
        extension_alias: vec![
            (
                ".js".to_string(),
                vec![".ts".into(), ".tsx".into(), ".d.ts".into(), ".js".into()],
            ),
            (".jsx".to_string(), vec![".tsx".into(), ".jsx".into()]),
            (".mjs".to_string(), vec![".mts".into(), ".mjs".into()]),
            (".cjs".to_string(), vec![".cts".into(), ".cjs".into()]),
        ],
        // monorepo 里优先源码入口,避免落到 `dist/` 产物(`exports` 仍然优先)。
        main_fields: vec!["source".into(), "module".into(), "main".into()],
        main_files: vec!["index".into()],
        // 只认源码条件:不要把 `.d.ts`(`types`)当成导入目标。
        condition_names: vec![
            "source".into(),
            "import".into(),
            "module".into(),
            "default".into(),
        ],
        // 纯词法解析:不跟随符号链接、不读 `NODE_PATH`,保证确定性与零站外访问。
        symlinks: false,
        node_path: false,
        ..ResolveOptions::default()
    }
}

// ---------------------------------------------------------------------------
// 工作区索引
// ---------------------------------------------------------------------------

/// 工作区相对路径索引 + 供内存 FS 使用的配置文本。
///
/// 不变式:`texts` 的每个 key 都在 `files` 里;`dirs` 包含 `files` 的全部祖先目录与根 `""`。
#[derive(Debug, Default)]
struct Workspace {
    /// 规范化后的绝对根(已去掉 `\\?\` 前缀,用于给 oxc 拼路径)。
    root: PathBuf,
    /// `root` 的归一化字符串(无尾 `/`,用于剥前缀)。
    prefix: String,
    /// 调用方给出的**原始**根(未 `canonicalize`)的归一化字符串。
    ///
    /// 与 [`Self::prefix`] 不同的场景真实存在:macOS 上 `/var/...` 会被
    /// `canonicalize` 成 `/private/var/...`,符号链接路径同理。外部输入
    /// (`compile_commands.json` 的 `directory`、oxc 回报的路径)用的是原始形态,
    /// 只用规范化前缀去剥会全部落空,所以两个前缀都要试。
    given_prefix: String,
    /// 已知存在的文件(源码 + 清单 + `extends`/`references` 链上的配置)。
    files: BTreeSet<String>,
    /// 已知存在的目录(含根 `""`)。
    dirs: BTreeSet<String>,
    /// 只由源码推出的目录(Go 包目标必须命中这里,避免把只有 `go.mod` 的空目录当包)。
    source_dirs: BTreeSet<String>,
    /// 只由 `.go` 源码推出的目录(含根 `""`):Go 根包目标必须命中这里。
    go_dirs: BTreeSet<String>,
    /// 扫描到的源码(可作为导入目标)。
    sources: BTreeSet<String>,
    /// 供内存 FS 读取的文本(`package.json`/`tsconfig.json`/`extends` 链等)。
    texts: BTreeMap<String, String>,
    /// npm 包名 → 包目录(来自扫描到的 `package.json`)。
    packages: BTreeMap<String, String>,
}

impl Workspace {
    fn build(
        io_root: &Path,
        root: &Path,
        given_root: &Path,
        manifests: &[PathBuf],
        source_files: &[PathBuf],
    ) -> Self {
        let mut workspace = Workspace {
            root: root.to_path_buf(),
            prefix: normalize_fs_path(&root.to_string_lossy()).unwrap_or_default(),
            given_prefix: normalize_fs_path(&given_root.to_string_lossy()).unwrap_or_default(),
            ..Workspace::default()
        };

        let mut sources: BTreeSet<String> = BTreeSet::new();
        for source in source_files {
            if let Some(relative) = relative_of(io_root, given_root, source)
                && !relative.is_empty()
            {
                sources.insert(relative);
            }
        }

        let mut manifest_texts: BTreeMap<String, String> = BTreeMap::new();
        for manifest in manifests {
            let Some(relative) = relative_of(io_root, given_root, manifest) else {
                continue;
            };
            if relative.is_empty() || ManifestFileKind::from_path(&relative).is_none() {
                continue;
            }
            if manifest_texts.contains_key(&relative) {
                continue;
            }
            if let Some(text) = read_under_root(io_root, &relative) {
                manifest_texts.insert(relative, text);
            }
        }

        // `extends`/`references` 链要能读到 `tsconfig.base.json` 这类非白名单文件名的配置。
        let config_texts = expand_config_texts(io_root, &manifest_texts);

        let mut files: BTreeSet<String> = BTreeSet::new();
        files.extend(sources.iter().cloned());
        files.extend(manifest_texts.keys().cloned());
        files.extend(config_texts.keys().cloned());

        let mut texts: BTreeMap<String, String> = BTreeMap::new();
        for (rel, text) in &manifest_texts {
            texts.insert(rel.clone(), text.clone());
        }
        for (rel, text) in config_texts {
            texts.insert(rel, text);
        }

        let mut packages: BTreeMap<String, String> = BTreeMap::new();
        for (rel, text) in &manifest_texts {
            if ManifestFileKind::from_path(rel) != Some(ManifestFileKind::PackageJson) {
                continue;
            }
            let Some(name) = package_name(text) else {
                continue;
            };
            packages.entry(name).or_insert_with(|| parent_dir(rel));
        }

        workspace.sources = sources;
        workspace.files = files;
        workspace.dirs = dirs_of(&workspace.files);
        workspace.source_dirs = dirs_of(&workspace.sources);
        // `.go` 文件所在目录(含根 `""`;没有 `.go` 的根目录不会进这个集合):
        // `dirs_of` 总会塞进根 `""`,所以这里按文件取父目录,不能复用它。
        let mut go_dirs: BTreeSet<String> = BTreeSet::new();
        for source in &workspace.sources {
            if source.ends_with(".go") {
                go_dirs.insert(parent_dir(source));
            }
        }
        workspace.go_dirs = go_dirs;
        workspace.texts = texts;
        workspace.packages = packages;
        workspace
    }

    /// 工作区相对路径 → 绝对路径。
    fn abs_of(&self, relative: &str) -> PathBuf {
        let mut path = self.root.clone();
        for segment in relative.split('/').filter(|segment| !segment.is_empty()) {
            path.push(segment);
        }
        path
    }

    /// 绝对路径 → 工作区相对路径(纯词法;不在 `root` 内返回 `None`)。
    ///
    /// Windows 上盘符大小写可能来自不同来源(编译数据库 vs `canonicalize`),故按 ASCII
    /// 忽略大小写比较前缀。
    fn relative(&self, absolute: &str) -> Option<String> {
        let normalized = normalize_fs_path(absolute)?;
        if normalized.is_empty() {
            return None;
        }
        // 规范根与原始根都试一遍:输入可能来自任意一边(macOS 的 `/var` 与
        // `/private/var` 就是同一个目录的两种写法)。
        for prefix in [&self.prefix, &self.given_prefix] {
            if let Some(rest) = strip_root_prefix(&normalized, prefix) {
                return Some(rest);
            }
        }
        None
    }

    /// 相对或绝对形态的目录字符串 → 工作区相对路径(站外/非法返回 `None`)。
    fn workspace_relative(&self, path: &str) -> Option<String> {
        if is_absolute_path_str(path) {
            self.relative(path)
        } else {
            normalize_workspace_path(path)
        }
    }

    /// 把解析结果(可能落在虚拟 `node_modules` 下)映射回真实站内路径。
    fn view(&self, absolute: &str) -> Option<View> {
        let relative = self.relative(absolute)?;
        let segments: Vec<&str> = if relative.is_empty() {
            Vec::new()
        } else {
            relative.split('/').collect()
        };
        let Some(position) = segments.iter().position(|segment| *segment == NODE_MODULES) else {
            return Some(View {
                relative,
                dir_only: false,
            });
        };
        let tail = &segments[position + 1..];
        // `<任意祖先>/node_modules` 本身必须是目录,否则 oxc 根本不会尝试站内包。
        if tail.is_empty() {
            return Some(View {
                relative,
                dir_only: true,
            });
        }
        // `node_modules/@scope` 也只在对得上站内 scope 时才是目录。
        if tail.len() == 1 && tail[0].starts_with('@') {
            let scope = format!("{}/", tail[0]);
            let known_scope = self.packages.keys().any(|name| name.starts_with(&scope));
            if !known_scope {
                return None;
            }
            return Some(View {
                relative,
                dir_only: true,
            });
        }
        let (name, rest) = split_package_name(tail)?;
        let directory = self.packages.get(&name)?;
        let relative = if rest.is_empty() {
            directory.clone()
        } else if directory.is_empty() {
            rest
        } else {
            format!("{directory}/{rest}")
        };
        Some(View {
            relative,
            dir_only: false,
        })
    }

    /// 解析目标 → 站内源码路径(必须存在于 `sources`)。
    fn source_of_abs(&self, absolute: &str) -> Option<String> {
        let view = self.view(absolute)?;
        if view.dir_only {
            return None;
        }
        self.sources
            .contains(&view.relative)
            .then_some(view.relative)
    }
}

/// 内存 FS 的路径视图:虚拟 `node_modules` 已翻译成真实工作区相对路径。
#[derive(Debug, Clone)]
struct View {
    relative: String,
    /// 只作为目录存在(虚拟挂载点),不映射到真实文件。
    dir_only: bool,
}

/// 由文件集合推出全部祖先目录(含根 `""`)。
fn dirs_of(files: &BTreeSet<String>) -> BTreeSet<String> {
    let mut dirs: BTreeSet<String> = BTreeSet::new();
    dirs.insert(String::new());
    for file in files {
        let mut current = file.as_str();
        while let Some(position) = current.rfind('/') {
            current = &current[..position];
            dirs.insert(current.to_string());
        }
    }
    dirs
}

/// `node_modules` 之后的包名与子路径:`@scope/name/rest` 或 `name/rest`。
fn split_package_name(segments: &[&str]) -> Option<(String, String)> {
    let first = *segments.first()?;
    if first.starts_with('@') {
        let second = *segments.get(1)?;
        Some((format!("{first}/{second}"), segments.get(2..)?.join("/")))
    } else {
        Some((first.to_string(), segments.get(1..)?.join("/")))
    }
}

/// `package.json` 里的包名(空/缺失返回 `None`)。
fn package_name(text: &str) -> Option<String> {
    let value: serde_json::Value = parse_jsonc(text)?;
    value
        .get("name")
        .and_then(|name| name.as_str())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

// ---------------------------------------------------------------------------
// 内存 FileSystem
// ---------------------------------------------------------------------------

/// [`oxc_resolver::FileSystem`] 的纯内存实现。
///
/// 只回答「白名单里的路径存在吗」与「读入的配置文本是什么」:
/// - 文件/目录判定来自 [`Workspace`] 的索引;
/// - `read` 只返回 `package.json`/`tsconfig.json` 等已读入的文本,源码内容一律 `NotFound`;
/// - `node_modules` 是虚拟挂载点,指向站内同名包目录(`package.json#exports` 因此可解析);
/// - 不实现符号链接(返回 `NotFound`),`canonicalize` 只做词法归一。
#[derive(Debug)]
struct MemoryFs(Arc<Workspace>);

impl FileSystem for MemoryFs {
    fn new() -> Self {
        Self(Arc::new(Workspace::default()))
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let view = self
            .0
            .view(&path.to_string_lossy())
            .ok_or_else(|| not_found(path))?;
        match self.0.texts.get(&view.relative) {
            Some(text) => Ok(text.as_bytes().to_vec()),
            None => Err(not_found(path)),
        }
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        String::from_utf8(self.read(path)?)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "不是 UTF-8 文本"))
    }

    fn metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        self.stat(path)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        self.stat(path)
    }

    fn read_link(&self, path: &Path) -> std::result::Result<PathBuf, ResolveError> {
        Err(not_found(path).into())
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let view = self
            .0
            .view(&path.to_string_lossy())
            .ok_or_else(|| not_found(path))?;
        Ok(self.0.abs_of(&view.relative))
    }
}

impl MemoryFs {
    fn stat(&self, path: &Path) -> io::Result<FileMetadata> {
        let view = self
            .0
            .view(&path.to_string_lossy())
            .ok_or_else(|| not_found(path))?;
        if view.dir_only {
            return Ok(FileMetadata::new(false, true, false));
        }
        if view.relative.is_empty() || self.0.dirs.contains(&view.relative) {
            return Ok(FileMetadata::new(false, true, false));
        }
        if self.0.files.contains(&view.relative) {
            return Ok(FileMetadata::new(true, false, false));
        }
        Err(not_found(path))
    }
}

fn not_found(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("内存文件系统没有这个路径: {}", path.display()),
    )
}

// ---------------------------------------------------------------------------
// C/C++ 编译数据库
// ---------------------------------------------------------------------------

/// 由白名单清单里的 `compile_commands.json` 构造编译选项表,并把绝对路径拉回工作区相对口径。
fn build_compile_options(workspace: &Workspace) -> CompileOptions {
    let mut inputs: Vec<(String, String)> = Vec::new();
    for (rel, text) in &workspace.texts {
        if ManifestFileKind::from_path(rel) == Some(ManifestFileKind::CompileCommandsJson) {
            inputs.push((rel.clone(), text.clone()));
        }
    }
    inputs.sort_by(|left, right| left.0.cmp(&right.0));
    inputs.dedup_by(|left, right| left.0 == right.0);
    let mut options = parse_compile_options(&inputs);
    options.relativize(&workspace.prefix);
    // 编译数据库里的 `directory` 是原始的绝对路径。macOS 上工作区在 `/var/...` 下时,
    // 规范根是 `/private/var/...`,第一次剥不动;再用原始根试一次(已剥成相对路径的
    // 条目在第二次里不匹配任何前缀,原样保留)。
    options.relativize(&workspace.given_prefix);
    options
}

// ---------------------------------------------------------------------------
// Go module / replace 前缀映射
// ---------------------------------------------------------------------------

/// `go.mod`/`go.work` 的 module 与 replace 前缀映射(纯静态文本,不跑 `go list`)。
#[derive(Debug, Default)]
struct GoIndex {
    /// module path → 工作区相对目录。
    modules: BTreeMap<String, String>,
    /// 各 module 自己的 `replace`(仅对该 module 的 import 生效)。
    module_replaces: BTreeMap<String, Vec<GoReplace>>,
    /// `go.work` 的 `replace`(对工作区全部 module 生效)。
    workspace_replaces: Vec<GoReplace>,
}

/// 一条 `replace old [ver] => new [ver]`。
#[derive(Debug, Clone, PartialEq, Eq)]
struct GoReplace {
    old: String,
    target: GoReplaceTarget,
}

/// `replace` 目标:站内目录或另一个 module path。
#[derive(Debug, Clone, PartialEq, Eq)]
enum GoReplaceTarget {
    Local(String),
    Module(String),
}

impl GoIndex {
    fn build(texts: &BTreeMap<String, String>) -> Self {
        let mut index = GoIndex::default();
        let mut go_mods: Vec<(String, GoDirectives)> = Vec::new();
        let mut go_works: Vec<(String, GoDirectives)> = Vec::new();
        for (rel, text) in texts {
            match ManifestFileKind::from_path(rel) {
                Some(ManifestFileKind::GoMod) => go_mods.push((rel.clone(), scan_go(text))),
                Some(ManifestFileKind::GoWork) => go_works.push((rel.clone(), scan_go(text))),
                _ => {}
            }
        }
        // 输入已按路径排序:`modules` 同名时保留字典序最前的一份,结果确定。
        for (rel, directives) in &go_mods {
            if let Some(module) = &directives.module {
                index
                    .modules
                    .entry(module.clone())
                    .or_insert_with(|| parent_dir(rel));
            }
        }
        for (rel, directives) in &go_mods {
            let Some(module) = &directives.module else {
                continue;
            };
            let base = parent_dir(rel);
            let mut replaces: Vec<GoReplace> = Vec::new();
            for (old, new) in &directives.replaces {
                if let Some(replace) = go_replace(old, new, &base) {
                    replaces.push(replace);
                }
            }
            replaces.sort_by(|left, right| left.old.cmp(&right.old));
            replaces.dedup();
            if !replaces.is_empty() {
                index.module_replaces.insert(module.clone(), replaces);
            }
        }
        for (rel, directives) in &go_works {
            let base = parent_dir(rel);
            for (old, new) in &directives.replaces {
                if let Some(replace) = go_replace(old, new, &base)
                    && !index.workspace_replaces.contains(&replace)
                {
                    index.workspace_replaces.push(replace);
                }
            }
        }
        index
            .workspace_replaces
            .sort_by(|left, right| left.old.cmp(&right.old));
        index.workspace_replaces.dedup();
        index
    }

    /// 按 Go 的解析顺序把 import path 落到站内目录:
    /// 当前 module 的 `replace` → `go.work` 的 `replace` → module 前缀直接匹配。
    fn lookup(&self, importer: &str, path: &str) -> Option<String> {
        if let Some(module) = self.importer_module(importer)
            && let Some(replaces) = self.module_replaces.get(module)
            && let Some(directory) = apply_replaces(replaces, path, &self.modules)
        {
            return Some(directory);
        }
        if let Some(directory) = apply_replaces(&self.workspace_replaces, path, &self.modules) {
            return Some(directory);
        }
        apply_module_prefix(&self.modules, path)
    }

    /// importer 所属 module(按目录前缀最长的胜过短的)。
    fn importer_module(&self, importer: &str) -> Option<&String> {
        let mut best: Option<(&String, usize)> = None;
        for (module, directory) in &self.modules {
            let matched = if directory.is_empty() {
                true
            } else {
                importer == directory
                    || importer
                        .strip_prefix(directory.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
            };
            if !matched {
                continue;
            }
            let depth = directory.matches('/').count() + usize::from(!directory.is_empty());
            if best.is_none_or(|(_, current)| depth > current) {
                best = Some((module, depth));
            }
        }
        best.map(|(module, _)| module)
    }
}

/// 在 replace 表里找最长 `old` 前缀并落目录。
fn apply_replaces(
    replaces: &[GoReplace],
    path: &str,
    modules: &BTreeMap<String, String>,
) -> Option<String> {
    let mut best: Option<(&GoReplace, &str)> = None;
    for replace in replaces {
        let Some(rest) = strip_module_prefix(path, &replace.old) else {
            continue;
        };
        if best.is_none_or(|(current, _)| replace.old.len() > current.old.len()) {
            best = Some((replace, rest));
        }
    }
    let (replace, rest) = best?;
    match &replace.target {
        GoReplaceTarget::Local(directory) => join_workspace_path(directory, rest),
        // module → module 的 replace 只做一跳:目标 module 必须自己也在本批次里。
        GoReplaceTarget::Module(module) => {
            let directory = modules.get(module)?;
            join_workspace_path(directory, rest)
        }
    }
}

/// module 前缀直接匹配(`import "example.com/mod/pkg"` → module 目录 + `/pkg`)。
fn apply_module_prefix(modules: &BTreeMap<String, String>, path: &str) -> Option<String> {
    let mut best: Option<(&String, &str)> = None;
    for (module, directory) in modules {
        let Some(rest) = strip_module_prefix(path, module) else {
            continue;
        };
        if best.is_none_or(|(current, _)| module.len() > current.len()) {
            best = Some((directory, rest));
        }
    }
    let (directory, rest) = best?;
    join_workspace_path(directory, rest)
}

/// `path` 是否等于 `prefix` 或以其 + `/` 开头;返回剩余部分。
fn strip_module_prefix<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    if path == prefix {
        return Some("");
    }
    path.strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix('/'))
}

/// `go.mod`/`go.work` 里读得到的指令(只关心 `module` 与 `replace`)。
#[derive(Debug, Default)]
struct GoDirectives {
    module: Option<String>,
    replaces: Vec<(String, String)>,
}

/// 行扫描器:支持单行指令与 `(...)` 块;`//` 注释先剥掉。
fn scan_go(text: &str) -> GoDirectives {
    let mut directives = GoDirectives::default();
    let mut in_replace_block = false;
    for raw in text.lines() {
        let line = strip_line_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if in_replace_block {
            if line.starts_with(')') {
                in_replace_block = false;
                continue;
            }
            let body = line.trim_end_matches(')').trim();
            if line.ends_with(')') {
                in_replace_block = false;
            }
            push_go_replace(&mut directives, body);
            continue;
        }
        let (keyword, tail) = split_keyword(line);
        let tail = tail.trim();
        match keyword {
            "module" => {
                if let Some(module) = go_token(tail) {
                    directives.module = Some(module);
                }
            }
            "replace" => {
                if let Some(rest) = tail.strip_prefix('(') {
                    let rest = rest.trim();
                    if rest.ends_with(')') {
                        push_go_replace(&mut directives, rest.trim_end_matches(')').trim());
                    } else {
                        in_replace_block = true;
                        if !rest.is_empty() {
                            push_go_replace(&mut directives, rest);
                        }
                    }
                } else if !tail.is_empty() {
                    push_go_replace(&mut directives, tail);
                }
            }
            _ => {}
        }
    }
    directives
}

fn push_go_replace(directives: &mut GoDirectives, body: &str) {
    let Some((left, right)) = body.split_once("=>") else {
        return;
    };
    let (Some(old), Some(new)) = (go_token(left), go_token(right)) else {
        return;
    };
    let entry = (old, new);
    if !directives.replaces.contains(&entry) {
        directives.replaces.push(entry);
    }
}

fn split_keyword(line: &str) -> (&str, &str) {
    match line.find(char::is_whitespace) {
        Some(position) => (&line[..position], line[position..].trim_start()),
        None => (line, ""),
    }
}

fn go_token(body: &str) -> Option<String> {
    body.split_whitespace()
        .next()
        .map(|token| token.trim_matches('"').trim().to_string())
        .filter(|token| !token.is_empty())
}

/// `replace` 行的目标解释:本地路径按声明清单的目录归一,其余当作 module path。
fn go_replace(old: &str, new: &str, base: &str) -> Option<GoReplace> {
    let is_local = new.starts_with("./")
        || new.starts_with("../")
        || new.starts_with('/')
        || new.starts_with(".\\")
        || new.starts_with("..\\")
        || is_windows_absolute(new);
    let target = if is_local {
        GoReplaceTarget::Local(join_workspace_path(base, new)?)
    } else {
        GoReplaceTarget::Module(new.to_string())
    };
    Some(GoReplace {
        old: old.to_string(),
        target,
    })
}

// ---------------------------------------------------------------------------
// importer 生态分派
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ecosystem {
    Ts,
    Cpp,
    Go,
}

/// 按 importer 扩展名决定解析器(`.d.ts` 走 `.ts`)。
fn ecosystem_of(importer: &str) -> Option<Ecosystem> {
    let extension = importer.rsplit('.').next()?.to_ascii_lowercase();
    match extension.as_str() {
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => Some(Ecosystem::Ts),
        "c" | "h" | "cc" | "hh" | "cpp" | "hpp" | "cxx" | "hxx" | "c++" | "h++" | "inl" | "ipp"
        | "tcc" => Some(Ecosystem::Cpp),
        "go" => Some(Ecosystem::Go),
        _ => None,
    }
}

/// 说明符归一化:去空白、拒绝空串/控制字符/URL scheme。
fn normalize_specifier(specifier: &str) -> Option<String> {
    let specifier = specifier.trim();
    if specifier.is_empty() || specifier.chars().any(|ch| ch.is_control()) {
        return None;
    }
    // `node:fs`/`data:...`/`http://...` 这类 URL/内建说明符不属于站内文件解析。
    if let Some(colon) = specifier.find(':') {
        let scheme = &specifier[..colon];
        if !scheme.is_empty()
            && scheme
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
        {
            return None;
        }
    }
    Some(specifier.to_string())
}

// ---------------------------------------------------------------------------
// tsconfig extends / references 闭包
// ---------------------------------------------------------------------------

/// 从扫描到的 `tsconfig.json` 出发,把 `extends`/`references` 指向的 `*.json` 配置也读进来。
///
/// 边界:只读 `root` 内、文件名以 `.json` 结尾、单文件不超过 `DEFAULT_MAX_MANIFEST_BYTES`
/// 的文本;总数不超过 `MAX_CONFIG_FILES`。读失败/非 JSON 只是少一份配置,不中断。
fn expand_config_texts(
    io_root: &Path,
    manifest_texts: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut texts: BTreeMap<String, String> = BTreeMap::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    for (rel, text) in manifest_texts {
        if ManifestFileKind::from_path(rel) == Some(ManifestFileKind::TsconfigJson) {
            texts.insert(rel.clone(), text.clone());
            queue.push_back(rel.clone());
        }
    }
    while let Some(relative) = queue.pop_front() {
        if texts.len() >= MAX_CONFIG_FILES {
            break;
        }
        let Some(text) = texts.get(&relative).cloned() else {
            continue;
        };
        let base = parent_dir(&relative);
        for reference in config_references(&text) {
            let Some(target) = join_workspace_path(&base, &reference) else {
                continue;
            };
            for candidate in config_candidates(&target) {
                if texts.contains_key(&candidate) {
                    continue;
                }
                if texts.len() >= MAX_CONFIG_FILES {
                    break;
                }
                if let Some(text) = read_config_under_root(io_root, &candidate) {
                    texts.insert(candidate.clone(), text);
                    queue.push_back(candidate);
                }
            }
        }
    }
    texts
}

/// `extends`(字符串或字符串数组)与 `references[].path`。
fn config_references(text: &str) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    let Some(value) = parse_jsonc(text) else {
        return out;
    };
    match value.get("extends") {
        Some(serde_json::Value::String(extends)) => {
            out.insert(extends.clone());
        }
        Some(serde_json::Value::Array(items)) => {
            for item in items {
                if let Some(extends) = item.as_str() {
                    out.insert(extends.to_string());
                }
            }
        }
        _ => {}
    }
    if let Some(references) = value.get("references").and_then(|value| value.as_array()) {
        for reference in references {
            if let Some(path) = reference.get("path").and_then(|value| value.as_str()) {
                out.insert(path.to_string());
            }
        }
    }
    out
}

/// `extends` 指向文件(可能省略 `.json`),`references` 指向目录或配置文件。
fn config_candidates(target: &str) -> Vec<String> {
    let target = target.trim_end_matches('/');
    let mut candidates: BTreeSet<String> = BTreeSet::new();
    if target.to_ascii_lowercase().ends_with(".json") {
        candidates.insert(target.to_string());
    }
    candidates.insert(format!("{target}/tsconfig.json"));
    candidates.insert(target.to_string());
    candidates.insert(format!("{target}.json"));
    candidates.into_iter().collect()
}

// ---------------------------------------------------------------------------
// 路径与文本工具
// ---------------------------------------------------------------------------

/// 白名单文本的读取:必须在 `io_root` 内、是普通文件、不超上限、UTF-8。
fn read_under_root(io_root: &Path, relative: &str) -> Option<String> {
    let canonical = fs::canonicalize(io_root.join(workspace_path_buf(relative))).ok()?;
    if !canonical.starts_with(io_root) {
        return None;
    }
    let metadata = fs::metadata(&canonical).ok()?;
    if !metadata.is_file() || metadata.len() > DEFAULT_MAX_MANIFEST_BYTES {
        return None;
    }
    let bytes = fs::read(&canonical).ok()?;
    String::from_utf8(bytes).ok()
}

/// 追加读取配置文件:额外要求文件名以 `.json` 结尾(只服务 `extends`/`references`)。
fn read_config_under_root(io_root: &Path, relative: &str) -> Option<String> {
    if !relative.to_ascii_lowercase().ends_with(".json") {
        return None;
    }
    read_under_root(io_root, relative)
}

fn workspace_path_buf(relative: &str) -> PathBuf {
    let mut path = PathBuf::new();
    for segment in relative.split('/').filter(|segment| !segment.is_empty()) {
        path.push(segment);
    }
    path
}

/// 去掉 Windows `\\?\` / `\\?\UNC\` 前缀(`canonicalize` 的产物 → oxc/展示用的普通绝对路径)。
fn strip_verbatim_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    match path.strip_prefix(r"\\?\") {
        Some(rest) => rest.to_string(),
        None => path.to_string(),
    }
}

/// 清单位置 → 工作区相对路径(绝对/相对两种入参都接受;越出根返回 `None`)。
/// 从归一化绝对路径里剥掉工作区前缀,返回相对路径(去掉尾 `/`)。
///
/// 不是该前缀下的路径返回 `None`;`prefix` 为空同样返回 `None`(空前缀会把任意
/// 绝对路径都"剥"成站内路径,那是越权)。
fn strip_root_prefix(normalized: &str, prefix: &str) -> Option<String> {
    if prefix.is_empty() {
        return None;
    }
    if normalized.len() == prefix.len() && normalized.eq_ignore_ascii_case(prefix) {
        return Some(String::new());
    }
    let head = normalized.get(..prefix.len())?;
    // 前缀后面必须紧跟分隔符,否则 `/var/ws` 会把 `/var/wsx` 也当成站内路径。
    let separator_ok = normalized.as_bytes().get(prefix.len()) == Some(&b'/');
    if !separator_ok || !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = normalized.get(prefix.len() + 1..)?;
    Some(rest.trim_end_matches('/').to_string())
}

fn relative_of(io_root: &Path, given_root: &Path, path: &Path) -> Option<String> {
    for base in [given_root, io_root] {
        if let Ok(rest) = path.strip_prefix(base)
            && let Some(relative) = normalize_workspace_path(&rest.to_string_lossy())
        {
            return Some(relative);
        }
    }
    if path.is_absolute() {
        let canonical = fs::canonicalize(path).ok()?;
        let rest = canonical.strip_prefix(io_root).ok()?;
        return normalize_workspace_path(&rest.to_string_lossy());
    }
    normalize_workspace_path(&path.to_string_lossy())
}

/// 工作区相对路径归一化(拒绝绝对路径与越出根的 `..`;`""`/`"."` 归一为根 `""`)。
fn normalize_workspace_path(raw: &str) -> Option<String> {
    let unified = raw.trim().replace('\\', "/");
    if unified.starts_with('/') || is_windows_absolute(&unified) {
        return None;
    }
    let mut segments: Vec<&str> = Vec::new();
    for segment in unified.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            other => segments.push(other),
        }
    }
    Some(segments.join("/"))
}

/// 绝对/相对文件系统路径归一化(允许绝对路径与开头的 `..`;剥掉 Windows `\\?\` 前缀)。
fn normalize_fs_path(raw: &str) -> Option<String> {
    let mut unified = raw.trim().replace('\\', "/");
    if let Some(rest) = unified.strip_prefix("//?/UNC/") {
        unified = format!("//{rest}");
    } else if let Some(rest) = unified.strip_prefix("//?/") {
        unified = rest.to_string();
    }
    if unified.is_empty() {
        return Some(String::new());
    }
    let mut prefix = String::new();
    let mut rest = unified.as_str();
    if let Some(stripped) = rest.strip_prefix("//") {
        prefix.push_str("//");
        rest = stripped;
    } else if let Some(stripped) = rest.strip_prefix('/') {
        prefix.push('/');
        rest = stripped;
    } else if is_windows_absolute(rest) {
        prefix.push_str(&rest[..2]);
        rest = &rest[2..];
        if let Some(stripped) = rest.strip_prefix('/') {
            rest = stripped;
        }
    }
    let mut segments: Vec<&str> = Vec::new();
    for segment in rest.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if segments.pop().is_none() && prefix.is_empty() {
                    segments.push("..");
                }
            }
            other => segments.push(other),
        }
    }
    let mut out = prefix;
    out.push_str(&segments.join("/"));
    Some(out)
}

/// 以工作区相对路径为基准拼接(`base` 与 `rel` 都相对根)。
fn join_workspace_path(base: &str, rel: &str) -> Option<String> {
    let rel = rel.trim();
    if rel.starts_with('/') || is_windows_absolute(rel) {
        return None;
    }
    let combined = if base.is_empty() {
        rel.to_string()
    } else {
        format!("{base}/{rel}")
    };
    normalize_workspace_path(&combined)
}

fn parent_dir(relative: &str) -> String {
    match relative.rfind('/') {
        Some(position) => relative[..position].to_string(),
        None => String::new(),
    }
}

fn is_windows_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_absolute_path_str(path: &str) -> bool {
    let path = path.trim();
    path.starts_with('/') || path.starts_with('\\') || is_windows_absolute(path)
}

fn strip_line_comment(line: &str) -> &str {
    match line.find("//") {
        Some(position) => &line[..position],
        None => line,
    }
}

/// 宽容 JSON 解析:`tsconfig.json` 允许注释与尾逗号。
fn parse_jsonc(text: &str) -> Option<serde_json::Value> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if let Ok(value) = serde_json::from_str(text) {
        return Some(value);
    }
    serde_json::from_str(&strip_json_comments(text)).ok()
}

/// 去掉 `//`、`/* */` 注释与尾逗号(字符串内的原样保留)。
fn strip_json_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => {
                in_string = true;
                out.push(ch);
            }
            '/' => match chars.peek() {
                Some('/') => {
                    for ch in chars.by_ref() {
                        if ch == '\n' {
                            out.push('\n');
                            break;
                        }
                    }
                }
                Some('*') => {
                    chars.next();
                    let mut previous = '\0';
                    for ch in chars.by_ref() {
                        if previous == '*' && ch == '/' {
                            break;
                        }
                        previous = ch;
                    }
                    out.push(' ');
                }
                _ => out.push(ch),
            },
            _ => out.push(ch),
        }
    }
    strip_trailing_commas(&out)
}

fn strip_trailing_commas(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut escaped = false;
    for (position, ch) in chars.iter().copied().enumerate() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            continue;
        }
        if ch == ','
            && chars[position + 1..]
                .iter()
                .find(|next| !next.is_whitespace())
                .is_some_and(|next| matches!(next, '}' | ']'))
        {
            continue;
        }
        out.push(ch);
    }
    out
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// 建一个临时工作区:路径 → 文本(内容为空也照写,用来表达「文件存在」)。
    fn fixture(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("临时目录");
        for (path, text) in files {
            let full = dir.path().join(path);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).expect("建目录");
            }
            fs::write(&full, text).expect("写文件");
        }
        dir
    }

    fn absolute(root: &Path, files: &[&str]) -> Vec<PathBuf> {
        files.iter().map(|file| root.join(file)).collect()
    }

    fn requests(items: &[(&str, &str)]) -> Vec<ModuleRequest> {
        items
            .iter()
            .map(|(importer, specifier)| ModuleRequest::new(*importer, *specifier))
            .collect()
    }

    fn targets(resolutions: &[ModuleResolution], importer: &str, specifier: &str) -> Vec<String> {
        resolutions
            .iter()
            .find(|resolution| resolution.importer == importer && resolution.specifier == specifier)
            .map(|resolution| resolution.targets.clone())
            .unwrap_or_default()
    }

    #[test]
    fn ts_paths_alias_and_js_to_ts() {
        let dir = fixture(&[
            (
                "tsconfig.json",
                r#"{
                    // 注释与尾逗号都要容忍
                    "compilerOptions": { "baseUrl": ".", "paths": { "@app/*": ["src/app/*"], }, },
                    "include": ["src"],
                }"#,
            ),
            ("src/index.ts", "export {};"),
            ("src/app/util.ts", ""),
            ("src/app/deep/thing.tsx", ""),
        ]);
        let manifests = absolute(dir.path(), &["tsconfig.json"]);
        let sources = absolute(
            dir.path(),
            &["src/index.ts", "src/app/util.ts", "src/app/deep/thing.tsx"],
        );
        let resolutions = resolve_modules(
            dir.path(),
            &manifests,
            &sources,
            &requests(&[
                ("src/index.ts", "@app/util"),
                ("src/index.ts", "@app/deep/thing"),
                ("src/index.ts", "./app/util.js"),
                ("src/index.ts", "./app/util.tsx"),
            ]),
        )
        .expect("解析");

        assert_eq!(
            targets(&resolutions, "src/index.ts", "@app/util"),
            vec!["src/app/util.ts"]
        );
        assert_eq!(
            targets(&resolutions, "src/index.ts", "@app/deep/thing"),
            vec!["src/app/deep/thing.tsx"]
        );
        assert_eq!(
            targets(&resolutions, "src/index.ts", "./app/util.js"),
            vec!["src/app/util.ts"]
        );
        assert!(targets(&resolutions, "src/index.ts", "./app/util.tsx").is_empty());
    }

    #[test]
    fn ts_extends_base_config() {
        let dir = fixture(&[
            (
                "tsconfig.base.json",
                r#"{"compilerOptions":{"baseUrl":".","paths":{"@lib/*":["packages/lib/src/*"]}}}"#,
            ),
            (
                "tsconfig.json",
                r#"{"extends":"./tsconfig.base.json","include":["web"]}"#,
            ),
            ("web/a.ts", ""),
            ("packages/lib/src/x.ts", ""),
        ]);
        let manifests = absolute(dir.path(), &["tsconfig.json"]);
        let sources = absolute(dir.path(), &["web/a.ts", "packages/lib/src/x.ts"]);
        let resolutions = resolve_modules(
            dir.path(),
            &manifests,
            &sources,
            &requests(&[("web/a.ts", "@lib/x")]),
        )
        .expect("解析");

        assert_eq!(
            targets(&resolutions, "web/a.ts", "@lib/x"),
            vec!["packages/lib/src/x.ts"]
        );
    }

    #[test]
    fn ts_solution_style_references() {
        let dir = fixture(&[
            (
                "tsconfig.json",
                r#"{"files":[],"references":[{"path":"./web"}]}"#,
            ),
            (
                "web/tsconfig.json",
                r#"{"compilerOptions":{"baseUrl":".","paths":{"~/*":["src/*"]}},"include":["src"]}"#,
            ),
            ("web/src/a.ts", ""),
            ("web/src/b.ts", ""),
        ]);
        let manifests = absolute(dir.path(), &["tsconfig.json", "web/tsconfig.json"]);
        let sources = absolute(dir.path(), &["web/src/a.ts", "web/src/b.ts"]);
        let resolutions = resolve_modules(
            dir.path(),
            &manifests,
            &sources,
            &requests(&[("web/src/a.ts", "~/b")]),
        )
        .expect("解析");

        assert_eq!(
            targets(&resolutions, "web/src/a.ts", "~/b"),
            vec!["web/src/b.ts"]
        );
    }

    #[test]
    fn ts_package_exports_and_workspace_node_modules() {
        let dir = fixture(&[
            (
                "packages/lib/package.json",
                // 条件导出(`import` 优先于 `default`)+ 通配子路径一起覆盖。
                r#"{"name":"@demo/lib","exports":{".":{"import":"./src/index.ts","default":"./src/index.ts"},"./*":"./src/*.ts"}}"#,
            ),
            ("packages/lib/src/index.ts", ""),
            ("packages/lib/src/util.ts", ""),
            (
                "web/package.json",
                r#"{"name":"@demo/web","exports":{".":"./src/main.ts"}}"#,
            ),
            ("web/src/main.ts", ""),
            ("web/src/page.ts", ""),
        ]);
        let manifests = absolute(
            dir.path(),
            &["packages/lib/package.json", "web/package.json"],
        );
        let sources = absolute(
            dir.path(),
            &[
                "packages/lib/src/index.ts",
                "packages/lib/src/util.ts",
                "web/src/main.ts",
                "web/src/page.ts",
            ],
        );
        let resolutions = resolve_modules(
            dir.path(),
            &manifests,
            &sources,
            &requests(&[
                ("web/src/page.ts", "@demo/lib"),
                ("web/src/page.ts", "@demo/lib/util"),
                ("web/src/page.ts", "@demo/web"),
            ]),
        )
        .expect("解析");

        assert_eq!(
            targets(&resolutions, "web/src/page.ts", "@demo/lib"),
            vec!["packages/lib/src/index.ts"]
        );
        assert_eq!(
            targets(&resolutions, "web/src/page.ts", "@demo/lib/util"),
            vec!["packages/lib/src/util.ts"]
        );
        assert_eq!(
            targets(&resolutions, "web/src/page.ts", "@demo/web"),
            vec!["web/src/main.ts"]
        );
    }

    #[test]
    fn unresolved_external_specifiers_are_empty_and_output_is_deterministic() {
        let dir = fixture(&[("src/a.ts", ""), ("src/b.ts", ""), ("src/c.tsx", "")]);
        let sources = absolute(dir.path(), &["src/a.ts", "src/b.ts", "src/c.tsx"]);
        let resolutions = resolve_modules(
            dir.path(),
            &[],
            &sources,
            &requests(&[
                ("src/a.ts", "react"),
                ("src/a.ts", "node:fs"),
                ("src/a.ts", "/etc/passwd"),
                ("src/a.ts", "./b"),
                ("src/a.ts", "./b"),
                ("src/a.ts", "../escape"),
                ("src/c.tsx", "./b"),
            ]),
        )
        .expect("解析");

        assert!(targets(&resolutions, "src/a.ts", "react").is_empty());
        assert!(targets(&resolutions, "src/a.ts", "node:fs").is_empty());
        assert!(targets(&resolutions, "src/a.ts", "/etc/passwd").is_empty());
        assert!(targets(&resolutions, "src/a.ts", "../escape").is_empty());
        assert_eq!(targets(&resolutions, "src/a.ts", "./b"), vec!["src/b.ts"]);
        assert_eq!(targets(&resolutions, "src/c.tsx", "./b"), vec!["src/b.ts"]);
        // 重复请求只保留一条,且输出按 (importer, specifier) 排序。
        assert_eq!(resolutions.len(), 6);
        assert!(resolutions.windows(2).all(|window| {
            (&window[0].importer, &window[0].specifier)
                <= (&window[1].importer, &window[1].specifier)
        }));
    }

    #[test]
    fn cpp_include_search_paths() {
        let dir = fixture(&[
            ("src/main.cpp", ""),
            ("src/other.cpp", ""),
            ("include/foo.h", ""),
            ("include/dup.h", ""),
            ("src/quote/bar.h", ""),
            ("src/quote/dup.h", ""),
            ("sys/baz.h", ""),
        ]);
        let directory =
            serde_json::to_string(&dir.path().to_string_lossy().to_string()).expect("JSON 路径");
        let compile_commands = format!(
            r#"[{{"directory":{directory},"file":"src/main.cpp","arguments":["clang++","-I","include","-iquote","src/quote","-isystem","sys","-c","src/main.cpp"]}}]"#
        );
        fs::write(dir.path().join("compile_commands.json"), compile_commands)
            .expect("写编译数据库");
        let manifests = absolute(dir.path(), &["compile_commands.json"]);
        let sources = absolute(
            dir.path(),
            &[
                "src/main.cpp",
                "src/other.cpp",
                "include/foo.h",
                "include/dup.h",
                "src/quote/bar.h",
                "src/quote/dup.h",
                "sys/baz.h",
            ],
        );
        let resolutions = resolve_modules(
            dir.path(),
            &manifests,
            &sources,
            &requests(&[
                ("src/main.cpp", "foo.h"),
                ("src/main.cpp", "bar.h"),
                ("src/main.cpp", "baz.h"),
                ("src/main.cpp", "dup.h"),
                ("src/main.cpp", "missing.h"),
                ("src/other.cpp", "foo.h"),
            ]),
        )
        .expect("解析");

        assert_eq!(
            targets(&resolutions, "src/main.cpp", "foo.h"),
            vec!["include/foo.h"]
        );
        assert_eq!(
            targets(&resolutions, "src/main.cpp", "bar.h"),
            vec!["src/quote/bar.h"]
        );
        assert_eq!(
            targets(&resolutions, "src/main.cpp", "baz.h"),
            vec!["sys/baz.h"]
        );
        // `-iquote` 先于 `-I`:同名头文件取 quote 一侧。
        assert_eq!(
            targets(&resolutions, "src/main.cpp", "dup.h"),
            vec!["src/quote/dup.h"]
        );
        assert!(targets(&resolutions, "src/main.cpp", "missing.h").is_empty());
        // 没有 compilation unit 的源文件不猜搜索路径。
        assert!(targets(&resolutions, "src/other.cpp", "foo.h").is_empty());
    }

    #[test]
    fn go_module_and_replace_prefixes() {
        let dir = fixture(&[
            (
                "go.mod",
                "module example.com/app\n\ngo 1.22\n\nreplace example.com/legacy => ./vendor/legacy\n\nreplace example.com/alias => example.com/app\n",
            ),
            (
                "go.work",
                "go 1.22\n\nuse ./svc\n\nreplace example.com/tool => ./tools/tool\n",
            ),
            ("svc/go.mod", "module example.com/svc\n"),
            ("app.go", ""),
            ("cmd/main.go", ""),
            ("pkg/util/util.go", ""),
            ("vendor/legacy/lib/lib.go", ""),
            ("svc/main.go", ""),
            ("tools/tool/x/x.go", ""),
        ]);
        let manifests = absolute(dir.path(), &["go.mod", "go.work", "svc/go.mod"]);
        let sources = absolute(
            dir.path(),
            &[
                "app.go",
                "cmd/main.go",
                "pkg/util/util.go",
                "vendor/legacy/lib/lib.go",
                "svc/main.go",
                "tools/tool/x/x.go",
            ],
        );
        let resolutions = resolve_modules(
            dir.path(),
            &manifests,
            &sources,
            &requests(&[
                ("cmd/main.go", "example.com/app/pkg/util"),
                ("cmd/main.go", "example.com/legacy/lib"),
                ("cmd/main.go", "example.com/alias/pkg/util"),
                ("svc/main.go", "example.com/tool/x"),
                ("svc/main.go", "example.com/app/pkg/util"),
                ("cmd/main.go", "example.com/other/pkg"),
                ("cmd/main.go", "./local"),
                ("cmd/main.go", "example.com/app"),
                ("svc/main.go", "example.com/app"),
            ]),
        )
        .expect("解析");

        assert_eq!(
            targets(&resolutions, "cmd/main.go", "example.com/app/pkg/util"),
            vec!["pkg/util/"]
        );
        assert_eq!(
            targets(&resolutions, "cmd/main.go", "example.com/legacy/lib"),
            vec!["vendor/legacy/lib/"]
        );
        // `replace old => other/module`:目标 module 必须也在本批次里。
        assert_eq!(
            targets(&resolutions, "cmd/main.go", "example.com/alias/pkg/util"),
            vec!["pkg/util/"]
        );
        assert_eq!(
            targets(&resolutions, "svc/main.go", "example.com/tool/x"),
            vec!["tools/tool/x/"]
        );
        // 跨子模块 import 同一工作区 module 也要能落地。
        assert_eq!(
            targets(&resolutions, "svc/main.go", "example.com/app/pkg/util"),
            vec!["pkg/util/"]
        );
        assert!(targets(&resolutions, "cmd/main.go", "example.com/other/pkg").is_empty());
        assert!(targets(&resolutions, "cmd/main.go", "./local").is_empty());
        // 工作区根包没有前缀可写,用规范根目录 token 表示(根目录里确实有 `app.go`)。
        assert_eq!(
            targets(&resolutions, "cmd/main.go", "example.com/app"),
            vec![WORKSPACE_ROOT_TARGET]
        );
        // 跨子模块 import 根包同样落地。
        assert_eq!(
            targets(&resolutions, "svc/main.go", "example.com/app"),
            vec![WORKSPACE_ROOT_TARGET]
        );
    }

    /// 根包只在根目录**真的含 `.go` 源文件**时才算存在:`go.mod` 声明的 module 根不是包。
    #[test]
    fn go_root_package_requires_go_sources_at_root() {
        let dir = fixture(&[
            ("go.mod", "module example.com/app\n"),
            ("cmd/main.go", ""),
            ("pkg/util/util.go", ""),
        ]);
        let manifests = absolute(dir.path(), &["go.mod"]);
        let sources = absolute(dir.path(), &["cmd/main.go", "pkg/util/util.go"]);
        let resolutions = resolve_modules(
            dir.path(),
            &manifests,
            &sources,
            &requests(&[
                ("cmd/main.go", "example.com/app"),
                ("cmd/main.go", "example.com/app/pkg/util"),
            ]),
        )
        .expect("解析");
        assert!(targets(&resolutions, "cmd/main.go", "example.com/app").is_empty());
        // 非根目录口径不变。
        assert_eq!(
            targets(&resolutions, "cmd/main.go", "example.com/app/pkg/util"),
            vec!["pkg/util/"]
        );
    }

    #[test]
    fn source_contents_are_never_read() {
        // 源码内容故意写成非法 JSON/控制字符:解析只该看路径是否存在。
        let dir = fixture(&[
            (
                "tsconfig.json",
                r#"{"compilerOptions":{"paths":{"@x/*":["x/*"]}}}"#,
            ),
            ("a.ts", "\u{0}\u{1}not json at all"),
            ("x/b.ts", "\u{0}also not json"),
        ]);
        let manifests = absolute(dir.path(), &["tsconfig.json"]);
        let sources = absolute(dir.path(), &["a.ts", "x/b.ts"]);
        let resolutions = resolve_modules(
            dir.path(),
            &manifests,
            &sources,
            &requests(&[("a.ts", "@x/b")]),
        )
        .expect("解析");
        assert_eq!(targets(&resolutions, "a.ts", "@x/b"), vec!["x/b.ts"]);
    }

    #[test]
    fn manifest_outside_root_is_ignored() {
        let outside = fixture(&[(
            "tsconfig.json",
            r#"{"compilerOptions":{"paths":{"@x/*":["x/*"]}}}"#,
        )]);
        let dir = fixture(&[("a.ts", ""), ("x/b.ts", "")]);
        let sources = absolute(dir.path(), &["a.ts", "x/b.ts"]);
        let resolutions = resolve_modules(
            dir.path(),
            &[outside.path().join("tsconfig.json")],
            &sources,
            &requests(&[("a.ts", "@x/b")]),
        )
        .expect("解析");
        assert!(targets(&resolutions, "a.ts", "@x/b").is_empty());
    }

    /// 规范根与调用方给的原始根不同时(如 macOS 的 `/var` → `/private/var`、符号链接
    /// 路径),按任意一种形态给出的绝对路径都要能落回工作区相对口径。
    ///
    /// 这是 macOS CI 抓到过的真缺陷:`compile_commands.json` 的 `directory` 用原始形态,
    /// 而剥前缀只认规范形态,导致 C/C++ include 搜索整段失效(静默返回空结果)。
    #[test]
    fn workspace_absorbs_non_canonical_root_form() {
        let canonical = Path::new("/private/var/ws");
        let given = Path::new("/var/ws");
        let workspace = Workspace::build(canonical, canonical, given, &[], &[]);
        for (input, expected) in [
            ("/var/ws/include/foo.h", "include/foo.h"),
            ("/private/var/ws/include/foo.h", "include/foo.h"),
            ("/var/other/foo.h", ""),
        ] {
            let actual = workspace.workspace_relative(input);
            if expected.is_empty() {
                assert_eq!(actual, None, "站外路径不能被当成站内:{input}");
            } else {
                assert_eq!(actual.as_deref(), Some(expected), "{input}");
            }
        }
    }

    #[test]
    fn cpp_importer_is_flagged_for_provenance() {
        let cpp = ModuleResolution {
            importer: "src/main.cpp".to_string(),
            specifier: "foo.h".to_string(),
            targets: vec!["include/foo.h".to_string()],
        };
        assert!(cpp.is_resolved());
        assert_eq!(cpp.target(), Some("include/foo.h"));
        assert!(cpp.is_cpp_importer());
        for importer in ["src/main.ts", "web/src/App.tsx", "cmd/main.go"] {
            let resolution = ModuleResolution {
                importer: importer.to_string(),
                specifier: "./x".to_string(),
                targets: Vec::new(),
            };
            assert!(!resolution.is_resolved());
            assert!(!resolution.is_cpp_importer(), "{importer} 不该标成 C/C++");
        }
    }

    #[test]
    fn path_helpers_are_lexical_and_root_confined() {
        assert_eq!(normalize_workspace_path("./a/../b"), Some("b".to_string()));
        assert_eq!(normalize_workspace_path("../a"), None);
        assert_eq!(normalize_workspace_path("/abs"), None);
        // Windows 绝对路径的归一化与 `manifests.rs` 完全同构(盘符后紧跟段、不再补 `/`),
        // 这样 `CompileOptions::relativize` 用的前缀与编译数据库条目是同一套字符串。
        assert_eq!(
            normalize_fs_path(r"\\?\E:\proj\src\..\web").as_deref(),
            Some("E:proj/web")
        );
        assert_eq!(
            join_workspace_path("include", "../src/x.h").as_deref(),
            Some("src/x.h")
        );
        assert_eq!(
            split_package_name(&["@scope", "pkg", "sub"]),
            Some(("@scope/pkg".into(), "sub".into()))
        );
        assert_eq!(
            split_package_name(&["plain", "sub"]),
            Some(("plain".into(), "sub".into()))
        );
        assert_eq!(split_package_name(&["@scope"]), None);
    }
}
