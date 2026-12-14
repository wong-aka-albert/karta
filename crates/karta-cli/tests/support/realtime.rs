//! 真进程端到端 Harness：临时工作区、真实 `karta mcp` stdio 子进程、
//! 即时工具查询，以及退出后的零缓存全量图 Oracle。
//!
//! 这套 helper 只给 `#[ignore]` 的 opt-in E2E 使用；默认 `cargo test` 不会启动
//! 真实监听与 5,500 文件大仓。

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tempfile::TempDir;

const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(15);
const TOOL_TIMEOUT: Duration = Duration::from_secs(90);
const EXIT_TIMEOUT: Duration = Duration::from_secs(15);
const STDERR_TAIL_LINES: usize = 80;

fn karta_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_karta"))
}

fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("读取 {} 失败: {error}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("解析 {} 失败: {error}", path.display()))
}

/// 隔离的临时工作区；析构时自动清理。
pub struct Workspace {
    dir: TempDir,
    root: PathBuf,
    graph: PathBuf,
}

impl Workspace {
    pub fn new(files: &[(&str, &str)]) -> Self {
        let owned = files
            .iter()
            .map(|(path, contents)| (path.to_string(), contents.to_string()))
            .collect();
        Self::from_owned(owned)
    }

    pub fn from_owned(files: Vec<(String, String)>) -> Self {
        let dir = tempfile::tempdir().expect("临时工作区");
        let root = dir.path().to_path_buf();
        let graph = root.join(".karta").join("graph.json");
        let workspace = Self { dir, root, graph };
        for (path, contents) in files {
            workspace.write(&path, &contents);
        }
        workspace
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `ignore` 只会在 Git 工作树里解释 `.gitignore`；需要验证忽略规则时先建空仓。
    pub fn init_git(&self) {
        let output = Command::new("git")
            .arg("init")
            .arg("--quiet")
            .arg(&self.root)
            .current_dir(&self.root)
            .output()
            .expect("启动 git init（.gitignore 语义测试需要 Git）");
        assert!(
            output.status.success(),
            "git init 失败: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    pub fn graph_path(&self) -> &Path {
        &self.graph
    }

    pub fn write(&self, relative: &str, contents: &str) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .unwrap_or_else(|error| panic!("创建 {} 失败: {error}", parent.display()));
        }
        fs::write(&path, contents)
            .unwrap_or_else(|error| panic!("写 {} 失败: {error}", path.display()));
    }

    pub fn remove(&self, relative: &str) {
        let path = self.root.join(relative);
        fs::remove_file(&path)
            .unwrap_or_else(|error| panic!("删除 {} 失败: {error}", path.display()));
    }

    /// 写 `.tmp` 后 rename 覆盖，模拟编辑器的原子保存。Windows 不能直接 rename
    /// 覆盖已存在文件，因此先删目标再 rename（事件序列仍覆盖删除+新建）。
    pub fn atomic_replace(&self, relative: &str, contents: &str) {
        let target = self.root.join(relative);
        let temporary = target.with_extension("karta-e2e.tmp");
        fs::write(&temporary, contents).unwrap_or_else(|error| panic!("写临时文件失败: {error}"));
        #[cfg(windows)]
        if target.exists() {
            fs::remove_file(&target)
                .unwrap_or_else(|error| panic!("删除旧文件 {} 失败: {error}", target.display()));
        }
        fs::rename(&temporary, &target)
            .unwrap_or_else(|error| panic!("rename 到 {} 失败: {error}", target.display()));
    }

    /// 生成基线 `.karta/graph.json` 与清单。
    pub fn index(&self) {
        self.index_with_threads(1);
    }

    pub fn index_with_threads(&self, threads: usize) {
        fs::create_dir_all(self.graph.parent().expect("graph 父目录")).expect("创建 .karta");
        self.run_index(&self.graph, false, threads);
    }

