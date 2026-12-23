//! `karta arch` 子命令:规则校验(增量/基线/SARIF)、草案生成与 ArchSpec 导出。
//!
//! 本文件包含:
//! - [`ArchCommand`] —`check` / `init` / `spec` 三个子命令与全部参数;
//! - [`ArchCheckFormat`] —`check` 的输出格式(`text` / `json` / `sarif`);
//! - [`CheckOptions`] —一次校验的全部输入(便于单测与复用);
//! - [`CheckOutcome`]/[`evaluate`] —纯计算层:算出该打印什么、该不该阻断;
//! - [`check`] —把 [`evaluate`] 的结果落到 stdout 与进程退出码;
//! - [`changed_paths`]/[`touched_modules`] —`--changed` 的 Git 增量口径;
//! - [`arch_init`]/[`arch_spec`] —草案生成与 ArchSpec JSON 导出。
//!
//! 边界:规则判定与 SARIF 序列化都在 `karta-view`;本文件只做参数、`git diff`
//! 文件列表采集、格式化与退出码。`--format sarif` 即使有违规也会**先完整写出**
//! SARIF 文档再返回非零退出码,保证 CI 能在 `if: always()` 步骤里上传结果。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use karta_index::{GraphFile, display_path};
use karta_model::filter::FilterOptions;
use karta_view::{
    ARCH_SPEC_FILE, ArchBaseline, ArchInitOptions, BaselineDiff, ReflexionEdge, ReflexionOptions,
    ReflexionState, ReflexionView, arch_init_draft, compare_baseline, evaluate_reflexion,
    find_arch_spec, load_arch_baseline, load_arch_spec, reflexion_to_sarif,
    save_arch_baseline_atomic,
};

use crate::CliExitError;

/// `arch check --format` 的输出格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum ArchCheckFormat {
    /// 人读摘要(默认)。
    Text,
    /// 完整反射视图 JSON(含证据与模块明细)。
    Json,
    /// OASIS SARIF 2.1.0(GitHub Code Scanning 可直接消费)。
    Sarif,
}

