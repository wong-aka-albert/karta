//! 包清单静态解析(Phase 1 Step 3 的纯静态部分)。
//!
//! 本文件包含:
//! - [`parse_manifests`] —纯输入解析入口(工作区相对路径 + 文本,零磁盘 I/O);
//! - [`StaticManifestProvider`] —[`ManifestProvider`] 实现:只读 `root` 下**白名单**清单,再交给纯函数;
//! - [`is_manifest_path`]/[`manifest_language`] —清单白名单与语言口径(直接复用 core 的
//!   [`ManifestFileKind`](karta_index::ManifestFileKind),三处共用一份字典);
//! - [`entry_candidates`]/[`refine_entry_files`] —包入口的惯例候选,以及"按真实文件表落定";
//! - [`CompilationUnit`]/[`CompileOptions`]/[`parse_compile_commands`] —C/C++ 编译数据库的独立
//!   纯数据 API(`ManifestModel` 没有对应槽位,因此单列,不修改 `karta-index`/`karta-model` 的任何类型);
//! - 内部:各生态清单解析器、workspace 成员展开、依赖对齐与确定性排序。
//!
//! ## 硬边界
//!
//! - **只读文本,不执行任何构建命令**:不跑 `cargo metadata`/`npm`/`go list`/`mvn`/`pytest`。
//!   所有事实都来自清单字面量;拿不到就少一条边,绝不猜。
//! - [`parse_manifests`] 完全不碰磁盘:输入是 `(工作区相对路径, 文本)`;磁盘读取只发生在
//!   [`StaticManifestProvider::load`],且只接受白名单文件名 + 根目录内的规范路径。
//! - 输出 100% 确定:包按 ID、依赖按 `(src, dst, scope)`、警告按字典序排序并去重,
//!   解析顺序只由输入路径排序决定(与输入顺序无关)。
//!
//! ## 包身份与对齐口径
//!
//! - 包 ID = `pkg:<root_path>`,其中 `root_path` 是清单文件父目录(工作区相对、`/` 分隔、
//!   无 `./` 前缀);**根包**统一用 `root_path = ""`、ID = `pkg:.`(不留 `pkg:` 这种半截身份)。
//! - 依赖只连到"同批可识别的包":按包名(Rust `package.name`/npm `name`/Go module path/
//!   PEP 503 归一化名/Maven `artifactId`、`groupId:artifactId`)或规范化后的 `path`/`replace`
//!   目标对齐;对不上就**不产边**,不会凭空造站外包。
//! - `scope`:`dependencies`/`require`/`compile` → [`EdgeScope::Production`];
//!   `dev-dependencies`/`build-dependencies`/`devDependencies`/`peerDependencies`/
//!   `optional-dependencies`/Maven `test`|`provided`/Poetry dev 组 → [`EdgeScope::BuildDev`]。
//!
//! ## 支持的清单
//!
//! | 文件 | 取出的事实 |
//! |---|---|
//! | `Cargo.toml` | `[workspace].members`(含尾通配 `crates/*`)、`exclude`、`[workspace.dependencies]` 继承、`[package].name`、`[lib]`/`[[bin]]`、三类依赖与 `[target.*.*]` |
//! | `package.json` | `name`、`workspaces`(数组或 `{packages}`)、`exports`/`main`/`module`/`source`(入口提示)、`dependencies`/`optionalDependencies`/`devDependencies`/`peerDependencies`、`file:`/`link:`/`npm:` 说明符 |
//! | `go.work` / `go.mod` | `use`、`module`、`require`(单行与块、`// indirect`)、`replace`(单行与块) |
//! | `pom.xml` | `<modules>`、`<artifactId>`/`<groupId>`/`<parent>`、`<dependencies>` 与 `scope` |
//! | `settings.gradle`(`.kts`) | `include`、`project(':x').projectDir = file('...')` |
//! | `pyproject.toml` | `[project].name`/`dependencies`/`optional-dependencies`、Poetry `name`/`dependencies`/dev 组/`path` 依赖 |
//! | `compile_commands.json` | 见 [`parse_compile_commands`] |
//!
//! 白名单里的 `tsconfig.json`(Step 4 的路径解析上下文)与 `compile_commands.json` 由本模块
//! **认领但不产包**:前者留给 TS 路径解析,后者走独立的 [`CompileOptions`] API。
//!
//! ## 入口文件(`entry_file`,工作区相对路径)
//!
//! - Rust:显式 `[lib].path` > 显式 `[[bin]].path` > `src/lib.rs` > `src/main.rs`;
//! - JS/TS:清单里"像源码"的入口提示(`source`/`main`/`module`/`exports`,排除 `dist/` 等产物目录)
//!   优先,否则按惯例 `index.ts` → `index.tsx` → `index.js` → `src/index.ts` → `src/main.tsx`;
//! - Go/Java/Python:纯清单不足以判断,**留空**(主线用 [`refine_entry_files`] 或自己的文件表补)。
//!
//! ## 警告口径
//!
//! 清单解析失败、`[package]`/`artifactId` 缺失、workspace 成员声明了但本批次没有对应清单、
//! 依赖名命中多个包……都进 `warnings`,**不 panic、不中断**其余清单的解析。
//! `path` 依赖指向本批次之外属于正常情况(批次可以只覆盖工作区的一部分),不产生警告噪声。
//!
//! ## 消费的 `karta-index`/`karta-model` 契约
//!
//! - `karta_model::graph::EdgeScope`;
//! - `karta_model::hierarchy::{PackageDescriptor, ManifestDependency, ManifestModel}`;
//! - `karta_index::index::ManifestProvider`(`fs` 特性)。
//!
//! 本模块只把清单事实翻译成这三组纯数据,不做图遍历、不做落盘、不改任何 core 类型;
//! 装配 `HierarchyModel`/`ManifestDep` 边由 `index.rs` 与宿主负责。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use karta_index::ManifestFileKind;
use karta_index::index::ManifestProvider;
use karta_model::graph::EdgeScope;
use karta_model::hierarchy::{ManifestDependency, ManifestModel, PackageDescriptor};
use karta_model::{KartaError, Result};

/// 提供者注册名(参与增量缓存口径,改名会触发全量重建)。
pub const PROVIDER_NAME: &str = "manifests";

/// 单个清单文件的默认读取上限(字节);超过只记警告,不解析。
pub const DEFAULT_MAX_MANIFEST_BYTES: u64 = 8 * 1024 * 1024;

/// JS/TS 入口的惯例首选(纯输入没有文件表时的确定性猜测)。
const DEFAULT_JS_ENTRY: &str = "index.ts";

/// 是否是白名单内的清单路径。
///
/// 直接复用 core 的 [`ManifestFileKind`](karta_index::ManifestFileKind) 发现白名单:
/// 宿主扫文件、提供者读文件、纯函数解析三处共用同一份字典,绝不各自维护一份。
pub fn is_manifest_path(path: &str) -> bool {
    ManifestFileKind::from_path(path).is_some()
}

/// 清单种类对应的语言短名(与 [`karta_model::Language::as_str`] 同一口径)。
///
/// `package.json` 的 TS/JS 之分要看 `devDependencies`/`types` 字段,解析时单独推断;
/// `tsconfig.json`(Step 4 的路径解析上下文)与编译数据库不产出包,故为 `None`。
pub fn manifest_language(kind: ManifestFileKind) -> Option<&'static str> {
    match kind {
        ManifestFileKind::CargoToml => Some("rust"),
        ManifestFileKind::GoWork | ManifestFileKind::GoMod => Some("go"),
        ManifestFileKind::PomXml | ManifestFileKind::SettingsGradle => Some("java"),
        ManifestFileKind::PyprojectToml => Some("python"),
        ManifestFileKind::PackageJson
        | ManifestFileKind::TsconfigJson
        | ManifestFileKind::CompileCommandsJson => None,
    }
}

/// 解析一批清单文本 → [`ManifestModel`]。
///
/// `inputs` 的每一项是 `(工作区相对路径, 文件文本)`;函数**不读磁盘**,可安全用于单测、
/// WASM 侧装配与索引期预解析。同一路径重复出现时以第一次出现为准。
///
/// 任何单份清单的错误都只进 `warnings`;返回的模型始终可用(可能只有部分包)。
pub fn parse_manifests(inputs: &[(String, String)]) -> ManifestModel {
    let mut state = ParseState::default();
    let mut entries: Vec<(String, &str)> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (path, text) in inputs {
        let Some(normalized) = normalize_manifest_path(path) else {
            state.warn(format!(
                "清单路径非法(为空、绝对路径或越出工作区根),已忽略: {path}"
            ));
            continue;
        };
        if !seen.insert(normalized.clone()) {
            continue;
        }
        // 清单可能带 UTF-8 BOM(`Cargo.toml`/`pyproject.toml` 都会被解析器判成语法错)。
        entries.push((normalized, text.trim_start_matches('\u{feff}')));
    }
    // 先排序再解析:输出与输入顺序无关,警告顺序也稳定。
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    for (path, text) in entries {
        let Some(kind) = ManifestFileKind::from_path(&path) else {
            state.warn(format!("{path}: 不是受支持的清单文件,已忽略"));
            continue;
        };
        let root = parent_dir(&path);
        match kind {
            ManifestFileKind::CargoToml => {
                state
                    .cargo
                    .push(parse_cargo(root, path, text, &mut state.warnings));
            }
            ManifestFileKind::PackageJson => {
                state
                    .npm
                    .push(parse_npm(root, path, text, &mut state.warnings));
            }
            ManifestFileKind::GoWork => {
                state
                    .go_work
                    .push(parse_go_work(root, path, text, &mut state.warnings));
            }
            ManifestFileKind::GoMod => {
                state
                    .go_mod
                    .push(parse_go_mod(root, path, text, &mut state.warnings));
            }
            ManifestFileKind::PomXml => {
                state
                    .pom
                    .push(parse_pom(root, path, text, &mut state.warnings));
            }
            ManifestFileKind::SettingsGradle => {
                state.gradle.push(parse_gradle_settings(root, path, text));
            }
            ManifestFileKind::PyprojectToml => {
                state
                    .py
                    .push(parse_pyproject(root, path, text, &mut state.warnings));
            }
            // `compile_commands.json` 在主模型里没有槽位:由 `parse_compile_commands` 单独消费;
            // `tsconfig.json` 是 Step 4 的 TS 路径解析上下文,本模块只认领、不解析。
            ManifestFileKind::CompileCommandsJson | ManifestFileKind::TsconfigJson => {}
        }
    }
    state.finish()
}

/// 某个包的入口文件候选(按惯例排序,工作区相对路径)。
///
/// 纯输入没有文件表,`parse_manifests` 只能给惯例猜测;宿主拿到真实文件集合后,
/// 用本函数逐个 `is_file()` 即可精确落定(见 [`refine_entry_files`])。
pub fn entry_candidates(
    language: Option<&str>,
    root_path: &str,
    package_name: &str,
) -> Vec<String> {
    let relatives: Vec<String> = match language {
        Some("rust") => vec!["src/lib.rs".to_string(), "src/main.rs".to_string()],
        Some("typescript") | Some("javascript") => vec![
            DEFAULT_JS_ENTRY.to_string(),
            "index.tsx".to_string(),
            "index.js".to_string(),
            "src/index.ts".to_string(),
            "src/main.tsx".to_string(),
        ],
        Some("go") => vec!["main.go".to_string()],
        Some("python") => {
            let module = python_module_name(package_name);
            if module.is_empty() {
                vec!["__init__.py".to_string()]
            } else {
                vec![
                    format!("src/{module}/__init__.py"),
                    format!("{module}/__init__.py"),
                    "__init__.py".to_string(),
                ]
            }
        }
        _ => Vec::new(),
    };
    let mut out: Vec<String> = Vec::with_capacity(relatives.len());
    for relative in relatives {
        if let Some(path) = join_workspace(root_path, &relative) {
            out.push(path);
        }
    }
    out
}

/// 用真实文件表(磁盘存在性)修正入口:只做"存在性纠正",不会抹掉已声明的入口。
///
/// `parse_manifests` 保持纯函数;需要精确入口的宿主在拿到 [`ManifestModel`] 之后调用本函数。
/// 磁盘访问只发生在调用方提供的 `root` 之下,候选路径来自 [`entry_candidates`]。
pub fn refine_entry_files(root: &Path, model: &mut ManifestModel) {
    for package in &mut model.packages {
        let candidates = entry_candidates(
            package.language.as_deref(),
            &package.root_path,
            &package.label,
        );
        if candidates.is_empty() {
            continue;
        }
        if let Some(current) = &package.entry_file
            && root.join(current).is_file()
        {
            continue;
        }
        if let Some(found) = candidates
            .iter()
            .find(|candidate| root.join(candidate).is_file())
        {
            package.entry_file = Some(found.clone());
        }
    }
}

// ---------------------------------------------------------------------------
// C/C++ 编译数据库:独立纯数据 API
// ---------------------------------------------------------------------------

/// 一条 compilation unit 的编译选项。
///
/// `includes`/`quote_includes`/`system_includes` 保持**命令行顺序**(搜索顺序有语义),
/// 相对路径已按 `directory`(编译命令的工作目录)拼接,绝对路径原样保留。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompilationUnit {
    /// 编译的源文件(归一化:分隔符 `/`、折叠 `.`/`..`;绝对路径原样保留)。
    pub file: String,
    /// 编译命令的工作目录(归一化)。
    pub directory: String,
    /// `-I` 搜索路径。
    pub includes: Vec<String>,
    /// `-iquote` 搜索路径。
    pub quote_includes: Vec<String>,
    /// `-isystem` 搜索路径。
    pub system_includes: Vec<String>,
    /// `-D` 宏(原样保留 `NAME` / `NAME=VALUE`)。
    pub defines: Vec<String>,
    /// `-std=` 标准(如 `c++20`)。
    pub standard: Option<String>,
    /// `-x` 语言(如 `c++`)。
    pub language: Option<String>,
}

/// 一份编译数据库的纯数据投影。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompileOptions {
    /// 按 `(file, directory)` 排序去重后的编译单元。
    pub units: Vec<CompilationUnit>,
    /// 解析过程中的警告(坏条目、缺字段等),排序去重。
    pub warnings: Vec<String>,
}

