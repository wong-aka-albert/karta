//! `karta` 命令行入口。
//!
//! 本文件包含:
//! - [`Cli`]/[`Command`] —子命令定义;
//! - [`run`] —索引、导入、查询、终端查看、启动 MCP server;
//! - 终端格式化函数(只在本 crate 打印;核心/MCP 层不打印)。
//!
//! 子命令:
//! - `index <path>`:扫描代码文件、用内置 Rust 解析器抽取符号/调用/导入并落盘
//!   (默认增量:未变文件复用上次分片,`--full` 强制全量);
//! - `import <input>`:导入通用 `{nodes, links}` 图;
//! - `query <text>` / `callers <symbol>` / `callees <symbol>` / `impact <target>`;
//! - `cycles` / `stats` / `status` / `verify`;
//! - `export`:把任一视图导出成 Mermaid / D2 / LikeC4,并同步 Markdown 围栏;
//! - `viz`:开窗口把图显示成关系图(crate / file / symbol 三层);
//! - `mcp`:stdio MCP server(stdout 只写协议帧)。

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use karta_analysis::{
    AuditOptions, CallSite, CfgExtractorRegistry, DEFAULT_IMPACT_RELATIONS, Impact, QueryOptions,
    SymbolQuery, audit, callees, callers, impact_many, resolve_target, search,
};
use karta_index::{
    ExtractorRegistry, GraphFile, IndexCache, IndexManifest, IndexOptions, IndexResult,
    display_path,
};
use karta_mcp::{GraphService, McpServer, Toolset};
use karta_model::{Graph, filter::FilterOptions};
use karta_viz_server::Bridge;

mod arch_cmd;
mod export_cmd;
mod flow_cmd;
mod install_cmd;
mod sync;
mod watch;

