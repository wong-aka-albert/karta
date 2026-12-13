//! Git 共变快照与六级去噪采集。
//!
//! [`CochangeSnapshot`] 和 [`CochangePair`] 是不依赖宿主能力的纯数据，因而在禁用
//! `fs` 的 WASM 构建里同样可以反序列化。只有 [`collect_cochange`] 会启动 `git`，
//! 并通过 `BufRead` 逐行消费 `--numstat` 输出，不把整段历史先读进一个字符串。
//!
//! 共变只是可选证据：没有 Git、没有足够样本、路径无法安全解码时都不能让索引失败。
//! 文件表、提交累计和最终边表均使用稳定顺序，重复采集同一历史会得到相同快照。

use serde::{Deserialize, Serialize};

#[cfg(feature = "fs")]
use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "fs")]
use std::io::{BufRead, BufReader, Read};
#[cfg(feature = "fs")]
use std::path::Path;
#[cfg(feature = "fs")]
use std::process::{Command, Stdio};
#[cfg(feature = "fs")]
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(feature = "fs")]
use crate::error::Result;
#[cfg(feature = "fs")]
use crate::store::display_path;

/// 默认 Git 采集窗口：近 365 天。
pub const DEFAULT_COCHANGE_WINDOW_DAYS: u32 = 365;
/// 允许配置的最大 Git 采集窗口。
pub const MAX_COCHANGE_WINDOW_DAYS: u32 = 540;
/// 默认指数衰减半衰期：180 天。
pub const DEFAULT_COCHANGE_HALF_LIFE_DAYS: u32 = 180;

/// 一个时间窗口内的文件共变快照。
///
/// `files`、`file_revs` 和 `churn_score` 使用同一组下标；`pairs` 只保存这些下标，
/// 避免在每条边上重复存路径。所有文件路径均为工作区相对的 UTF-8 路径，以 `/` 分隔。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CochangeSnapshot {
    /// 采集窗口天数，默认 365，最大 540。
    pub window_days: u32,
    /// 时间衰减半衰期天数，默认 180。
    pub half_life_days: u32,
    /// 六级去噪后，规模为 2..=max_changeset_size 的有效多文件提交数。
    pub valid_commits: usize,
    /// 按路径字典序排列的有效文件表。
    pub files: Vec<String>,
    /// 每文件的衰减加权修订总数，与 [`CochangeSnapshot::files`] 对齐。
    pub file_revs: Vec<f32>,
    /// 无向共变边；始终满足 `a < b`，每个文件最多连接 Top-12 条边。
    pub pairs: Vec<CochangePair>,
    /// 以窗口内最高文件修订量归一化到 0..=1 的热点分，与文件表对齐。
    pub churn_score: Vec<f32>,
}

impl Default for CochangeSnapshot {
    fn default() -> Self {
        Self {
            window_days: DEFAULT_COCHANGE_WINDOW_DAYS,
            half_life_days: DEFAULT_COCHANGE_HALF_LIFE_DAYS,
            valid_commits: 0,
            files: Vec::new(),
            file_revs: Vec::new(),
            pairs: Vec::new(),
            churn_score: Vec::new(),
        }
    }
}

/// 一对文件的衰减加权共变证据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CochangePair {
    /// 字典序较小文件在快照文件表中的下标。
    pub a: u32,
    /// 字典序较大文件在快照文件表中的下标。
    pub b: u32,
    /// 共变支持度：Σ(w_decay(c) / |files(c)|)。
    pub support: f32,
    /// 对称归一化耦合度：support / ((revs[a] + revs[b]) / 2)。
    pub weight: f32,
    /// 未衰减、未按提交规模缩放的共同提交数。
    pub shared_commits: u32,
    /// 最近一次共变提交的七位短哈希，用于审计证据展示。
    pub sample_commit: String,
}

#[cfg(feature = "fs")]
const SECONDS_PER_DAY: i64 = 86_400;
#[cfg(feature = "fs")]
const MIN_VALID_COMMITS: usize = 50;
#[cfg(feature = "fs")]
const MIN_REPOSITORY_FILES: usize = 10;
#[cfg(feature = "fs")]
const LARGE_REPOSITORY_FILES: usize = 500;
#[cfg(feature = "fs")]
const MAX_SMALL_CHANGESET: usize = 30;
#[cfg(feature = "fs")]
const MAX_LARGE_CHANGESET: usize = 50;
#[cfg(feature = "fs")]
const TOP_PAIRS_PER_FILE: usize = 12;
#[cfg(feature = "fs")]
const GIT_LOG_FLAGS: [&str; 5] = [
    "log",
    "--no-merges",
    "--numstat",
    "--no-renames",
    "--relative",
];