impl CompileOptions {
    /// 把绝对路径前缀(`root` 的绝对形态)从 `file`/`directory`/搜索路径里剥掉,
    /// 让结果回到工作区相对口径。不匹配的路径原样保留。
    pub fn relativize(&mut self, absolute_prefix: &str) {
        let Some(prefix) = normalize_fs_path(absolute_prefix) else {
            return;
        };
        let prefix = prefix.trim_end_matches('/').to_string();
        if prefix.is_empty() {
            return;
        }
        for unit in &mut self.units {
            unit.file = strip_absolute_prefix(&unit.file, &prefix);
            unit.directory = strip_absolute_prefix(&unit.directory, &prefix);
            for list in [
                &mut unit.includes,
                &mut unit.quote_includes,
                &mut unit.system_includes,
            ] {
                for item in list.iter_mut() {
                    *item = strip_absolute_prefix(item, &prefix);
                }
            }
        }
    }

    /// 某源文件对应的编译单元(精确匹配 `file`)。
    pub fn for_file(&self, file: &str) -> Option<&CompilationUnit> {
        let wanted = normalize_fs_path(file)?;
        self.units.iter().find(|unit| unit.file == wanted)
    }
}

/// 解析一份 `compile_commands.json` 文本。
///
/// 支持 `arguments`(数组)与 `command`(shell 单行)两种形态;后者按 POSIX 风格引号/转义切分。
/// 坏条目只进 [`CompileOptions::warnings`],不 panic。
pub fn parse_compile_commands(path: &str, text: &str) -> CompileOptions {
    let mut options = CompileOptions::default();
    let mut warnings: BTreeSet<String> = BTreeSet::new();
    let value: serde_json::Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            warnings.insert(format!("{path}: compile_commands.json 解析失败({error})"));
            options.warnings = warnings.into_iter().collect();
            return options;
        }
    };
    let Some(entries) = value.as_array() else {
        warnings.insert(format!("{path}: compile_commands.json 顶层不是数组"));
        options.warnings = warnings.into_iter().collect();
        return options;
    };
    for (position, entry) in entries.iter().enumerate() {
        let Some(object) = entry.as_object() else {
            warnings.insert(format!("{path}: 第 {position} 条不是对象,已忽略"));
            continue;
        };
        let Some(file) = object
            .get("file")
            .and_then(|value| value.as_str())
            .and_then(normalize_fs_path)
            .filter(|file| !file.is_empty())
        else {
            warnings.insert(format!("{path}: 第 {position} 条缺少 file,已忽略"));
            continue;
        };
        let directory = object
            .get("directory")
            .and_then(|value| value.as_str())
            .and_then(normalize_fs_path)
            .unwrap_or_default();
        let mut args: Vec<String> = Vec::new();
        match object.get("arguments").and_then(|value| value.as_array()) {
            Some(arguments) => {
                for argument in arguments {
                    if let Some(text) = argument.as_str() {
                        args.push(text.to_string());
                    }
                }
            }
            None => {
                if let Some(command) = object.get("command").and_then(|value| value.as_str()) {
                    args = split_command_line(command);
                }
            }
        }
        if args.is_empty() {
            warnings.insert(format!(
                "{path}: {file} 既没有 arguments 也没有 command,已忽略"
            ));
            continue;
        }
        options
            .units
            .push(compilation_unit_from_args(&file, &directory, &args));
    }
    options
        .units
        .sort_by(|left, right| (&left.file, &left.directory).cmp(&(&right.file, &right.directory)));
    options
        .units
        .dedup_by(|left, right| left.file == right.file && left.directory == right.directory);
    options.warnings = warnings.into_iter().collect();
    options
}

/// 从批次输入里挑出所有 `compile_commands.json` 并解析(结果按路径拼接)。
pub fn parse_compile_options(inputs: &[(String, String)]) -> CompileOptions {
    let mut entries: Vec<(String, &str)> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (path, text) in inputs {
        let Some(normalized) = normalize_manifest_path(path) else {
            continue;
        };
        if ManifestFileKind::from_path(&normalized) != Some(ManifestFileKind::CompileCommandsJson) {
            continue;
        }
        if seen.insert(normalized.clone()) {
            entries.push((normalized, text.as_str()));
        }
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    let mut merged = CompileOptions::default();
    let mut warnings: BTreeSet<String> = BTreeSet::new();
    for (path, text) in entries {
        let parsed = parse_compile_commands(&path, text);
        merged.units.extend(parsed.units);
        warnings.extend(parsed.warnings);
    }
    merged
        .units
        .sort_by(|left, right| (&left.file, &left.directory).cmp(&(&right.file, &right.directory)));
    merged
        .units
        .dedup_by(|left, right| left.file == right.file && left.directory == right.directory);
    merged.warnings = warnings.into_iter().collect();
    merged
}

/// 由一条 `arguments` 列表构造 [`CompilationUnit`]。
fn compilation_unit_from_args(file: &str, directory: &str, args: &[String]) -> CompilationUnit {
    let mut unit = CompilationUnit {
        file: file.to_string(),
        directory: directory.to_string(),
        ..CompilationUnit::default()
    };
    // 第一个非选项参数是编译器本身,直接跳过。
    let mut index = usize::from(!args.is_empty() && !args[0].starts_with('-'));
    while index < args.len() {
        let argument = &args[index];
        index += 1;
        match argument.as_str() {
            "-I" => {
                if let Some(value) = args.get(index) {
                    push_search_path(&mut unit.includes, directory, value);
                    index += 1;
                }
            }
            "-iquote" => {
                if let Some(value) = args.get(index) {
                    push_search_path(&mut unit.quote_includes, directory, value);
                    index += 1;
                }
            }
            "-isystem" => {
                if let Some(value) = args.get(index) {
                    push_search_path(&mut unit.system_includes, directory, value);
                    index += 1;
                }
            }
            "-D" => {
                if let Some(value) = args.get(index) {
                    push_unique(&mut unit.defines, value.clone());
                    index += 1;
                }
            }
            "-x" => {
                if let Some(value) = args.get(index) {
                    unit.language = Some(value.clone());
                    index += 1;
                }
            }
            "-std" => {
                if let Some(value) = args.get(index) {
                    unit.standard = Some(value.clone());
                    index += 1;
                }
            }
            _ => {
                if let Some(value) = argument.strip_prefix("-I") {
                    push_search_path(&mut unit.includes, directory, value);
                } else if let Some(value) = argument.strip_prefix("-iquote") {
                    push_search_path(&mut unit.quote_includes, directory, value);
                } else if let Some(value) = argument.strip_prefix("-isystem") {
                    push_search_path(&mut unit.system_includes, directory, value);
                } else if let Some(value) = argument.strip_prefix("-D") {
                    push_unique(&mut unit.defines, value.to_string());
                } else if let Some(value) = argument.strip_prefix("-std=") {
                    unit.standard = Some(value.to_string());
                } else if let Some(value) = argument.strip_prefix("--std=") {
                    unit.standard = Some(value.to_string());
                }
            }
        }
    }
    unit
}

fn push_search_path(list: &mut Vec<String>, directory: &str, value: &str) {
    if value.trim().is_empty() {
        return;
    }
    let joined = join_fs(directory, value).unwrap_or_else(|| value.to_string());
    push_unique(list, joined);
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.iter().any(|item| item == &value) {
        list.push(value);
    }
}

/// POSIX 风格命令行切分:支持 `'...'`/`"..."` 引号、反斜杠转义与连续空白。
fn split_command_line(command: &str) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = command.chars();
    while let Some(ch) = chars.next() {
        match quote {
            Some(active) => {
                if ch == active {
                    quote = None;
                } else if ch == '\\' && active == '"' {
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                    }
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch.is_whitespace() {
                    if started {
                        args.push(std::mem::take(&mut current));
                        started = false;
                    }
                } else if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                    started = true;
                } else if ch == '\\' {
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                        started = true;
                    }
                } else {
                    current.push(ch);
                    started = true;
                }
            }
        }
    }
    if started {
        args.push(current);
    }
    args
}

// ---------------------------------------------------------------------------
// 清单提供者
// ---------------------------------------------------------------------------

/// 静态清单提供者:读 `root` 下白名单清单 → [`parse_manifests`]。
///
/// 安全口径:
/// - 只接受 [`ManifestFileKind`](karta_index::ManifestFileKind) 白名单文件名(其余路径连读都不读);
/// - 路径先做词法归一化(拒绝 `..` 逃逸与绝对路径),再用 `canonicalize` 复核真实路径仍在
///   `root` 之内(挡住符号链接逃逸);
/// - 单文件超过 [`DEFAULT_MAX_MANIFEST_BYTES`] 只记警告;
/// - 读失败/非 UTF-8 只进 `warnings`,不影响其它清单。
#[derive(Debug, Clone)]
pub struct StaticManifestProvider {
    max_bytes: u64,
}

impl Default for StaticManifestProvider {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_MANIFEST_BYTES,
        }
    }
}

impl StaticManifestProvider {
    /// 稳定注册名。
    pub const NAME: &'static str = PROVIDER_NAME;

    /// 新建提供者(默认单文件上限)。
    pub fn new() -> Self {
        Self::default()
    }

    /// 调整单文件读取上限(字节)。
    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes.max(1);
        self
    }

    /// 单独加载 C/C++ 编译数据库(`ManifestModel` 没有对应槽位,所以单列一个入口)。
    pub fn load_compile_options(
        &self,
        root: &Path,
        manifests: &[PathBuf],
    ) -> Result<CompileOptions> {
        let batch = self.read_batch(root, manifests, |kind| {
            kind == ManifestFileKind::CompileCommandsJson
        })?;
        let mut options = parse_compile_options(&batch.inputs);
        let mut warnings: BTreeSet<String> = batch.warnings.into_iter().collect();
        warnings.extend(options.warnings);
        options.warnings = warnings.into_iter().collect();
        Ok(options)
    }

    /// 白名单读盘:返回 `(相对路径, 文本)` 批次 + 读取阶段警告。
    ///
    /// `accept` 决定本入口消费哪些种类:`tsconfig.json`(Step 4)与编译数据库在白名单内,
    /// 但主模型不消费它们,所以直接跳过、连读都不读,也不产生警告噪声。
    fn read_batch(
        &self,
        root: &Path,
        manifests: &[PathBuf],
        accept: fn(ManifestFileKind) -> bool,
    ) -> Result<BatchRead> {
        let canonical_root = fs::canonicalize(root).map_err(KartaError::Io)?;
        if !canonical_root.is_dir() {
            return Err(KartaError::NotFound(format!(
                "工作区根不是目录: {}",
                root.display()
            )));
        }
        let mut warnings: Vec<String> = Vec::new();
        let mut relatives: BTreeSet<String> = BTreeSet::new();
        for manifest in manifests {
            let raw = manifest.to_string_lossy().to_string();
            let relative = manifest
                .strip_prefix(root)
                .or_else(|_| manifest.strip_prefix(&canonical_root))
                .map(|path| path.to_string_lossy().to_string())
                .unwrap_or_else(|_| raw.clone());
            let Some(relative) = normalize_manifest_path(&relative) else {
                warnings.push(format!(
                    "清单路径非法(为空、绝对路径或越出工作区根),已忽略: {raw}"
                ));
                continue;
            };
            let Some(kind) = ManifestFileKind::from_path(&relative) else {
                warnings.push(format!("{relative}: 不是受支持的清单文件,已忽略"));
                continue;
            };
            if !accept(kind) {
                continue;
            }
            relatives.insert(relative);
        }
        let mut inputs: Vec<(String, String)> = Vec::new();
        for relative in relatives {
            let candidate = canonical_root.join(&relative);
            let canonical = match fs::canonicalize(&candidate) {
                Ok(path) => path,
                Err(_) => {
                    warnings.push(format!("{relative}: 清单不存在或不可读,已忽略"));
                    continue;
                }
            };
            if !canonical.starts_with(&canonical_root) {
                warnings.push(format!("{relative}: 真实路径越出工作区根(符号链接),已忽略"));
                continue;
            }
            let metadata = match fs::metadata(&canonical) {
                Ok(metadata) => metadata,
                Err(_) => {
                    warnings.push(format!("{relative}: 清单元数据不可读,已忽略"));
                    continue;
                }
            };
            if !metadata.is_file() {
                warnings.push(format!("{relative}: 不是普通文件,已忽略"));
                continue;
            }
            if metadata.len() > self.max_bytes {
                warnings.push(format!(
                    "{relative}: 清单超过 {} 字节上限,已跳过",
                    self.max_bytes
                ));
                continue;
            }
            let bytes = match fs::read(&canonical) {
                Ok(bytes) => bytes,
                Err(_) => {
                    warnings.push(format!("{relative}: 清单读取失败,已忽略"));
                    continue;
                }
            };
            match String::from_utf8(bytes) {
                Ok(text) => inputs.push((relative, text)),
                Err(_) => warnings.push(format!("{relative}: 清单不是 UTF-8 文本,已忽略")),
            }
        }
        Ok(BatchRead { inputs, warnings })
    }
}

impl ManifestProvider for StaticManifestProvider {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn load(&self, root: &Path, manifests: &[PathBuf]) -> Result<ManifestModel> {
        let batch = self.read_batch(root, manifests, |kind| {
            !matches!(
                kind,
                ManifestFileKind::TsconfigJson | ManifestFileKind::CompileCommandsJson
            )
        })?;
        let mut model = parse_manifests(&batch.inputs);
        model.warnings.extend(batch.warnings);
        model.warnings.sort();
        model.warnings.dedup();
        Ok(model)
    }

    fn resolve_modules(
        &self,
        root: &Path,
        manifests: &[PathBuf],
        source_files: &[PathBuf],
        imports: &[karta_index::UnresolvedRef],
    ) -> Result<Vec<karta_index::ModuleResolution>> {
        let requests: Vec<super::super::module_resolver::ModuleRequest> = imports
            .iter()
            .map(|import| super::super::module_resolver::ModuleRequest {
                importer: import.file.clone(),
                specifier: import.name.clone(),
            })
            .collect();
        let resolved = super::super::module_resolver::resolve_modules(
            root,
            manifests,
            source_files,
            &requests,
        )?;
        let mut output = Vec::new();
        for resolution in resolved {
            let provenance = if resolution.is_cpp_importer() {
                karta_model::Provenance::ExactCompiler
            } else {
                karta_model::Provenance::StaticNormalized
            };
            let importer = format!("file:{}", resolution.importer);
            for target in resolution.targets {
                output.push(karta_index::ModuleResolution {
                    importer: importer.clone(),
                    specifier: resolution.specifier.clone(),
                    target,
                    provenance,
                });
            }
        }
        output.sort();
        output.dedup();
        Ok(output)
    }
}

/// 读盘批次与读取阶段警告。
struct BatchRead {
    inputs: Vec<(String, String)>,
    warnings: Vec<String>,
}

// ---------------------------------------------------------------------------
// 内部模型
// ---------------------------------------------------------------------------