/// karta:给 AI coding agent 的确定性代码图服务。
#[derive(Debug, Parser)]
#[command(name = "karta", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// 扫描工作区,构建图与索引清单。
    Index {
        /// 工作区根(缺省当前目录)。
        #[arg(default_value = ".")]
        path: PathBuf,
        /// 图输出路径(缺省 `<path>/.karta/graph.json`)。
        #[arg(long)]
        out: Option<PathBuf>,
        /// 最多发现的文件数。
        #[arg(long, default_value_t = 20_000)]
        max_files: usize,
        /// 忽略上次的图,全量重建(默认按文件戳增量)。
        #[arg(long)]
        full: bool,
        /// 并行解析线程数;0 = 按 CPU 数自动,1 = 串行。
        #[arg(long, default_value_t = 0)]
        threads: usize,
        /// 额外排除的路径模式(gitignore 语法,可重复),如 `--exclude 'docs/theme/*.js'`。
        #[arg(long = "exclude", value_name = "PATTERN")]
        exclude: Vec<String>,
        /// 保留本该被默认规则剪掉的目录(目录名或相对路径,可重复)。
        #[arg(long = "include", value_name = "DIR")]
        include: Vec<String>,
        /// 不读 `.gitignore`(默认读;`.kartaignore` 仍然生效)。
        #[arg(long)]
        no_gitignore: bool,
        /// 不采集 Git 共变历史（默认采集；无 Git 时自动降级）。
        #[arg(long)]
        no_git: bool,
        /// Git 共变采集窗口天数（1..=540）。
        #[arg(long, default_value_t = 365, value_parser = clap::value_parser!(u32).range(1..=540))]
        git_days: u32,
        /// 索引后为所有 HTTP/RPC/MCP 端点与事件通道预构业务流快照
        /// (`<graph 同目录>/flow-snapshots.json`),供 Web/WASM 离线返回 `cached_snapshot`。
        #[arg(long)]
        flow_snapshots: bool,
    },
    /// 导入通用 `{nodes, links}` 图(外部分析器产物)。
    Import {
        /// 输入 JSON 文件。
        input: PathBuf,
        /// 输出图文件。
        #[arg(long)]
        out: PathBuf,
        /// 覆盖根路径(缺省用输入里的 root)。
        #[arg(long)]
        root: Option<String>,
    },
    /// 按名字/路径查找符号。
    Query {
        /// 查询串。
        text: String,
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
        /// 最多返回条数。
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// 列出调用者(反向 calls)。
    Callers {
        /// 符号名、节点 ID 或路径。
        symbol: String,
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
        /// 最大深度(1..=4)。
        #[arg(long, default_value_t = 1)]
        depth: usize,
        /// 最多返回条数。
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// 列出被调用者(正向 calls)。
    Callees {
        /// 符号名、节点 ID 或路径。
        symbol: String,
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
        /// 最大深度(1..=4)。
        #[arg(long, default_value_t = 1)]
        depth: usize,
        /// 最多返回条数。
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// 评估改动一个或多个目标的波及面。
    Impact {
        /// 符号名、节点 ID 或文件路径;可以给多个(比如这次改过的几个文件)。
        #[arg(num_args(1..))]
        targets: Vec<String>,
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
        /// 最大深度(1..=4)。
        #[arg(long, default_value_t = 2)]
        depth: usize,
        /// 最多返回条数。
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// 检测文件级代码模块环(与架构视图同源:仅编译期代码通道,不含 SQL/HTTP/事件耦合)。
    Cycles {
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
        /// 最多返回组数。
        #[arg(long, default_value_t = 20)]
        max: usize,
    },
    /// 打印图统计。
    Stats {
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
    },
    /// 紧凑的仓库地图:按 crate/顶层目录分组,列文件数与最相关符号。
    CodeMap {
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
        /// 近似 token 预算;越大分组/符号越多。
        #[arg(long, default_value_t = 1_200)]
        budget: usize,
    },
    /// 找出导入环(文件级;包级语言按 `contains` 展开)。
    ImportCycles {
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
        /// 最多输出多少个环。
        #[arg(long, default_value_t = 20)]
        max: usize,
    },
    /// 打印索引/图状态。
    Status {
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
    },
    /// 把图里的边拿回源码核对,给出位置精度与身份可解释率。
    Verify {
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
        /// 源码根(缺省用图文件里记录的 root)。
        #[arg(long)]
        root: Option<PathBuf>,
        /// 位置精度低于该值时以失败退出(0..=1)。
        #[arg(long, default_value_t = 0.95)]
        min_precision: f64,
        /// 最多核对多少条边(0 = 全部)。
        #[arg(long, default_value_t = 0)]
        limit: usize,
    },
    /// 启动 MCP stdio server(stdout 只写协议)。
    Mcp {
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
        /// 源码根(缺省从图文件路径推断 `<root>/.karta/graph.json`)。
        #[arg(long)]
        root: Option<PathBuf>,
        /// 启动时先跑一次增量索引,保证图是新的。
        #[arg(long)]
        auto_index: bool,
        /// 兼容旧脚本:原生监听与静默预热默认开启,该参数值不再控制防抖。
        #[arg(long, value_name = "SECS", num_args = 0..=1, default_missing_value = "2")]
        watch: Option<u64>,
        /// 额外排除的路径模式(gitignore 语法,可重复);自动索引与看守都用它。
        #[arg(long = "exclude", value_name = "PATTERN")]
        exclude: Vec<String>,
        /// 保留本该被默认规则剪掉的目录(目录名或相对路径,可重复)。
        #[arg(long = "include", value_name = "DIR")]
        include: Vec<String>,
        /// 不读 `.gitignore`。
        #[arg(long)]
        no_gitignore: bool,
        /// 向模型暴露的工具档位:`core`/`full`（当前均为收敛后的 8 个工具，保留配置兼容）。
        #[arg(long, value_enum, default_value_t = McpToolset::Core)]
        toolset: McpToolset,
    },
    /// 架构治理:`karta.arch.toml` 四态校验与草案生成。
    Arch {
        #[command(subcommand)]
        command: arch_cmd::ArchCommand,
    },
    /// 把 karta 的 MCP 条目(以及可选的架构终检 Hook)合入宿主项目级配置。
    Install {
        /// 目标宿主;`all` 同时写三端。
        #[arg(long, value_enum, default_value_t = install_cmd::InstallTarget::All)]
        target: install_cmd::InstallTarget,
        /// 工作区根(项目级配置写在这里)。
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
        /// 图文件(缺省 <workspace>/.karta/graph.json,写入时转绝对路径)。
        #[arg(long, value_name = "FILE")]
        graph: Option<PathBuf>,
        /// MCP 工具档位。
        #[arg(long, value_enum, default_value_t = McpToolset::Core)]
        toolset: McpToolset,
        /// 同时合入 `Stop` 架构终检 Hook(退出码 2 阻断)。
        #[arg(long)]
        with_hooks: bool,
        /// 只打印计划写入的文件与合并后 JSON,不写盘。
        #[arg(long)]
        dry_run: bool,
    },
    /// 只移除 karta 写入的 MCP 条目与 Hook,其他配置原样保留。
    Uninstall {
        /// 目标宿主;`all` 同时清三端。
        #[arg(long, value_enum, default_value_t = install_cmd::InstallTarget::All)]
        target: install_cmd::InstallTarget,
        /// 工作区根。
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
        /// 只打印计划,不写盘。
        #[arg(long)]
        dry_run: bool,
    },
    /// 把视图导出成 Mermaid / D2 / LikeC4;或同步 Markdown 里的 karta 围栏。
    Export(Box<export_cmd::ExportCli>),
    /// 启动只读本地 Bridge 并打开 Web 工作台。
    Viz {
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
        /// 监听 127.0.0.1 的端口；0 = 自动选择空闲端口。
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// 不自动打开浏览器。
        #[arg(long)]
        no_open: bool,
        /// 只读托管指定前端构建目录（默认尝试 <root>/web/dist）。
        #[arg(long, value_name = "DIR")]
        dev_ui: Option<PathBuf>,
        /// 显式允许带 If-Match 的 karta.arch.toml 局部写回；默认只读。
        #[arg(long)]
        allow_write: bool,
    },
    /// 展开业务流(HTTP/RPC/MCP 端点、事件通道或函数/方法);无 entry 时列入口候选。
    Flow {
        /// 入口:节点 ID、名字或路径;缺省只列候选。
        entry: Option<String>,
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
        /// 源码根(缺省用图文件里记录的 root)。
        #[arg(long)]
        root: Option<PathBuf>,
        /// 输出形态。
        #[arg(long, value_enum, default_value_t = flow_cmd::FlowMode::DecisionTree)]
        mode: flow_cmd::FlowMode,
        /// 最大调用深度(1..=8)。
        #[arg(long, default_value_t = 6)]
        max_depth: usize,
        /// 端点入口不串联前端触发方(默认串联 `calls_endpoint` 发起函数)。
        #[arg(long)]
        no_include_callers: bool,
    },
}

/// `karta mcp --toolset` 的档位。
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum McpToolset {
    /// 收敛后的 8 个任务工具(默认)。
    Core,
    /// 同一 8 个工具；保留已有 full 配置。
    Full,
}

impl McpToolset {
    /// 写进 MCP 配置 `args` 的档位 token。
    fn token(self) -> &'static str {
        match self {
            McpToolset::Core => "core",
            McpToolset::Full => "full",
        }
    }
}

impl From<McpToolset> for Toolset {
    fn from(value: McpToolset) -> Self {
        match value {
            McpToolset::Core => Toolset::Core,
            McpToolset::Full => Toolset::Full,
        }
    }
}

/// 带显式退出码的 CLI 错误(架构 Hook 用 `2` 表示"阻断",与三端宿主契约一致)。
#[derive(Debug)]
pub(crate) struct CliExitError {
    /// 进程退出码。
    pub code: u8,
    /// 一句话摘要(打到 stderr)。
    pub message: String,
}

impl std::fmt::Display for CliExitError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for CliExitError {}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if let Some(exit) = error.downcast_ref::<CliExitError>() {
                eprintln!("karta: {}", exit.message);
                return ExitCode::from(exit.code);
            }
            eprintln!("karta: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Index {
            path,
            out,
            max_files,
            full,
            threads,
            exclude,
            include,
            no_gitignore,
            no_git,
            git_days,
            flow_snapshots,
        } => index(
            &path,
            out,
            max_files,
            full,
            threads,
            &ScanOptions {
                exclude,
                include,
                no_gitignore,
            },
            IndexExtras {
                git: GitOptions {
                    collect: !no_git,
                    window_days: git_days,
                },
                flow_snapshots,
            },
        ),
        Command::Import { input, out, root } => import(&input, &out, root.as_deref()),
        Command::Query { text, graph, limit } => query(&graph, &text, limit),
        Command::Callers {
            symbol,
            graph,
            depth,
            limit,
        } => walk(&graph, &symbol, depth, limit, true),
        Command::Callees {
            symbol,
            graph,
            depth,
            limit,
        } => walk(&graph, &symbol, depth, limit, false),
        Command::Impact {
            targets,
            graph,
            depth,
            limit,
        } => impact_cmd(&graph, &targets, depth, limit),
        Command::Cycles { graph, max } => cycles(&graph, max),
        Command::Stats { graph } => stats(&graph),
        Command::CodeMap { graph, budget } => code_map_cmd(&graph, budget),
        Command::ImportCycles { graph, max } => import_cycles_cmd(&graph, max),
        Command::Status { graph } => status(&graph),
        Command::Verify {
            graph,
            root,
            min_precision,
            limit,
        } => verify(&graph, root, min_precision, limit),
        Command::Mcp {
            graph,
            root,
            auto_index,
            watch,
            exclude,
            include,
            no_gitignore,
            toolset,
        } => mcp(
            &graph,
            root,
            auto_index,
            watch,
            ScanOptions {
                exclude,
                include,
                no_gitignore,
            },
            toolset.into(),
        ),
        Command::Viz {
            graph,
            port,
            no_open,
            dev_ui,
            allow_write,
        } => viz(&graph, port, no_open, dev_ui, allow_write),
        Command::Flow {
            entry,
            graph,
            root,
            mode,
            max_depth,
            no_include_callers,
        } => flow(
            &graph,
            entry.as_deref(),
            mode,
            max_depth,
            !no_include_callers,
            root,
        ),
        Command::Arch { command } => arch_cmd::run(command),
        Command::Install {
            target,
            workspace,
            graph,
            toolset,
            with_hooks,
            dry_run,
        } => install_cmd::install(&install_cmd::InstallOptions {
            target,
            workspace,
            graph,
            toolset: toolset.token(),
            with_hooks,
            dry_run,
        }),
        Command::Uninstall {
            target,
            workspace,
            dry_run,
        } => install_cmd::uninstall(&install_cmd::UninstallOptions {
            target,
            workspace,
            dry_run,
        }),
        Command::Export(args) => export_cmd::run(args.into_args()),
    }
}