/// 从 Git 历史采集共变快照。
///
/// 这一函数只在 `fs` 特性下存在。`indexed_files` 必须传入本轮真正进入图的工作区
/// 相对路径；锁文件、构建产物、生成代码以及集合之外的文件都会被剔除。Git 不存在、
/// 目录不是仓库或 `git log` 返回失败时只记录 warning 并返回 `Ok(None)`。其它意外
/// I/O 错误由索引入口捕获并同样降级，不会中断代码图构建。
#[cfg(feature = "fs")]
pub fn collect_cochange(
    root: &Path,
    indexed_files: &BTreeSet<String>,
    window_days: u32,
    warnings: &mut Vec<String>,
) -> Result<Option<CochangeSnapshot>> {
    if indexed_files.is_empty() {
        return Ok(None);
    }
    let window_days = window_days.clamp(1, MAX_COCHANGE_WINDOW_DAYS);
    let ignored_revs = load_ignored_revs(root, warnings);
    let after = window_start_date(window_days);

    // Windows 的 Git 同时接受正斜杠；统一格式也避免 `\\?\` 前缀泄漏进参数。
    let git_root = display_path(root);
    let mut child = match Command::new("git")
        .arg("-C")
        .arg(git_root)
        .args(GIT_LOG_FLAGS)
        .arg(format!("--after={after}"))
        .arg("--format=@@@%H|%ct|%an|%ae")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            warnings.push(format!(
                "Git 共变采集不可用({error})，共变通道自动降级，索引继续"
            ));
            return Ok(None);
        }
    };

    let Some(stdout) = child.stdout.take() else {
        warnings.push("Git 共变采集没有标准输出，共变通道自动降级".into());
        let _ = child.kill();
        let _ = child.wait();
        return Ok(None);
    };
    // 独立读取 stderr，避免 Git 在异常情况下写满管道后与 stdout 互相等待。
    let stderr_task = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            match stderr.read_to_end(&mut bytes) {
                Ok(_) => bytes,
                Err(_) => Vec::new(),
            }
        })
    });

    let parsed = parse_stream(BufReader::new(stdout), indexed_files, &ignored_revs);
    let status = child.wait();
    let stderr = match stderr_task.and_then(|task| task.join().ok()) {
        Some(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        None => String::new(),
    };
    let status = status?;
    if !status.success() {
        let detail = stderr.split_whitespace().collect::<Vec<_>>().join(" ");
        let detail: String = detail.chars().take(240).collect();
        if detail.is_empty() {
            warnings.push(format!(
                "Git 共变采集退出状态为 {status}，共变通道自动降级，索引继续"
            ));
        } else {
            warnings.push(format!(
                "Git 共变采集失败({detail})，共变通道自动降级，索引继续"
            ));
        }
        return Ok(None);
    }

    let parsed = parsed?;
    if parsed.malformed_lines > 0 {
        warnings.push(format!(
            "Git 共变历史有 {} 行非 UTF-8 或无效记录，已跳过噪路径",
            parsed.malformed_lines
        ));
    }
    let config = BuildConfig::for_repository(indexed_files.len());
    let snapshot = build_snapshot(parsed.commits, indexed_files.len(), window_days, &config);
    let insufficient = snapshot.as_ref().is_none_or(|snapshot| {
        snapshot.valid_commits < MIN_VALID_COMMITS || indexed_files.len() < MIN_REPOSITORY_FILES
    });
    if insufficient {
        warnings
            .push("有效共变样本不足，共变通道自动降级：不产共变边，仅保留可用的单文件热点".into());
    }
    Ok(snapshot)
}

#[cfg(feature = "fs")]
#[derive(Debug, Clone)]
struct Commit {
    hash: String,
    timestamp: i64,
    files: BTreeSet<String>,
}

#[cfg(feature = "fs")]
#[derive(Debug)]
struct CommitBuilder {
    hash: String,
    timestamp: i64,
    files: BTreeSet<String>,
    skip: bool,
}

#[cfg(feature = "fs")]
#[derive(Debug, Default)]
struct ParseOutput {
    commits: Vec<Commit>,
    malformed_lines: usize,
}

/// 流式解析器只保留去噪后的紧凑提交，不保留 Git 原始输出。
#[cfg(feature = "fs")]
fn parse_stream(
    mut reader: impl BufRead,
    indexed_files: &BTreeSet<String>,
    ignored_revs: &BTreeSet<String>,
) -> Result<ParseOutput> {
    let mut output = ParseOutput::default();
    let mut current: Option<CommitBuilder> = None;
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        if reader.read_until(b'\n', &mut bytes)? == 0 {
            break;
        }
        while bytes
            .last()
            .is_some_and(|byte| matches!(byte, b'\n' | b'\r'))
        {
            bytes.pop();
        }
        let Ok(line) = std::str::from_utf8(&bytes) else {
            output.malformed_lines += 1;
            continue;
        };
        if let Some(header) = line.strip_prefix("@@@") {
            finish_commit(&mut current, &mut output.commits);
            match parse_header(header, ignored_revs) {
                Some(commit) => current = Some(commit),
                None => output.malformed_lines += 1,
            }
            continue;
        }
        let Some(commit) = current.as_mut() else {
            continue;
        };
        if commit.skip {
            continue;
        }
        let Some(raw_path) = numstat_path(line) else {
            continue;
        };
        let Some(path) = decode_git_path(raw_path) else {
            output.malformed_lines += 1;
            continue;
        };
        if indexed_files.contains(&path) && !is_noise_path(&path) {
            commit.files.insert(path);
        }
    }
    finish_commit(&mut current, &mut output.commits);
    Ok(output)
}