/// `arch` 子命令。
#[derive(Debug, Subcommand)]
pub(crate) enum ArchCommand {
    /// 校验架构规则:存在 Divergent(或开启 --fail-on-unmapped 且有未归档文件)时返回非 0。
    Check {
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
        /// 规则文件(缺省在工作区根查找 karta.arch.toml)。
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
        /// 存在未归档文件时也失败(CI 收紧口径)。
        #[arg(long)]
        fail_on_unmapped: bool,
        /// 输出完整 JSON(等价 `--format json`;保留给旧脚本)。
        #[arg(long)]
        json: bool,
        /// 输出格式。
        #[arg(long, value_enum, default_value_t = ArchCheckFormat::Text)]
        format: ArchCheckFormat,
        /// 只检验当前 Git 变更与未跟踪文件波及的模块及其出/入跨模块边。
        #[arg(long)]
        changed: bool,
        /// 基线文件:只有超出基线的违规才阻断(存量债务只提示)。
        #[arg(long, value_name = "FILE")]
        baseline: Option<PathBuf>,
        /// 更新基线文件(默认只减不增;配合 --force-baseline 显式重置)。
        #[arg(long, value_name = "FILE")]
        update_baseline: Option<PathBuf>,
        /// 配合 --update-baseline 显式放宽/重置基线。
        #[arg(long)]
        force_baseline: bool,
        /// 基线里出现过期条目时也失败(提示清理)。
        #[arg(long)]
        fail_on_stale_baseline: bool,
        /// 把测试文件与测试作用域边一并纳入规则求值(默认隐藏).
        #[arg(long)]
        include_tests: bool,
        /// 只统计 AST 直接抽取的边，排除 INFERRED.
        #[arg(long)]
        extracted_only: bool,
        /// 阻断时用退出码 2(stderr 简洁摘要),对齐编码代理 Hook 的阻断契约。
        #[arg(long)]
        hook_exit: bool,
    },
    /// 基于当前依赖图生成 karta.arch.toml 草案(确定性,不覆盖已有文件)。
    Init {
        /// 图文件。
        #[arg(long, default_value = ".karta/graph.json")]
        graph: PathBuf,
        /// 输出文件。
        #[arg(long, default_value = "karta.arch.toml")]
        out: PathBuf,
        /// 最多生成多少个业务域(缺省取 ArchInitOptions::default())。
        #[arg(long)]
        max_modules: Option<usize>,
        /// 最多生成多少条 allowed_dependencies(缺省取 ArchInitOptions::default())。
        #[arg(long)]
        max_rules: Option<usize>,
        /// 覆盖已存在的文件。
        #[arg(long)]
        force: bool,
        /// 打印到 stdout,不写文件。
        #[arg(long)]
        stdout: bool,
    },
    /// 把规则文件解析成 ArchSpec JSON(离线 WASM 工作台用 `?archspec=` 加载)。
    Spec {
        /// 规则文件(缺省在工作区根查找 karta.arch.toml)。
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
        /// 查找规则文件的工作区根。
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// 输出文件(缺省打印到 stdout)。
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

/// 一次 `arch check` 的全部输入。
#[derive(Debug, Clone)]
pub(crate) struct CheckOptions {
    /// 图文件。
    pub graph: PathBuf,
    /// 规则文件(缺省在工作区根查找)。
    pub config: Option<PathBuf>,
    /// 有未归档文件时也失败。
    pub fail_on_unmapped: bool,
    /// 只检验 Git 变更波及的模块。
    pub changed: bool,
    /// 输出格式。
    pub format: ArchCheckFormat,
    /// 基线文件(只把新增违规当阻断)。
    pub baseline: Option<PathBuf>,
    /// 基线文件(本轮写入)。
    pub update_baseline: Option<PathBuf>,
    /// 重置而不是收缩基线。
    pub force_baseline: bool,
    /// 基线出现过期条目时失败。
    pub fail_on_stale_baseline: bool,
    /// 阻断时用退出码 2。
    pub hook_exit: bool,
    /// 纳入测试文件与测试边。
    pub include_tests: bool,
    /// 只统计 AST 直接抽取的边。
    pub extracted_only: bool,
}

/// 一次校验的计算结果(不打印、不退出,便于单测)。
#[derive(Debug, Clone, Default)]
pub(crate) struct CheckOutcome {
    /// 需要写到 stdout 的整段文本(可能为空)。
    pub stdout: String,
    /// 阻断原因摘要;`None` = 通过。
    pub failure: Option<String>,
}

/// `karta arch` 入口。
pub(crate) fn run(command: ArchCommand) -> Result<(), Box<dyn std::error::Error>> {
    match command {
        ArchCommand::Check {
            graph,
            config,
            fail_on_unmapped,
            json,
            format,
            changed,
            baseline,
            update_baseline,
            force_baseline,
            fail_on_stale_baseline,
            hook_exit,
            include_tests,
            extracted_only,
        } => check(&CheckOptions {
            graph,
            config,
            fail_on_unmapped,
            changed,
            // `--json` 是 `--format json` 的向后兼容别名;显式 `--format` 优先。
            format: if format == ArchCheckFormat::Text && json {
                ArchCheckFormat::Json
            } else {
                format
            },
            baseline,
            update_baseline,
            force_baseline,
            fail_on_stale_baseline,
            hook_exit,
            include_tests,
            extracted_only,
        }),
        ArchCommand::Spec { config, root, out } => arch_spec(&config, &root, out.as_deref()),
        ArchCommand::Init {
            graph,
            out,
            max_modules,
            max_rules,
            force,
            stdout,
        } => {
            let defaults = ArchInitOptions::default();
            arch_init(
                &graph,
                &out,
                ArchInitOptions {
                    max_modules: max_modules.unwrap_or(defaults.max_modules),
                    max_rules: max_rules.unwrap_or(defaults.max_rules),
                    ..defaults
                },
                force,
                stdout,
            )
        }
    }
}

/// 跑一次校验并落地输出与退出码。
///
/// 顺序很重要:先打印(含 SARIF/JSON),再返回错误——否则 CI 永远拿不到报告。
fn check(options: &CheckOptions) -> Result<(), Box<dyn std::error::Error>> {
    let outcome = evaluate(options)?;
    if !outcome.stdout.is_empty() {
        println!("{}", outcome.stdout);
    }
    match outcome.failure {
        None => Ok(()),
        Some(message) => Err(Box::new(CliExitError {
            code: if options.hook_exit { 2 } else { 1 },
            message,
        })),
    }
}

/// 纯计算层:读图 + 读规则 + 反射 + 作用域/基线过滤 + 格式化。
pub(crate) fn evaluate(options: &CheckOptions) -> Result<CheckOutcome, Box<dyn std::error::Error>> {
    let file = GraphFile::load(&options.graph)?;
    let root = if file.root.trim().is_empty() {
        PathBuf::from(".")
    } else {
        PathBuf::from(file.root.clone())
    };
    let graph = file.to_graph()?;
    let config_path = match &options.config {
        Some(path) => path.clone(),
        None => find_arch_spec(&root).ok_or_else(|| {
            format!(
                "{} 下没有 {ARCH_SPEC_FILE};先运行 `karta arch init` 生成草案",
                display_path(&root)
            )
        })?,
    };
    let spec = load_arch_spec(&config_path)?;
    let filters = FilterOptions {
        hide_tests: !options.include_tests,
        extracted_only: options.extracted_only,
        ..FilterOptions::default()
    };
    let evaluation = evaluate_reflexion(&graph, &spec, &filters);
    let defaults = ReflexionOptions::default();
    let view = evaluation.into_unbounded_view(defaults.max_files, defaults.max_unmapped);

    // `--changed`:先算出本次 Git 变更波及的模块;没有波及就直接汇报通过。
    let mut scope: Option<BTreeSet<String>> = None;
    let mut scope_note = String::new();
    if options.changed {
        let paths = changed_paths(&root)?;
        let touched = touched_modules(&spec, &paths);
        if touched.is_empty() {
            // 机器可读格式必须仍是合法的 SARIF/JSON:CI 与工具链会直接解析 stdout。
            let reason = format!(
                "架构反射 --changed:{} 个变更文件未波及任何模块,无需校验",
                paths.len()
            );
            let stdout = match options.format {
                ArchCheckFormat::Sarif => serde_json::to_string_pretty(&reflexion_to_sarif(
                    &view,
                    &[],
                    env!("CARGO_PKG_VERSION"),
                ))?,
                ArchCheckFormat::Json => serde_json::to_string_pretty(&view)?,
                ArchCheckFormat::Text => reason,
            };
            return Ok(CheckOutcome {
                stdout,
                failure: None,
            });
        }
        scope_note = format!(
            "（--changed:{} 个文件波及 {} 个模块）",
            paths.len(),
            touched.len()
        );
        scope = Some(touched);
    }

    let divergent: Vec<ReflexionEdge> = view
        .edges
        .iter()
        .filter(|edge| edge.state == ReflexionState::Divergent)
        .filter(|edge| in_scope(scope.as_ref(), edge))
        .cloned()
        .collect();

    // 基线:先处理写入,再处理比较。
    let mut notes: Vec<String> = Vec::new();
    let mut blocking: Vec<ReflexionEdge> = divergent.clone();
    let mut baseline_diff: Option<BaselineDiff> = None;
    if let Some(path) = &options.update_baseline {
        // 写盘前就要定好口径:写完之后 `path.exists()` 恒为真,会把首次新建误报成"收缩"。
        let existed = path.exists();
        let baseline = if existed && !options.force_baseline {
            let previous = load_arch_baseline(path)?;
            ArchBaseline::shrink(&view, &previous)
        } else {
            ArchBaseline::from_reflexion(&view)
        };
        save_arch_baseline_atomic(path, &baseline)?;
        notes.push(format!(
            "基线已{} → {}({} 条额度)",
            if existed && !options.force_baseline {
                "收缩"
            } else {
                "重建"
            },
            display_path(path),
            baseline.entries.len()
        ));
    }
    if let Some(path) = &options.baseline {
        let baseline = load_arch_baseline(path)?;
        let diff = compare_baseline(&view, &baseline);
        let scoped_new = diff
            .new_violations
            .iter()
            .filter(|edge| in_scope(scope.as_ref(), edge))
            .count();
        notes.push(format!(
            "基线 {}:存量违规 {} 条、新增 {} 条{}(超出 {} 条)、过期条目 {} 条",
            display_path(path),
            diff.existing_violations.len(),
            diff.new_violations.len(),
            if scope.is_some() {
                format!("(变更模块内 {scoped_new} 条)")
            } else {
                String::new()
            },
            scoped_new,
            diff.stale_entries.len()
        ));
        // 只有新增(或超额)违规才阻断;存量是已登记债务。
        // `--changed` 的模块作用域同样要压到基线上,否则别的模块的存量/新增会越界阻断本轮回合。
        blocking = diff
            .new_violations
            .iter()
            .filter(|edge| in_scope(scope.as_ref(), edge))
            .cloned()
            .collect();
        baseline_diff = Some(diff);
    } else if options.update_baseline.is_some() {
        // 只写基线的那一轮是"冻结存量债务",不该被存量违规挡住。
        blocking.clear();
    }

    let mut failure = None;
    let stdout = match options.format {
        ArchCheckFormat::Sarif => {
            let refs: Vec<&ReflexionEdge> = blocking.iter().collect();
            serde_json::to_string_pretty(&reflexion_to_sarif(
                &view,
                &refs,
                env!("CARGO_PKG_VERSION"),
            ))?
        }
        ArchCheckFormat::Json => serde_json::to_string_pretty(&view)?,
        ArchCheckFormat::Text => render_text(&view, &blocking, &notes, &scope_note),
    };

    if !blocking.is_empty() {
        let mut summary = format!(
            "架构违规:{} 条 Divergent 跨模块依赖{}",
            blocking.len(),
            if scope.is_some() {
                "(变更模块)"
            } else {
                ""
            }
        );
        for edge in blocking.iter().take(5) {
            summary.push_str(&format!(
                "\n  ✗ {} → {} [{}] {} 条引用",
                edge.src,
                edge.dst,
                edge.reason.as_deref().unwrap_or("违规"),
                edge.ref_count
            ));
        }
        failure = Some(summary);
    } else if options.fail_on_unmapped && view.summary.unmapped_files > 0 {
        failure = Some(format!(
            "{} 个文件未归档到任何 [[modules]]",
            view.summary.unmapped_files
        ));
    } else if options.fail_on_stale_baseline
        && let Some(diff) = &baseline_diff
        && !diff.stale_entries.is_empty()
    {
        failure = Some(format!(
            "基线里有 {} 条过期条目(违规已消失);用 --update-baseline 收缩",
            diff.stale_entries.len()
        ));
    }

    Ok(CheckOutcome { stdout, failure })
}

/// 边是否落在 `--changed` 的模块作用域内(没有作用域 = 全放行)。
fn in_scope(scope: Option<&BTreeSet<String>>, edge: &ReflexionEdge) -> bool {
    scope.is_none_or(|touched| touched.contains(&edge.src) || touched.contains(&edge.dst))
}

/// 人读摘要。
fn render_text(
    view: &ReflexionView,
    blocking: &[ReflexionEdge],
    notes: &[String],
    scope_note: &str,
) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "架构反射{scope_note}: 模块 {} · 文件 {} · 一致 {} · 违规 {} · 缺失 {} · 未归档 {}",
        view.summary.module_count,
        view.summary.file_count,
        view.summary.convergent_count,
        view.summary.divergent_count,
        view.summary.absent_count,
        view.summary.unmapped_files
    ));
    for note in notes {
        lines.push(format!("  · {note}"));
    }
    for edge in blocking {
        lines.push(format!(
            "  ✗ {} → {}  [{}]  {} 条引用",
            edge.src,
            edge.dst,
            edge.reason.as_deref().unwrap_or("违规"),
            edge.ref_count
        ));
        for sample in edge.sample_callsites.iter().take(3) {
            lines.push(format!(
                "      {}:{}  [{}]",
                sample.file.as_deref().unwrap_or("?"),
                sample.line,
                sample.relation.as_str()
            ));
        }
    }
    for rule in &view.absent_rules {
        lines.push(format!(
            "  ! 缺失规则 {} → {}(代码里没有这条边)",
            rule.from, rule.to
        ));
    }
    for file in view.unmapped_files.iter().take(10) {
        lines.push(format!("  ! 未归档 {}  ({})", file.file, file.group));
    }
    for warning in &view.warnings {
        lines.push(format!("  · {warning}"));
    }
    lines.join("\n")
}

