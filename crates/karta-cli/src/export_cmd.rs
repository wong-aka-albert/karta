//! `karta export` 与 Markdown 围栏同步。
//!
//! 本文件包含:
//! - [`ExportArgs`] —CLI 参数(单次导出与 `--sync` 共用);
//! - [`run`] —入口:单次导出到 stdout/文件,或同步 Markdown 里的 `karta:start` 围栏;
//! - [`document_for`] —视图快照 → DSL 文档(逐视图构建选项并立即导出);
//! - [`fences`] —Markdown 围栏解析(属性、代码块边界、错误定位)。
//!
//! 纪律:
//! - 视图计算全部复用 `karta-view` 的既有投影,CLI 只做参数适配;
//! - 写文件一律临时文件 + 原子 rename;`--sync` 遇到未闭合/嵌套错乱直接报错,绝不改坏文档;
//! - `--check` 只比对不写盘,任何过期围栏都以 `Err` 结束进程(CI 文档门禁)。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use karta_index::GraphFile;
use karta_model::graph::Graph;
use karta_view::ArchSpec;
use karta_view::export::{
    ExportDocument, ExportFormat, ExportRequest, ExportView, ExportViewOptions, export_view,
};
use karta_view::{find_arch_spec, load_arch_spec};

/// `karta export` 的 clap 参数。
#[derive(Debug, Clone, clap::Args)]
pub(crate) struct ExportCli {
    /// 视图:`architecture`/`flow`/`domain`/`butterfly`/`path`/`dsm`/`treemap`/
    /// `contracts`/`data_model`/`reflexion`/`events`。
    #[arg(long, default_value = "architecture")]
    pub view: String,
    /// 目标 DSL:`mermaid`/`d2`/`likec4`。
    #[arg(long, default_value = "mermaid")]
    pub format: String,
    /// 图文件。
    #[arg(long, default_value = ".karta/graph.json")]
    pub graph: PathBuf,
    /// 输出文件(缺省打印到 stdout)。
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// 图标题。
    #[arg(long)]
    pub title: Option<String>,
    /// 节点预算(1..=300)。
    #[arg(long, default_value_t = 300)]
    pub max_nodes: usize,
    /// 边预算(1..=800)。
    #[arg(long, default_value_t = 800)]
    pub max_edges: usize,
    /// 焦点符号(执行流入口 / 蝴蝶流目标 / 路径起点)。
    #[arg(long)]
    pub focus: Option<String>,
    /// 路径终点。
    #[arg(long)]
    pub to: Option<String>,
    /// 作用域前缀(领域模型 / 数据模型 / 反射 / 事件)。
    #[arg(long)]
    pub scope: Option<String>,
    /// 数据模型模式:`ownership`/`erd`。
    #[arg(long)]
    pub mode: Option<String>,
    /// 架构图折叠无关目录。
    #[arg(long)]
    pub reduce: bool,
    /// 架构图展开的容器(可重复)。
    #[arg(long = "expand", value_name = "PATH")]
    pub expand: Vec<String>,
    /// `karta.arch.toml`(逻辑反射用;缺省在工作区根查找)。
    #[arg(long, value_name = "FILE")]
    pub spec: Option<PathBuf>,
    /// 路径/执行流深度。
    #[arg(long, default_value_t = 4)]
    pub depth: usize,
    /// 蝴蝶流上游跳数。
    #[arg(long, default_value_t = 2)]
    pub hops_in: usize,
    /// 蝴蝶流下游跳数。
    #[arg(long, default_value_t = 2)]
    pub hops_out: usize,
    /// 事件 topic 前缀。
    #[arg(long)]
    pub topic_prefix: Option<String>,
    /// 同步 Markdown 里的 `karta:start … karta:end` 围栏。
    #[arg(long, value_name = "FILE")]
    pub sync: Option<PathBuf>,
    /// 只校验围栏是否最新,不写盘(配合 `--sync`;过期时非 0 退出)。
    #[arg(long)]
    pub check: bool,
}

impl ExportCli {
    /// 转成执行参数(clap 结构只负责解析)。
    pub(crate) fn into_args(self) -> ExportArgs {
        ExportArgs {
            view: self.view,
            format: self.format,
            graph: self.graph,
            out: self.out,
            title: self.title,
            max_nodes: self.max_nodes,
            max_edges: self.max_edges,
            focus: self.focus,
            to: self.to,
            scope: self.scope,
            mode: self.mode,
            reduce: self.reduce,
            expand: self.expand,
            spec: self.spec,
            depth: self.depth,
            hops_in: self.hops_in,
            hops_out: self.hops_out,
            topic_prefix: self.topic_prefix,
            sync: self.sync,
            check: self.check,
        }
    }
}