#[cfg(feature = "fs")]
fn parse_header(header: &str, ignored_revs: &BTreeSet<String>) -> Option<CommitBuilder> {
    let mut fields = header.splitn(3, '|');
    let hash = fields.next()?.trim().to_ascii_lowercase();
    let timestamp = fields.next()?.trim().parse::<i64>().ok()?;
    let authors = fields.next()?;
    // 作者名本身可能含 `|'，邮箱不允许该字符，因此从右侧拆最后一列。
    let (name, email) = authors.rsplit_once('|')?;
    if hash.len() < 7 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let skip = ignored_revs.contains(&hash) || is_bot_author(name, email);
    Some(CommitBuilder {
        hash,
        timestamp,
        files: BTreeSet::new(),
        skip,
    })
}

#[cfg(feature = "fs")]
fn finish_commit(current: &mut Option<CommitBuilder>, commits: &mut Vec<Commit>) {
    let Some(commit) = current.take() else {
        return;
    };
    if commit.skip || commit.files.is_empty() {
        return;
    }
    commits.push(Commit {
        hash: commit.hash,
        timestamp: commit.timestamp,
        files: commit.files,
    });
}

#[cfg(feature = "fs")]
fn numstat_path(line: &str) -> Option<&str> {
    let mut columns = line.splitn(3, '\t');
    let added = columns.next()?;
    let deleted = columns.next()?;
    let path = columns.next()?;
    if added.is_empty() || deleted.is_empty() || path.is_empty() {
        None
    } else {
        Some(path)
    }
}

#[cfg(feature = "fs")]
fn is_bot_author(name: &str, email: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let email = email.to_ascii_lowercase();
    const BOT_MARKERS: [&str; 5] = [
        "[bot]",
        "dependabot",
        "renovate",
        "github-actions",
        "semantic-release",
    ];
    BOT_MARKERS
        .iter()
        .any(|marker| name.contains(marker) || email.contains(marker))
}

#[cfg(feature = "fs")]
fn load_ignored_revs(root: &Path, warnings: &mut Vec<String>) -> BTreeSet<String> {
    let path = root.join(".git-blame-ignore-revs");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return BTreeSet::new(),
        Err(error) => {
            warnings.push(format!(
                "无法读取 {}({error})，格式化历史过滤已降级",
                display_path(&path)
            ));
            return BTreeSet::new();
        }
    };
    text.lines()
        .filter_map(|line| {
            let token = line.split_whitespace().next()?;
            if token.len() == 40 && token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                Some(token.to_ascii_lowercase())
            } else {
                None
            }
        })
        .collect()
}

/// 解码 Git 的 C-quote 路径。八进制转义先恢复字节，再整体校验 UTF-8；
/// 非 UTF-8 路径返回 `None`，绝不用替换字符制造另一个文件身份。
#[cfg(feature = "fs")]
fn decode_git_path(raw: &str) -> Option<String> {
    let bytes = if raw.starts_with('"') {
        if raw.len() < 2 || !raw.ends_with('"') {
            return None;
        }
        decode_c_quoted(&raw.as_bytes()[1..raw.len() - 1])?
    } else {
        raw.as_bytes().to_vec()
    };
    let decoded = String::from_utf8(bytes).ok()?;
    let decoded = decoded.replace('\\', "/");
    let decoded = decoded.strip_prefix("./").unwrap_or(&decoded);
    if decoded.is_empty() || decoded.starts_with('/') {
        return None;
    }
    let components: Vec<&str> = decoded
        .split('/')
        .filter(|component| !component.is_empty())
        .collect();
    if components.is_empty()
        || components
            .iter()
            .any(|component| matches!(*component, "." | ".."))
    {
        return None;
    }
    Some(components.join("/"))
}

#[cfg(feature = "fs")]
fn decode_c_quoted(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] != b'\\' {
            output.push(bytes[index]);
            index += 1;
            continue;
        }
        index += 1;
        let escaped = *bytes.get(index)?;
        index += 1;
        match escaped {
            b'a' => output.push(0x07),
            b'b' => output.push(0x08),
            b't' => output.push(b'\t'),
            b'n' => output.push(b'\n'),
            b'v' => output.push(0x0b),
            b'f' => output.push(0x0c),
            b'r' => output.push(b'\r'),
            b'\\' => output.push(b'\\'),
            b'"' => output.push(b'"'),
            b'0'..=b'7' => {
                let mut value = u16::from(escaped - b'0');
                let mut digits = 1usize;
                while digits < 3 {
                    let Some(next) = bytes.get(index).copied() else {
                        break;
                    };
                    if !matches!(next, b'0'..=b'7') {
                        break;
                    }
                    value = value * 8 + u16::from(next - b'0');
                    index += 1;
                    digits += 1;
                }
                if value > u16::from(u8::MAX) {
                    return None;
                }
                output.push(value as u8);
            }
            _ => return None,
        }
    }
    Some(output)
}

