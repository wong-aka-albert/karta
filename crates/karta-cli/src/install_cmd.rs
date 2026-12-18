//! `karta install` / `karta uninstall`:把 MCP 条目与架构终检 Hook 合进宿主配置。
//!
//! 本文件包含:
//! - [`InstallTarget`] —`claude` / `cursor` / `codex` / `all`;
//! - [`Host`] —每个宿主的 MCP 与 Hook 项目级配置文件位置;
//! - [`InstallOptions`]/[`UninstallOptions`] —两条命令的输入;
//! - [`merge_mcp_config`]/[`merge_hooks`]/[`remove_karta`] —结构化无损合并纯函数;
//! - [`install`]/[`uninstall`] —读写与 `--dry-run` 编排。
//!
//! 合并规则(硬性):
//! - 只增删 `mcpServers.karta` 与命令含 `karta arch check` 的 hook 条目,
//!   用户原有的其他 server、Hook 与顶层键**一律原样保留**;
//! - 重复执行幂等:同一处 hook 只更新不追加;
//! - 非 `--dry-run` 时先写 `.tmp` 再 `rename`,绝不留下半截配置;
//! - 已存在的文件若不是合法 JSON,直接报错**不覆盖**(宁可让人来修)。

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use karta_index::display_path;

/// `install`/`uninstall` 的目标宿主。
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum InstallTarget {
    /// Claude Code(项目级 `.mcp.json` + `.claude/settings.json`)。
    Claude,
    /// Cursor(`.cursor/mcp.json` + `.cursor/hooks.json`)。
    Cursor,
    /// Codex(`.codex/mcp.json` + `.codex/hooks.json`)。
    Codex,
    /// 三端全部。
    All,
}

/// 单个宿主。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Host {
    /// Claude Code。
    Claude,
    /// Cursor。
    Cursor,
    /// Codex。
    Codex,
}

impl Host {
    /// 展示名。
    fn label(self) -> &'static str {
        match self {
            Host::Claude => "claude",
            Host::Cursor => "cursor",
            Host::Codex => "codex",
        }
    }

    /// MCP 配置文件(项目级)。
    fn mcp_path(self, workspace: &Path) -> PathBuf {
        match self {
            Host::Claude => workspace.join(".mcp.json"),
            Host::Cursor => workspace.join(".cursor/mcp.json"),
            Host::Codex => workspace.join(".codex/mcp.json"),
        }
    }

    /// Hook 配置文件(项目级)。
    fn hook_path(self, workspace: &Path) -> PathBuf {
        match self {
            Host::Claude => workspace.join(".claude/settings.json"),
            Host::Cursor => workspace.join(".cursor/hooks.json"),
            Host::Codex => workspace.join(".codex/hooks.json"),
        }
    }
}

/// 展开目标宿主。
fn hosts(target: InstallTarget) -> Vec<Host> {
    match target {
        InstallTarget::Claude => vec![Host::Claude],
        InstallTarget::Cursor => vec![Host::Cursor],
        InstallTarget::Codex => vec![Host::Codex],
        InstallTarget::All => vec![Host::Claude, Host::Cursor, Host::Codex],
    }
}

/// `install` 的输入。
#[derive(Debug, Clone)]
pub(crate) struct InstallOptions {
    /// 目标宿主。
    pub target: InstallTarget,
    /// 工作区根。
    pub workspace: PathBuf,
    /// 图文件(缺省 `<workspace>/.karta/graph.json`)。
    pub graph: Option<PathBuf>,
    /// 工具档位 token(`core` / `full`)。
    pub toolset: &'static str,
    /// 是否同时合入 Stop 终检 Hook。
    pub with_hooks: bool,
    /// 只打印计划,不写盘。
    pub dry_run: bool,
}

/// `uninstall` 的输入。
#[derive(Debug, Clone)]
pub(crate) struct UninstallOptions {
    /// 目标宿主。
    pub target: InstallTarget,
    /// 工作区根。
    pub workspace: PathBuf,
    /// 只打印计划,不写盘。
    pub dry_run: bool,
}