/// 打开本地 Web 工作台；配置写回必须显式 `--allow-write`。
fn viz(
    graph: &std::path::Path,
    port: u16,
    no_open: bool,
    dev_ui: Option<PathBuf>,
    allow_write: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let server = Bridge::open(graph, dev_ui)?
        .with_allow_write(allow_write)
        // 宿主注入全语言 CFG 降级器后,`GET /api/view/flow` 才能返回 full_icfg。
        .with_cfg_extractors(Arc::new(cfg_registry()))
        .spawn(port)?;
    let url = server.url();
    println!(
        "karta 工作台: {url}（仅监听 127.0.0.1，{}）",
        if allow_write {
            "允许 If-Match 架构配置写回"
        } else {
            "只读"
        }
    );
    if !no_open {
        open_browser(&url)?;
    }
    server.wait()?;
    Ok(())
}

/// `karta flow`:展开业务流或列候选;`--root` 可覆盖图里记录的源码根。
fn flow(
    graph: &std::path::Path,
    entry: Option<&str>,
    mode: flow_cmd::FlowMode,
    max_depth: usize,
    include_callers: bool,
    root: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let registry = cfg_registry();
    let root = root.map(std::fs::canonicalize).transpose()?;
    flow_cmd::run(
        graph,
        entry,
        mode,
        max_depth,
        include_callers,
        root,
        &registry,
    )
}

fn open_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = std::process::Command::new("rundll32");
        command.args(["url.dll,FileProtocolHandler", url]);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = std::process::Command::new("open");
        command.arg(url);
        command
    };
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let mut command = {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url);
        command
    };
    command.spawn().map(|_| ())
}

/// 用户可配的扫描开关:`index` 与 `mcp --auto-index/--watch` 共用同一份。
///
/// 分出来的理由:MCP 侧也会跑索引(启动时一次 + 看守里多次),两条路径必须用
/// **同一份**排除配置,否则 CLI 建出来的图和 MCP 重建出来的图会不一样。
#[derive(Debug, Clone, Default)]
struct ScanOptions {
    exclude: Vec<String>,
    include: Vec<String>,
    no_gitignore: bool,
}