/// `karta export` 参数。
#[derive(Debug, Clone)]
pub(crate) struct ExportArgs {
    /// 视图种类(11 选 1)。
    pub view: String,
    /// 目标 DSL。
    pub format: String,
    /// 图文件。
    pub graph: PathBuf,
    /// 输出文件;缺省打印到 stdout。
    pub out: Option<PathBuf>,
    /// 图标题。
    pub title: Option<String>,
    /// 节点预算。
    pub max_nodes: usize,
    /// 边预算。
    pub max_edges: usize,
    /// 焦点符号(执行流入口 / 蝴蝶流目标 / 路径起点)。
    pub focus: Option<String>,
    /// 路径终点。
    pub to: Option<String>,
    /// 作用域前缀。
    pub scope: Option<String>,
    /// 数据模型模式(`ownership`/`erd`)。
    pub mode: Option<String>,
    /// 架构图是否折叠。
    pub reduce: bool,
    /// 架构图展开的容器(可重复)。
    pub expand: Vec<String>,
    /// `karta.arch.toml`(逻辑反射用)。
    pub spec: Option<PathBuf>,
    /// 路径/蝴蝶流深度。
    pub depth: usize,
    /// 蝴蝶流上游跳数。
    pub hops_in: usize,
    /// 蝴蝶流下游跳数。
    pub hops_out: usize,
    /// 事件 topic 前缀。
    pub topic_prefix: Option<String>,
    /// 同步模式:Markdown 文件。
    pub sync: Option<PathBuf>,
    /// 只校验不写盘(`--sync` 时生效)。
    pub check: bool,
}

/// 入口。
pub(crate) fn run(args: ExportArgs) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(path) = args.sync.clone() {
        return sync_markdown(&args, &path);
    }
    let format = ExportFormat::from_token(&args.format)
        .ok_or_else(|| format!("未知导出格式 `{}`;支持 mermaid / d2 / likec4", args.format))?;
    let view = ExportView::from_token(&args.view).ok_or_else(|| {
        format!(
            "未知视图 `{}`;支持 architecture / flow / domain / butterfly / path / dsm / treemap / contracts / data_model / reflexion / events",
            args.view
        )
    })?;
    let graph_file = GraphFile::load(&args.graph)?;
    let graph = graph_file.to_graph()?;
    let request = ExportRequest {
        format,
        title: args.title.clone(),
        max_nodes: args.max_nodes,
        max_edges: args.max_edges,
    };
    let document = document_for(&graph, &graph_file, view, &request, &args)?;
    match &args.out {
        Some(path) => {
            write_atomic(path, &document.content)?;
            println!(
                "已导出 {} → {}({} 节点 / {} 边{})",
                view.as_str(),
                display_path(path),
                document.node_count,
                document.edge_count,
                if document.truncated { ",已截断" } else { "" }
            );
        }
        None => print!("{}", document.content),
    }
    Ok(())
}

/// 视图快照 → 导出文档(选项适配后交给 core,CLI 不再重写视图逻辑)。
pub(crate) fn document_for(
    graph: &Graph,
    graph_file: &GraphFile,
    view: ExportView,
    request: &ExportRequest,
    args: &ExportArgs,
) -> Result<ExportDocument, Box<dyn std::error::Error>> {
    let options = ExportViewOptions {
        focus: args.focus.clone(),
        to: args.to.clone(),
        scope: args.scope.clone(),
        mode: args.mode.clone(),
        reduce: args.reduce,
        expand: args.expand.clone(),
        topic_prefix: args.topic_prefix.clone(),
        depth: args.depth,
        hops_in: args.hops_in,
        hops_out: args.hops_out,
    };
    let spec = if view == ExportView::Reflexion {
        Some(load_spec(args, graph_file)?)
    } else {
        None
    };
    export_view(graph, graph_file, view, request, &options, spec.as_ref())
        .map_err(|error| error.into())
}

fn load_spec(
    args: &ExportArgs,
    graph_file: &GraphFile,
) -> Result<ArchSpec, Box<dyn std::error::Error>> {
    let path = match &args.spec {
        Some(path) => path.clone(),
        None => {
            let root = Path::new(&graph_file.root);
            find_arch_spec(root).ok_or_else(|| {
                format!(
                    "没找到 karta.arch.toml(在 {} 下);用 --spec <file> 指定规则文件",
                    display_path(root)
                )
            })?
        }
    };
    load_arch_spec(&path)
        .map_err(|error| format!("读取规则文件 {} 失败: {error}", display_path(&path)).into())
}

// ---------- Markdown 围栏同步 ----------