/// 架构终检命令(三端共用;退出码 2 = 阻断)。
const HOOK_COMMAND: &str = "karta arch check --changed --hook-exit";

/// 判断一条命令是否是 karta 的架构终检钩子。
fn is_karta_hook(command: &str) -> bool {
    command.contains("karta arch check")
}

/// 把 karta 的 MCP 条目合进已有 JSON(保留其他 server 与顶层键)。
///
/// `root` 只在图**不在** `<workspace>/.karta/` 下时给:那种图无法从路径推断源码根,
/// `karta mcp` 会保持纯静态快照(见 `main::sync_attach_plan`),所以安装时必须把显式
/// `--root` 一起写进去,否则实时同步会静默失效。
pub(crate) fn merge_mcp_config(
    existing: &Value,
    graph_path: &str,
    root: Option<&str>,
    toolset: &str,
) -> Value {
    let mut merged = existing.as_object().cloned().unwrap_or_default();
    let mut servers = merged
        .get("mcpServers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut args: Vec<Value> = vec![
        json!("mcp"),
        json!("--graph"),
        json!(graph_path),
        json!("--auto-index"),
        json!("--watch"),
    ];
    if let Some(root) = root {
        args.push(json!("--root"));
        args.push(json!(root));
    }
    args.push(json!("--toolset"));
    args.push(json!(toolset));
    servers.insert(
        "karta".into(),
        json!({
            "command": "karta",
            "args": args,
        }),
    );
    merged.insert("mcpServers".into(), Value::Object(servers));
    Value::Object(merged)
}

/// 需要给 MCP 条目补显式 `--root` 时返回它的绝对路径(`/` 分隔)。
///
/// 图就在 `<workspace>/.karta/graph.json` 时返回 `None`:那条路径本身已经说明了源码根。
fn explicit_mcp_root(workspace: &std::path::Path, graph_path: &str) -> Option<String> {
    let in_dot_karta = std::path::Path::new(graph_path)
        .parent()
        .and_then(|parent| parent.file_name())
        .is_some_and(|name| name == ".karta");
    if in_dot_karta {
        return None;
    }
    let absolute = std::path::absolute(workspace).ok()?;
    Some(absolute.to_string_lossy().replace('\\', "/"))
}

/// 合入 `Stop` 终检 Hook;同一处只更新不追加。
pub(crate) fn merge_hooks(existing: &Value, host: Host) -> Value {
    match host {
        Host::Cursor => merge_cursor_hooks(existing),
        Host::Claude => {
            let mut merged = merge_group_hooks(existing, "Stop");
            merged = merge_matcher_group(merged, "PostToolUse", "Edit|Write");
            merged
        }
        Host::Codex => merge_group_hooks(existing, "Stop"),
    }
}

/// Claude / Codex:`hooks.<event>[]` 是 `{ matcher?, hooks: [{type, command}] }` 分组。
fn merge_group_hooks(existing: &Value, event: &str) -> Value {
    let mut root = existing.as_object().cloned().unwrap_or_default();
    let mut hooks = root
        .get("hooks")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut groups = hooks
        .get(event)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(slot) = groups.iter_mut().find(|group| group_has_karta_hook(group)) {
        // 只替换我们那一条命令:同组里用户的其它 hook 与分组额外字段原样保留。
        update_karta_hook(slot);
    } else {
        groups.push(json!({
            "hooks": [{ "type": "command", "command": HOOK_COMMAND }],
        }));
    }
    hooks.insert(event.into(), Value::Array(groups));
    root.insert("hooks".into(), Value::Object(hooks));
    Value::Object(root)
}