#[derive(Debug, Clone, Copy)]
struct GitOptions {
    collect: bool,
    window_days: u32,
}

/// 索引后处理开关:`index` 与 `mcp --auto-index` 共用的两段可选工作。
#[derive(Debug, Clone, Copy)]
struct IndexExtras {
    /// Git 共变采集。
    git: GitOptions,
    /// 为端点/事件通道预构业务流快照。
    flow_snapshots: bool,
}

impl ScanOptions {
    /// 作用到索引选项上。
    fn apply(&self, options: &mut IndexOptions) {
        options.exclude_patterns = self.exclude.clone();
        options.include_dirs = self.include.clone();
        if self.no_gitignore {
            options.respect_gitignore = false;
        }
    }
}

fn index(
    path: &std::path::Path,
    out: Option<PathBuf>,
    max_files: usize,
    full: bool,
    threads: usize,
    scan: &ScanOptions,
    extras: IndexExtras,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut options = IndexOptions {
        max_files,
        threads,
        // 库默认不启动外部进程；只有用户显式运行 `karta index` 时默认采集。
        collect_cochange: extras.git.collect,
        git_window_days: extras.git.window_days,
        ..Default::default()
    };
    scan.apply(&mut options);
    let out = out.unwrap_or_else(|| path.join(".karta").join("graph.json"));
    // 默认增量:复用上次图文件里未变文件的分片;`--full` 强制全量重建。
    let result = run_index(path, &out, &options, full)?;

    let stats = result.manifest.stats;
    println!(
        "索引完成: {} 文件(重解析 {}, 复用 {}, 删除 {}, 失败 {}), {} 节点, {} 边 -> {}",
        stats.files,
        stats.parsed,
        stats.reused,
        stats.removed,
        stats.failed,
        result.graph.node_count(),
        result.graph.edge_count(),
        display_path(&out)
    );
    println!(
        "链接: {} 条 INFERRED 边,丢弃 {} 条多义引用 / {} 条无候选引用",
        result.manifest.link.resolved, result.manifest.link.ambiguous, result.manifest.link.missing
    );
    if !result.manifest.pruned_dirs.is_empty() {
        let shown: Vec<&str> = result
            .manifest
            .pruned_dirs
            .iter()
            .take(8)
            .map(String::as_str)
            .collect();
        let more = result
            .manifest
            .pruned_dirs
            .len()
            .saturating_sub(shown.len());
        println!(
            "跳过目录: {}{}(去掉这些目录的原因见 status.pruned_dirs;要保留用 --include)",
            shown.join(", "),
            if more > 0 {
                format!(" … 等 {} 个", result.manifest.pruned_dirs.len())
            } else {
                String::new()
            }
        );
    }
    for warning in &result.manifest.warnings {
        eprintln!("warning: {warning}");
    }
    if extras.flow_snapshots {
        let registry = cfg_registry();
        let root = std::fs::canonicalize(path)?;
        flow_cmd::write_snapshots(
            &result.graph,
            &root,
            &out,
            &registry,
            &karta_analysis::flow::FlowOptions::default(),
        )?;
    }
    Ok(())
}

/// 宿主注册解析器的地方:各语言 provider 按特性注入 core,核心不认具体语法。
fn registry() -> ExtractorRegistry {
    #[allow(unused_mut)]
    let mut registry = ExtractorRegistry::new();
    #[cfg(feature = "lang-rust")]
    registry.register(Box::new(karta_rust::RustExtractor::new()));
    #[cfg(feature = "lang-js")]
    for extractor in karta_js::extractors() {
        registry.register(extractor);
    }
    #[cfg(feature = "lang-python")]
    registry.register(Box::new(karta_python::PythonExtractor::new()));
    #[cfg(feature = "lang-go")]
    registry.register(Box::new(karta_go::GoExtractor::new()));
    #[cfg(feature = "lang-java")]
    registry.register(Box::new(karta_java::JavaExtractor::new()));
    #[cfg(feature = "lang-cpp")]
    registry.register(Box::new(karta_cpp::CppExtractor::new()));
    registry
}

/// CFG 降级器注册表:与 [`registry`] 同一组特性开关。
///
/// 六门语言 crate 的公开解析器类型同时实现 `Extractor` 与 `CfgExtractor`;这里为每种
/// 语言新建一个 `Box<dyn CfgExtractor>`,避免对 `Box<dyn Extractor>` 做 trait upcast
/// (Rust 的 trait upcasting 仍不稳定)。JS 走 `karta_js::cfg_extractors()` 工厂。
fn cfg_registry() -> CfgExtractorRegistry {
    #[allow(unused_mut)]
    let mut registry = CfgExtractorRegistry::new();
    #[cfg(feature = "lang-rust")]
    registry.register(Box::new(karta_rust::RustExtractor::new()));
    #[cfg(feature = "lang-js")]
    for extractor in karta_js::cfg_extractors() {
        registry.register(extractor);
    }
    #[cfg(feature = "lang-python")]
    registry.register(Box::new(karta_python::PythonExtractor::new()));
    #[cfg(feature = "lang-go")]
    registry.register(Box::new(karta_go::GoExtractor::new()));
    #[cfg(feature = "lang-java")]
    registry.register(Box::new(karta_java::JavaExtractor::new()));
    #[cfg(feature = "lang-cpp")]
    registry.register(Box::new(karta_cpp::CppExtractor::new()));
    registry
}