/// 一个 `karta:start` … `karta:end` 围栏。
struct Fence {
    /// `start` 注释所在行(1 基)。
    start_line: usize,
    /// `end` 注释所在行(1 基)。
    end_line: usize,
    /// 围栏属性。
    attrs: BTreeMap<String, String>,
    /// 围栏内部原文(含 ``` 代码块边界行),用于比对与替换。
    body: String,
}

fn sync_markdown(args: &ExportArgs, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("读取 {} 失败: {error}", display_path(path)))?;
    let fences = parse_fences(&text).map_err(|error| format!("{}: {error}", display_path(path)))?;
    if fences.is_empty() {
        return Err(format!(
            "{} 里没有 `<!-- karta:start ... -->` 围栏;先手写一对注释再同步",
            display_path(path)
        )
        .into());
    }
    let graph_file = GraphFile::load(&args.graph)?;
    let graph = graph_file.to_graph()?;
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let trailing_newline = text.ends_with('\n');
    let mut stale: Vec<String> = Vec::new();
    // 从后往前替换:前面的行号不受影响。
    for fence in fences.iter().rev() {
        let view = fence.attrs.get("view").ok_or("围栏缺少 view=<kind>")?;
        let format = fence
            .attrs
            .get("format")
            .ok_or("围栏缺少 format=<mermaid|d2|likec4>")?;
        let view = ExportView::from_token(view).ok_or_else(|| format!("未知视图 `{view}`"))?;
        let format =
            ExportFormat::from_token(format).ok_or_else(|| format!("未知格式 `{format}`"))?;
        let fence_args = args_from_attrs(args, &fence.attrs)?;
        let request = ExportRequest {
            format,
            // 围栏里声明的 title/max_nodes/max_edges 才是这一块的生效值;
            // CLI 上的同名字段只是没写围栏时的默认。
            title: fence_args.title.clone(),
            max_nodes: fence_args.max_nodes,
            max_edges: fence_args.max_edges,
        };
        let document = document_for(&graph, &graph_file, view, &request, &fence_args)?;
        let body = content_lines(&document).join("\n");
        if body.trim_end() == fence.body.trim_end() {
            continue;
        }
        if args.check {
            stale.push(format!(
                "{}:{} 围栏过期(view={} format={})",
                display_path(path),
                fence.start_line,
                view.as_str(),
                format.as_str()
            ));
            continue;
        }
        let body_start = fence.start_line; // 0 基下标 = start_line(即 start 注释行的下一行)
        let body_end = fence.end_line - 1; // end 注释行的 0 基下标
        let replacement: Vec<String> = render_block(format, &document)
            .lines()
            .map(str::to_string)
            .collect();
        lines.splice(body_start..body_end, replacement);
    }
    if args.check {
        if stale.is_empty() {
            println!("围栏一致:{} 共 {} 个", display_path(path), fences.len());
            return Ok(());
        }
        return Err(format!("{} 个围栏过期:\n{}", stale.len(), stale.join("\n")).into());
    }
    let mut output = lines.join("\n");
    if trailing_newline {
        output.push('\n');
    }
    write_atomic(path, &output)?;
    println!("已同步 {} 的 {} 个围栏", display_path(path), fences.len());
    Ok(())
}

/// 围栏里声明的视图参数覆盖 CLI 默认值。
fn args_from_attrs(
    base: &ExportArgs,
    attrs: &BTreeMap<String, String>,
) -> Result<ExportArgs, Box<dyn std::error::Error>> {
    let mut args = base.clone();
    for (key, value) in attrs {
        match key.as_str() {
            "view" | "format" => {}
            "focus" => args.focus = Some(value.clone()),
            "to" => args.to = Some(value.clone()),
            "scope" => args.scope = Some(value.clone()),
            "mode" => args.mode = Some(value.clone()),
            "reduce" => args.reduce = truthy(value),
            "expand" => args.expand = split_list(value),
            "spec" => args.spec = Some(PathBuf::from(value)),
            "depth" => args.depth = value.parse::<usize>()?,
            "hops_in" => args.hops_in = value.parse::<usize>()?,
            "hops_out" => args.hops_out = value.parse::<usize>()?,
            "topic_prefix" => args.topic_prefix = Some(value.clone()),
            "max_nodes" => args.max_nodes = value.parse::<usize>()?,
            "max_edges" => args.max_edges = value.parse::<usize>()?,
            "title" => args.title = Some(value.replace('_', " ")),
            other => {
                return Err(format!(
                    "未知围栏属性 `{other}`;支持 view/format/focus/to/scope/mode/reduce/expand/spec/depth/hops_in/hops_out/topic_prefix/max_nodes/max_edges/title"
                )
                .into())
            }
        }
    }
    Ok(args)
}

fn split_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}

fn truthy(value: &str) -> bool {
    matches!(value, "1" | "true" | "yes" | "on")
}