    fn run_index(&self, out: &Path, full: bool, threads: usize) {
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).expect("创建 oracle 目录");
        }
        let mut command = Command::new(karta_bin());
        command
            .arg("index")
            .arg(&self.root)
            .arg("--out")
            .arg(out)
            .arg("--no-git")
            .arg("--threads")
            .arg(threads.to_string())
            .current_dir(&self.root);
        if full {
            command.arg("--full");
        }
        let output = command.output().expect("启动 karta index");
        if !output.status.success() {
            panic!(
                "karta index 失败 ({:?})\nstdout:\n{}\nstderr:\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    fn fresh_graph(&self) -> Value {
        let oracle_dir = tempfile::tempdir().expect("oracle 临时目录");
        let out = oracle_dir.path().join("graph.json");
        self.run_index(&out, true, 0);
        read_json(&out)
    }

    pub fn start_mcp(&self) -> McpProcess {
        McpProcess::start(self.root(), self.graph_path())
    }

    /// 进程已退出刷盘后，对同一工作区做零缓存全量索引，并比较查询口径的图真值。
    pub fn assert_matches_fresh_index(&self) {
        let live = read_json(&self.graph);
        let oracle = self.fresh_graph();
        assert_graph_field_eq(&live, &oracle, "nodes");
        assert_graph_field_eq(&live, &oracle, "edges");
        assert_graph_field_eq(&live, &oracle, "dropped");
        assert_graph_field_eq(&live, &oracle, "hierarchy");
        let live_flow = live.get("flow_index").cloned().unwrap_or(Value::Null);
        let oracle_flow = oracle.get("flow_index").cloned().unwrap_or(Value::Null);
        assert_eq!(
            live_flow,
            oracle_flow,
            "flow_index 与零缓存全量索引不一致\nlive:   {}\noracle: {}",
            preview(&live_flow),
            preview(&oracle_flow)
        );
    }
}

fn sorted_array(value: &Value, field: &str) -> Vec<Value> {
    let mut array = value
        .get(field)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    array.sort_by_key(Value::to_string);
    array
}

fn preview(value: &Value) -> String {
    let text = value.to_string();
    if text.chars().count() <= 600 {
        text
    } else {
        format!("{}…", text.chars().take(600).collect::<String>())
    }
}

fn assert_graph_field_eq(live: &Value, oracle: &Value, field: &str) {
    let live = sorted_array(live, field);
    let oracle = sorted_array(oracle, field);
    assert_eq!(
        live.len(),
        oracle.len(),
        "{field} 数量不一致: live={} oracle={}",
        live.len(),
        oracle.len()
    );
    for (index, (left, right)) in live.iter().zip(oracle.iter()).enumerate() {
        if left != right {
            panic!(
                "{field}[{index}] 与零缓存全量索引不一致\nlive:   {}\noracle: {}",
                preview(left),
                preview(right)
            );
        }
    }
}

/// 一条 JSON-RPC 工具回复。
pub struct ToolReply {
    pub payload: Value,
    pub text: String,
    pub is_error: bool,
    pub wall: Duration,
}

impl ToolReply {
    pub fn freshness(&self) -> &Value {
        self.payload
            .get("freshness")
            .filter(|value| value.is_object())
            .unwrap_or_else(|| panic!("工具结果缺少 freshness: {}", preview(&self.payload)))
    }

    pub fn generation(&self) -> u64 {
        self.freshness()["generation"]
            .as_u64()
            .unwrap_or_else(|| panic!(" freshness.generation 不是整数: {}", preview(&self.payload)))
    }

    pub fn parsed_files(&self) -> u64 {
        self.freshness()["parsed_files"].as_u64().unwrap_or(0)
    }

    pub fn removed_files(&self) -> u64 {
        self.freshness()["removed_files"].as_u64().unwrap_or(0)
    }

    pub fn sync_ms(&self) -> u64 {
        self.freshness()["sync_ms"].as_u64().unwrap_or(0)
    }

    pub fn fallback_full_rescan(&self) -> bool {
        self.freshness()["fallback_full_rescan"]
            .as_bool()
            .unwrap_or(false)
    }

    pub fn state(&self) -> &str {
        self.freshness()["state"].as_str().unwrap_or("")
    }

    pub fn mentions(&self, needle: &str) -> bool {
        serde_json::to_string(&self.payload).is_ok_and(|text| text.contains(needle))
    }

    pub fn hit_labels(&self) -> Vec<String> {
        self.payload
            .get("hits")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|hit| hit.get("label").and_then(Value::as_str))
            .map(str::to_string)
            .collect()
    }
}

/// 一个真实 `karta mcp` 子进程与逐行 JSON-RPC 管道。
pub struct McpProcess {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    responses: Receiver<Result<Value, String>>,
    stderr: Arc<Mutex<Vec<String>>>,
    stdout_reader: Option<JoinHandle<()>>,
    stderr_reader: Option<JoinHandle<()>>,
    next_id: u64,
    max_generation: u64,
}