/// `verify`:边的位置与身份核对。
fn verify(
    graph_path: &std::path::Path,
    root: Option<PathBuf>,
    min_precision: f64,
    limit: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let file = GraphFile::load(graph_path)?;
    let graph = file.to_graph()?;
    let root = root.unwrap_or_else(|| PathBuf::from(&file.root));
    if file.root.is_empty() && root.as_os_str().is_empty() {
        return Err("图文件没有记录 root,请用 --root 指定源码根".into());
    }
    let options = AuditOptions {
        max_edges: limit,
        ..Default::default()
    };
    let report = audit(&graph, &root, &options);

    println!("审计: {} 条边(根 {})", report.checked, display_path(&root));
    println!(
        "位置精度: {:.1}% ({}/{})",
        report.location_precision() * 100.0,
        report.located,
        report.checked
    );
    println!(
        "身份可解释: {:.1}% ({}/{})",
        report.explained_ratio() * 100.0,
        report.explained,
        report.checked
    );
    let relations: Vec<String> = report
        .by_relation
        .iter()
        .map(|(relation, counts)| format!("{relation} {}/{}", counts.located, counts.checked))
        .collect();
    if !relations.is_empty() {
        println!("按关系: {}", relations.join(", "));
    }
    let evidence: Vec<String> = report
        .by_evidence
        .iter()
        .map(|(kind, count)| format!("{kind} {count}"))
        .collect();
    if !evidence.is_empty() {
        println!("证据: {}", evidence.join(", "));
    }
    if !report.unreadable.is_empty() {
        eprintln!(
            "warning: {} 个文件读不到,相关边未核对: {}",
            report.unreadable.len(),
            report.unreadable.join(", ")
        );
    }
    for issue in &report.issues {
        eprintln!(
            "issue: [{}] {} -> {} ({})",
            issue.relation.as_str(),
            issue.src,
            issue.dst,
            issue.reason
        );
    }
    if report.location_precision() < min_precision {
        return Err(format!(
            "位置精度 {:.1}% 低于阈值 {:.1}%",
            report.location_precision() * 100.0,
            min_precision * 100.0
        )
        .into());
    }
    Ok(())
}

fn import(
    input: &std::path::Path,
    out: &std::path::Path,
    root: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string(input)?;
    let value: serde_json::Value = serde_json::from_str(&text)?;
    let mut file = GraphFile::import_node_link(&value)?;
    if let Some(root) = root {
        file.root = root.to_string();
    }
    file.save_atomic(out)?;
    println!(
        "导入完成: {} 节点, {} 边 -> {}",
        file.nodes.len(),
        file.edges.len(),
        display_path(out)
    );
    for warning in &file.warnings {
        eprintln!("warning: {warning}");
    }
    Ok(())
}

fn query(
    graph_path: &std::path::Path,
    text: &str,
    limit: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let graph = load_graph(graph_path)?;
    let hits = search(
        &graph,
        &SymbolQuery {
            text: text.to_string(),
            kind: None,
            limit,
        },
    );
    if hits.is_empty() {
        println!("没有匹配的符号");
        return Ok(());
    }
    print_hits(&hits);
    Ok(())
}

fn walk(
    graph_path: &std::path::Path,
    symbol: &str,
    depth: usize,
    limit: usize,
    reverse: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let graph = load_graph(graph_path)?;
    let target = resolve(&graph, symbol)?;
    let options = QueryOptions {
        depth,
        limit,
        ..Default::default()
    };
    let sites = if reverse {
        callers(&graph, &target, &options)
    } else {
        callees(&graph, &target, &options)
    };
    print_sites(&sites, limit);
    Ok(())
}

fn impact_cmd(
    graph_path: &std::path::Path,
    targets: &[String],
    depth: usize,
    limit: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let graph = load_graph(graph_path)?;
    let mut nodes = Vec::with_capacity(targets.len());
    for target in targets {
        nodes.push(resolve(&graph, target)?);
    }
    let result = impact_many(
        &graph,
        &nodes,
        DEFAULT_IMPACT_RELATIONS,
        &QueryOptions {
            depth,
            limit,
            ..Default::default()
        },
    );
    print_impact(&result, limit);
    Ok(())
}

fn cycles(graph_path: &std::path::Path, max: usize) -> Result<(), Box<dyn std::error::Error>> {
    let graph = load_graph(graph_path)?;
    let cycles = karta_view::dependency_cycles(&graph, &FilterOptions::default(), None);
    if cycles.is_empty() {
        println!("没有检测到文件级代码模块环");
        return Ok(());
    }
    for cycle in cycles.into_iter().take(max.clamp(1, 200)) {
        println!(
            "- {} ({})",
            cycle.files.join(" , "),
            cycle.node_ids.join(" , ")
        );
    }
    Ok(())
}

fn stats(graph_path: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let graph = load_graph(graph_path)?;
    println!("{}", serde_json::to_string_pretty(&graph.stats())?);
    Ok(())
}

fn code_map_cmd(
    graph_path: &std::path::Path,
    budget: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let graph = load_graph(graph_path)?;
    let map = karta_analysis::query::code_map(&graph, budget);
    println!("{}", map.render());
    Ok(())
}

fn import_cycles_cmd(
    graph_path: &std::path::Path,
    max: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let graph = load_graph(graph_path)?;
    let cycles = karta_analysis::query::import_cycles(&graph, max);
    if cycles.is_empty() {
        println!("(没有导入环)");
        return Ok(());
    }
    for cycle in &cycles {
        println!("环({} 个文件):", cycle.files.len());
        for file in &cycle.files {
            println!("  {file}");
        }
    }
    Ok(())
}

fn status(graph_path: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let service = GraphService::open(graph_path)?;
    println!("{}", serde_json::to_string_pretty(&service.status())?);
    Ok(())
}