/// 就地把分组里 karta 的那条命令改成最新写法。
///
/// 只动命中的那一条(保留它的其它键,如超时设置),同组其它命令一概不碰;
/// `matcher` 等分组级字段也不覆盖——用户可能刻意把它改窄了。
fn update_karta_hook(group: &mut Value) {
    let Some(hooks) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
        return;
    };
    for hook in hooks.iter_mut() {
        let ours = hook
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(is_karta_hook);
        if ours && let Some(object) = hook.as_object_mut() {
            object.insert("type".into(), json!("command"));
            object.insert("command".into(), json!(HOOK_COMMAND));
        }
    }
}

/// Claude 的 `PostToolUse`:按 `matcher` 定位分组。
fn merge_matcher_group(existing: Value, event: &str, matcher: &str) -> Value {
    let mut root = existing.as_object().cloned().unwrap_or_default();
    let mut hooks = root
        .get("hooks")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut groups = hooks
        .get(event)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(slot) = groups.iter_mut().find(|group| group_has_karta_hook(group)) {
        update_karta_hook(slot);
    } else {
        groups.push(json!({
            "matcher": matcher,
            "hooks": [{ "type": "command", "command": HOOK_COMMAND }],
        }));
    }
    hooks.insert(event.into(), Value::Array(groups));
    root.insert("hooks".into(), Value::Object(hooks));
    Value::Object(root)
}

/// 分组里是否已有 karta 钩子。
fn group_has_karta_hook(group: &Value) -> bool {
    group
        .get("hooks")
        .and_then(Value::as_array)
        .is_some_and(|hooks| {
            hooks.iter().any(|hook| {
                hook.get("command")
                    .and_then(Value::as_str)
                    .is_some_and(is_karta_hook)
            })
        })
}

/// Cursor:`hooks.stop[]` 直接是命令项,并且必须有 `"version": 1`。
fn merge_cursor_hooks(existing: &Value) -> Value {
    let mut root = existing.as_object().cloned().unwrap_or_default();
    let mut hooks = root
        .get("hooks")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut stops = hooks
        .get("stop")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let entry = json!({
        "command": HOOK_COMMAND,
        "failClosed": true,
        "loop_limit": 3,
    });
    if let Some(slot) = stops.iter_mut().find(|entry| {
        entry
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(is_karta_hook)
    }) {
        // 保留用户在该对象里加过的其它键,只收敛命令与两个契约字段。
        if let Some(object) = slot.as_object_mut() {
            for (key, value) in entry.as_object().into_iter().flatten() {
                object.insert(key.clone(), value.clone());
            }
        }
    } else {
        stops.push(entry);
    }
    hooks.insert("stop".into(), Value::Array(stops));
    root.insert("hooks".into(), Value::Object(hooks));
    root.insert("version".into(), json!(1));
    Value::Object(root)
}

/// 移除 karta 写进去的 MCP 条目与 Hook,其他键原样保留。
pub(crate) fn remove_karta(existing: &Value) -> Value {
    let mut root = existing.as_object().cloned().unwrap_or_default();
    if let Some(servers) = root.get_mut("mcpServers").and_then(Value::as_object_mut) {
        servers.remove("karta");
        if servers.is_empty() {
            root.remove("mcpServers");
        }
    }
    if let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) {
        let events: Vec<String> = hooks.keys().cloned().collect();
        for event in events {
            let Some(groups) = hooks.get_mut(&event).and_then(Value::as_array_mut) else {
                continue;
            };
            groups.retain_mut(|group| {
                if let Some(inner) = group.get_mut("hooks").and_then(Value::as_array_mut) {
                    // Claude/Codex 分组:只摘掉 karta 的那一条。
                    inner.retain(|hook| {
                        !hook
                            .get("command")
                            .and_then(Value::as_str)
                            .is_some_and(is_karta_hook)
                    });
                    return !inner.is_empty();
                }
                // Cursor 直接命令项。
                !group
                    .get("command")
                    .and_then(Value::as_str)
                    .is_some_and(is_karta_hook)
            });
            if groups.is_empty() {
                hooks.remove(&event);
            }
        }
        if hooks.is_empty() {
            root.remove("hooks");
        }
    }
    Value::Object(root)
}