/// `git` 输出里的 NUL 分隔路径(空项丢弃,统一 `/` 分隔)。
fn git_paths(root: &Path, args: &[&str]) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .map_err(|error| format!("无法执行 git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "`git {}` 失败(当前工作区可能不在 Git 仓库中): {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(|path| path.replace('\\', "/"))
        .collect())
}

/// 工作区相对路径的变更清单(已跟踪改动 + 未跟踪文件),确定性排序去重。
pub(crate) fn changed_paths(root: &Path) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut paths = git_paths(root, &["diff", "--name-only", "-z", "HEAD"])?;
    paths.extend(git_paths(
        root,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?);
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// 变更文件波及的模块集合;规则文件自身改动视为"全模块受影响"。
fn touched_modules(spec: &karta_view::ArchSpec, paths: &[String]) -> BTreeSet<String> {
    let mut touched = BTreeSet::new();
    for path in paths {
        if path == ARCH_SPEC_FILE {
            // 规则变了:范围内所有模块都要重新评估,否则会漏抓"新加一条越界依赖"。
            return spec
                .domains
                .iter()
                .map(|domain| domain.id.clone())
                .collect();
        }
        if let Some(module) = spec.domain_of(path) {
            touched.insert(module.id.clone());
        }
    }
    touched
}

/// 解析规则文件并输出 ArchSpec JSON。
///
/// TOML 只在宿主层解析;离线 WASM 工作台用 `domains` 展示规则叠加与 `arch_draft` 生成草案。
fn arch_spec(
    config: &Option<PathBuf>,
    root: &Path,
    out: Option<&Path>,
) -> Result<(), Box<dyn std::error::Error>> {
    let path = match config {
        Some(path) => path.clone(),
        None => find_arch_spec(root).ok_or_else(|| {
            format!(
                "没找到 {ARCH_SPEC_FILE}(在 {} 下);用 --config <file> 指定",
                display_path(root)
            )
        })?,
    };
    let spec = load_arch_spec(&path)?;
    // 核心纯数据模型直接序列化，WASM 与 HTTP 使用同一份 v2 合约。
    let json = serde_json::to_string_pretty(&spec)?;
    match out {
        Some(path) => {
            std::fs::write(path, json.as_bytes())?;
            println!(
                "已写出 ArchSpec JSON → {}({} 领域 / {} 条授权 / {} forbid)",
                display_path(path),
                spec.domains.len(),
                spec.explicit_rules().len(),
                spec.forbid.len()
            );
        }
        None => println!("{json}"),
    }
    Ok(())
}

/// 生成草案;默认不覆盖已有规则文件。
fn arch_init(
    graph_path: &Path,
    out: &Path,
    options: ArchInitOptions,
    force: bool,
    stdout: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let graph = GraphFile::load(graph_path)?.to_graph()?;
    let draft = arch_init_draft(&graph, &options);
    if stdout {
        println!("{draft}");
        return Ok(());
    }
    if out.exists() && !force {
        return Err(format!("{} 已存在;确认要覆盖时加 --force", display_path(out)).into());
    }
    let temporary = out.with_extension("toml.tmp");
    std::fs::write(&temporary, draft.as_bytes())?;
    std::fs::rename(&temporary, out)?;
    println!(
        "已生成 {}({} 行,{} 个模块);下一步: `karta arch check`",
        display_path(out),
        draft.lines().count(),
        draft.matches("[domains.").count()
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use karta_model::{Confidence, Edge, Graph, Node, NodeKind, Relation};

    /// 一个 `web → core` 违规的已索引工作区(含规则文件)。
    struct Fixture {
        dir: tempfile::TempDir,
        graph: PathBuf,
        config: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("临时目录");
            let root = dir.path().to_path_buf();
            std::fs::create_dir_all(root.join("web/src")).expect("web");
            std::fs::create_dir_all(root.join("core/src")).expect("core");
            std::fs::create_dir_all(root.join(".karta")).expect(".karta");
            std::fs::write(
                root.join("karta.arch.toml"),
                "version = 2\nmode = \"allowlist\"\n\n[domains.web]\ninclude_globs = [\"web/**\"]\n\n[domains.core]\ninclude_globs = [\"core/**\"]\n",
            )
            .expect("规则文件");
            let graph_path = root.join(".karta/graph.json");
            Self::write_graph(&root, &graph_path, 1);
            let config = root.join("karta.arch.toml");
            Self {
                dir,
                graph: graph_path,
                config,
            }
        }

        fn root(&self) -> PathBuf {
            self.dir.path().to_path_buf()
        }

        /// 写一份 `web → core` 有 `refs` 条引用的图。
        fn write_graph(root: &Path, graph_path: &Path, refs: u32) {
            let mut graph = Graph::new();
            for file in ["web/src/app.ts", "core/src/lib.rs"] {
                graph.add_node(Node::file_with_meta(file, 10, Some("rust")));
            }
            for (id, label, file, line) in [
                ("web/src/app.ts::caller", "caller", "web/src/app.ts", 2u32),
                ("core/src/lib.rs::run", "run", "core/src/lib.rs", 2),
            ] {
                graph.add_node(Node {
                    id: id.into(),
                    label: label.into(),
                    kind: NodeKind::Function,
                    file: file.into(),
                    line,
                    end_line: line + 1,
                    signature: Some(format!("fn {label}()")),
                    language: Some("rust".into()),
                    doc: None,
                    deprecated: false,
                });
            }
            for line in 1..=refs {
                graph.add_edge(Edge {
                    scope: Default::default(),
                    provenance: Default::default(),
                    src: "web/src/app.ts::caller".into(),
                    dst: "core/src/lib.rs::run".into(),
                    relation: Relation::Calls,
                    confidence: Confidence::Extracted,
                    file: Some("web/src/app.ts".into()),
                    line,
                });
            }
            let display = display_path(&std::fs::canonicalize(root).expect("canonical"));
            GraphFile::from_parts(&graph, &display, Vec::new())
                .save_atomic(graph_path)
                .expect("写图");
        }

        fn rewrite(&self, refs: u32) {
            Self::write_graph(&self.root(), &self.graph, refs);
            let _ = &self.config;
        }

        fn options(&self, format: ArchCheckFormat) -> CheckOptions {
            CheckOptions {
                graph: self.graph.clone(),
                config: Some(self.config.clone()),
                fail_on_unmapped: false,
                changed: false,
                format,
                baseline: None,
                update_baseline: None,
                force_baseline: false,
                fail_on_stale_baseline: false,
                hook_exit: false,
                include_tests: false,
                extracted_only: false,
            }
        }
    }

    #[test]
    fn sarif_output_still_prints_json_before_returning_failure() {
        let fixture = Fixture::new();
        let outcome = evaluate(&fixture.options(ArchCheckFormat::Sarif)).expect("可计算");
        // 有违规 → 该失败;但 SARIF 文档必须已经产出(CI 的 if: always() 才能上传)。
        assert!(outcome.failure.is_some(), "违规应阻断");
        let sarif: serde_json::Value = serde_json::from_str(&outcome.stdout).expect("合法 SARIF");
        assert_eq!(sarif["version"], "2.1.0");
        assert_eq!(
            sarif["$schema"],
            "https://json.schemastore.org/sarif-2.1.0.json"
        );
        let results = sarif["runs"][0]["results"].as_array().expect("results");
        assert!(!results.is_empty(), "违规应产出至少一条 result: {sarif}");
        assert_eq!(results[0]["ruleId"], "CG-ARCH-002", "allowlist 违规走 002");
        let uri = results[0]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"]
            .as_str()
            .expect("uri");
        assert!(!uri.contains('\\'), "URI 必须 / 分隔: {uri}");

        // 通过时也要产出合法 SARIF(空 results),否则 CI 上传会失败。
        let clean = CheckOptions {
            config: Some(fixture.config.clone()),
            ..fixture.options(ArchCheckFormat::Sarif)
        };
        std::fs::write(
            fixture.config.clone(),
            "version = 2\nmode = \"allowlist\"\n\n[domains.web]\ninclude_globs = [\"web/**\"]\nallowed_dependencies = [\"core\"]\n\n[domains.core]\ninclude_globs = [\"core/**\"]\n",
        )
        .expect("放行规则");
        let outcome = evaluate(&clean).expect("可计算");
        assert!(outcome.failure.is_none(), "放行后不该阻断");
        let sarif: serde_json::Value = serde_json::from_str(&outcome.stdout).expect("合法 SARIF");
        assert_eq!(
            sarif["runs"][0]["results"].as_array().map(Vec::len),
            Some(0)
        );
    }

    #[test]
    fn baseline_ratchet_cli_allows_existing_and_blocks_new() {
        let fixture = Fixture::new();
        let baseline_path = fixture.root().join(".karta/arch-baseline.json");

        // 1) 冻结存量:只写基线,不阻断。
        let outcome = evaluate(&CheckOptions {
            update_baseline: Some(baseline_path.clone()),
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect("可计算");
        assert!(outcome.failure.is_none(), "冻结基线不应阻断: {outcome:?}");
        assert!(baseline_path.exists(), "基线文件应写出");
        let baseline = load_arch_baseline(&baseline_path).expect("读回基线");
        assert_eq!(baseline.entries.len(), 1);
        assert_eq!(baseline.entries[0].max_refs, 1);

        // 2) 存量额度内:通过。
        let outcome = evaluate(&CheckOptions {
            baseline: Some(baseline_path.clone()),
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect("可计算");
        assert!(outcome.failure.is_none(), "存量违规应放行: {outcome:?}");

        // 3) 引用数增长:阻断,并指出新增。
        fixture.rewrite(2);
        let outcome = evaluate(&CheckOptions {
            baseline: Some(baseline_path.clone()),
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect("可计算");
        let failure = outcome.failure.expect("超额应阻断");
        assert!(failure.contains("web → core"), "{failure}");

        // 4) 只减不增:常规更新不会把额度抬到当前的 2,除非显式 --force-baseline。
        evaluate(&CheckOptions {
            update_baseline: Some(baseline_path.clone()),
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect("可计算");
        let baseline = load_arch_baseline(&baseline_path).expect("读回基线");
        assert_eq!(baseline.entries[0].max_refs, 1, "shrink 不允许抬高额度");
        evaluate(&CheckOptions {
            update_baseline: Some(baseline_path.clone()),
            force_baseline: true,
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect("可计算");
        let baseline = load_arch_baseline(&baseline_path).expect("读回基线");
        assert_eq!(baseline.entries[0].max_refs, 2, "--force-baseline 显式重置");
        fixture.rewrite(3);
        let outcome = evaluate(&CheckOptions {
            baseline: Some(baseline_path.clone()),
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect("可计算");
        assert!(outcome.failure.is_some(), "3 > max_refs 2 应阻断");

        // 5) 过期条目:违规消失后 --fail-on-stale-baseline 报错。
        fixture.rewrite(0);
        let outcome = evaluate(&CheckOptions {
            baseline: Some(baseline_path.clone()),
            fail_on_stale_baseline: true,
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect("可计算");
        let failure = outcome.failure.expect("过期条目应提示");
        assert!(failure.contains("过期条目"), "{failure}");
    }

    #[test]
    fn hook_exit_returns_exit_code_2_on_violation() {
        let fixture = Fixture::new();
        let options = CheckOptions {
            hook_exit: true,
            ..fixture.options(ArchCheckFormat::Text)
        };
        let error = check(&options).expect_err("违规应失败");
        let exit = error.downcast_ref::<CliExitError>().expect("应是带码错误");
        assert_eq!(exit.code, 2, "Hook 阻断用退出码 2");

        // 不传 --hook-exit 时仍是 1。
        let error = check(&CheckOptions {
            hook_exit: false,
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect_err("违规应失败");
        assert_eq!(
            error.downcast_ref::<CliExitError>().map(|exit| exit.code),
            Some(1)
        );
    }

    #[test]
    fn touched_modules_respect_global_pin_priority() {
        let spec = karta_view::ArchSpec {
            domains: vec![
                karta_view::ArchDomain {
                    id: "first".into(),
                    include_globs: vec!["src/**".into()],
                    ..karta_view::ArchDomain::default()
                },
                karta_view::ArchDomain {
                    id: "second".into(),
                    include_globs: vec!["other/**".into()],
                    pinned_files: vec!["src/pinned.rs".into()],
                    ..karta_view::ArchDomain::default()
                },
            ],
            ..karta_view::ArchSpec::default()
        };
        let touched = touched_modules(&spec, &["src/pinned.rs".to_string()]);
        assert_eq!(touched, BTreeSet::from(["second".to_string()]));
    }

    #[test]
    fn changed_module_filter_scopes_divergences_to_touched_modules() {
        let fixture = Fixture::new();
        let root = fixture.root();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .expect("git 可执行");
            assert!(status.success(), "git {args:?} 失败");
        };
        git(&["init", "--quiet"]);
        git(&["config", "user.email", "dev@example.com"]);
        git(&["config", "user.name", "dev"]);
        std::fs::write(root.join("README.md"), "notes\n").expect("README");
        git(&["add", "-A"]);
        git(&["commit", "--quiet", "-m", "init"]);

        // 没有变更:直接放行。
        let outcome = evaluate(&CheckOptions {
            changed: true,
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect("可计算");
        assert!(outcome.failure.is_none(), "{outcome:?}");
        assert!(
            outcome.stdout.contains("未波及任何模块"),
            "{}",
            outcome.stdout
        );

        // 只改无关文件(不在任何模块里):仍然放行。
        std::fs::write(root.join("README.md"), "notes v2\n").expect("README");
        let outcome = evaluate(&CheckOptions {
            changed: true,
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect("可计算");
        assert!(outcome.failure.is_none(), "{outcome:?}");

        // 改到起点模块:违规边被纳入。
        std::fs::write(root.join("web/src/app.ts"), "export const x = 1;\n").expect("改 web");
        let outcome = evaluate(&CheckOptions {
            changed: true,
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect("可计算");
        let failure = outcome.failure.expect("变更模块的违规应阻断");
        assert!(failure.contains("变更模块"), "{failure}");
        assert!(
            outcome.stdout.contains("--changed:2 个文件"),
            "{}",
            outcome.stdout
        );

        // 规则文件改动:视为全模块受影响。
        std::fs::write(root.join("core/src/lib.rs"), "pub fn run() {}\n").expect("改 core");
        let outcome = evaluate(&CheckOptions {
            changed: true,
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect("可计算");
        assert!(outcome.failure.is_some(), "改 core 也应看到该违规边");
    }

    /// 三模块夹具:`web → core`(已登记基线)+ `cli → core`(未登记的新增违规)。
    struct ThreeModuleFixture {
        dir: tempfile::TempDir,
        graph: PathBuf,
        config: PathBuf,
    }

    impl ThreeModuleFixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("临时目录");
            let root = dir.path().to_path_buf();
            for path in ["web/src/app.ts", "core/src/lib.rs", "cli/src/main.rs"] {
                let file = root.join(path);
                std::fs::create_dir_all(file.parent().expect("目录")).expect("建目录");
                std::fs::write(&file, "export const x = 1;\n").expect("写源码");
            }
            std::fs::create_dir_all(root.join(".karta")).expect(".karta");
            std::fs::write(
                root.join("karta.arch.toml"),
                "version = 2\nmode = \"allowlist\"\n\n[domains.web]\ninclude_globs = [\"web/**\"]\n\n[domains.core]\ninclude_globs = [\"core/**\"]\n\n[domains.cli]\ninclude_globs = [\"cli/**\"]\n",
            )
            .expect("规则文件");
            let graph_path = root.join(".karta/graph.json");
            let mut graph = Graph::new();
            for path in ["web/src/app.ts", "core/src/lib.rs", "cli/src/main.rs"] {
                graph.add_node(Node::file_with_meta(path, 10, Some("rust")));
                graph.add_node(Node {
                    id: format!("{path}::main"),
                    label: "main".into(),
                    kind: NodeKind::Function,
                    file: path.into(),
                    line: 2,
                    end_line: 3,
                    signature: Some("fn main()".into()),
                    language: Some("rust".into()),
                    doc: None,
                    deprecated: false,
                });
            }
            for (src, dst) in [
                ("web/src/app.ts::main", "core/src/lib.rs::main"),
                ("cli/src/main.rs::main", "core/src/lib.rs::main"),
            ] {
                graph.add_edge(Edge {
                    scope: Default::default(),
                    provenance: Default::default(),
                    src: src.into(),
                    dst: dst.into(),
                    relation: Relation::Calls,
                    confidence: Confidence::Extracted,
                    file: Some(src.rsplit("::").next().unwrap_or(src).into()),
                    line: 7,
                });
            }
            let display = display_path(&std::fs::canonicalize(&root).expect("canonical"));
            GraphFile::from_parts(&graph, &display, Vec::new())
                .save_atomic(&graph_path)
                .expect("写图");
            let config = root.join("karta.arch.toml");
            Self {
                dir,
                graph: graph_path,
                config,
            }
        }

        fn root(&self) -> PathBuf {
            self.dir.path().to_path_buf()
        }

        fn options(&self, format: ArchCheckFormat) -> CheckOptions {
            CheckOptions {
                graph: self.graph.clone(),
                config: Some(self.config.clone()),
                fail_on_unmapped: false,
                changed: true,
                format,
                baseline: None,
                update_baseline: None,
                force_baseline: false,
                fail_on_stale_baseline: false,
                hook_exit: false,
                include_tests: false,
                extracted_only: false,
            }
        }

        fn git(&self, args: &[&str]) {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(self.root())
                .args(args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .expect("git 可执行");
            assert!(status.success(), "git {args:?} 失败");
        }

        /// 初始化仓库并提交全部现状(基线提交)。
        fn commit_all(&self, message: &str) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "--quiet", "-m", message]);
        }
    }

    #[test]
    fn changed_without_touched_modules_keeps_sarif_and_json_contract() {
        let fixture = Fixture::new();
        let root = fixture.root();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .expect("git 可执行");
            assert!(status.success(), "git {args:?} 失败");
        };
        git(&["init", "--quiet"]);
        git(&["config", "user.email", "dev@example.com"]);
        git(&["config", "user.name", "dev"]);
        std::fs::write(root.join("README.md"), "notes\n").expect("README");
        git(&["add", "-A"]);
        git(&["commit", "--quiet", "-m", "init"]);

        // 只改不在任何模块里的文件 → 无波及;但 --format 仍是机器可读契约。
        std::fs::write(root.join("README.md"), "notes v2\n").expect("README");
        let sarif = evaluate(&CheckOptions {
            changed: true,
            ..fixture.options(ArchCheckFormat::Sarif)
        })
        .expect("可计算");
        assert!(sarif.failure.is_none(), "{sarif:?}");
        let parsed: serde_json::Value =
            serde_json::from_str(&sarif.stdout).expect("无波及时也必须输出合法 SARIF");
        assert_eq!(parsed["version"], "2.1.0");
        assert_eq!(
            parsed["runs"][0]["results"].as_array().map(Vec::len),
            Some(0)
        );

        let json = evaluate(&CheckOptions {
            changed: true,
            ..fixture.options(ArchCheckFormat::Json)
        })
        .expect("可计算");
        assert!(json.failure.is_none(), "{json:?}");
        let parsed: serde_json::Value =
            serde_json::from_str(&json.stdout).expect("无波及时也必须输出合法 JSON");
        assert!(parsed["summary"].is_object(), "{parsed}");

        // 文本格式仍然给人话。
        let text = evaluate(&CheckOptions {
            changed: true,
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect("可计算");
        assert!(text.stdout.contains("未波及任何模块"), "{}", text.stdout);
    }

    #[test]
    fn changed_with_baseline_scopes_new_violations_to_touched_modules() {
        let fixture = ThreeModuleFixture::new();
        let root = fixture.root();
        fixture.git(&["init", "--quiet"]);
        fixture.git(&["config", "user.email", "dev@example.com"]);
        fixture.git(&["config", "user.name", "dev"]);
        fixture.commit_all("init");

        // 基线只登记 web → core,`cli → core` 是未登记的新增违规。
        let baseline_path = root.join(".karta/arch-baseline.json");
        std::fs::write(
            &baseline_path,
            r#"{"schema":1,"entries":[{"from":"web","to":"core","relations":["calls"],"max_refs":10}]}"#,
        )
        .expect("写基线");

        // 1) 只改 web:`cli → core` 越界新增不该阻断本轮回合。
        std::fs::write(root.join("web/src/app.ts"), "export const y = 2;\n").expect("改 web");
        let outcome = evaluate(&CheckOptions {
            baseline: Some(baseline_path.clone()),
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect("可计算");
        assert!(
            outcome.failure.is_none(),
            "未波及模块的新增违规不该阻断: {outcome:?}"
        );
        assert!(
            outcome.stdout.contains("变更模块内 0 条"),
            "基线提示要说明作用域: {}",
            outcome.stdout
        );

        // 2) 改到 cli 自己:同一条新增违规必须阻断。
        fixture.commit_all("web 改动");
        std::fs::write(root.join("cli/src/main.rs"), "export const z = 3;\n").expect("改 cli");
        let outcome = evaluate(&CheckOptions {
            baseline: Some(baseline_path),
            ..fixture.options(ArchCheckFormat::Text)
        })
        .expect("可计算");
        let failure = outcome.failure.expect("变更模块内的新增违规应阻断");
        assert!(failure.contains("cli → core"), "{failure}");
    }
}