fn mcp(
    graph_path: &std::path::Path,
    root: Option<PathBuf>,
    auto_index: bool,
    watch: Option<u64>,
    scan: ScanOptions,
    toolset: Toolset,
) -> Result<(), Box<dyn std::error::Error>> {
    let plan = sync_attach_plan(root.as_deref(), graph_path);
    let mut options = IndexOptions::default();
    scan.apply(&mut options);

    if auto_index && let Some(root) = plan.root() {
        match run_index(root, graph_path, &options, false) {
            Ok(result) => eprintln!(
                "karta-mcp: 已增量索引 {} 文件(重解析 {})",
                result.manifest.stats.files, result.manifest.stats.parsed
            ),
            Err(error) => eprintln!("karta-mcp: 索引失败,继续用现有图: {error}"),
        }
    }

    let service =
        Arc::new(GraphService::open(graph_path)?.with_cfg_extractors(Arc::new(cfg_registry())));
    eprintln!(
        "karta-mcp: graph={} state={:?} stale={:?} toolset={:?}",
        display_path(graph_path),
        service.status().index.state,
        service
            .status()
            .index
            .stale
            .map(|stale| stale.changed + stale.removed),
        toolset
    );

    // 读屏障:只有"源码树在图里"才注入同步器。
    //
    // 导入图(`karta mcp --graph /tmp/imported.json`)必须保持**纯静态**:既不能递归监听
    // 父目录 `/tmp`,也不能在首次查询时把 `/tmp` 的扫描结果原地覆写进导入图。
    let synchronizer = match &plan {
        SyncAttach::Attach { root, .. } => match sync::WorkspaceSynchronizer::open(
            sync::SyncConfig::new(root.clone(), graph_path.to_path_buf(), options.clone()),
        ) {
            Ok(synchronizer) => {
                // 只持 Weak<GraphService>:服务持 Arc<dyn GraphSynchronizer>,不形成环。
                synchronizer.attach(&service);
                if watch.is_some() {
                    eprintln!(
                        "karta-mcp: --watch 已并入实时同步器(监听默认开启,旧防抖重建链已移除)"
                    );
                }
                if !watch::spawn_watcher(&synchronizer) {
                    eprintln!("karta-mcp: 原生文件监听不可用,查询前将对账全量扫描");
                }
                Some(synchronizer)
            }
            Err(error) => {
                eprintln!("karta-mcp: 同步器启动失败(退回静态脏检): {error}");
                None
            }
        },
        SyncAttach::Static(reason) => {
            eprintln!("karta-mcp: 未挂载实时同步器({reason});图按静态快照服务");
            if watch.is_some() {
                eprintln!("karta-mcp: --watch 需要可同步的源码根,本次忽略");
            }
            None
        }
    };

    let served = McpServer::with_toolset(service, toolset).run_stdio();
    // stdio EOF:把最新一代图与清单同步刷盘,不把落盘留给进程退出竞态。
    if let Some(synchronizer) = &synchronizer {
        synchronizer.flush();
        eprintln!(
            "karta-sync: 退出前已刷盘(代次 {},共 {} 批构建,已同步代次 {})",
            synchronizer.generation(),
            synchronizer.builds(),
            synchronizer.synced_epoch()
        );
    }
    served?;
    Ok(())
}

/// `karta mcp` 是否给这张图挂实时同步器(纯决策,便于单测)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SyncAttach {
    /// 挂同步器:`root` 是已解析的源码根,`why` 说明依据。
    Attach {
        /// 工作区根。
        root: PathBuf,
        /// 判定依据(诊断日志)。
        why: &'static str,
    },
    /// 纯静态:不监听、不索引、绝不覆写图文件。
    Static(&'static str),
}

impl SyncAttach {
    /// 可用的源码根(静态模式为 `None`)。
    fn root(&self) -> Option<&PathBuf> {
        match self {
            Self::Attach { root, .. } => Some(root),
            Self::Static(_) => None,
        }
    }
}

/// 决定 `karta mcp` 要不要挂 `WorkspaceSynchronizer`。
///
/// 只有三种情况可以挂:
/// 1. 用户显式 `--root`:他明确说了源码在哪;
/// 2. 图就在 `<root>/.karta/graph.json`:那是 karta 自己的索引产物,源码根无歧义;
/// 3. 图旁边有**同源**的有效清单(`manifest.json` 记的根 == 图的父目录):说明这张图
///    就是从这个目录索引出来的。
///
/// 其它情况(典型的 `karta mcp --graph /tmp/imported.json`)一律保持纯静态:导入图既
/// 不该被递归监听父目录,更不该被扫描结果原地覆写。
pub(crate) fn sync_attach_plan(
    explicit_root: Option<&std::path::Path>,
    graph: &std::path::Path,
) -> SyncAttach {
    if let Some(root) = explicit_root {
        return SyncAttach::Attach {
            root: root.to_path_buf(),
            why: "显式指定 --root",
        };
    }
    let Some(parent) = graph.parent() else {
        return SyncAttach::Static("图文件没有父目录,无法推断源码根");
    };
    let parent = if parent.as_os_str().is_empty() {
        std::path::Path::new(".")
    } else {
        parent
    };
    if parent.file_name().is_some_and(|name| name == ".karta") {
        let root = parent.parent().unwrap_or(std::path::Path::new("."));
        let root = if root.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            root.to_path_buf()
        };
        return SyncAttach::Attach {
            root,
            why: "图位于 .karta/ 下",
        };
    }
    // 同源清单:清单里记录的根必须就是这个目录(规范化后比较,失败退回词法比较)。
    let manifest_path = graph.with_file_name("manifest.json");
    if let Ok(manifest) = IndexManifest::load(&manifest_path)
        && same_source_root(&manifest.root, parent)
    {
        return SyncAttach::Attach {
            root: parent.to_path_buf(),
            why: "图与同源清单同级",
        };
    }
    SyncAttach::Static("图不在 .karta/ 下,也没有与该图同源的索引清单(保持静态快照)")
}