/// 清理后是否等同于"没有配置":空对象,或只剩 Cursor 那个我们写入的 `version`。
fn is_effectively_empty(value: &Value) -> bool {
    match value.as_object() {
        None => true,
        Some(map) => {
            map.is_empty() || (map.len() == 1 && map.get("version").is_some_and(Value::is_number))
        }
    }
}

/// 读 JSON:文件不存在当空对象;损坏则报错不覆盖。
fn read_json(path: &Path) -> Result<Value, Box<dyn std::error::Error>> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|error| {
            format!(
                "{} 不是合法 JSON,拒绝覆盖(先手工修好再重试): {error}",
                display_path(path)
            )
            .into()
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(error) => Err(format!("读取 {} 失败: {error}", display_path(path)).into()),
    }
}

/// 原子写 JSON:先写同目录 `.tmp` 再 `rename`。
fn write_json_atomic(path: &Path, value: &Value) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    let text = format!("{}\n", serde_json::to_string_pretty(value)?);
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, text.as_bytes())?;
    std::fs::rename(&temporary, path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        format!("写入 {} 失败: {error}", display_path(path))
    })?;
    Ok(())
}

/// 打印或落地一份配置。
fn report(
    path: &Path,
    value: &Value,
    dry_run: bool,
    action: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    if dry_run {
        println!("[dry-run] {action} {}", display_path(path));
        println!("{}", serde_json::to_string_pretty(value)?);
        return Ok(());
    }
    write_json_atomic(path, value)?;
    println!("{action} {}", display_path(path));
    Ok(())
}

/// 归一化的图文件绝对路径(`/` 分隔,避免宿主按自己的工作目录解析相对路径)。
fn graph_path(options: &InstallOptions) -> Result<String, Box<dyn std::error::Error>> {
    let raw = options
        .graph
        .clone()
        .unwrap_or_else(|| options.workspace.join(".karta/graph.json"));
    let absolute = if raw.is_absolute() {
        raw
    } else {
        std::path::absolute(&raw)?
    };
    Ok(absolute.to_string_lossy().replace('\\', "/"))
}

/// `karta install`:合入 MCP 条目(可选 Hook)。
pub(crate) fn install(options: &InstallOptions) -> Result<(), Box<dyn std::error::Error>> {
    let graph = graph_path(options)?;
    let explicit_root = explicit_mcp_root(&options.workspace, &graph);
    for host in hosts(options.target) {
        let mcp_path = host.mcp_path(&options.workspace);
        let existing = read_json(&mcp_path)?;
        let merged = merge_mcp_config(&existing, &graph, explicit_root.as_deref(), options.toolset);
        report(
            &mcp_path,
            &merged,
            options.dry_run,
            &format!("[{}] MCP 配置", host.label()),
        )?;
        if options.with_hooks {
            let hook_path = host.hook_path(&options.workspace);
            let existing = read_json(&hook_path)?;
            let merged = merge_hooks(&existing, host);
            report(
                &hook_path,
                &merged,
                options.dry_run,
                &format!("[{}] 架构终检 Hook", host.label()),
            )?;
        }
    }
    if !options.dry_run {
        println!(
            "完成:MCP 以 `{}` 档位接入;重启宿主后可用。老项目建议先跑 `karta arch check --update-baseline .karta/arch-baseline.json` 冻结存量债务。",
            options.toolset
        );
    }
    Ok(())
}