#[cfg(feature = "fs")]
fn is_noise_path(path: &str) -> bool {
    const LOCK_FILES: [&str; 6] = [
        "Cargo.lock",
        "package-lock.json",
        "pnpm-lock.yaml",
        "yarn.lock",
        "go.sum",
        "poetry.lock",
    ];
    let file_name = path.rsplit('/').next().unwrap_or(path);
    if LOCK_FILES.contains(&file_name) {
        return true;
    }
    let lower = path.to_ascii_lowercase();
    let lower_name = lower.rsplit('/').next().unwrap_or(lower.as_str());
    if lower.split('/').any(|component| {
        matches!(
            component,
            "target" | "node_modules" | "dist" | "build" | "out" | "generated" | "codegen"
        )
    }) {
        return true;
    }
    lower_name.ends_with(".min.js")
        || lower_name.ends_with(".min.css")
        || lower_name.ends_with(".map")
        || lower_name.ends_with(".pb.go")
        || lower_name.ends_with(".pb.cc")
        || lower_name.ends_with(".pb.h")
        || lower_name.contains(".generated.")
        || lower_name.contains(".gen.")
        || lower_name.ends_with("_generated.rs")
        || lower_name.ends_with("_generated.go")
}

#[cfg(feature = "fs")]
#[derive(Debug, Clone)]
struct BuildConfig {
    half_life_days: u32,
    min_valid_commits: usize,
    min_repository_files: usize,
    max_changeset_size: usize,
    min_shared_revs: u32,
    min_coupling: f32,
    top_pairs_per_file: usize,
}

#[cfg(feature = "fs")]
impl BuildConfig {
    fn for_repository(file_count: usize) -> Self {
        let large = file_count >= LARGE_REPOSITORY_FILES;
        Self {
            half_life_days: DEFAULT_COCHANGE_HALF_LIFE_DAYS,
            min_valid_commits: MIN_VALID_COMMITS,
            min_repository_files: MIN_REPOSITORY_FILES,
            max_changeset_size: if large {
                MAX_LARGE_CHANGESET
            } else {
                MAX_SMALL_CHANGESET
            },
            min_shared_revs: if large { 5 } else { 3 },
            min_coupling: if large { 0.35 } else { 0.30 },
            top_pairs_per_file: TOP_PAIRS_PER_FILE,
        }
    }
}

#[cfg(feature = "fs")]
#[derive(Debug)]
struct PairAccumulator {
    support: f64,
    shared_commits: u32,
    latest_timestamp: i64,
    latest_hash: String,
}

/// 将去噪提交聚合为快照。纯函数不读时钟、不访问文件系统，便于数值测试。
#[cfg(feature = "fs")]
fn build_snapshot(
    mut commits: Vec<Commit>,
    repository_file_count: usize,
    window_days: u32,
    config: &BuildConfig,
) -> Option<CochangeSnapshot> {
    if commits.is_empty() {
        return None;
    }
    commits.sort_by(|left, right| {
        left.timestamp
            .cmp(&right.timestamp)
            .then_with(|| left.hash.cmp(&right.hash))
    });
    let latest = commits
        .iter()
        .map(|commit| commit.timestamp)
        .max()
        .unwrap_or(0);
    let half_life = u64::from(config.half_life_days.max(1));
    let mut revisions: BTreeMap<String, f64> = BTreeMap::new();
    let mut pair_accumulators: BTreeMap<(String, String), PairAccumulator> = BTreeMap::new();
    let mut valid_commits = 0usize;

    for commit in &commits {
        let age_days =
            latest.saturating_sub(commit.timestamp).max(0) as f64 / SECONDS_PER_DAY as f64;
        let decay = (-std::f64::consts::LN_2 * age_days / half_life as f64).exp();
        for file in &commit.files {
            *revisions.entry(file.clone()).or_insert(0.0) += decay;
        }
        let changed = commit.files.len();
        if changed < 2 || changed > config.max_changeset_size {
            // 单文件提交只贡献热点；超大重构也保留 churn，但不制造 O(k²) 共变边。
            continue;
        }
        valid_commits = valid_commits.saturating_add(1);
        let files: Vec<&str> = commit.files.iter().map(String::as_str).collect();
        for (position, left) in files.iter().enumerate() {
            for right in files.iter().skip(position + 1) {
                let key = ((*left).to_string(), (*right).to_string());
                let pair = pair_accumulators
                    .entry(key)
                    .or_insert_with(|| PairAccumulator {
                        support: 0.0,
                        shared_commits: 0,
                        latest_timestamp: commit.timestamp,
                        latest_hash: commit.hash.clone(),
                    });
                pair.support += decay / changed as f64;
                pair.shared_commits = pair.shared_commits.saturating_add(1);
                if (commit.timestamp, &commit.hash) > (pair.latest_timestamp, &pair.latest_hash) {
                    pair.latest_timestamp = commit.timestamp;
                    pair.latest_hash = commit.hash.clone();
                }
            }
        }
    }

    let files: Vec<String> = revisions.keys().cloned().collect();
    let file_revs: Vec<f32> = revisions
        .values()
        .map(|revision| *revision as f32)
        .collect();
    let max_revision = revisions.values().copied().fold(0.0f64, f64::max);
    let churn_score = if max_revision > 0.0 {
        revisions
            .values()
            .map(|revision| (*revision / max_revision) as f32)
            .collect()
    } else {
        vec![0.0; files.len()]
    };

    let enough_samples = valid_commits >= config.min_valid_commits
        && repository_file_count >= config.min_repository_files;
    let pairs = if enough_samples {
        build_pairs(&files, &revisions, pair_accumulators, config)
    } else {
        Vec::new()
    };
    Some(CochangeSnapshot {
        window_days,
        half_life_days: config.half_life_days,
        valid_commits,
        files,
        file_revs,
        pairs,
        churn_score,
    })
}