/// DSL 正文:去掉本格式自己的注释头,只留能被 Mermaid/D2/LikeC4 直接渲染的纯 DSL
/// (Mermaid 用 `%%`、D2 用 `#`、LikeC4 用 `//`,不能一律按 `//` 剥)。
fn content_lines(document: &ExportDocument) -> Vec<&str> {
    let prefix = document.format.comment_prefix();
    document
        .content
        .lines()
        .filter(|line| !line.starts_with(prefix))
        .collect()
}

/// 带围栏的完整代码块(Markdown 里写回的内容)。
fn render_block(format: ExportFormat, document: &ExportDocument) -> String {
    let mut block = String::new();
    block.push_str(&format!("```{}\n", format.fence()));
    for line in content_lines(document) {
        block.push_str(line);
        block.push('\n');
    }
    block.push_str("```");
    block.push('\n');
    block
}

fn parse_fences(text: &str) -> Result<Vec<Fence>, String> {
    let mut fences = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0usize;
    while index < lines.len() {
        let line = lines[index].trim();
        if !line.starts_with("<!-- karta:start") {
            if line.starts_with("<!-- karta:end") {
                return Err(format!(
                    "第 {} 行:多余的 karta:end(前面没有 start)",
                    index + 1
                ));
            }
            index += 1;
            continue;
        }
        let start_line = index + 1;
        let attrs = parse_attrs(line).map_err(|error| format!("第 {start_line} 行:{error}"))?;
        // 找 end,期间不允许再出现 start。
        let mut cursor = index + 1;
        let mut end_index = None;
        while cursor < lines.len() {
            let candidate = lines[cursor].trim();
            if candidate.starts_with("<!-- karta:start") {
                return Err(format!(
                    "第 {} 行:嵌套的 karta:start(第 {start_line} 行还没闭合)",
                    cursor + 1
                ));
            }
            if candidate.starts_with("<!-- karta:end") {
                end_index = Some(cursor);
                break;
            }
            cursor += 1;
        }
        let end_index = end_index
            .ok_or_else(|| format!("第 {start_line} 行:karta:start 没有对应的 karta:end"))?;
        // 正文 = start 之后到 end 之前;要求恰好一个围栏代码块。
        let inner = &lines[start_line..end_index];
        let mut body = String::new();
        let mut opened = false;
        let mut closed = false;
        for (offset, raw) in inner.iter().enumerate() {
            let trimmed = raw.trim();
            if !opened {
                if trimmed.is_empty() {
                    continue;
                }
                if !trimmed.starts_with("```") {
                    return Err(format!(
                        "第 {} 行:围栏正文必须以 ``` 代码块开始",
                        start_line + offset + 1
                    ));
                }
                opened = true;
                continue;
            }
            if trimmed.starts_with("```") {
                closed = true;
                continue;
            }
            if closed {
                if trimmed.is_empty() {
                    continue;
                }
                return Err(format!(
                    "第 {} 行:karta 围栏里只允许一个代码块",
                    start_line + offset + 1
                ));
            }
            body.push_str(raw);
            body.push('\n');
        }
        if !opened || !closed {
            return Err(format!("第 {start_line} 行:围栏代码块没有闭合"));
        }
        fences.push(Fence {
            start_line,
            end_line: end_index + 1,
            attrs,
            body,
        });
        index = end_index + 1;
    }
    Ok(fences)
}

fn parse_attrs(line: &str) -> Result<BTreeMap<String, String>, String> {
    let inner = line
        .trim_start_matches("<!-- karta:start")
        .trim_end_matches("-->")
        .trim();
    let mut attrs = BTreeMap::new();
    for token in inner.split_whitespace() {
        let (key, value) = token
            .split_once('=')
            .ok_or_else(|| format!("属性 `{token}` 不是 key=value 形式"))?;
        if value.contains("..") {
            return Err(format!("属性 `{key}` 的值含 `..`(路径逃逸),拒绝同步"));
        }
        // 文档是仓库资产:规则文件只能指向仓库内相对路径,不接受绝对路径。
        if key == "spec" && Path::new(value).is_absolute() {
            return Err(format!(
                "属性 `spec` 不接受绝对路径 `{value}`;请写仓库内相对路径"
            ));
        }
        if attrs.insert(key.to_string(), value.to_string()).is_some() {
            return Err(format!("属性 `{key}` 重复"));
        }
    }
    Ok(attrs)
}

// ---------- 通用工具 ----------

fn write_atomic(path: &Path, content: &str) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!(
        "{}.tmp",
        path.extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("out")
    ));
    std::fs::write(&temporary, content.as_bytes())?;
    std::fs::rename(&temporary, path)?;
    Ok(())
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}