/// `karta uninstall`:只移除 karta 的条目。
pub(crate) fn uninstall(options: &UninstallOptions) -> Result<(), Box<dyn std::error::Error>> {
    for host in hosts(options.target) {
        for (path, label) in [
            (host.mcp_path(&options.workspace), "MCP 配置"),
            (host.hook_path(&options.workspace), "架构终检 Hook"),
        ] {
            if !path.exists() {
                continue;
            }
            let existing = read_json(&path)?;
            let cleaned = remove_karta(&existing);
            if is_effectively_empty(&cleaned) {
                if options.dry_run {
                    println!(
                        "[dry-run] [{}] 删除已空的 {label} {}",
                        host.label(),
                        display_path(&path)
                    );
                } else {
                    std::fs::remove_file(&path)?;
                    println!(
                        "[{}] 删除已空的 {label} {}",
                        host.label(),
                        display_path(&path)
                    );
                }
                continue;
            }
            report(
                &path,
                &cleaned,
                options.dry_run,
                &format!("[{}] 清理 {label}", host.label()),
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    fn options(
        dir: &Path,
        target: InstallTarget,
        with_hooks: bool,
        dry_run: bool,
    ) -> InstallOptions {
        InstallOptions {
            target,
            workspace: dir.to_path_buf(),
            graph: None,
            toolset: "core",
            with_hooks,
            dry_run,
        }
    }

    /// 图不在 `.karta/` 下时必须写显式 `--root`,否则 `karta mcp` 会保持纯静态快照。
    #[test]
    fn mcp_entry_writes_explicit_root_only_for_non_dot_karta_graphs() {
        let merged = merge_mcp_config(
            &serde_json::json!({}),
            "/tmp/build/graph.json",
            Some("/tmp/ws"),
            "core",
        );
        let args: Vec<&str> = merged["mcpServers"]["karta"]["args"]
            .as_array()
            .expect("args")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            args,
            vec![
                "mcp",
                "--graph",
                "/tmp/build/graph.json",
                "--auto-index",
                "--watch",
                "--root",
                "/tmp/ws",
                "--toolset",
                "core",
            ],
            "自定义位置的图必须带显式 --root: {args:?}"
        );

        // 标准位置(`<workspace>/.karta/graph.json`)不需要 `--root`。
        let merged = merge_mcp_config(
            &serde_json::json!({}),
            "/tmp/ws/.karta/graph.json",
            None,
            "core",
        );
        let args: Vec<&str> = merged["mcpServers"]["karta"]["args"]
            .as_array()
            .expect("args")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(!args.contains(&"--root"), "{args:?}");

        // 判定口径:.karta/ 下没有、别处有。
        assert_eq!(
            explicit_mcp_root(Path::new("/tmp/ws"), "/tmp/ws/.karta/graph.json"),
            None
        );
        assert!(
            explicit_mcp_root(Path::new("/tmp/ws"), "/tmp/build/graph.json").is_some(),
            "非 .karta/ 图必须补 --root"
        );
    }

    #[test]
    fn install_merges_without_clobbering_existing_servers() {
        let dir = tempfile::tempdir().expect("临时目录");
        let claude = dir.path().join(".mcp.json");
        std::fs::write(
            &claude,
            r#"{"mcpServers":{"other_mcp":{"command":"other"}},"theme":"dark"}"#,
        )
        .expect("写入已有配置");

        install(&options(dir.path(), InstallTarget::Claude, false, false)).expect("安装");

        let merged: Value =
            serde_json::from_str(&std::fs::read_to_string(&claude).expect("读回")).expect("解析");
        assert_eq!(merged["theme"], "dark", "顶层自定义键必须保留");
        assert_eq!(merged["mcpServers"]["other_mcp"]["command"], "other");
        let args: Vec<&str> = merged["mcpServers"]["karta"]["args"]
            .as_array()
            .expect("args")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(args[0], "mcp");
        assert!(args.contains(&"--auto-index"));
        assert!(args.contains(&"--watch"));
        assert!(args.contains(&"--toolset"));
        assert_eq!(args.last(), Some(&"core"));
        let graph = merged["mcpServers"]["karta"]["args"][2]
            .as_str()
            .expect("graph 路径");
        assert!(graph.ends_with(".karta/graph.json"), "{graph}");
        assert!(!graph.contains('\\'), "路径要归一化成 /: {graph}");

        // 再装一次:不产生重复条目。
        install(&options(dir.path(), InstallTarget::Claude, false, false)).expect("重装");
        let again: Value =
            serde_json::from_str(&std::fs::read_to_string(&claude).expect("读回")).expect("解析");
        assert_eq!(again["mcpServers"].as_object().map(Map::len), Some(2));
    }

    #[test]
    fn install_with_hooks_generates_valid_stop_hook() {
        let dir = tempfile::tempdir().expect("临时目录");
        let opts = options(dir.path(), InstallTarget::All, true, false);
        install(&opts).expect("安装");
        install(&opts).expect("重复安装应幂等");

        let claude: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join(".claude/settings.json")).expect("读回"),
        )
        .expect("解析");
        let stops = claude["hooks"]["Stop"].as_array().expect("Stop");
        assert_eq!(stops.len(), 1, "重复安装不能插两条: {claude}");
        assert_eq!(
            stops[0]["hooks"][0]["command"],
            "karta arch check --changed --hook-exit"
        );
        assert_eq!(stops[0]["hooks"][0]["type"], "command");
        let post = claude["hooks"]["PostToolUse"]
            .as_array()
            .expect("PostToolUse");
        assert_eq!(post.len(), 1);
        assert_eq!(post[0]["matcher"], "Edit|Write");

        let cursor: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join(".cursor/hooks.json")).expect("读回"),
        )
        .expect("解析");
        assert_eq!(cursor["version"], 1, "Cursor 必须有 version: 1");
        assert_eq!(cursor["hooks"]["stop"].as_array().map(Vec::len), Some(1));
        assert_eq!(cursor["hooks"]["stop"][0]["failClosed"], true);

        let codex: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join(".codex/hooks.json")).expect("读回"),
        )
        .expect("解析");
        assert_eq!(codex["hooks"]["Stop"].as_array().map(Vec::len), Some(1));

        // 用户已有的 Stop hook 必须保留。
        let claude_path = dir.path().join(".claude/settings.json");
        std::fs::write(
            &claude_path,
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo mine"}]}]}}"#,
        )
        .expect("写入用户 hook");
        let merged = merge_hooks(&read_json(&claude_path).expect("读"), Host::Claude);
        let stops = merged["hooks"]["Stop"].as_array().expect("Stop");
        assert_eq!(stops.len(), 2, "我们的 hook 只追加一条: {merged}");
        assert_eq!(stops[0]["hooks"][0]["command"], "echo mine");
    }

    #[test]
    fn uninstall_removes_only_karta_entries() {
        let dir = tempfile::tempdir().expect("临时目录");
        let claude = dir.path().join(".mcp.json");
        std::fs::write(
            &claude,
            r#"{"mcpServers":{"other_mcp":{"command":"other"}},"theme":"dark"}"#,
        )
        .expect("写入");
        let settings = dir.path().join(".claude/settings.json");
        std::fs::create_dir_all(settings.parent().expect("目录")).expect("创建 .claude");
        std::fs::write(
            &settings,
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo mine"}]}]},"env":{"A":"1"}}"#,
        )
        .expect("写入");

        let opts = options(dir.path(), InstallTarget::Claude, true, false);
        install(&opts).expect("安装");

        uninstall(&UninstallOptions {
            target: InstallTarget::Claude,
            workspace: dir.path().to_path_buf(),
            dry_run: false,
        })
        .expect("卸载");

        let mcp: Value =
            serde_json::from_str(&std::fs::read_to_string(&claude).expect("读回")).expect("解析");
        assert!(mcp["mcpServers"].get("karta").is_none(), "{mcp}");
        assert_eq!(mcp["mcpServers"]["other_mcp"]["command"], "other");
        assert_eq!(mcp["theme"], "dark");

        let hooks: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).expect("读回")).expect("解析");
        assert_eq!(hooks["env"]["A"], "1", "其他配置保留");
        let stops = hooks["hooks"]["Stop"].as_array().expect("Stop");
        assert_eq!(stops.len(), 1);
        assert_eq!(
            stops[0]["hooks"][0]["command"], "echo mine",
            "用户 hook 保留"
        );
        assert!(
            hooks["hooks"].get("PostToolUse").is_none(),
            "我们加的 PostToolUse 应被清掉: {hooks}"
        );

        // Cursor 的 version 也一并清理(entry 空掉即删文件)。
        let cursor_dir = tempfile::tempdir().expect("临时目录");
        install(&options(
            cursor_dir.path(),
            InstallTarget::Cursor,
            true,
            false,
        ))
        .expect("安装");
        uninstall(&UninstallOptions {
            target: InstallTarget::Cursor,
            workspace: cursor_dir.path().to_path_buf(),
            dry_run: false,
        })
        .expect("卸载");
        assert!(!cursor_dir.path().join(".cursor/hooks.json").exists());
    }

    #[test]
    fn install_with_hooks_preserves_other_hooks_in_same_group() {
        let dir = tempfile::tempdir().expect("临时目录");
        let settings = dir.path().join(".claude/settings.json");
        std::fs::create_dir_all(settings.parent().expect("目录")).expect("创建 .claude");
        // 用户的手工合并:同一个 Stop 分组里既有自己的命令,也有我们那条(旧写法),
        // 分组还带了自己的额外字段。重装只能更新我们那一条。
        std::fs::write(
            &settings,
            r#"{"hooks":{"Stop":[{"description":"用户的回合终检","hooks":[{"type":"command","command":"echo mine","timeout":5},{"type":"command","command":"karta arch check --changed"}]}]}}"#,
        )
        .expect("写入用户配置");

        let opts = options(dir.path(), InstallTarget::Claude, true, false);
        install(&opts).expect("首次安装");
        install(&opts).expect("重复安装");

        let merged: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).expect("读回")).expect("解析");
        let stops = merged["hooks"]["Stop"].as_array().expect("Stop");
        assert_eq!(stops.len(), 1, "不应新开分组: {merged}");
        assert_eq!(
            stops[0]["description"], "用户的回合终检",
            "分组级额外字段必须保留: {merged}"
        );
        let commands: Vec<&str> = stops[0]["hooks"]
            .as_array()
            .expect("hooks")
            .iter()
            .filter_map(|hook| hook["command"].as_str())
            .collect();
        assert_eq!(
            commands,
            vec!["echo mine", "karta arch check --changed --hook-exit"],
            "用户命令必须保留,我们那条就地升级成最新写法: {merged}"
        );
        let mine = &stops[0]["hooks"][0];
        assert_eq!(mine["timeout"], 5, "用户条目的其它键也要保留");

        // 卸载后回到用户原样。
        uninstall(&UninstallOptions {
            target: InstallTarget::Claude,
            workspace: dir.path().to_path_buf(),
            dry_run: false,
        })
        .expect("卸载");
        let cleaned: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).expect("读回")).expect("解析");
        let stops = cleaned["hooks"]["Stop"].as_array().expect("Stop");
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0]["hooks"].as_array().map(Vec::len), Some(1));
        assert_eq!(stops[0]["hooks"][0]["command"], "echo mine");
        assert_eq!(stops[0]["description"], "用户的回合终检");
    }

    #[test]
    fn install_dry_run_touches_no_files() {
        let dir = tempfile::tempdir().expect("临时目录");
        install(&options(dir.path(), InstallTarget::All, true, true)).expect("dry-run");
        for path in [
            ".mcp.json",
            ".claude/settings.json",
            ".cursor/mcp.json",
            ".cursor/hooks.json",
            ".codex/mcp.json",
            ".codex/hooks.json",
        ] {
            assert!(!dir.path().join(path).exists(), "{path} 不该被创建");
        }
        // 目录也不该被创建。
        assert!(!dir.path().join(".cursor").exists());
    }
}