#[cfg(feature = "fs")]
fn build_pairs(
    files: &[String],
    revisions: &BTreeMap<String, f64>,
    accumulators: BTreeMap<(String, String), PairAccumulator>,
    config: &BuildConfig,
) -> Vec<CochangePair> {
    let indices: BTreeMap<&str, u32> = files
        .iter()
        .enumerate()
        .filter_map(|(index, file)| {
            u32::try_from(index)
                .ok()
                .map(|index| (file.as_str(), index))
        })
        .collect();
    let mut candidates = Vec::new();
    for ((left, right), accumulated) in accumulators {
        if accumulated.shared_commits < config.min_shared_revs {
            continue;
        }
        let (Some(a), Some(b), Some(left_revs), Some(right_revs)) = (
            indices.get(left.as_str()).copied(),
            indices.get(right.as_str()).copied(),
            revisions.get(&left),
            revisions.get(&right),
        ) else {
            continue;
        };
        let denominator = (left_revs + right_revs) / 2.0;
        if denominator <= 0.0 {
            continue;
        }
        let weight = accumulated.support / denominator;
        if !weight.is_finite() || weight < f64::from(config.min_coupling) {
            continue;
        }
        candidates.push(CochangePair {
            a,
            b,
            support: accumulated.support as f32,
            weight: weight as f32,
            shared_commits: accumulated.shared_commits,
            sample_commit: accumulated.latest_hash.chars().take(7).collect(),
        });
    }
    retain_symmetric_top(candidates, config.top_pairs_per_file)
}

/// 两端都必须把对方列入自己的 Top-N，保证任意文件最终度数都不超过 N。
/// 排序显式包含端点 tie-breaker，浮点权重相同也不会受哈希迭代顺序影响。
#[cfg(feature = "fs")]
fn retain_symmetric_top(mut candidates: Vec<CochangePair>, top_n: usize) -> Vec<CochangePair> {
    candidates.sort_by(|left, right| left.a.cmp(&right.a).then_with(|| left.b.cmp(&right.b)));
    let mut incident: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (index, pair) in candidates.iter().enumerate() {
        incident.entry(pair.a).or_default().push(index);
        incident.entry(pair.b).or_default().push(index);
    }
    let mut selected_by = vec![0u8; candidates.len()];
    for mut edges in incident.into_values() {
        edges.sort_by(|left, right| {
            let left_pair = &candidates[*left];
            let right_pair = &candidates[*right];
            right_pair
                .weight
                .total_cmp(&left_pair.weight)
                .then_with(|| right_pair.support.total_cmp(&left_pair.support))
                .then_with(|| right_pair.shared_commits.cmp(&left_pair.shared_commits))
                .then_with(|| left_pair.a.cmp(&right_pair.a))
                .then_with(|| left_pair.b.cmp(&right_pair.b))
        });
        for index in edges.into_iter().take(top_n) {
            selected_by[index] = selected_by[index].saturating_add(1);
        }
    }
    candidates
        .into_iter()
        .enumerate()
        .filter(|(index, _)| selected_by[*index] == 2)
        .map(|(_, pair)| pair)
        .collect()
}

#[cfg(feature = "fs")]
fn window_start_date(window_days: u32) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let today = (now / SECONDS_PER_DAY as u64) as i64;
    civil_from_days(today - i64::from(window_days))
}