/// 解析中间状态:按生态分桶,最后统一合并(跨生态的依赖对齐需要先看全量包表)。
#[derive(Debug, Default)]
struct ParseState {
    cargo: Vec<CargoManifest>,
    npm: Vec<NpmManifest>,
    go_work: Vec<GoWorkManifest>,
    go_mod: Vec<GoModManifest>,
    pom: Vec<PomManifest>,
    gradle: Vec<GradleSettings>,
    py: Vec<PyProjectManifest>,
    deps: Vec<RawDep>,
    warnings: BTreeSet<String>,
}

impl ParseState {
    fn warn(&mut self, message: String) {
        self.warnings.insert(message);
    }

    /// 合并成最终模型:包表 → 名称索引 → 依赖对齐 → 确定性排序。
    fn finish(self) -> ManifestModel {
        let ParseState {
            cargo,
            npm,
            go_work,
            go_mod,
            pom,
            gradle,
            py,
            mut deps,
            mut warnings,
        } = self;

        // 1) 包表:清单派生 + Gradle include 合成(合成的包不覆盖已有清单包)。
        let mut packages: BTreeMap<String, PendingPackage> = BTreeMap::new();
        let mut cargo_roots: Vec<String> = Vec::new();
        for manifest in &cargo {
            let Some(package) = &manifest.package else {
                continue;
            };
            cargo_roots.push(manifest.root.clone());
            insert_package(
                &mut packages,
                PendingPackage {
                    root: manifest.root.clone(),
                    label: package.name.clone(),
                    keys: vec![package.name.clone()],
                    language: Some("rust"),
                    entry: manifest.entry_file(),
                },
            );
        }
        let mut npm_roots: Vec<String> = Vec::new();
        for manifest in &npm {
            let Some(name) = &manifest.name else {
                continue;
            };
            npm_roots.push(manifest.root.clone());
            insert_package(
                &mut packages,
                PendingPackage {
                    root: manifest.root.clone(),
                    label: name.clone(),
                    keys: vec![name.clone()],
                    language: manifest.language,
                    entry: manifest.entry_file(),
                },
            );
        }
        let mut go_roots: Vec<String> = Vec::new();
        for manifest in &go_mod {
            let Some(module) = &manifest.module else {
                warnings.insert(format!(
                    "{}: go.mod 缺少 module 声明,已忽略该包",
                    manifest.path
                ));
                continue;
            };
            go_roots.push(manifest.root.clone());
            insert_package(
                &mut packages,
                PendingPackage {
                    root: manifest.root.clone(),
                    label: go_label(module),
                    keys: vec![module.clone()],
                    language: Some("go"),
                    entry: None,
                },
            );
        }
        let mut pom_roots: Vec<String> = Vec::new();
        for manifest in &pom {
            let Some(artifact) = &manifest.artifact else {
                warnings.insert(format!(
                    "{}: pom.xml 缺少 <artifactId>,已忽略该包",
                    manifest.path
                ));
                continue;
            };
            pom_roots.push(manifest.root.clone());
            let mut keys = vec![artifact.clone()];
            if let Some(group) = &manifest.group {
                keys.push(format!("{group}:{artifact}"));
            }
            insert_package(
                &mut packages,
                PendingPackage {
                    root: manifest.root.clone(),
                    label: artifact.clone(),
                    keys,
                    language: Some("java"),
                    entry: None,
                },
            );
        }
        let mut py_roots: Vec<String> = Vec::new();
        for manifest in &py {
            let Some(name) = &manifest.name else {
                continue;
            };
            py_roots.push(manifest.root.clone());
            let mut keys = vec![name.clone()];
            let normalized = python_key(name);
            if !keys.contains(&normalized) {
                keys.push(normalized);
            }
            insert_package(
                &mut packages,
                PendingPackage {
                    root: manifest.root.clone(),
                    label: name.clone(),
                    keys,
                    language: Some("python"),
                    entry: None,
                },
            );
        }
        for settings in &gradle {
            for root in settings.project_roots(&mut warnings) {
                if packages.contains_key(&root) {
                    continue;
                }
                let label = dir_label(&root);
                insert_package(
                    &mut packages,
                    PendingPackage {
                        root: root.clone(),
                        label: label.clone(),
                        keys: vec![label],
                        language: Some("java"),
                        entry: None,
                    },
                );
            }
        }

        // 2) workspace 成员(用于歧义消解与"声明了但没扫到"的告警)。
        let mut members: BTreeSet<String> = BTreeSet::new();
        for manifest in &cargo {
            if manifest.members.is_empty() {
                continue;
            }
            let (roots, missing) = expand_members(
                &manifest.root,
                &manifest.members,
                &manifest.excludes,
                &cargo_roots,
            );
            for spec in missing {
                warnings.insert(format!(
                    "{}: workspace member `{spec}` 在本批次未发现对应的 Cargo.toml",
                    manifest.path
                ));
            }
            members.extend(roots);
        }
        for manifest in &npm {
            if manifest.workspaces.is_empty() {
                continue;
            }
            let (roots, missing) =
                expand_members(&manifest.root, &manifest.workspaces, &[], &npm_roots);
            for spec in missing {
                warnings.insert(format!(
                    "{}: workspaces 条目 `{spec}` 在本批次未发现对应的 package.json",
                    manifest.path
                ));
            }
            members.extend(roots);
        }
        for manifest in &pom {
            if manifest.modules.is_empty() {
                continue;
            }
            let (roots, missing) =
                expand_members(&manifest.root, &manifest.modules, &[], &pom_roots);
            for spec in missing {
                warnings.insert(format!(
                    "{}: <module> `{spec}` 在本批次未发现对应的 pom.xml",
                    manifest.path
                ));
            }
            members.extend(roots);
        }
        for settings in &go_work {
            if settings.uses.is_empty() {
                continue;
            }
            let (roots, missing) = expand_members(&settings.root, &settings.uses, &[], &go_roots);
            for spec in missing {
                warnings.insert(format!(
                    "{}: go.work use `{spec}` 在本批次未发现对应的 go.mod",
                    settings.path
                ));
            }
            members.extend(roots);
        }

        // 3) 各生态依赖 → 统一的 RawDep。Cargo 顺带补齐 `workspace = true` 继承。
        let workspace_deps = collect_workspace_dependencies(&cargo);
        deps.extend(cargo_dependencies(&cargo, &workspace_deps, &mut warnings));
        for manifest in &npm {
            deps.extend(manifest.deps.iter().cloned());
        }
        for manifest in &py {
            deps.extend(manifest.deps.iter().cloned());
        }
        for manifest in &go_mod {
            for module in &manifest.requires {
                deps.push(RawDep {
                    src: manifest.root.clone(),
                    target: RawTarget::GoModule(module.clone()),
                    scope: EdgeScope::Production,
                });
            }
        }
        for manifest in &pom {
            if let Some(parent) = &manifest.parent {
                deps.push(RawDep {
                    src: manifest.root.clone(),
                    target: RawTarget::Maven {
                        group: parent.group.clone(),
                        artifact: parent.artifact.clone(),
                    },
                    scope: EdgeScope::BuildDev,
                });
            }
            for dependency in &manifest.deps {
                deps.push(RawDep {
                    src: manifest.root.clone(),
                    target: RawTarget::Maven {
                        group: dependency.coordinate.group.clone(),
                        artifact: dependency.coordinate.artifact.clone(),
                    },
                    scope: dependency.scope,
                });
            }
        }

        // 4) 名称索引 + Go 短名索引。
        let mut index: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (root, package) in &packages {
            for key in &package.keys {
                index.entry(key.clone()).or_default().insert(root.clone());
            }
        }

        // 5) Go replace 表:模块自身优先,其次 go.work。
        let mut go_own: BTreeMap<String, Vec<GoReplace>> = BTreeMap::new();
        for manifest in &go_mod {
            if !manifest.replaces.is_empty() {
                go_own.insert(manifest.root.clone(), manifest.replaces.clone());
            }
        }
        let mut go_shared: Vec<GoReplace> = Vec::new();
        for settings in &go_work {
            go_shared.extend(settings.replaces.iter().cloned());
        }

        // 6) 依赖对齐。
        let mut linker = Linker {
            packages: &packages,
            index,
            members,
            go_own,
            go_shared,
            warnings,
        };
        let mut dependencies: Vec<ManifestDependency> = Vec::new();
        for dep in &deps {
            if !linker.packages.contains_key(&dep.src) {
                continue;
            }
            let Some(dst) = linker.resolve(dep) else {
                continue;
            };
            if dst == dep.src {
                continue;
            }
            dependencies.push(ManifestDependency {
                src_package: package_id(&dep.src),
                dst_package: package_id(&dst),
                scope: dep.scope,
            });
        }
        dependencies.sort_by(|left, right| {
            (&left.src_package, &left.dst_package, left.scope).cmp(&(
                &right.src_package,
                &right.dst_package,
                right.scope,
            ))
        });
        dependencies.dedup_by(|left, right| {
            left.src_package == right.src_package
                && left.dst_package == right.dst_package
                && left.scope == right.scope
        });
        let warnings = linker.warnings;

        // 7) 组装:包按 ID、依赖按 (src, dst, scope)、警告按字典序,全部去重。
        //    最后再走一次 `ManifestModel::normalize()`,与 core 的规范排序保持单一事实来源。
        let mut model = ManifestModel {
            packages: packages
                .values()
                .map(|package| PackageDescriptor {
                    id: package_id(&package.root),
                    label: package.label.clone(),
                    root_path: package.root.clone(),
                    language: package.language.map(|language| language.to_string()),
                    entry_file: package.entry.clone(),
                })
                .collect(),
            dependencies,
            warnings: warnings.into_iter().collect(),
        };
        model.normalize();
        model
    }
}

/// 待落地的包(跨清单合并前的形态)。
#[derive(Debug, Clone)]
struct PendingPackage {
    root: String,
    label: String,
    /// 依赖对齐键(Cargo/npm/Python 包名、Go module path、Maven artifactId 等)。
    keys: Vec<String>,
    language: Option<&'static str>,
    entry: Option<String>,
}

impl PendingPackage {
    /// 同一目录多份清单时合并:键取并集,名称/语言/入口先到先得。
    fn merge(&mut self, other: PendingPackage) {
        for key in other.keys {
            if !self.keys.contains(&key) {
                self.keys.push(key);
            }
        }
        if self.language.is_none() {
            self.language = other.language;
        }
        if self.entry.is_none() {
            self.entry = other.entry;
        }
        if self.label.is_empty() {
            self.label = other.label;
        }
    }
}

fn insert_package(packages: &mut BTreeMap<String, PendingPackage>, package: PendingPackage) {
    match packages.get_mut(&package.root) {
        Some(existing) => existing.merge(package),
        None => {
            packages.insert(package.root.clone(), package);
        }
    }
}

/// 依赖目标(对齐前)。
#[derive(Debug, Clone, PartialEq, Eq)]
enum RawTarget {
    /// 按通用名称键对齐(包名 / 模块全路径 / PEP 503 名)。
    Name(String),
    /// 按已归一化的站内包根路径对齐。
    Path(String),
    /// Go module 路径:先过 `replace`,再按全路径、短名对齐。
    GoModule(String),
    /// Maven 坐标:先按 `groupId:artifactId`,再退回 `artifactId`。
    Maven {
        group: Option<String>,
        artifact: String,
    },
}

/// 一条待对齐的依赖。
#[derive(Debug, Clone)]
struct RawDep {
    src: String,
    target: RawTarget,
    scope: EdgeScope,
}

/// 依赖解析器(只做同批包表内的对齐,绝不造站外包)。
struct Linker<'a> {
    packages: &'a BTreeMap<String, PendingPackage>,
    index: BTreeMap<String, BTreeSet<String>>,
    members: BTreeSet<String>,
    go_own: BTreeMap<String, Vec<GoReplace>>,
    go_shared: Vec<GoReplace>,
    warnings: BTreeSet<String>,
}

impl Linker<'_> {
    fn resolve(&mut self, dep: &RawDep) -> Option<String> {
        match &dep.target {
            RawTarget::Name(key) => self.by_name(key),
            RawTarget::Path(root) => self.by_path(root),
            RawTarget::GoModule(module) => self.by_go_module(&dep.src, module),
            RawTarget::Maven { group, artifact } => {
                let mut found = None;
                if let Some(group) = group {
                    found = self.by_name(&format!("{group}:{artifact}"));
                }
                if found.is_none() {
                    found = self.by_name(artifact);
                }
                found
            }
        }
    }

    fn by_name(&mut self, key: &str) -> Option<String> {
        let candidates = self.index.get(key).cloned().unwrap_or_default();
        self.pick(key, candidates)
    }

    fn by_path(&self, root: &str) -> Option<String> {
        self.packages.contains_key(root).then(|| root.to_string())
    }

    /// Go `require` 对齐:`replace`(模块自身 → go.work)→ 全路径 → 短名。
    fn by_go_module(&mut self, src: &str, module: &str) -> Option<String> {
        let mut current = module.to_string();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for _ in 0..4 {
            if !seen.insert(current.clone()) {
                return None;
            }
            let replacement = self
                .go_own
                .get(src)
                .and_then(|list| list.iter().find(|replace| replace.old == current))
                .cloned()
                .or_else(|| {
                    self.go_shared
                        .iter()
                        .find(|replace| replace.old == current)
                        .cloned()
                });
            match replacement.map(|replace| replace.target) {
                Some(GoReplaceTarget::Path(root)) => return self.by_path(&root),
                Some(GoReplaceTarget::Module(next)) => {
                    current = next;
                    continue;
                }
                None => return self.by_name(&current),
            }
        }
        None
    }

    /// 同名多包时按"workspace 成员优先 → 路径更浅 → 字典序"确定选择,并留告警。
    fn pick(&mut self, key: &str, candidates: BTreeSet<String>) -> Option<String> {
        if candidates.is_empty() {
            return None;
        }
        if candidates.len() == 1 {
            return candidates.iter().next().cloned();
        }
        let members = &self.members;
        let chosen = candidates
            .iter()
            .min_by_key(|root| {
                (
                    !members.contains(*root),
                    root.split('/').count(),
                    (*root).clone(),
                )
            })
            .cloned();
        let joined = candidates
            .iter()
            .cloned()
            .collect::<Vec<String>>()
            .join(", ");
        self.warnings.insert(format!(
            "名称 `{key}` 命中多个包({joined}),按 workspace 成员优先 + 路径深度 + 字典序选择"
        ));
        chosen
    }
}

// ---------------------------------------------------------------------------
// Rust / Cargo.toml
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct CargoManifest {
    root: String,
    path: String,
    package: Option<CargoPackage>,
    members: Vec<String>,
    excludes: Vec<String>,
    workspace_deps: BTreeMap<String, CargoDepSpec>,
    deps: Vec<CargoDepEntry>,
}