impl McpProcess {
    pub fn start(root: &Path, graph: &Path) -> Self {
        let mut child = Command::new(karta_bin())
            .arg("mcp")
            .arg("--graph")
            .arg(graph)
            .arg("--root")
            .arg(root)
            .arg("--toolset")
            .arg("full")
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|error| panic!("启动 karta mcp 失败: {error}"));

        let stdin = child.stdin.take().expect("mcp stdin");
        let stdout = child.stdout.take().expect("mcp stdout");
        let stderr = child.stderr.take().expect("mcp stderr");
        let (tx, responses) = mpsc::channel();
        let stderr_lines = Arc::new(Mutex::new(Vec::new()));

        let stdout_reader = thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(line) if line.trim().is_empty() => {}
                    Ok(line) => match serde_json::from_str::<Value>(&line) {
                        Ok(value) => {
                            if tx.send(Ok(value)).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            let _ = tx.send(Err(format!("stdout 非 JSON-RPC: {error}: {line}")));
                            break;
                        }
                    },
                    Err(error) => {
                        let _ = tx.send(Err(format!("读 stdout 失败: {error}")));
                        break;
                    }
                }
            }
        });

        let log = Arc::clone(&stderr_lines);
        let stderr_reader = thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let mut lines = log.lock().unwrap_or_else(|poison| poison.into_inner());
                        lines.push(line.trim_end().to_string());
                    }
                }
            }
        });

        let mut process = Self {
            child: Some(child),
            stdin: Some(stdin),
            responses,
            stderr: stderr_lines,
            stdout_reader: Some(stdout_reader),
            stderr_reader: Some(stderr_reader),
            next_id: 0,
            max_generation: 0,
        };
        let initialize = process.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "karta-realtime-e2e", "version": "0" }
            }),
            INITIALIZE_TIMEOUT,
        );
        let initialize = initialize.unwrap_or_else(|error| {
            process.fail(&format!("initialize 失败: {error}"));
        });
        assert!(
            initialize.get("error").is_none(),
            "initialize 返回错误: {}",
            preview(&initialize)
        );
        process.notify("notifications/initialized", json!({}));
        process
    }

    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });
        self.send_line(&message)?;
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(format!("{method} 超时({}ms)", timeout.as_millis()));
            }
            let remaining = deadline.saturating_duration_since(now);
            match self.responses.recv_timeout(remaining) {
                Ok(Ok(value)) if value.get("id").and_then(Value::as_u64) == Some(id) => {
                    return Ok(value);
                }
                Ok(Ok(_)) => {}
                Ok(Err(error)) => return Err(error),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(format!("{method} 超时({}ms)", timeout.as_millis()));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("mcp stdout 已关闭".to_string());
                }
            }
        }
    }

    fn notify(&mut self, method: &str, params: Value) {
        let message = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        self.send_line(&message)
            .unwrap_or_else(|error| self.fail(&format!("发送 {method} 通知失败: {error}")));
    }

    fn send_line(&mut self, value: &Value) -> Result<(), String> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| "stdin 已关闭".to_string())?;
        let line = serde_json::to_string(value).map_err(|error| error.to_string())?;
        writeln!(stdin, "{line}").map_err(|error| format!("写 stdin 失败: {error}"))?;
        stdin
            .flush()
            .map_err(|error| format!("flush stdin 失败: {error}"))
    }

    pub fn stderr_tail(&self) -> String {
        let lines = self
            .stderr
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let start = lines.len().saturating_sub(STDERR_TAIL_LINES);
        lines[start..].join("\n")
    }

    pub fn fail(&self, message: &str) -> ! {
        panic!(
            "{message}\n--- karta mcp stderr ---\n{}",
            self.stderr_tail()
        );
    }

    pub fn call_tool(&mut self, name: &str, arguments: Value) -> ToolReply {
        let started = Instant::now();
        let response = self
            .request(
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
                TOOL_TIMEOUT,
            )
            .unwrap_or_else(|error| self.fail(&format!("tools/call {name} 失败: {error}")));
        if let Some(error) = response.get("error") {
            self.fail(&format!(
                "tools/call {name} JSON-RPC 错误: {}",
                preview(error)
            ));
        }
        let result = response.get("result").cloned().unwrap_or(Value::Null);
        let text = result
            .get("content")
            .and_then(Value::as_array)
            .and_then(|content| content.first())
            .and_then(|item| item.get("text"))
            .and_then(Value::as_str)
            .unwrap_or_else(|| {
                self.fail(&format!(
                    "tools/call {name} 缺少 text content: {}",
                    preview(&result)
                ))
            })
            .to_string();
        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let payload = serde_json::from_str(&text).unwrap_or(Value::Null);
        if let Some(generation) = payload
            .pointer("/freshness/generation")
            .and_then(Value::as_u64)
        {
            if generation < self.max_generation {
                self.fail(&format!(
                    "generation 回退: {} -> {generation}\n{}",
                    self.max_generation, text
                ));
            }
            self.max_generation = generation;
        }
        ToolReply {
            payload,
            text,
            is_error,
            wall: started.elapsed(),
        }
    }

    pub fn call_tool_ok(&mut self, name: &str, arguments: Value) -> ToolReply {
        let reply = self.call_tool(name, arguments);
        if reply.is_error {
            self.fail(&format!("tools/call {name} 返回 isError\n{}", reply.text));
        }
        if reply.payload.get("freshness").is_some() && reply.state() != "ready" {
            self.fail(&format!(
                "tools/call {name} 的 freshness 不是 ready: {}",
                preview(&reply.payload)
            ));
        }
        reply
    }

    /// 用两次 status 确认原生监听已接管。
    ///
    /// `WorkspaceSynchronizer` 启动时显式要求一次“启动对账”，所以第一次查询
    /// `fallback_full_rescan` 允许为 true；第二次无变化查询若仍为 true，说明监听
    /// 没有接管、围栏在退化成每次 L2 全量扫描。
    pub fn wait_ready(&mut self) -> ToolReply {
        let first = self.call_tool_ok("status", json!({}));
        assert_eq!(
            first.payload["synchronizer"],
            true,
            "karta mcp 没有挂载同步器: {}",
            preview(&first.payload)
        );
        assert_eq!(first.state(), "ready", "首查状态不是 ready");
        let reply = self.call_tool_ok("status", json!({}));
        assert_eq!(reply.state(), "ready", "第二次 status 不是 ready");
        assert!(
            !reply.fallback_full_rescan(),
            "原生监听未接管或稳态查询仍退化为全量对账: {}",
            preview(&reply.payload)
        );
        let stderr = self.stderr_tail();
        assert!(
            !stderr.contains("原生文件监听不可用"),
            "stderr 报告监听不可用:\n{stderr}"
        );
        reply
    }

    pub fn shutdown(mut self) {
        let status = self.stop();
        if !status.success() {
            self.fail(&format!("karta mcp 退出失败: {status:?}"));
        }
    }

    fn stop(&mut self) -> ExitStatus {
        drop(self.stdin.take());
        let mut status = None;
        if let Some(child) = self.child.as_mut() {
            let deadline = Instant::now() + EXIT_TIMEOUT;
            loop {
                match child.try_wait() {
                    Ok(Some(exit)) => {
                        status = Some(exit);
                        break;
                    }
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Ok(None) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        panic!("karta mcp 未在 {}ms 内退出", EXIT_TIMEOUT.as_millis());
                    }
                    Err(error) => panic!("等待 karta mcp 退出失败: {error}"),
                }
            }
        }
        self.child.take();
        if let Some(handle) = self.stdout_reader.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_reader.take() {
            let _ = handle.join();
        }
        status.expect("karta mcp 未启动")
    }
}

impl Drop for McpProcess {
    fn drop(&mut self) {
        if self.child.is_none() {
            return;
        }
        drop(self.stdin.take());
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.child.take();
        if let Some(handle) = self.stdout_reader.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_reader.take() {
            let _ = handle.join();
        }
    }
}

/// 写一个符号并返回它的查询参数。
pub fn symbol_query(label: &str) -> Value {
    json!({ "query": label })
}

pub fn assert_visible(reply: &ToolReply, label: &str) {
    assert!(
        reply.hit_labels().iter().any(|hit| hit == label),
        "未命中符号 {label}; payload={}",
        preview(&reply.payload)
    );
}

pub fn assert_not_visible(reply: &ToolReply, label: &str) {
    assert!(
        !reply.hit_labels().iter().any(|hit| hit == label),
        "不应再命中符号 {label}; payload={}",
        preview(&reply.payload)
    );
}