/// 将 Unix 日序号转为 Gregorian 日期（Howard Hinnant 的 civil_from_days 算法）。
#[cfg(feature = "fs")]
fn civil_from_days(days: i64) -> String {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_snapshot_deserializes_without_git() {
        let snapshot = CochangeSnapshot {
            window_days: 365,
            half_life_days: 180,
            valid_commits: 50,
            files: vec!["src/a.rs".into(), "src/b.rs".into()],
            file_revs: vec![4.0, 3.0],
            pairs: vec![CochangePair {
                a: 0,
                b: 1,
                support: 2.0,
                weight: 0.5,
                shared_commits: 4,
                sample_commit: "abcdef0".into(),
            }],
            churn_score: vec![1.0, 0.75],
        };
        let json = serde_json::to_string(&snapshot).expect("序列化纯快照");
        let restored: CochangeSnapshot = serde_json::from_str(&json).expect("反序列化纯快照");
        assert_eq!(restored, snapshot);
    }

    #[cfg(feature = "fs")]
    mod fs {
        use super::*;
        use std::io::Cursor;

        fn permissive_config(max_changeset_size: usize) -> BuildConfig {
            BuildConfig {
                half_life_days: 180,
                min_valid_commits: 0,
                min_repository_files: 0,
                max_changeset_size,
                min_shared_revs: 1,
                min_coupling: 0.0,
                top_pairs_per_file: 12,
            }
        }

        fn hash(number: u32) -> String {
            format!("{number:040x}")
        }

        fn header(number: u32, timestamp: i64, author: &str, email: &str) -> String {
            format!("@@@{}|{timestamp}|{author}|{email}\n", hash(number))
        }

        fn parse(text: &str, files: &BTreeSet<String>, ignored: &BTreeSet<String>) -> ParseOutput {
            parse_stream(Cursor::new(text.as_bytes()), files, ignored).expect("解析 Git 文本")
        }

        #[test]
        fn git_flags_skip_merges_and_rename_noise_before_parsing() {
            assert!(GIT_LOG_FLAGS.contains(&"--no-merges"));
            assert!(GIT_LOG_FLAGS.contains(&"--no-renames"));
            assert!(GIT_LOG_FLAGS.contains(&"--relative"));
        }

        #[test]
        fn subdirectory_index_keeps_git_paths_relative_to_the_workspace() {
            let git_available = Command::new("git")
                .arg("--version")
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false);
            if !git_available {
                return;
            }
            let directory = tempfile::tempdir().expect("临时 Git 仓库");
            let repository = directory.path();
            let app = repository.join("packages/app");
            std::fs::create_dir_all(app.join("src")).expect("创建子目录");
            let git = |args: &[&str]| {
                let output = Command::new("git")
                    .arg("-C")
                    .arg(repository)
                    .args(args)
                    .output()
                    .expect("执行 git");
                assert!(
                    output.status.success(),
                    "git {args:?}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            };
            git(&["init", "-q", "."]);
            git(&["config", "user.name", "Karta Test"]);
            git(&["config", "user.email", "karta@example.com"]);
            for index in 0..10 {
                std::fs::write(
                    app.join(format!("src/f{index}.rs")),
                    format!("pub fn f{index}() {{}}\n"),
                )
                .expect("写源码");
            }
            git(&["add", "."]);
            git(&["commit", "-q", "-m", "initial"]);
            for round in 0..3 {
                for file in ["f0", "f1"] {
                    std::fs::write(
                        app.join(format!("src/{file}.rs")),
                        format!("pub fn {file}() {{ let _ = {round}; }}\n"),
                    )
                    .expect("更新共变文件");
                }
                git(&["add", "packages/app/src/f0.rs", "packages/app/src/f1.rs"]);
                git(&["commit", "-q", "-m", &format!("change {round}")]);
            }

            let indexed = (0..10).map(|index| format!("src/f{index}.rs")).collect();
            let mut warnings = Vec::new();
            let snapshot = collect_cochange(&app, &indexed, 365, &mut warnings)
                .expect("采集子目录共变")
                .expect("应有 churn 快照");
            assert!(snapshot.valid_commits >= 3);
            assert!(
                snapshot.files.iter().any(|file| file == "src/f0.rs"),
                "子目录路径必须对齐工作区相对路径：{:?}",
                snapshot.files
            );
            assert!(
                snapshot
                    .files
                    .iter()
                    .all(|file| !file.starts_with("packages/app/"))
            );
        }

        #[test]
        fn parser_applies_bot_ignore_lock_generated_and_large_changeset_filters() {
            let mut indexed: BTreeSet<String> = (0..51)
                .map(|index| format!("src/large{index}.rs"))
                .collect();
            for file in [
                "src/a.rs",
                "src/b.rs",
                "src/c.rs",
                "Cargo.lock",
                "src/generated/client.rs",
            ] {
                indexed.insert(file.into());
            }
            let ignored = BTreeSet::from([hash(3)]);
            let mut text = String::new();
            text.push_str(&header(1, 2_000_000_000, "Alice", "alice@example.com"));
            text.push_str("1\t1\tsrc/a.rs\n2\t1\tsrc/b.rs\n3\t0\tCargo.lock\n");
            text.push_str("4\t0\tsrc/generated/client.rs\n1\t0\tsrc/a.rs\n");
            text.push_str(&header(2, 2_000_000_100, "Some[Bot]", "bot@example.com"));
            text.push_str("1\t1\tsrc/a.rs\n1\t1\tsrc/b.rs\n");
            text.push_str(&header(3, 2_000_000_200, "Formatter", "fmt@example.com"));
            text.push_str("1\t1\tsrc/a.rs\n1\t1\tsrc/b.rs\n");
            text.push_str(&header(4, 2_000_000_300, "Alice", "alice@example.com"));
            text.push_str("1\t0\tsrc/c.rs\n");
            text.push_str(&header(5, 2_000_000_400, "Alice", "alice@example.com"));
            for index in 0..51 {
                text.push_str(&format!("1\t1\tsrc/large{index}.rs\n"));
            }

            let parsed = parse(&text, &indexed, &ignored);
            assert_eq!(parsed.commits.len(), 3, "bot 与 ignore-revs 整次跳过");
            let snapshot = build_snapshot(parsed.commits, 500, 365, &permissive_config(50))
                .expect("有有效提交");
            assert_eq!(
                snapshot.valid_commits, 1,
                "单文件与 51 文件提交不产共变样本"
            );
            assert_eq!(snapshot.pairs.len(), 1);
            assert_eq!(snapshot.pairs[0].shared_commits, 1);
            assert!(!snapshot.files.contains(&"Cargo.lock".to_string()));
            assert!(
                !snapshot
                    .files
                    .contains(&"src/generated/client.rs".to_string())
            );
            assert!(snapshot.files.contains(&"src/large0.rs".to_string()));
        }

        #[test]
        fn c_quoted_utf8_path_is_decoded_and_backslashes_are_normalized() {
            let indexed = BTreeSet::from(["src/中文.rs".to_string(), "src/windows.rs".to_string()]);
            let text = format!(
                "{}1\t0\t\"src/\\344\\270\\255\\346\\226\\207.rs\"\n1\t0\tsrc\\\\windows.rs\n",
                header(1, 2_000_000_000, "Alice", "alice@example.com")
            );
            let parsed = parse(&text, &indexed, &BTreeSet::new());
            assert_eq!(parsed.commits.len(), 1);
            let files = &parsed.commits[0].files;
            assert!(files.contains("src/中文.rs"));
            assert!(files.contains("src/windows.rs"));
            assert!(files.iter().all(|path| !path.contains('\\')));
        }

        #[test]
        fn half_life_is_180_days_and_support_uses_inverse_changeset_size() {
            let indexed = BTreeSet::from(["src/a.rs".to_string(), "src/b.rs".to_string()]);
            let latest = 2_000_000_000i64;
            let older = latest - 180 * SECONDS_PER_DAY;
            let text = format!(
                "{}1\t0\tsrc/a.rs\n1\t0\tsrc/b.rs\n{}1\t0\tsrc/a.rs\n1\t0\tsrc/b.rs\n",
                header(1, older, "Alice", "alice@example.com"),
                header(2, latest, "Alice", "alice@example.com")
            );
            let parsed = parse(&text, &indexed, &BTreeSet::new());
            let snapshot =
                build_snapshot(parsed.commits, 10, 365, &permissive_config(50)).expect("有快照");
            assert!((snapshot.file_revs[0] - 1.5).abs() < 0.000_01);
            assert_eq!(snapshot.pairs.len(), 1);
            let pair = &snapshot.pairs[0];
            assert!((pair.support - 0.75).abs() < 0.000_01);
            assert!((pair.weight - 0.5).abs() < 0.000_01);
            assert_eq!(pair.shared_commits, 2);
            assert_eq!(pair.sample_commit, hash(2)[..7]);
        }

        #[test]
        fn top_12_is_symmetric_bounded_and_deterministic() {
            let mut indexed = BTreeSet::from(["src/central.rs".to_string()]);
            for index in 0..13 {
                indexed.insert(format!("src/n{index:02}.rs"));
            }
            let mut text = String::new();
            for index in 0..13u32 {
                text.push_str(&header(
                    index + 1,
                    2_000_000_000 + i64::from(index),
                    "Alice",
                    "alice@example.com",
                ));
                text.push_str("1\t0\tsrc/central.rs\n");
                text.push_str(&format!("1\t0\tsrc/n{index:02}.rs\n"));
            }
            let parsed = parse(&text, &indexed, &BTreeSet::new());
            let first = build_snapshot(
                parsed.commits.clone(),
                indexed.len(),
                365,
                &permissive_config(50),
            )
            .expect("有快照");
            let second = build_snapshot(parsed.commits, indexed.len(), 365, &permissive_config(50))
                .expect("有快照");
            assert_eq!(first, second);
            assert_eq!(first.pairs.len(), 12);
            let central = first
                .files
                .iter()
                .position(|file| file == "src/central.rs")
                .expect("中心文件") as u32;
            assert_eq!(
                first
                    .pairs
                    .iter()
                    .filter(|pair| pair.a == central || pair.b == central)
                    .count(),
                12
            );
            assert!(first.pairs.iter().all(|pair| pair.a < pair.b));
        }

        #[test]
        fn fewer_than_50_multi_file_commits_emits_churn_but_no_pairs() {
            let indexed: BTreeSet<String> =
                (0..10).map(|index| format!("src/f{index}.rs")).collect();
            let make_text = |count: u32| {
                let mut text = String::new();
                for index in 0..count {
                    text.push_str(&header(
                        index + 1,
                        2_000_000_000,
                        "Alice",
                        "alice@example.com",
                    ));
                    text.push_str("1\t0\tsrc/f0.rs\n1\t0\tsrc/f1.rs\n");
                }
                text
            };
            let config = BuildConfig::for_repository(indexed.len());
            let at_49 = parse(&make_text(49), &indexed, &BTreeSet::new());
            let snapshot =
                build_snapshot(at_49.commits, indexed.len(), 365, &config).expect("有 churn 快照");
            assert_eq!(snapshot.valid_commits, 49);
            assert!(snapshot.pairs.is_empty());
            assert!(snapshot.churn_score.iter().any(|score| *score > 0.0));

            let at_50 = parse(&make_text(50), &indexed, &BTreeSet::new());
            let snapshot =
                build_snapshot(at_50.commits, indexed.len(), 365, &config).expect("有共变快照");
            assert_eq!(snapshot.valid_commits, 50);
            assert_eq!(snapshot.pairs.len(), 1);
        }

        #[test]
        fn civil_date_conversion_handles_leap_day_and_epoch() {
            assert_eq!(civil_from_days(0), "1970-01-01");
            assert_eq!(civil_from_days(11_016), "2000-02-29");
        }

        #[test]
        fn temporary_git_repository_snapshot_survives_graph_json() {
            let git_available = Command::new("git")
                .arg("--version")
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false);
            if !git_available {
                return;
            }
            let directory = tempfile::tempdir().expect("临时 Git 仓库");
            let root = directory.path();
            let git = |args: &[&str]| {
                let output = Command::new("git")
                    .arg("-C")
                    .arg(root)
                    .args(args)
                    .output()
                    .expect("执行 git");
                assert!(
                    output.status.success(),
                    "git {args:?}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            };
            git(&["init", "-q", "."]);
            git(&["config", "user.name", "Karta Test"]);
            git(&["config", "user.email", "karta@example.com"]);
            std::fs::create_dir_all(root.join("src")).expect("创建 src");
            for index in 0..10 {
                std::fs::write(
                    root.join(format!("src/f{index}.rs")),
                    format!("pub fn f{index}() {{}}\n"),
                )
                .expect("写源码");
            }
            git(&["add", "."]);
            git(&["commit", "-q", "-m", "initial"]);
            for round in 0..3 {
                for file in ["f0", "f1"] {
                    std::fs::write(
                        root.join(format!("src/{file}.rs")),
                        format!("pub fn {file}() {{ let _ = {round}; }}\n"),
                    )
                    .expect("更新共变文件");
                }
                git(&["add", "src/f0.rs", "src/f1.rs"]);
                git(&["commit", "-q", "-m", &format!("change {round}")]);
            }

            let options = crate::index::IndexOptions {
                collect_cochange: true,
                ..Default::default()
            };
            let registry = crate::extract::ExtractorRegistry::new();
            let result = crate::index::build_index_cached(
                root,
                &options,
                &registry,
                &crate::index::IndexCache::default(),
            )
            .expect("索引临时仓库");
            let snapshot = result.graph.cochange.as_ref().expect("已采集快照");
            assert!(snapshot.valid_commits >= 3);
            assert!(snapshot.files.iter().all(|path| !path.contains('\\')));
            assert!(snapshot.pairs.is_empty(), "小样本必须降级而不是强行产边");

            let graph_path = root.join(".karta/graph.json");
            crate::store::GraphFile::from_graph(&result.graph, &display_path(root))
                .save_atomic(&graph_path)
                .expect("保存 graph.json");
            let json = std::fs::read_to_string(&graph_path).expect("读取 graph.json");
            let decoded: crate::store::GraphFile =
                serde_json::from_str(&json).expect("纯 serde 反序列化 graph.json");
            assert!(decoded.cochange.is_some());
            let restored = decoded.to_graph().expect("恢复内存图");
            assert_eq!(restored.cochange, result.graph.cochange);
        }

        #[test]
        fn git_subdirectory_cochange_aligns_with_workspace_relative_paths() {
            let git_available = Command::new("git")
                .arg("--version")
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false);
            if !git_available {
                return;
            }
            let directory = tempfile::tempdir().expect("临时 Git 仓库");
            let root = directory.path();
            let app_root = root.join("packages/app");
            let git = |args: &[&str]| {
                let output = Command::new("git")
                    .arg("-C")
                    .arg(root)
                    .args(args)
                    .output()
                    .expect("执行 git");
                assert!(
                    output.status.success(),
                    "git {args:?}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            };
            git(&["init", "-q", "."]);
            git(&["config", "user.name", "Karta Test"]);
            git(&["config", "user.email", "karta@example.com"]);
            std::fs::create_dir_all(app_root.join("src")).expect("创建 packages/app/src");
            for round in 0..3 {
                for file in ["f0", "f1"] {
                    std::fs::write(
                        app_root.join(format!("src/{file}.rs")),
                        format!("pub fn {file}() {{ let _ = {round}; }}\n"),
                    )
                    .expect("写子目录源码");
                }
                git(&["add", "packages/app/src/f0.rs", "packages/app/src/f1.rs"]);
                git(&["commit", "-q", "-m", &format!("app change {round}")]);
            }

            let indexed = BTreeSet::from(["src/f0.rs".to_string(), "src/f1.rs".to_string()]);
            let mut warnings = Vec::new();
            let snapshot = collect_cochange(&app_root, &indexed, 365, &mut warnings)
                .expect("采集子目录共变")
                .expect("子目录应生成共变快照");
            assert!(snapshot.valid_commits >= 3);
            assert_eq!(
                snapshot.files,
                vec!["src/f0.rs".to_string(), "src/f1.rs".to_string()]
            );
        }
    }
}