#[derive(Debug, Default, Clone)]
struct CargoPackage {
    name: String,
    lib_path: Option<String>,
    bin_paths: Vec<String>,
    has_lib: bool,
    has_bin: bool,
}

#[derive(Debug, Default, Clone)]
struct CargoDepSpec {
    path: Option<String>,
    package: Option<String>,
    workspace: bool,
}

#[derive(Debug, Clone)]
struct CargoDepEntry {
    key: String,
    spec: CargoDepSpec,
    scope: EdgeScope,
}

#[derive(Debug, Clone)]
struct WorkspaceDependency {
    root: String,
    spec: CargoDepSpec,
}

impl CargoManifest {
    /// 包入口:显式 `[lib].path` > 显式 `[[bin]].path` > 惯例 `src/lib.rs` / `src/main.rs`。
    fn entry_file(&self) -> Option<String> {
        let package = self.package.as_ref()?;
        let relative = package
            .lib_path
            .clone()
            .or_else(|| package.bin_paths.first().cloned())
            .unwrap_or_else(|| {
                if package.has_lib || !package.has_bin {
                    "src/lib.rs".to_string()
                } else {
                    "src/main.rs".to_string()
                }
            });
        join_workspace(&self.root, &relative)
    }
}

fn parse_cargo(
    root: String,
    path: String,
    text: &str,
    warnings: &mut BTreeSet<String>,
) -> CargoManifest {
    let mut manifest = CargoManifest {
        root,
        path: path.clone(),
        ..CargoManifest::default()
    };
    let table: toml::Table = match toml::from_str(text) {
        Ok(table) => table,
        Err(error) => {
            warnings.insert(format!("{path}: TOML 解析失败({error})"));
            return manifest;
        }
    };
    if let Some(package_table) = table_of(&table, "package") {
        match string_of(package_table, "name") {
            Some(name) => {
                let mut package = CargoPackage {
                    name,
                    ..CargoPackage::default()
                };
                if let Some(lib_table) = table_of(&table, "lib") {
                    package.has_lib = true;
                    package.lib_path = string_of(lib_table, "path");
                }
                if let Some(bins) = table.get("bin").and_then(|value| value.as_array()) {
                    package.has_bin = true;
                    for bin in bins {
                        let Some(bin) = bin.as_table() else {
                            continue;
                        };
                        let bin_path = string_of(bin, "path").or_else(|| {
                            string_of(bin, "name").map(|name| format!("src/bin/{name}.rs"))
                        });
                        if let Some(bin_path) = bin_path {
                            package.bin_paths.push(bin_path);
                        }
                    }
                }
                manifest.package = Some(package);
            }
            None => {
                warnings.insert(format!("{path}: [package] 缺少 name,已忽略该包"));
            }
        }
    }
    if let Some(workspace) = table_of(&table, "workspace") {
        manifest.members = array_of_strings(workspace.get("members"));
        manifest.excludes = array_of_strings(workspace.get("exclude"));
        if let Some(dependencies) = table_of(workspace, "dependencies") {
            for (key, value) in dependencies.iter() {
                manifest
                    .workspace_deps
                    .insert(key.clone(), cargo_dep_spec(value));
            }
        }
    }
    collect_cargo_dependency_tables(&table, &mut manifest.deps);
    if let Some(targets) = table_of(&table, "target") {
        for (_cfg, value) in targets.iter() {
            let Some(target) = value.as_table() else {
                continue;
            };
            collect_cargo_dependency_tables(target, &mut manifest.deps);
        }
    }
    manifest
}

/// 收集普通与 `[target.*]` 下的三类依赖(dev/build 一律 `BuildDev`)。
fn collect_cargo_dependency_tables(table: &toml::Table, out: &mut Vec<CargoDepEntry>) {
    for (key, scope) in [
        ("dependencies", EdgeScope::Production),
        ("dev-dependencies", EdgeScope::BuildDev),
        ("build-dependencies", EdgeScope::BuildDev),
    ] {
        let Some(dependencies) = table_of(table, key) else {
            continue;
        };
        for (name, value) in dependencies.iter() {
            out.push(CargoDepEntry {
                key: name.clone(),
                spec: cargo_dep_spec(value),
                scope,
            });
        }
    }
}

fn cargo_dep_spec(value: &toml::Value) -> CargoDepSpec {
    let mut spec = CargoDepSpec::default();
    if let Some(table) = value.as_table() {
        spec.path = string_of(table, "path");
        spec.package = string_of(table, "package");
        spec.workspace = table
            .get("workspace")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
    }
    spec
}

/// `[workspace.dependencies]` 继承表(同名多份时先到先得,解析顺序已按路径排序)。
fn collect_workspace_dependencies(
    cargo: &[CargoManifest],
) -> BTreeMap<String, WorkspaceDependency> {
    let mut out: BTreeMap<String, WorkspaceDependency> = BTreeMap::new();
    for manifest in cargo {
        for (key, spec) in &manifest.workspace_deps {
            out.entry(key.clone())
                .or_insert_with(|| WorkspaceDependency {
                    root: manifest.root.clone(),
                    spec: spec.clone(),
                });
        }
    }
    out
}

/// 把 Cargo 依赖条目变成 [`RawDep`],顺便完成 `workspace = true` 的继承。
fn cargo_dependencies(
    cargo: &[CargoManifest],
    workspace_deps: &BTreeMap<String, WorkspaceDependency>,
    warnings: &mut BTreeSet<String>,
) -> Vec<RawDep> {
    let mut out: Vec<RawDep> = Vec::new();
    for manifest in cargo {
        if manifest.package.is_none() {
            continue;
        }
        for entry in &manifest.deps {
            let mut spec = entry.spec.clone();
            let mut base = manifest.root.clone();
            if spec.workspace {
                let Some(inherited) = workspace_deps.get(&entry.key) else {
                    warnings.insert(format!(
                        "{}: 依赖 `{}` 声明 workspace = true,但本批次没有对应的 [workspace.dependencies]",
                        manifest.path, entry.key
                    ));
                    continue;
                };
                base = inherited.root.clone();
                spec = merge_cargo_spec(&spec, &inherited.spec);
            }
            let target = match &spec.path {
                Some(path) => match join_workspace(&base, path) {
                    Some(root) => RawTarget::Path(root),
                    None => {
                        warnings.insert(format!(
                            "{}: 依赖 `{}` 的 path `{path}` 越出工作区根,已忽略",
                            manifest.path, entry.key
                        ));
                        continue;
                    }
                },
                None => RawTarget::Name(spec.package.clone().unwrap_or_else(|| entry.key.clone())),
            };
            out.push(RawDep {
                src: manifest.root.clone(),
                target,
                scope: entry.scope,
            });
        }
    }
    out
}

fn merge_cargo_spec(local: &CargoDepSpec, inherited: &CargoDepSpec) -> CargoDepSpec {
    CargoDepSpec {
        path: local.path.clone().or_else(|| inherited.path.clone()),
        package: local.package.clone().or_else(|| inherited.package.clone()),
        workspace: false,
    }
}

// ---------------------------------------------------------------------------
// Node / package.json
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct NpmManifest {
    root: String,
    path: String,
    name: Option<String>,
    workspaces: Vec<String>,
    entry_hints: Vec<String>,
    language: Option<&'static str>,
    deps: Vec<RawDep>,
}

impl NpmManifest {
    /// 入口:清单里的"源码形态"提示优先,否则按惯例取 `index.ts`。
    fn entry_file(&self) -> Option<String> {
        if let Some(hint) = self
            .entry_hints
            .iter()
            .find(|hint| is_source_like_hint(hint))
            && let Some(path) = join_workspace(&self.root, hint)
        {
            return Some(path);
        }
        entry_candidates(
            self.language,
            &self.root,
            self.name.as_deref().unwrap_or(""),
        )
        .into_iter()
        .next()
    }
}

fn parse_npm(
    root: String,
    path: String,
    text: &str,
    warnings: &mut BTreeSet<String>,
) -> NpmManifest {
    let mut manifest = NpmManifest {
        root,
        path: path.clone(),
        ..NpmManifest::default()
    };
    let value: serde_json::Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            warnings.insert(format!("{path}: package.json 解析失败({error})"));
            return manifest;
        }
    };
    let Some(object) = value.as_object() else {
        warnings.insert(format!("{path}: package.json 顶层不是对象"));
        return manifest;
    };
    manifest.name = object
        .get("name")
        .and_then(|value| value.as_str())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    manifest.workspaces = object
        .get("workspaces")
        .map(npm_workspaces)
        .unwrap_or_default();
    for key in ["source", "main", "module", "types", "typings"] {
        if let Some(hint) = object.get(key).and_then(|value| value.as_str()) {
            manifest.entry_hints.push(hint.to_string());
        }
    }
    if let Some(exports) = object.get("exports") {
        collect_json_strings(exports, &mut manifest.entry_hints);
    }
    for (key, scope) in [
        ("dependencies", EdgeScope::Production),
        ("optionalDependencies", EdgeScope::Production),
        ("devDependencies", EdgeScope::BuildDev),
        ("peerDependencies", EdgeScope::BuildDev),
    ] {
        let Some(dependencies) = object.get(key).and_then(|value| value.as_object()) else {
            continue;
        };
        for (name, spec) in dependencies {
            let version = spec.as_str().unwrap_or_default();
            manifest.deps.push(RawDep {
                src: manifest.root.clone(),
                target: npm_target(&manifest.root, name, version),
                scope,
            });
        }
    }
    manifest.language = Some(npm_language(object, &manifest.entry_hints));
    manifest
}