/// 清单记录的根是否就是 `dir`(规范化比较;规范化失败退回词法比较)。
fn same_source_root(manifest_root: &str, dir: &std::path::Path) -> bool {
    if manifest_root.trim().is_empty() {
        return false;
    }
    let recorded = std::path::Path::new(manifest_root);
    if let (Ok(recorded), Ok(dir)) = (std::fs::canonicalize(recorded), std::fs::canonicalize(dir)) {
        return recorded == dir;
    }
    // 词法兜底(路径可能已被移动/是展示路径):至少要求它指向同一个目录名。
    match (recorded.file_name(), dir.file_name()) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// 真正干活的部分:增量构建 + 原子落盘;不打印(调用方决定怎么汇报)。
pub(crate) fn run_index(
    root: &std::path::Path,
    out: &std::path::Path,
    options: &IndexOptions,
    full: bool,
) -> Result<IndexResult, Box<dyn std::error::Error>> {
    let registry = registry();
    let manifest_path = out.with_file_name("manifest.json");
    let cache = if full {
        IndexCache::default()
    } else {
        IndexCache::load(out, &manifest_path)
    };
    // 统一入口:契约/制品提取器由 karta-artifacts 注册；karta-mcp 只消费装配后的图。
    let result = karta_artifacts::build_index_cached(root, options, &registry, &cache)?;
    let display = display_path(&std::fs::canonicalize(root)?);
    GraphFile::from_parts(&result.graph, &display, result.unresolved.clone())
        .with_dropped(result.dropped.clone())
        .save_atomic(out)?;
    result.manifest.save_atomic(&manifest_path)?;
    Ok(result)
}

fn load_graph(path: &std::path::Path) -> Result<Graph, Box<dyn std::error::Error>> {
    let file = GraphFile::load(path)?;
    Ok(file.to_graph()?)
}

fn resolve(graph: &Graph, value: &str) -> Result<String, Box<dyn std::error::Error>> {
    resolve_target(graph, value).map_err(|error| Box::new(error) as Box<dyn std::error::Error>)
}

fn print_hits(hits: &[karta_analysis::SymbolHit]) {
    for hit in hits {
        let signature = hit.signature.as_deref().unwrap_or("");
        println!(
            "{:>4}  {:<10} {:<32} {}:{}  {}",
            hit.score,
            hit.kind.as_str(),
            hit.label,
            hit.file,
            hit.line,
            signature
        );
    }
}

fn print_sites(sites: &[CallSite], limit: usize) {
    if sites.is_empty() {
        println!("(没有匹配的调用点)");
        return;
    }
    for site in sites {
        let call = match (&site.call_file, site.call_line) {
            (Some(file), line) if line > 0 => format!("{file}:{line}"),
            (Some(file), _) => file.clone(),
            (None, _) => "?".into(),
        };
        println!(
            "{:<28} {}:{}  (call {}, depth {}, {})",
            site.label,
            site.node_file,
            site.node_line,
            call,
            site.depth,
            site.relation.as_str()
        );
    }
    // 被 limit 截断时必须说清楚,否则"只有 30 个调用点"就是假结论。
    if sites.len() >= limit {
        println!("(已到上限 {limit} 条,可能还有更多;加大 --limit 再看)");
    }
}

fn print_impact(result: &Impact, limit: usize) {
    if result.targets.len() > 1 {
        println!("targets ({}):", result.targets.len());
        for target in &result.targets {
            println!("  {target}");
        }
    } else {
        println!("target: {}", result.target);
    }
    if result.files.is_empty() {
        println!("(没有受影响文件)");
        return;
    }
    println!("受影响文件 ({}):", result.files.len());
    for file in &result.files {
        println!("  {} ({} sites)", file.file, file.sites);
    }
    print_sites(&result.sites, limit);
    if result.truncated {
        println!("(结果已截断;缩小范围或降低 depth)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_index_registers_contract_and_data_artifacts() {
        let dir = tempfile::tempdir().expect("临时目录");
        std::fs::create_dir_all(dir.path().join("proto")).expect("创建目录");
        std::fs::write(
            dir.path().join("proto/routes.proto"),
            "package demo;\nservice Api {\n  rpc Ping (Req) returns (Resp);\n}\n",
        )
        .expect("写入 proto");
        std::fs::create_dir_all(dir.path().join("db")).expect("创建目录");
        std::fs::write(
            dir.path().join("db/init.sql"),
            "CREATE TABLE users (id BIGINT PRIMARY KEY, org_id BIGINT);\n",
        )
        .expect("写入 sql");
        let out = dir.path().join(".karta/graph.json");
        std::fs::create_dir_all(out.parent().expect("父目录")).expect("创建输出目录");
        let result = run_index(dir.path(), &out, &IndexOptions::default(), false).expect("索引");
        assert!(
            result.manifest.extractor.contains("artifact:contracts")
                && result.manifest.extractor.contains("artifact:data"),
            "增量口径必须登记契约与数据提取器: {}",
            result.manifest.extractor
        );
        assert!(
            result.graph.node("table:users").is_some(),
            "CLI 索引应产出 SQL 表定义"
        );
        assert!(
            result.graph.node("endpoint:rpc:demo.Api/Ping").is_some(),
            "CLI 索引应产出 proto 端点"
        );
        // 落盘后重新加载也必须能看到契约节点(宿主查询走的是同一条路)。
        let graph = load_graph(&out).expect("加载图");
        assert!(graph.node("endpoint:rpc:demo.Api/Ping").is_some());
    }

    #[test]
    fn flow_snapshots_are_written_next_to_graph_and_reload() {
        use karta_model::{Confidence, Edge, Node, NodeKind, Relation};

        let dir = tempfile::tempdir().expect("临时目录");
        std::fs::create_dir_all(dir.path().join("src")).expect("创建目录");
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").expect("写入源码");
        let mut graph = Graph::new();
        graph.add_node(Node::file("src/main.rs"));
        for (id, label, kind, file, line) in [
            (
                "endpoint:http:GET:/api/orders",
                "/api/orders",
                NodeKind::ApiEndpoint,
                "src/main.rs",
                2,
            ),
            (
                "src/main.rs::main",
                "main",
                NodeKind::Function,
                "src/main.rs",
                1,
            ),
            (
                "src/main.rs::Order",
                "Order",
                NodeKind::Struct,
                "src/main.rs",
                3,
            ),
        ] {
            graph.add_node(Node {
                id: id.into(),
                label: label.into(),
                kind,
                file: file.into(),
                line,
                end_line: line + 1,
                signature: None,
                language: Some("rust".into()),
                doc: None,
                deprecated: false,
            });
        }
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "endpoint:http:GET:/api/orders".into(),
            dst: "src/main.rs::main".into(),
            relation: Relation::HandledBy,
            confidence: Confidence::Extracted,
            file: Some("src/main.rs".into()),
            line: 2,
        });
        let root = std::fs::canonicalize(dir.path()).expect("规范化根");
        let graph_path = dir.path().join(".karta/graph.json");
        std::fs::create_dir_all(graph_path.parent().expect("父目录")).expect("创建输出目录");
        GraphFile::from_parts(&graph, &display_path(&root), Vec::new())
            .save_atomic(&graph_path)
            .expect("写图");

        // 空注册表也要产出诚实降级视图,并且只收端点/事件通道(不收结构体)。
        let written = flow_cmd::write_snapshots(
            &graph,
            &root,
            &graph_path,
            &CfgExtractorRegistry::new(),
            &karta_analysis::flow::FlowOptions::default(),
        )
        .expect("写快照");
        assert_eq!(written, 1);
        let path = graph_path.with_file_name(karta_viz_server::FLOW_SNAPSHOT_FILE);
        let text = std::fs::read_to_string(&path).expect("读取快照");
        let bundle: karta_view::FlowSnapshotBundle =
            serde_json::from_str(&text).expect("快照必须是合法 JSON");
        assert_eq!(bundle.schema, karta_view::FLOW_SNAPSHOT_SCHEMA);
        assert!(bundle.views.contains_key("endpoint:http:GET:/api/orders"));
        assert!(
            !bundle.views.contains_key("src/main.rs::Order"),
            "结构体不是业务入口"
        );
        assert_eq!(
            bundle.views["endpoint:http:GET:/api/orders"].analysis_mode,
            karta_analysis::AnalysisMode::DegradedSummaryOnly
        );
    }

    // -- H7:`karta mcp` 的同步器挂载决策 ------------------------------------

    /// 显式 `--root` 优先:用户已经说清源码在哪。
    #[test]
    fn sync_attach_prefers_explicit_root() {
        let dir = tempfile::tempdir().expect("临时目录");
        let graph = dir.path().join("imported.json");
        let root = dir.path().join("workspace");
        assert_eq!(
            sync_attach_plan(Some(&root), &graph),
            SyncAttach::Attach {
                root: root.clone(),
                why: "显式指定 --root",
            }
        );
    }

    /// `<root>/.karta/graph.json` 是 karta 自己的索引产物:源码根无歧义。
    #[test]
    fn sync_attach_recognizes_dot_karta_graph() {
        let dir = tempfile::tempdir().expect("临时目录");
        let graph = dir.path().join(".karta").join("graph.json");
        assert_eq!(
            sync_attach_plan(None, &graph),
            SyncAttach::Attach {
                root: dir.path().to_path_buf(),
                why: "图位于 .karta/ 下",
            }
        );
    }

    /// 外部导入图(`/tmp/imported.json` 这类)必须保持纯静态:不监听父目录、不覆写图。
    #[test]
    fn sync_attach_keeps_imported_graphs_static() {
        let dir = tempfile::tempdir().expect("临时目录");
        let graph = dir.path().join("imported.json");
        std::fs::write(&graph, "{\"nodes\":[],\"links\":[]}").expect("写导入图");
        let plan = sync_attach_plan(None, &graph);
        assert!(matches!(plan, SyncAttach::Static(_)), "{plan:?}");
        assert!(plan.root().is_none(), "静态模式不能给出源码根");

        // 有 manifest.json 但与图不同源(记录的根是别处):仍然静态。
        let manifest = karta_index::IndexManifest::new(&dir.path().join("somewhere-else"), "test");
        manifest
            .save_atomic(&graph.with_file_name("manifest.json"))
            .expect("写清单");
        let plan = sync_attach_plan(None, &graph);
        assert!(
            matches!(plan, SyncAttach::Static(_)),
            "不同源清单不能当挂载依据: {plan:?}"
        );
    }

    /// 图旁边有**同源**清单:说明这张图就是从这个目录索引出来的,可以挂同步器。
    #[test]
    fn sync_attach_accepts_same_source_manifest() {
        let dir = tempfile::tempdir().expect("临时目录");
        let graph = dir.path().join("graph.json");
        karta_index::IndexManifest::new(dir.path(), "test")
            .save_atomic(&graph.with_file_name("manifest.json"))
            .expect("写清单");
        assert_eq!(
            sync_attach_plan(None, &graph),
            SyncAttach::Attach {
                root: dir.path().to_path_buf(),
                why: "图与同源清单同级",
            }
        );
    }
}