fn npm_workspaces(value: &serde_json::Value) -> Vec<String> {
    match value {
        serde_json::Value::Array(items) => items
            .iter()
            .filter_map(|item| item.as_str().map(|text| text.to_string()))
            .collect(),
        serde_json::Value::Object(map) => {
            map.get("packages").map(npm_workspaces).unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

fn collect_json_strings(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::String(text) => out.push(text.clone()),
        serde_json::Value::Array(items) => {
            for item in items {
                collect_json_strings(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values() {
                collect_json_strings(item, out);
            }
        }
        _ => {}
    }
}

/// npm 说明符:`file:`/`link:` 是站内路径,`npm:` 是别名,其余按包名对齐。
fn npm_target(root: &str, name: &str, version: &str) -> RawTarget {
    let version = version.trim();
    for prefix in ["file:", "link:"] {
        if let Some(rest) = version.strip_prefix(prefix)
            && let Some(path) = join_workspace(root, rest.trim())
        {
            return RawTarget::Path(path);
        }
    }
    if let Some(rest) = version.strip_prefix("npm:") {
        let alias = rest
            .rsplit_once('@')
            .map(|(head, _)| head)
            .unwrap_or(rest)
            .trim();
        if !alias.is_empty() {
            return RawTarget::Name(alias.to_string());
        }
    }
    RawTarget::Name(name.to_string())
}

fn npm_language(
    object: &serde_json::Map<String, serde_json::Value>,
    hints: &[String],
) -> &'static str {
    let ts_hint = hints.iter().any(|hint| {
        let extension = file_name(hint)
            .rsplit('.')
            .next()
            .map(|extension| extension.to_ascii_lowercase())
            .unwrap_or_default();
        matches!(extension.as_str(), "ts" | "tsx" | "mts" | "cts")
    });
    let uses_typescript = object
        .get("devDependencies")
        .and_then(|value| value.as_object())
        .is_some_and(|dependencies| {
            dependencies
                .keys()
                .any(|key| key.eq_ignore_ascii_case("typescript"))
        });
    let declares_types = object.get("types").is_some() || object.get("typings").is_some();
    if ts_hint || uses_typescript || declares_types {
        "typescript"
    } else {
        "javascript"
    }
}

/// 入口提示是否"像源码":源码扩展名且不在产物目录(`dist`/`build`/…)。
fn is_source_like_hint(hint: &str) -> bool {
    let normalized = hint.replace('\\', "/");
    let name = file_name(&normalized);
    let extension = name
        .rsplit('.')
        .next()
        .map(|extension| extension.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(
        extension.as_str(),
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts"
    ) {
        return false;
    }
    !normalized
        .trim_start_matches("./")
        .split('/')
        .any(|segment| {
            matches!(
                segment.to_ascii_lowercase().as_str(),
                "dist" | "build" | "out" | "esm" | "cjs" | "umd" | "types"
            )
        })
}

// ---------------------------------------------------------------------------
// Go / go.mod & go.work
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct GoModManifest {
    root: String,
    path: String,
    module: Option<String>,
    requires: Vec<String>,
    replaces: Vec<GoReplace>,
}

#[derive(Debug, Default)]
struct GoWorkManifest {
    root: String,
    path: String,
    uses: Vec<String>,
    replaces: Vec<GoReplace>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GoReplace {
    old: String,
    target: GoReplaceTarget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GoReplaceTarget {
    /// 站内目录(已按声明清单的目录归一化)。
    Path(String),
    /// 换成另一个 module 路径。
    Module(String),
}

/// 一份 Go 清单里能取到的全部指令(go.mod / go.work 共用扫描器)。
#[derive(Debug, Default)]
struct GoDirectives {
    module: Option<String>,
    requires: Vec<String>,
    uses: Vec<String>,
    replaces: Vec<GoReplace>,
}

fn parse_go_mod(
    root: String,
    path: String,
    text: &str,
    warnings: &mut BTreeSet<String>,
) -> GoModManifest {
    let directives = scan_go_file(&root, &path, text, warnings);
    GoModManifest {
        root,
        path,
        module: directives.module,
        requires: directives.requires,
        replaces: directives.replaces,
    }
}

fn parse_go_work(
    root: String,
    path: String,
    text: &str,
    warnings: &mut BTreeSet<String>,
) -> GoWorkManifest {
    let directives = scan_go_file(&root, &path, text, warnings);
    GoWorkManifest {
        root,
        path,
        uses: directives.uses,
        replaces: directives.replaces,
    }
}

/// go.mod / go.work 的行扫描器:支持单行指令与 `(...)` 块,`//` 注释先剥掉。
fn scan_go_file(
    root: &str,
    path: &str,
    text: &str,
    warnings: &mut BTreeSet<String>,
) -> GoDirectives {
    let mut directives = GoDirectives::default();
    let mut block: Option<String> = None;
    for raw in text.lines() {
        let line = strip_line_comment(raw).trim().to_string();
        if line.is_empty() {
            continue;
        }
        if let Some(kind) = block.clone() {
            if line.starts_with(')') {
                block = None;
                continue;
            }
            let closed = line.ends_with(')');
            let body = line.trim_end_matches(')').trim();
            if !body.is_empty() {
                apply_go_directive(&mut directives, &kind, body, root, path, warnings);
            }
            if closed {
                block = None;
            }
            continue;
        }
        let (head, tail) = split_go_directive(&line);
        let tail = tail.trim();
        if let Some(rest) = tail.strip_prefix('(') {
            let rest = rest.trim();
            let closed = rest.ends_with(')');
            let body = rest.trim_end_matches(')').trim();
            if !body.is_empty() {
                apply_go_directive(&mut directives, head, body, root, path, warnings);
            }
            if !closed {
                block = Some(head.to_string());
            }
            continue;
        }
        if !tail.is_empty() {
            apply_go_directive(&mut directives, head, tail, root, path, warnings);
        }
    }
    directives
}

fn split_go_directive(line: &str) -> (&str, &str) {
    let mut boundary = line.len();
    for (position, ch) in line.char_indices() {
        if ch.is_whitespace() || ch == '(' {
            boundary = position;
            break;
        }
    }
    (&line[..boundary], line[boundary..].trim_start())
}

fn apply_go_directive(
    directives: &mut GoDirectives,
    kind: &str,
    body: &str,
    base_root: &str,
    path: &str,
    warnings: &mut BTreeSet<String>,
) {
    match kind {
        "module" => {
            if let Some(token) = go_token(body) {
                directives.module = Some(token);
            }
        }
        "require" => {
            if let Some(token) = go_token(body)
                && !directives.requires.contains(&token)
            {
                directives.requires.push(token);
            }
        }
        "use" => {
            if let Some(token) = go_token(body) {
                let token = token.trim_end_matches("/...").trim().to_string();
                if !token.is_empty() && !directives.uses.contains(&token) {
                    directives.uses.push(token);
                }
            }
        }
        "replace" => {
            if let Some(replace) = go_replace(body, base_root, path, warnings)
                && !directives.replaces.contains(&replace)
            {
                directives.replaces.push(replace);
            }
        }
        _ => {}
    }
}

fn go_token(body: &str) -> Option<String> {
    body.split_whitespace()
        .next()
        .map(|token| token.trim_matches('"').trim().to_string())
        .filter(|token| !token.is_empty())
}

/// `replace <old> [ver] => <new> [ver]`;目标是 `./`/`../`/绝对路径时视为站内目录。
fn go_replace(
    body: &str,
    base_root: &str,
    path: &str,
    warnings: &mut BTreeSet<String>,
) -> Option<GoReplace> {
    let (left, right) = body.split_once("=>")?;
    let old = go_token(left)?;
    let new = go_token(right)?;
    let is_local = new.starts_with("./")
        || new.starts_with("../")
        || new.starts_with('/')
        || new.starts_with(".\\")
        || new.starts_with("..\\")
        || is_windows_absolute(&new);
    let target = if is_local {
        match join_workspace(base_root, &new) {
            Some(root) => GoReplaceTarget::Path(root),
            None => {
                warnings.insert(format!("{path}: replace 目标 `{new}` 越出工作区根,已忽略"));
                return None;
            }
        }
    } else {
        GoReplaceTarget::Module(new)
    };
    Some(GoReplace { old, target })
}

// ---------------------------------------------------------------------------
// Java / pom.xml & settings.gradle
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct PomManifest {
    root: String,
    path: String,
    artifact: Option<String>,
    group: Option<String>,
    modules: Vec<String>,
    parent: Option<PomCoordinate>,
    deps: Vec<PomDependency>,
}

#[derive(Debug, Clone)]
struct PomCoordinate {
    group: Option<String>,
    artifact: String,
}

#[derive(Debug, Clone)]
struct PomDependency {
    coordinate: PomCoordinate,
    scope: EdgeScope,
}

fn parse_pom(
    root: String,
    path: String,
    text: &str,
    warnings: &mut BTreeSet<String>,
) -> PomManifest {
    let mut manifest = PomManifest {
        root,
        path: path.clone(),
        ..PomManifest::default()
    };
    let document = parse_xml(text);
    let Some(project) = document.child("project") else {
        warnings.insert(format!("{path}: 未找到 <project> 根元素"));
        return manifest;
    };
    manifest.artifact = project.text_of("artifactId");
    let parent = project.child("parent");
    manifest.group = project
        .text_of("groupId")
        .or_else(|| parent.and_then(|parent| parent.text_of("groupId")));
    manifest.parent = parent.and_then(|parent| {
        parent.text_of("artifactId").map(|artifact| PomCoordinate {
            group: parent.text_of("groupId"),
            artifact,
        })
    });
    if let Some(modules) = project.child("modules") {
        manifest.modules = modules
            .children_named("module")
            .filter_map(|module| {
                let text = module.trimmed_text();
                if text.is_empty() {
                    None
                } else {
                    Some(text.to_string())
                }
            })
            .collect();
    }
    if let Some(dependencies) = project.child("dependencies") {
        for dependency in dependencies.children_named("dependency") {
            let Some(artifact) = dependency.text_of("artifactId") else {
                continue;
            };
            let scope = match dependency.text_of("scope").as_deref() {
                Some("test") | Some("provided") => EdgeScope::BuildDev,
                _ => EdgeScope::Production,
            };
            manifest.deps.push(PomDependency {
                coordinate: PomCoordinate {
                    group: dependency.text_of("groupId"),
                    artifact,
                },
                scope,
            });
        }
    }
    manifest
}

/// Gradle `settings.gradle(.kts)` 的轻量解析结果。
#[derive(Debug, Default)]
struct GradleSettings {
    root: String,
    path: String,
    /// Gradle 工程路径(`:app`、`:core:util`),已归一化带前导冒号。
    includes: Vec<String>,
    /// `project(':app').projectDir = file('modules/app')` 的重映射。
    project_dirs: BTreeMap<String, String>,
}

impl GradleSettings {
    /// 本 settings 声明的工程目录(含根工程),已归一化为工作区相对路径。
    fn project_roots(&self, warnings: &mut BTreeSet<String>) -> Vec<String> {
        let mut roots: Vec<String> = vec![self.root.clone()];
        for include in &self.includes {
            let default_dir = include.trim_start_matches(':').replace(':', "/");
            let directory = self
                .project_dirs
                .get(include)
                .cloned()
                .unwrap_or(default_dir);
            match join_workspace(&self.root, &directory) {
                Some(root) => {
                    if !roots.contains(&root) {
                        roots.push(root);
                    }
                }
                None => {
                    warnings.insert(format!(
                        "{}: include `{include}` 指向工作区外目录,已忽略",
                        self.path
                    ));
                }
            }
        }
        roots
    }
}

fn parse_gradle_settings(root: String, path: String, text: &str) -> GradleSettings {
    let mut settings = GradleSettings {
        root,
        path,
        ..GradleSettings::default()
    };
    let masked = strip_gradle_comments(text);
    for statement in keyword_statements(&masked, "include") {
        for literal in quoted_literals(&statement) {
            let literal = literal.trim();
            if literal.is_empty() {
                continue;
            }
            let normalized = if literal.starts_with(':') {
                literal.to_string()
            } else {
                format!(":{literal}")
            };
            if !settings.includes.contains(&normalized) {
                settings.includes.push(normalized);
            }
        }
    }
    for line in masked.lines() {
        if !line.contains("projectDir") {
            continue;
        }
        let literals = quoted_literals(line);
        if literals.len() < 2 {
            continue;
        }
        let project = literals[0].trim();
        let directory = literals[literals.len() - 1].trim();
        if project.is_empty() || directory.is_empty() {
            continue;
        }
        let key = if project.starts_with(':') {
            project.to_string()
        } else {
            format!(":{project}")
        };
        settings.project_dirs.insert(key, directory.to_string());
    }
    settings
}

// ---------------------------------------------------------------------------
// Python / pyproject.toml
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct PyProjectManifest {
    root: String,
    name: Option<String>,
    deps: Vec<RawDep>,
}

fn parse_pyproject(
    root: String,
    path: String,
    text: &str,
    warnings: &mut BTreeSet<String>,
) -> PyProjectManifest {
    let mut manifest = PyProjectManifest {
        root,
        ..PyProjectManifest::default()
    };
    let table: toml::Table = match toml::from_str(text) {
        Ok(table) => table,
        Err(error) => {
            warnings.insert(format!("{path}: TOML 解析失败({error})"));
            return manifest;
        }
    };
    let project = table_of(&table, "project");
    let poetry = table_of(&table, "tool").and_then(|tool| table_of(tool, "poetry"));
    manifest.name = project
        .and_then(|project| string_of(project, "name"))
        .or_else(|| poetry.and_then(|poetry| string_of(poetry, "name")));
    if let Some(project) = project {
        for spec in array_of_strings(project.get("dependencies")) {
            if let Some(name) = pep508_name(&spec) {
                manifest.deps.push(RawDep {
                    src: manifest.root.clone(),
                    target: RawTarget::Name(python_key(&name)),
                    scope: EdgeScope::Production,
                });
            }
        }
        if let Some(optional) = table_of(project, "optional-dependencies") {
            for (_extra, value) in optional.iter() {
                for spec in array_of_strings(Some(value)) {
                    if let Some(name) = pep508_name(&spec) {
                        manifest.deps.push(RawDep {
                            src: manifest.root.clone(),
                            target: RawTarget::Name(python_key(&name)),
                            scope: EdgeScope::BuildDev,
                        });
                    }
                }
            }
        }
    }
    if let Some(poetry) = poetry {
        if let Some(dependencies) = table_of(poetry, "dependencies") {
            collect_poetry_dependencies(
                dependencies,
                &manifest.root,
                EdgeScope::Production,
                &mut manifest.deps,
            );
        }
        if let Some(dependencies) = table_of(poetry, "dev-dependencies") {
            collect_poetry_dependencies(
                dependencies,
                &manifest.root,
                EdgeScope::BuildDev,
                &mut manifest.deps,
            );
        }
        if let Some(groups) = table_of(poetry, "group") {
            for (_group, value) in groups.iter() {
                let Some(group) = value.as_table() else {
                    continue;
                };
                if let Some(dependencies) = table_of(group, "dependencies") {
                    collect_poetry_dependencies(
                        dependencies,
                        &manifest.root,
                        EdgeScope::BuildDev,
                        &mut manifest.deps,
                    );
                }
            }
        }
    }
    manifest
}

fn collect_poetry_dependencies(
    dependencies: &toml::Table,
    root: &str,
    scope: EdgeScope,
    out: &mut Vec<RawDep>,
) {
    for (name, value) in dependencies.iter() {
        if name.eq_ignore_ascii_case("python") {
            continue;
        }
        let path = value.as_table().and_then(|table| string_of(table, "path"));
        let target = match path {
            Some(path) => match join_workspace(root, &path) {
                Some(root) => RawTarget::Path(root),
                None => continue,
            },
            None => RawTarget::Name(python_key(name)),
        };
        out.push(RawDep {
            src: root.to_string(),
            target,
            scope,
        });
    }
}

/// PEP 508 依赖说明符里取出项目名(`name[extra]>=1; marker` → `name`)。
fn pep508_name(spec: &str) -> Option<String> {
    let name: String = spec
        .trim()
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        .collect();
    if name.is_empty() { None } else { Some(name) }
}

/// PEP 503 归一化:小写 + `[-_.]+` 折叠成 `-`。
fn python_key(name: &str) -> String {
    let lowered = name.trim().to_ascii_lowercase();
    let mut out = String::with_capacity(lowered.len());
    let mut last_separator = false;
    for ch in lowered.chars() {
        if matches!(ch, '-' | '_' | '.') {
            if !last_separator {
                out.push('-');
                last_separator = true;
            }
        } else {
            out.push(ch);
            last_separator = false;
        }
    }
    out.trim_matches('-').to_string()
}

fn python_module_name(name: &str) -> String {
    name.trim()
        .to_ascii_lowercase()
        .replace(['-', '.', ' '], "_")
}

// ---------------------------------------------------------------------------
// XML(只服务 pom.xml 的轻量解析)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct XmlNode {
    name: String,
    text: String,
    children: Vec<XmlNode>,
}

impl XmlNode {
    fn child(&self, name: &str) -> Option<&XmlNode> {
        self.children.iter().find(|child| child.name == name)
    }

    fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a XmlNode> + 'a {
        self.children.iter().filter(move |child| child.name == name)
    }

    fn trimmed_text(&self) -> &str {
        self.text.trim()
    }

    /// 子元素的去空白文本(空文本视为缺失)。
    fn text_of(&self, name: &str) -> Option<String> {
        self.child(name)
            .map(|child| child.trimmed_text().to_string())
            .filter(|text| !text.is_empty())
    }
}

/// 极简 XML 扫描器:元素/文本/注释/CDATA/自闭合/属性(属性值里含 `>` 也不会误判)。
fn parse_xml(text: &str) -> XmlNode {
    let chars: Vec<char> = text.chars().collect();
    let mut stack: Vec<XmlNode> = vec![XmlNode::default()];
    let mut index = 0;
    while index < chars.len() {
        if chars[index] != '<' {
            let start = index;
            while index < chars.len() && chars[index] != '<' {
                index += 1;
            }
            let chunk: String = chars[start..index].iter().collect();
            if let Some(current) = stack.last_mut() {
                current.text.push_str(&decode_xml_entities(&chunk));
            }
            continue;
        }
        if starts_with_chars(&chars, index, "<!--") {
            index += 4;
            while index < chars.len() && !starts_with_chars(&chars, index, "-->") {
                index += 1;
            }
            index = (index + 3).min(chars.len());
            continue;
        }
        if starts_with_chars(&chars, index, "<![CDATA[") {
            index += 9;
            let start = index;
            while index < chars.len() && !starts_with_chars(&chars, index, "]]>") {
                index += 1;
            }
            let chunk: String = chars[start..index].iter().collect();
            if let Some(current) = stack.last_mut() {
                current.text.push_str(&chunk);
            }
            index = (index + 3).min(chars.len());
            continue;
        }
        if starts_with_chars(&chars, index, "<?") || starts_with_chars(&chars, index, "<!") {
            while index < chars.len() && chars[index] != '>' {
                index += 1;
            }
            index += 1;
            continue;
        }
        // 找到标签结束的 `>`(跳过属性值里的引号内容)。
        let start = index + 1;
        let mut cursor = start;
        let mut quote: Option<char> = None;
        while cursor < chars.len() {
            let ch = chars[cursor];
            match quote {
                Some(active) => {
                    if ch == active {
                        quote = None;
                    }
                }
                None => {
                    if ch == '"' || ch == '\'' {
                        quote = Some(ch);
                    } else if ch == '>' {
                        break;
                    }
                }
            }
            cursor += 1;
        }
        if cursor >= chars.len() {
            break;
        }
        let inner: String = chars[start..cursor].iter().collect();
        index = cursor + 1;
        let inner = inner.trim();
        if inner.is_empty() {
            continue;
        }
        if let Some(closing) = inner.strip_prefix('/') {
            let name = element_name(closing);
            // 容错:标签不匹配也按"关掉当前层"处理,不让坏 XML 卡住整份文档。
            let _name = name;
            if let Some(node) = stack.pop()
                && let Some(parent) = stack.last_mut()
            {
                parent.children.push(node);
            }
            continue;
        }
        let self_closing = inner.ends_with('/');
        let name = element_name(inner.trim_end_matches('/'));
        let node = XmlNode {
            name: name.to_string(),
            ..XmlNode::default()
        };
        if self_closing {
            if let Some(parent) = stack.last_mut() {
                parent.children.push(node);
            }
        } else {
            stack.push(node);
        }
    }
    while stack.len() > 1 {
        if let Some(node) = stack.pop()
            && let Some(parent) = stack.last_mut()
        {
            parent.children.push(node);
        }
    }
    stack.pop().unwrap_or_default()
}

fn starts_with_chars(chars: &[char], index: usize, needle: &str) -> bool {
    let mut cursor = index;
    for expected in needle.chars() {
        match chars.get(cursor) {
            Some(actual) if *actual == expected => cursor += 1,
            _ => return false,
        }
    }
    true
}

/// 元素名:取到空白前,再去掉命名空间前缀。
fn element_name(raw: &str) -> &str {
    let token = raw.split_whitespace().next().unwrap_or_default();
    match token.rsplit_once(':') {
        Some((_prefix, local)) => local,
        None => token,
    }
}

fn decode_xml_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(position) = rest.find('&') {
        out.push_str(&rest[..position]);
        let tail = &rest[position..];
        let replacements = [
            ("&amp;", "&"),
            ("&lt;", "<"),
            ("&gt;", ">"),
            ("&quot;", "\""),
            ("&apos;", "'"),
        ];
        let mut replaced = false;
        for (pattern, value) in replacements {
            if let Some(after) = tail.strip_prefix(pattern) {
                out.push_str(value);
                rest = after;
                replaced = true;
                break;
            }
        }
        if !replaced {
            out.push('&');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------------------
// Gradle 词法工具
// ---------------------------------------------------------------------------

/// 剥掉 `//` 行注释与 `/* */` 块注释(不动字符串内容)。
fn strip_gradle_comments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    let mut quote: Option<char> = None;
    while index < chars.len() {
        let ch = chars[index];
        match quote {
            Some(active) => {
                out.push(ch);
                if ch == '\\' {
                    index += 1;
                    if let Some(escaped) = chars.get(index) {
                        out.push(*escaped);
                    }
                } else if ch == active {
                    quote = None;
                }
                index += 1;
            }
            None => {
                if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                    out.push(ch);
                    index += 1;
                } else if ch == '/' && chars.get(index + 1) == Some(&'/') {
                    while index < chars.len() && chars[index] != '\n' {
                        index += 1;
                    }
                } else if ch == '/' && chars.get(index + 1) == Some(&'*') {
                    index += 2;
                    while index < chars.len()
                        && !(chars[index] == '*' && chars.get(index + 1) == Some(&'/'))
                    {
                        index += 1;
                    }
                    index = (index + 2).min(chars.len());
                } else {
                    out.push(ch);
                    index += 1;
                }
            }
        }
    }
    out
}

/// 收集以某个关键字开头的语句体(括号平衡/换行/分号终止),只保留原文供后续取字面量。
fn keyword_statements(text: &str, keyword: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if !starts_with_word(&chars, index, keyword) {
            index += 1;
            continue;
        }
        let mut cursor = index + keyword.chars().count();
        let mut depth = 0i32;
        let mut statement = String::new();
        while cursor < chars.len() {
            let ch = chars[cursor];
            if ch == '\'' || ch == '"' {
                statement.push(ch);
                cursor += 1;
                while cursor < chars.len() {
                    let inner = chars[cursor];
                    statement.push(inner);
                    cursor += 1;
                    if inner == '\\' {
                        if let Some(escaped) = chars.get(cursor) {
                            statement.push(*escaped);
                            cursor += 1;
                        }
                        continue;
                    }
                    if inner == ch {
                        break;
                    }
                }
                continue;
            }
            if ch == '(' {
                depth += 1;
                statement.push(ch);
                cursor += 1;
                continue;
            }
            if ch == ')' {
                depth -= 1;
                if depth <= 0 {
                    break;
                }
                statement.push(ch);
                cursor += 1;
                continue;
            }
            if (ch == '\n' && depth <= 0) || ch == ';' {
                break;
            }
            statement.push(ch);
            cursor += 1;
        }
        out.push(statement);
        index = cursor.max(index + keyword.chars().count());
    }
    out
}

fn starts_with_word(chars: &[char], index: usize, keyword: &str) -> bool {
    if index > 0 {
        let previous = chars[index - 1];
        if previous.is_alphanumeric() || previous == '_' {
            return false;
        }
    }
    if !starts_with_chars(chars, index, keyword) {
        return false;
    }
    match chars.get(index + keyword.chars().count()) {
        Some(next) => !(next.is_alphanumeric() || *next == '_'),
        None => true,
    }
}

/// 取出文本里的 `'...'` / `"..."` 字面量内容(支持反斜杠转义)。
fn quoted_literals(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch != '\'' && ch != '"' {
            index += 1;
            continue;
        }
        index += 1;
        let mut literal = String::new();
        while index < chars.len() {
            let inner = chars[index];
            index += 1;
            if inner == '\\' {
                if let Some(escaped) = chars.get(index) {
                    literal.push(*escaped);
                    index += 1;
                }
                continue;
            }
            if inner == ch {
                break;
            }
            literal.push(inner);
        }
        out.push(literal);
    }
    out
}

// ---------------------------------------------------------------------------
// workspace 成员展开
// ---------------------------------------------------------------------------

/// 展开 workspace 成员声明:精确路径 → 归一化后查表;含 `*`/`**` → 按段通配匹配候选项。
///
/// 返回 `(成员根路径, 声明了但本批次找不到的精确成员)`。
fn expand_members(
    manifest_dir: &str,
    specs: &[String],
    excludes: &[String],
    candidates: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut roots: Vec<String> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let excluded: Vec<String> = excludes
        .iter()
        .filter_map(|spec| normalize_workspace_path(spec))
        .collect();
    for spec in specs {
        let raw = spec.trim();
        if raw.is_empty() {
            continue;
        }
        let normalized = raw.replace('\\', "/");
        if normalized.contains('*') || normalized.contains('?') {
            let pattern = join_workspace(manifest_dir, &normalized)
                .unwrap_or_else(|| normalized.trim_start_matches("./").to_string());
            for candidate in candidates {
                if !glob_match(&pattern, candidate) {
                    continue;
                }
                if excluded
                    .iter()
                    .any(|exclude| glob_match(exclude, candidate))
                {
                    continue;
                }
                if !roots.contains(candidate) {
                    roots.push(candidate.clone());
                }
            }
            continue;
        }
        let Some(root) = join_workspace(manifest_dir, &normalized) else {
            missing.push(raw.to_string());
            continue;
        };
        if excluded.iter().any(|exclude| glob_match(exclude, &root)) {
            continue;
        }
        if candidates.iter().any(|candidate| candidate == &root) {
            if !roots.contains(&root) {
                roots.push(root);
            }
        } else {
            missing.push(raw.to_string());
        }
    }
    roots.sort();
    roots.dedup();
    missing.sort();
    missing.dedup();
    (roots, missing)
}

fn glob_match(pattern: &str, path: &str) -> bool {
    let pattern: Vec<&str> = pattern
        .split('/')
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .collect();
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .collect();
    glob_segments(&pattern, &segments)
}

fn glob_segments(pattern: &[&str], segments: &[&str]) -> bool {
    match pattern.first() {
        None => segments.is_empty(),
        Some(&"**") => {
            (0..=segments.len()).any(|skip| glob_segments(&pattern[1..], &segments[skip..]))
        }
        Some(segment) => match segments.first() {
            Some(item) => {
                wildcard_match(segment, item) && glob_segments(&pattern[1..], &segments[1..])
            }
            None => false,
        },
    }
}

/// 单段通配:`*` 任意串、`?` 单字符。
fn wildcard_match(pattern: &str, item: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let pattern: Vec<char> = pattern.chars().collect();
    let item: Vec<char> = item.chars().collect();
    let (mut pattern_index, mut item_index) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while item_index < item.len() {
        if pattern_index < pattern.len()
            && (pattern[pattern_index] == '?' || pattern[pattern_index] == item[item_index])
        {
            pattern_index += 1;
            item_index += 1;
        } else if pattern_index < pattern.len() && pattern[pattern_index] == '*' {
            star = Some(pattern_index);
            mark = item_index;
            pattern_index += 1;
        } else if let Some(star_index) = star {
            pattern_index = star_index + 1;
            mark += 1;
            item_index = mark;
        } else {
            return false;
        }
    }
    while pattern_index < pattern.len() && pattern[pattern_index] == '*' {
        pattern_index += 1;
    }
    pattern_index == pattern.len()
}

// ---------------------------------------------------------------------------
// 路径与命名工具
// ---------------------------------------------------------------------------

/// 清单文件的父目录(`Cargo.toml` → `""`,`crates/a/Cargo.toml` → `crates/a`)。
fn parent_dir(path: &str) -> String {
    match path.rsplit_once('/') {
        Some((head, _)) => head.to_string(),
        None => String::new(),
    }
}

/// 文件名(兼容 `/` 与 `\` 分隔)。
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// 包 ID:根包固定 `pkg:.`,其余 `pkg:<root_path>`。
fn package_id(root: &str) -> String {
    if root.is_empty() {
        "pkg:.".to_string()
    } else {
        format!("pkg:{root}")
    }
}

/// 目录的展示名(根目录用 `root`)。
fn dir_label(root: &str) -> String {
    match root.rsplit('/').next() {
        Some(segment) if !segment.is_empty() => segment.to_string(),
        _ => "root".to_string(),
    }
}

/// Go module 的展示名:取最后一段。
fn go_label(module: &str) -> String {
    match module.rsplit('/').next() {
        Some(segment) if !segment.is_empty() => segment.to_string(),
        _ => module.to_string(),
    }
}

/// 工作区相对路径归一化:拒绝绝对路径/越出根;`""` 与 `"."` 归一为根 `""`。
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

/// 清单文件路径归一化:在工作区相对路径基础上要求非空。
fn normalize_manifest_path(raw: &str) -> Option<String> {
    let normalized = normalize_workspace_path(raw)?;
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

/// 以工作区根为基准拼接相对路径(`base` 与 `rel` 都相对根)。
fn join_workspace(base: &str, rel: &str) -> Option<String> {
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

/// 绝对/相对文件系统路径归一化(编译数据库用,允许绝对路径与开头的 `..`)。
fn normalize_fs_path(raw: &str) -> Option<String> {
    let unified = raw.trim().replace('\\', "/");
    if unified.is_empty() {
        return Some(String::new());
    }
    let mut prefix = String::new();
    let mut rest = unified.as_str();
    if let Some(stripped) = rest.strip_prefix('/') {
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

/// 拼接文件系统路径(绝对 `rel` 直接归一化)。
fn join_fs(base: &str, rel: &str) -> Option<String> {
    let rel = rel.trim();
    if rel.starts_with('/') || is_windows_absolute(rel) {
        return normalize_fs_path(rel);
    }
    let combined = if base.is_empty() {
        rel.to_string()
    } else {
        format!("{base}/{rel}")
    };
    normalize_fs_path(&combined)
}

fn strip_absolute_prefix(path: &str, prefix: &str) -> String {
    match path.strip_prefix(prefix) {
        Some(rest) => rest.trim_start_matches('/').to_string(),
        None => path.to_string(),
    }
}

fn is_windows_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn strip_line_comment(line: &str) -> &str {
    match line.find("//") {
        Some(position) => &line[..position],
        None => line,
    }
}

fn table_of<'a>(table: &'a toml::Table, key: &str) -> Option<&'a toml::Table> {
    table.get(key).and_then(|value| value.as_table())
}

fn string_of(table: &toml::Table, key: &str) -> Option<String> {
    table
        .get(key)
        .and_then(|value| value.as_str())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn array_of_strings(value: Option<&toml::Value>) -> Vec<String> {
    value
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(|text| text.trim().to_string()))
                .filter(|text| !text.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(path, text)| (path.to_string(), text.to_string()))
            .collect()
    }

    fn model(items: &[(&str, &str)]) -> ManifestModel {
        parse_manifests(&batch(items))
    }

    fn package_ids(model: &ManifestModel) -> Vec<String> {
        model
            .packages
            .iter()
            .map(|package| package.id.clone())
            .collect()
    }

    fn scope_token(scope: EdgeScope) -> &'static str {
        match scope {
            EdgeScope::Production => "production",
            EdgeScope::Test => "test",
            EdgeScope::TypeOnly => "type_only",
            EdgeScope::BuildDev => "build_dev",
            EdgeScope::Generated => "generated",
        }
    }

    fn edges(model: &ManifestModel) -> Vec<(String, String, &'static str)> {
        model
            .dependencies
            .iter()
            .map(|dependency| {
                (
                    dependency.src_package.clone(),
                    dependency.dst_package.clone(),
                    scope_token(dependency.scope),
                )
            })
            .collect()
    }

    fn find<'a>(model: &'a ManifestModel, id: &str) -> &'a PackageDescriptor {
        model
            .packages
            .iter()
            .find(|package| package.id == id)
            .unwrap_or_else(|| panic!("缺少包 {id}"))
    }

    #[test]
    fn root_package_uses_dot_id_and_root_path() {
        let model = model(&[(
            "Cargo.toml",
            "[package]\nname = \"solo\"\nversion = \"0.1.0\"\n",
        )]);
        assert_eq!(package_ids(&model), vec!["pkg:.".to_string()]);
        let package = find(&model, "pkg:.");
        assert_eq!(package.root_path, "");
        assert_eq!(package.label, "solo");
        assert_eq!(package.language.as_deref(), Some("rust"));
        assert_eq!(package.entry_file.as_deref(), Some("src/lib.rs"));
        assert!(model.warnings.is_empty(), "{:?}", model.warnings);
    }

    #[test]
    fn cargo_workspace_expands_glob_and_links_scopes() {
        let model = model(&[
            (
                "Cargo.toml",
                r#"
[workspace]
members = ["crates/*"]
exclude = ["crates/scratch/*"]

[workspace.dependencies]
shared = { path = "crates/shared" }
"#,
            ),
            (
                "crates/app/Cargo.toml",
                r#"
[package]
name = "app"

[dependencies]
shared = { workspace = true }

[dev-dependencies]
helper = { path = "../helper" }

[build-dependencies]
prost-build = "0.12"
"#,
            ),
            (
                "crates/shared/Cargo.toml",
                r#"
[package]
name = "shared"

[dependencies]
helper = { package = "helper-core", version = "0.1" }
"#,
            ),
            (
                "crates/helper/Cargo.toml",
                "[package]\nname = \"helper-core\"\n",
            ),
        ]);
        assert_eq!(
            package_ids(&model),
            vec![
                "pkg:crates/app".to_string(),
                "pkg:crates/helper".to_string(),
                "pkg:crates/shared".to_string(),
            ]
        );
        assert_eq!(
            find(&model, "pkg:crates/app").entry_file.as_deref(),
            Some("crates/app/src/lib.rs")
        );
        assert_eq!(
            edges(&model),
            vec![
                (
                    "pkg:crates/app".to_string(),
                    "pkg:crates/helper".to_string(),
                    "build_dev"
                ),
                (
                    "pkg:crates/app".to_string(),
                    "pkg:crates/shared".to_string(),
                    "production"
                ),
                (
                    "pkg:crates/shared".to_string(),
                    "pkg:crates/helper".to_string(),
                    "production"
                ),
            ]
        );
        assert!(model.warnings.is_empty(), "{:?}", model.warnings);
    }

    #[test]
    fn cargo_reports_missing_members_and_unresolved_workspace_deps() {
        let model = model(&[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"crates/*\", \"crates/ghost\"]\n",
            ),
            (
                "crates/app/Cargo.toml",
                "[package]\nname = \"app\"\n\n[dependencies]\nghost = { workspace = true }\n",
            ),
        ]);
        assert_eq!(package_ids(&model), vec!["pkg:crates/app".to_string()]);
        assert!(
            model
                .warnings
                .iter()
                .any(|warning| warning.contains("crates/ghost")),
            "{:?}",
            model.warnings
        );
        assert!(
            model
                .warnings
                .iter()
                .any(|warning| warning.contains("workspace = true")),
            "{:?}",
            model.warnings
        );
    }

    #[test]
    fn cargo_entry_prefers_explicit_paths_and_bin_only_crates() {
        let model = model(&[
            (
                "Cargo.toml",
                "[package]\nname = \"custom\"\n\n[lib]\npath = \"lib/root.rs\"\n",
            ),
            (
                "bin/Cargo.toml",
                "[package]\nname = \"binary\"\n\n[[bin]]\nname = \"tool\"\npath = \"cli/main.rs\"\n",
            ),
            (
                "auto/Cargo.toml",
                "[package]\nname = \"auto-bin\"\n\n[[bin]]\nname = \"auto\"\n",
            ),
        ]);
        assert_eq!(
            find(&model, "pkg:.").entry_file.as_deref(),
            Some("lib/root.rs")
        );
        assert_eq!(
            find(&model, "pkg:bin").entry_file.as_deref(),
            Some("bin/cli/main.rs")
        );
        assert_eq!(
            find(&model, "pkg:auto").entry_file.as_deref(),
            Some("auto/src/bin/auto.rs")
        );
    }

    #[test]
    fn cargo_subtree_dependencies_and_unknown_deps_are_ignored() {
        let model = model(&[
            ("Cargo.toml", "[package]\nname = \"root\"\n"),
            (
                "member/Cargo.toml",
                "[package]\nname = \"member\"\n\n[target.'cfg(unix)'.dependencies]\nroot = { path = \"..\" }\n\n[dependencies]\nserde = \"1\"\n",
            ),
        ]);
        assert_eq!(
            edges(&model),
            vec![("pkg:member".to_string(), "pkg:.".to_string(), "production")]
        );
        assert!(model.warnings.is_empty(), "{:?}", model.warnings);
    }

    #[test]
    fn npm_monorepo_resolves_workspaces_and_scopes() {
        let model = model(&[
            (
                "package.json",
                r#"{
  "name": "root-app",
  "private": true,
  "workspaces": ["packages/*"],
  "exports": { ".": { "import": "./src/index.ts", "types": "./dist/index.d.ts" } },
  "dependencies": { "@app/ui": "workspace:*", "react": "^19.2.0" },
  "devDependencies": { "typescript": "~5.9.3", "vite": "^7.3.0" }
}"#,
            ),
            (
                "packages/ui/package.json",
                r#"{
  "name": "@app/ui",
  "main": "dist/index.js",
  "dependencies": { "@app/core": "file:../core" },
  "peerDependencies": { "react": "^19.0.0" }
}"#,
            ),
            (
                "packages/core/package.json",
                r#"{
  "name": "@app/core",
  "source": "src/index.ts",
  "peerDependencies": { "@app/ui": "1.0.0" }
}"#,
            ),
        ]);
        assert_eq!(
            package_ids(&model),
            vec![
                "pkg:.".to_string(),
                "pkg:packages/core".to_string(),
                "pkg:packages/ui".to_string(),
            ]
        );
        assert_eq!(
            find(&model, "pkg:.").entry_file.as_deref(),
            Some("src/index.ts")
        );
        assert_eq!(
            find(&model, "pkg:.").language.as_deref(),
            Some("typescript")
        );
        assert_eq!(
            find(&model, "pkg:packages/ui").entry_file.as_deref(),
            Some("packages/ui/index.ts")
        );
        assert_eq!(
            find(&model, "pkg:packages/core").entry_file.as_deref(),
            Some("packages/core/src/index.ts")
        );
        assert_eq!(
            edges(&model),
            vec![
                (
                    "pkg:.".to_string(),
                    "pkg:packages/ui".to_string(),
                    "production"
                ),
                (
                    "pkg:packages/core".to_string(),
                    "pkg:packages/ui".to_string(),
                    "build_dev"
                ),
                (
                    "pkg:packages/ui".to_string(),
                    "pkg:packages/core".to_string(),
                    "production"
                ),
            ]
        );
        assert!(model.warnings.is_empty(), "{:?}", model.warnings);
    }

    #[test]
    fn npm_alias_and_workspace_object_form_work() {
        let model = model(&[
            (
                "package.json",
                r#"{
  "name": "web",
  "workspaces": { "packages": ["apps/*"] },
  "dependencies": { "ui": "npm:@acme/ui@^1.0.0" }
}"#,
            ),
            (
                "apps/ui/package.json",
                r#"{ "name": "@acme/ui", "devDependencies": { "web": "workspace:*" } }"#,
            ),
        ]);
        assert_eq!(
            edges(&model),
            vec![
                ("pkg:.".to_string(), "pkg:apps/ui".to_string(), "production"),
                ("pkg:apps/ui".to_string(), "pkg:.".to_string(), "build_dev"),
            ]
        );
    }

    #[test]
    fn js_entry_candidates_follow_the_documented_order() {
        assert_eq!(
            entry_candidates(Some("typescript"), "web", "karta-workbench"),
            vec![
                "web/index.ts".to_string(),
                "web/index.tsx".to_string(),
                "web/index.js".to_string(),
                "web/src/index.ts".to_string(),
                "web/src/main.tsx".to_string(),
            ]
        );
        assert_eq!(
            entry_candidates(Some("rust"), "", "solo"),
            vec!["src/lib.rs".to_string(), "src/main.rs".to_string()]
        );
        assert_eq!(
            entry_candidates(Some("python"), "svc", "Acme-Web"),
            vec![
                "svc/src/acme_web/__init__.py".to_string(),
                "svc/acme_web/__init__.py".to_string(),
                "svc/__init__.py".to_string(),
            ]
        );
        assert!(entry_candidates(Some("java"), "svc", "app").is_empty());
    }

    #[test]
    fn go_work_and_replace_link_local_modules() {
        let model = model(&[
            (
                "go.work",
                "go 1.22\n\nuse (\n\t./svc/api\n)\n\nreplace example.com/legacy => ./third_party/legacy\n",
            ),
            (
                "svc/api/go.mod",
                r#"module example.com/api

go 1.22

require (
	example.com/lib v0.1.0
	example.com/legacy v1.0.0 // indirect
)

replace example.com/lib => ../lib2
"#,
            ),
            ("svc/lib2/go.mod", "module example.com/lib\n"),
            ("third_party/legacy/go.mod", "module example.com/legacy\n"),
        ]);
        assert_eq!(
            package_ids(&model),
            vec![
                "pkg:svc/api".to_string(),
                "pkg:svc/lib2".to_string(),
                "pkg:third_party/legacy".to_string(),
            ]
        );
        let api = find(&model, "pkg:svc/api");
        assert_eq!(api.label, "api");
        assert_eq!(api.language.as_deref(), Some("go"));
        assert_eq!(api.entry_file, None);
        assert_eq!(
            edges(&model),
            vec![
                (
                    "pkg:svc/api".to_string(),
                    "pkg:svc/lib2".to_string(),
                    "production"
                ),
                (
                    "pkg:svc/api".to_string(),
                    "pkg:third_party/legacy".to_string(),
                    "production"
                ),
            ]
        );
        assert!(model.warnings.is_empty(), "{:?}", model.warnings);
    }

    #[test]
    fn go_requires_match_module_paths_only() {
        let parse = model;
        let model = model(&[
            (
                "svc/a/go.mod",
                "module example.com/a\n\nrequire github.com/acme/shared v1.0.0\n\nrequire serde.io/other v0.1.0\n",
            ),
            ("vendor/shared/go.mod", "module github.com/acme/shared\n"),
        ]);
        assert_eq!(
            edges(&model),
            vec![(
                "pkg:svc/a".to_string(),
                "pkg:vendor/shared".to_string(),
                "production"
            )]
        );
        assert!(model.warnings.is_empty(), "{:?}", model.warnings);

        // 只差最后一段的 module path 不算命中:宁缺不猜,绝不产假边。
        let missing = parse(&[
            (
                "svc/a/go.mod",
                "module example.com/a\n\nrequire github.com/vendored/shared v1.0.0\n",
            ),
            ("vendor/shared/go.mod", "module github.com/acme/shared\n"),
        ]);
        assert!(
            missing.dependencies.is_empty(),
            "{:?}",
            missing.dependencies
        );
    }

    #[test]
    fn maven_parent_modules_and_scopes() {
        let model = model(&[
            (
                "pom.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <groupId>com.acme</groupId>
  <artifactId>acme-parent</artifactId>
  <packaging>pom</packaging>
  <modules>
    <module>service</module>
    <module>lib</module>
  </modules>
</project>
"#,
            ),
            (
                "service/pom.xml",
                r#"<project>
  <parent>
    <groupId>com.acme</groupId>
    <artifactId>acme-parent</artifactId>
  </parent>
  <artifactId>acme-service</artifactId>
  <dependencies>
    <dependency>
      <groupId>com.acme</groupId>
      <artifactId>acme-lib</artifactId>
    </dependency>
    <dependency>
      <groupId>org.junit.jupiter</groupId>
      <artifactId>junit-jupiter</artifactId>
      <scope>test</scope>
    </dependency>
  </dependencies>
</project>
"#,
            ),
            (
                "lib/pom.xml",
                "<project><groupId>com.acme</groupId><artifactId>acme-lib</artifactId></project>\n",
            ),
        ]);
        assert_eq!(
            package_ids(&model),
            vec![
                "pkg:.".to_string(),
                "pkg:lib".to_string(),
                "pkg:service".to_string(),
            ]
        );
        assert_eq!(find(&model, "pkg:lib").label, "acme-lib");
        assert_eq!(find(&model, "pkg:.").language.as_deref(), Some("java"));
        assert_eq!(
            edges(&model),
            vec![
                ("pkg:service".to_string(), "pkg:.".to_string(), "build_dev"),
                (
                    "pkg:service".to_string(),
                    "pkg:lib".to_string(),
                    "production"
                ),
            ]
        );
        assert!(model.warnings.is_empty(), "{:?}", model.warnings);
    }

    #[test]
    fn gradle_settings_create_projects_and_honour_project_dirs() {
        let model = model(&[(
            "settings.gradle",
            r#"
// 根工程名
rootProject.name = 'acme'
include ':app', ':libs:util'
project(':libs:util').projectDir = file('modules/util')
"#,
        )]);
        assert_eq!(
            package_ids(&model),
            vec![
                "pkg:.".to_string(),
                "pkg:app".to_string(),
                "pkg:modules/util".to_string(),
            ]
        );
        assert_eq!(find(&model, "pkg:.").label, "root");
        assert_eq!(find(&model, "pkg:modules/util").label, "util");
        assert!(model.dependencies.is_empty());
    }

    #[test]
    fn pyproject_project_and_poetry_dependencies() {
        let model = model(&[
            (
                "pyproject.toml",
                r#"
[project]
name = "acme-web"
dependencies = [
  "acme-core>=1.0",
  "requests>=2.31 ; python_version >= '3.9'",
  "FastAPI[all]==0.115.0",
]

[project.optional-dependencies]
dev = ["pytest>=8"]
"#,
            ),
            (
                "services/core/pyproject.toml",
                r#"
[tool.poetry]
name = "Acme.Core"

[tool.poetry.dependencies]
python = "^3.11"
acme-web = { path = "../..", develop = true }

[tool.poetry.group.dev.dependencies]
black = "^24"
"#,
            ),
        ]);
        assert_eq!(
            package_ids(&model),
            vec!["pkg:.".to_string(), "pkg:services/core".to_string()]
        );
        assert_eq!(find(&model, "pkg:.").language.as_deref(), Some("python"));
        assert_eq!(find(&model, "pkg:services/core").label, "Acme.Core");
        assert_eq!(
            edges(&model),
            vec![
                (
                    "pkg:.".to_string(),
                    "pkg:services/core".to_string(),
                    "production"
                ),
                (
                    "pkg:services/core".to_string(),
                    "pkg:.".to_string(),
                    "production"
                ),
            ]
        );
        assert!(model.warnings.is_empty(), "{:?}", model.warnings);
    }

    #[test]
    fn compile_commands_parse_arguments_and_shell_command() {
        let text = r#"[
  {
    "directory": "/work/repo/build",
    "command": "cc -Iinclude -isystem /usr/include -iquote \"../src\" -DFOO=1 -std=c11 -c ../src/a.c -o a.o",
    "file": "../src/a.c"
  },
  {
    "directory": "/work/repo",
    "arguments": ["c++", "-I", "src/include", "-DDEFINE", "-std=c++20", "-x", "c++", "-c", "src/b.cpp"],
    "file": "src/b.cpp"
  }
]"#;
        let options = parse_compile_commands("compile_commands.json", text);
        assert!(options.warnings.is_empty(), "{:?}", options.warnings);
        assert_eq!(options.units.len(), 2);
        let first = &options.units[0];
        assert_eq!(first.file, "../src/a.c");
        assert_eq!(first.directory, "/work/repo/build");
        assert_eq!(first.includes, vec!["/work/repo/build/include".to_string()]);
        assert_eq!(first.system_includes, vec!["/usr/include".to_string()]);
        assert_eq!(first.quote_includes, vec!["/work/repo/src".to_string()]);
        assert_eq!(first.defines, vec!["FOO=1".to_string()]);
        assert_eq!(first.standard.as_deref(), Some("c11"));
        let second = &options.units[1];
        assert_eq!(second.includes, vec!["/work/repo/src/include".to_string()]);
        assert_eq!(second.language.as_deref(), Some("c++"));
        assert_eq!(second.standard.as_deref(), Some("c++20"));
        assert_eq!(
            options
                .for_file("src/b.cpp")
                .map(|unit| unit.defines.clone()),
            Some(vec!["DEFINE".to_string()])
        );
        let mut options = options;
        options.relativize("/work/repo");
        assert_eq!(options.units[0].file, "../src/a.c");
        assert_eq!(options.units[0].directory, "build");
        assert_eq!(options.units[0].includes, vec!["build/include".to_string()]);
        assert_eq!(options.units[1].includes, vec!["src/include".to_string()]);
    }

    #[test]
    fn compile_commands_warn_on_bad_entries() {
        let options = parse_compile_commands(
            "compile_commands.json",
            "[{\"command\": \"cc -c a.c\"}, {\"file\": \"b.c\"}, 3]",
        );
        assert!(options.units.is_empty());
        assert_eq!(options.warnings.len(), 3, "{:?}", options.warnings);
        let options = parse_compile_options(&batch(&[(
            "compile_commands.json",
            "[{\"directory\": \"d\", \"arguments\": [\"cc\", \"-I\"], \"file\": \"a.c\"}]",
        )]));
        assert_eq!(options.units.len(), 1);
    }

    #[test]
    fn broken_manifests_land_in_warnings() {
        let model = model(&[
            ("Cargo.toml", "[package\nname = "),
            ("package.json", "{ \"name\": "),
            ("pom.xml", "<project><modules>"),
            ("pyproject.toml", "[project\nname = "),
            ("go.work", "use\n"),
            ("Cargo.lock", "version = 4\n"),
            ("README.md", "# hi\n"),
        ]);
        assert!(model.packages.is_empty());
        assert!(model.warnings.len() >= 4, "{:?}", model.warnings);
        assert!(
            model
                .warnings
                .iter()
                .any(|warning| warning.starts_with("Cargo.toml: TOML 解析失败"))
        );
        assert!(
            model
                .warnings
                .iter()
                .any(|warning| warning.starts_with("package.json: package.json 解析失败"))
        );
        assert!(
            model
                .warnings
                .iter()
                .any(|warning| warning.contains("Cargo.lock: 不是受支持的清单文件"))
        );
    }

    #[test]
    fn output_is_deterministic_and_paths_are_deduplicated() {
        let items = [
            ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
            (
                "crates/a/Cargo.toml",
                "[package]\nname = \"a\"\n\n[dependencies]\nb = \"1\"\n",
            ),
            ("crates/b/Cargo.toml", "[package]\nname = \"b\"\n"),
        ];
        let forward = model(&items);
        let mut reversed: Vec<(&str, &str)> = items.to_vec();
        reversed.reverse();
        let backward = model(&reversed);
        assert_eq!(package_ids(&forward), package_ids(&backward));
        assert_eq!(edges(&forward), edges(&backward));
        assert_eq!(forward.warnings, backward.warnings);

        // 同一路径重复出现:以第一次为准。
        let duplicated = model(&[
            ("Cargo.toml", "[package]\nname = \"first\"\n"),
            ("Cargo.toml", "[package]\nname = \"second\"\n"),
        ]);
        assert_eq!(find(&duplicated, "pkg:.").label, "first");
    }

    #[test]
    fn same_directory_manifests_merge_into_one_package() {
        let model = model(&[
            ("Cargo.toml", "[package]\nname = \"root-crate\"\n"),
            (
                "package.json",
                "{ \"name\": \"@acme/web\", \"dependencies\": { \"root-crate\": \"1.0.0\" } }",
            ),
        ]);
        assert_eq!(package_ids(&model), vec!["pkg:.".to_string()]);
        let package = find(&model, "pkg:.");
        assert_eq!(package.label, "root-crate");
        assert_eq!(package.language.as_deref(), Some("rust"));
        // 同一目录的 npm 依赖不能把自己连成自环。
        assert!(model.dependencies.is_empty(), "{:?}", model.dependencies);
    }

    #[test]
    fn ambiguous_names_prefer_workspace_members() {
        let model = model(&[
            ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
            (
                "crates/app/Cargo.toml",
                "[package]\nname = \"app\"\n\n[dependencies]\nutil = \"1\"\n",
            ),
            ("crates/util/Cargo.toml", "[package]\nname = \"util\"\n"),
            ("examples/copy/Cargo.toml", "[package]\nname = \"util\"\n"),
        ]);
        assert_eq!(
            edges(&model),
            vec![(
                "pkg:crates/app".to_string(),
                "pkg:crates/util".to_string(),
                "production"
            )]
        );
        assert!(
            model
                .warnings
                .iter()
                .any(|warning| warning.contains("util") && warning.contains("多个包")),
            "{:?}",
            model.warnings
        );
    }

    #[test]
    fn provider_reads_only_whitelisted_manifests_inside_root() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path();
        fs::create_dir_all(root.join("crates/a")).expect("创建目录");
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        )
        .expect("写入清单");
        fs::write(
            root.join("crates/a/Cargo.toml"),
            "[package]\nname = \"a\"\n",
        )
        .expect("写入清单");
        fs::write(root.join("package-lock.json"), "{ \"lockfileVersion\": 3 }")
            .expect("写入锁文件");
        fs::write(root.join("secret.txt"), "not a manifest").expect("写入普通文件");

        let provider = StaticManifestProvider::new();
        let manifests = vec![
            PathBuf::from("Cargo.toml"),
            PathBuf::from("crates/a/Cargo.toml"),
            PathBuf::from("package-lock.json"),
            PathBuf::from("secret.txt"),
            PathBuf::from("../escape/Cargo.toml"),
            PathBuf::from("does/not/exist/package.json"),
            PathBuf::from("Cargo.toml"),
        ];
        let loaded = ManifestProvider::load(&provider, root, &manifests).expect("加载清单");
        assert_eq!(package_ids(&loaded), vec!["pkg:crates/a".to_string()]);
        assert!(
            loaded
                .warnings
                .iter()
                .any(|warning| warning.contains("package-lock.json"))
        );
        assert!(
            loaded
                .warnings
                .iter()
                .any(|warning| warning.contains("secret.txt"))
        );
        assert!(
            loaded
                .warnings
                .iter()
                .any(|warning| warning.contains("escape"))
        );
        assert!(
            loaded
                .warnings
                .iter()
                .any(|warning| warning.contains("不存在或不可读"))
        );

        // 绝对路径必须还原成工作区相对路径;越界绝对路径直接拒绝。
        let absolute = root.join("crates/a/Cargo.toml");
        let loaded = ManifestProvider::load(
            &provider,
            root,
            &[absolute, root.join("../outside/Cargo.toml")],
        )
        .expect("加载清单");
        assert_eq!(package_ids(&loaded), vec!["pkg:crates/a".to_string()]);
    }

    #[test]
    fn provider_warns_on_oversized_and_non_utf8_manifests() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path();
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"big\"\n").expect("写入清单");
        fs::write(root.join("package.json"), [0xff, 0xfe, 0x00]).expect("写入非法 UTF-8");
        let provider = StaticManifestProvider::new().with_max_bytes(8);
        let loaded = ManifestProvider::load(
            &provider,
            root,
            &[PathBuf::from("Cargo.toml"), PathBuf::from("package.json")],
        )
        .expect("加载清单");
        assert!(loaded.packages.is_empty());
        assert!(
            loaded
                .warnings
                .iter()
                .any(|warning| warning.contains("字节上限")),
            "{:?}",
            loaded.warnings
        );
        assert!(
            loaded
                .warnings
                .iter()
                .any(|warning| warning.contains("UTF-8")),
            "{:?}",
            loaded.warnings
        );
    }

    #[test]
    fn bom_and_crlf_manifests_still_parse() {
        let model = model(&[
            ("Cargo.toml", "\u{feff}[package]\r\nname = \"bom\"\r\n"),
            (
                "go.mod",
                "\u{feff}module example.com/bom\r\n\r\nrequire example.com/dep v1.0.0\r\n",
            ),
            ("dep/go.mod", "module example.com/dep\n"),
        ]);
        assert_eq!(
            package_ids(&model),
            vec!["pkg:.".to_string(), "pkg:dep".to_string()]
        );
        assert_eq!(
            edges(&model),
            vec![("pkg:.".to_string(), "pkg:dep".to_string(), "production")]
        );
    }

    #[test]
    fn provider_errors_on_non_directory_root() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().join("file.txt");
        fs::write(&root, "x").expect("写入文件");
        let provider = StaticManifestProvider::new();
        let error = ManifestProvider::load(&provider, &root, &[]).expect_err("根不是目录必须报错");
        assert!(matches!(error, KartaError::NotFound(_)), "{error}");
    }

    #[test]
    fn provider_loads_compile_options_separately() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path();
        fs::write(
            root.join("compile_commands.json"),
            "[{\"directory\": \".\", \"arguments\": [\"cc\", \"-Isrc\", \"-c\", \"a.c\"], \"file\": \"a.c\"}]",
        )
        .expect("写入编译库");
        let provider = StaticManifestProvider::new().with_max_bytes(1024);
        let options = provider
            .load_compile_options(root, &[PathBuf::from("compile_commands.json")])
            .expect("加载编译库");
        assert_eq!(options.units.len(), 1);
        assert_eq!(options.units[0].includes, vec!["src".to_string()]);
        let loaded =
            ManifestProvider::load(&provider, root, &[PathBuf::from("compile_commands.json")])
                .expect("加载清单");
        assert!(loaded.packages.is_empty());
    }

    #[test]
    fn refine_entry_files_uses_real_files() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path();
        fs::create_dir_all(root.join("web/src")).expect("创建目录");
        fs::write(root.join("web/src/main.tsx"), "export {}").expect("写入源码");
        let mut model = model(&[(
            "web/package.json",
            "{ \"name\": \"web\", \"dependencies\": { \"react\": \"19\" } }",
        )]);
        assert_eq!(
            find(&model, "pkg:web").entry_file.as_deref(),
            Some("web/index.ts")
        );
        refine_entry_files(root, &mut model);
        assert_eq!(
            find(&model, "pkg:web").entry_file.as_deref(),
            Some("web/src/main.tsx")
        );
    }

    #[test]
    fn whitelist_is_shared_with_core_discovery() {
        // 白名单只有一份:core 的 `ManifestFileKind`。
        assert_eq!(
            ManifestFileKind::from_path("crates/a/Cargo.toml"),
            Some(ManifestFileKind::CargoToml)
        );
        assert_eq!(
            ManifestFileKind::from_path("settings.gradle.kts"),
            Some(ManifestFileKind::SettingsGradle)
        );
        assert_eq!(
            ManifestFileKind::from_path("compile_commands.json"),
            Some(ManifestFileKind::CompileCommandsJson)
        );
        assert_eq!(
            ManifestFileKind::from_path("pyproject.toml"),
            Some(ManifestFileKind::PyprojectToml)
        );
        // 锁文件与通用 JSON 绝不认领。
        assert_eq!(ManifestFileKind::from_path("package-lock.json"), None);
        assert_eq!(ManifestFileKind::from_path("Cargo.lock"), None);
        assert!(is_manifest_path("go.work"));
        assert!(!is_manifest_path("go.sum"));
        assert_eq!(manifest_language(ManifestFileKind::CargoToml), Some("rust"));
        assert_eq!(manifest_language(ManifestFileKind::PackageJson), None);

        // `tsconfig.json` 在白名单内(Step 4 的路径上下文),但不产出包也不报错。
        let model = model(&[
            ("web/tsconfig.json", "{ \"compilerOptions\": {} }"),
            ("web/package.json", "{ \"name\": \"web\" }"),
        ]);
        assert_eq!(package_ids(&model), vec!["pkg:web".to_string()]);
        assert!(model.warnings.is_empty(), "{:?}", model.warnings);
    }

    #[test]
    fn path_helpers_reject_escapes() {
        assert_eq!(
            normalize_manifest_path("./crates/../crates/a/Cargo.toml").as_deref(),
            Some("crates/a/Cargo.toml")
        );
        assert_eq!(normalize_manifest_path("../outside/Cargo.toml"), None);
        assert_eq!(normalize_manifest_path("/abs/Cargo.toml"), None);
        assert_eq!(normalize_manifest_path("C:\\abs\\Cargo.toml"), None);
        assert_eq!(
            normalize_manifest_path("Cargo.toml").as_deref(),
            Some("Cargo.toml")
        );
        assert_eq!(normalize_workspace_path(".").as_deref(), Some(""));
        assert_eq!(
            join_workspace("crates/a", "../b").as_deref(),
            Some("crates/b")
        );
        assert_eq!(join_workspace("", "crates/a").as_deref(), Some("crates/a"));
        assert_eq!(join_workspace("crates", "../../b"), None);
        // 只是跨出包目录、仍在工作区根内,属于合法归一化。
        assert_eq!(join_workspace("crates/a", "../../b").as_deref(), Some("b"));
        assert_eq!(package_id(""), "pkg:.");
        assert_eq!(package_id("crates/a"), "pkg:crates/a");
        assert_eq!(python_key("Acme.Core"), "acme-core");
        assert_eq!(python_key("zope__interface"), "zope-interface");
        assert_eq!(
            pep508_name("requests>=2.31 ; python_version >= '3.9'").as_deref(),
            Some("requests")
        );
        assert_eq!(
            pep508_name("FastAPI[all]==0.115.0").as_deref(),
            Some("FastAPI")
        );
    }

    #[test]
    fn glob_matching_covers_single_and_double_star() {
        assert!(glob_match("crates/*", "crates/a"));
        assert!(!glob_match("crates/*", "crates/a/b"));
        assert!(glob_match("crates/**", "crates/a/b"));
        assert!(glob_match("apps/*/web", "apps/one/web"));
        assert!(glob_match("crates/karta-*", "crates/karta-index"));
        assert!(!glob_match("crates/*", "packages/a"));
    }
}
