//! 系统状态、符号检索、Git 差异、源码与静态资源。

use std::fs;
use std::path::Path;
use std::process::Command;

use karta_analysis::{SymbolQuery, search, symbol_tree};
use karta_index::{IndexStatus, detect_stale, display_path};
use karta_model::NodeKind;
use serde_json::{Value, json};

use crate::bridge::{ApiError, ApiResponse, Bridge, VizSnapshot};

use super::params::{Query, percent_decode, safe_relative};

/// 单次 `/api/source` 请求最多返回的行数。
const MAX_SOURCE_WINDOW_LINES: usize = 2_000;

impl Bridge {
    pub(super) fn get_status(&self, snapshot: &VizSnapshot) -> Result<ApiResponse, ApiError> {
        let mut status = IndexStatus::from_parts(&snapshot.graph, Some(&snapshot.manifest));
        status.root = display_path(&snapshot.root);
        status.stale = detect_stale(
            &snapshot.root,
            &karta_index::IndexOptions::default(),
            &snapshot.manifest,
        )
        .ok();
        // 热重载状态必须诚实:失败时仍服务上一代,但 state/error 明确写出来。
        let mut body = serde_json::to_value(&status)
            .map_err(|error| ApiError::new(500, format!("状态序列化失败: {error}")))?;
        if let Some(object) = body.as_object_mut() {
            object.insert("hot_reload".into(), self.hot_reload_status(snapshot));
        }
        Ok(ApiResponse::json(200, body))
    }

    pub(super) fn get_search(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
        let kind = query
            .get("kind")
            .filter(|kind| !kind.is_empty())
            .map(NodeKind::from_token);
        if kind == Some(NodeKind::Unknown) {
            return Err(ApiError::new(400, "未知节点 kind"));
        }
        let hits = search(
            &snapshot.graph,
            &SymbolQuery {
                text: query.required("q")?.to_string(),
                kind,
                limit: query.usize("limit", 20)?.clamp(1, 100),
            },
        );
        Ok(ApiResponse::json(200, json!({"hits": hits})))
    }

    pub(super) fn get_symbol_tree(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
        Ok(ApiResponse::json(
            200,
            symbol_tree(&snapshot.graph, query.get("path")),
        ))
    }

    pub(super) fn get_git_diff(&self, query: &Query) -> Result<ApiResponse, ApiError> {
        Ok(ApiResponse::json(200, self.git_diff(query)?))
    }

    /// `/api/status` 的 `hot_reload` 段:哪一代、是否保持静态、最近一次换代失败原因。
    ///
    /// 热重载失败时服务继续读上一代(可读),但这里必须 `state: "error"` 并给出原因,
    /// 不让用户把旧图当成磁盘现状。失败状态只在与**本响应这一代**同代时报告:
    /// `generation`、图数据与 `hot_reload` 全部来自同一份 [`VizSnapshot`](crate::bridge::VizSnapshot),
    /// 不会出现「旧代的错误 + 新代的代号」这种跨锁撕裂。
    pub(super) fn hot_reload_status(&self, snapshot: &VizSnapshot) -> Value {
        let failure = self
            .reload_failure()
            .filter(|failure| failure.generation == snapshot.generation);
        let state = if failure.is_some() {
            "error"
        } else if self.graph_path.is_some() {
            "ready"
        } else {
            "static"
        };
        json!({
            "enabled": self.graph_path.is_some(),
            "generation": snapshot.generation,
            "state": state,
            "graph_path": self.graph_path.as_deref().map(display_path),
            "manifest_present": snapshot.manifest_present,
            "pair_uncommitted": snapshot.pair_uncommitted,
            "manifest_warning": snapshot.manifest_warning,
            "flow_snapshots": snapshot.flow_snapshot_count(),
            "flow_snapshot_error": snapshot.flow_snapshot_error,
            "error": failure.as_ref().map(|failure| failure.message.clone()),
            "error_age_ms": failure.as_ref().map(|failure| failure.age_ms),
        })
    }

    pub(super) fn get_source(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
        let file = query.required("file")?.replace('\\', "/");
        let relative = safe_relative(&file)?;
        let candidate = snapshot.root.join(&relative);
        let canonical = fs::canonicalize(&candidate).map_err(|error| {
            let status = if error.kind() == std::io::ErrorKind::NotFound {
                404
            } else {
                400
            };
            ApiError::new(status, format!("源码路径无效: {error}"))
        })?;
        if !canonical.starts_with(&self.root) || !canonical.is_file() {
            return Err(ApiError::new(403, "源码路径逃逸工作区或不是文件"));
        }
        let bytes = fs::read(&canonical)
            .map_err(|error| ApiError::new(400, format!("源码读取失败: {error}")))?;
        let text = String::from_utf8_lossy(&bytes);
        let all_lines: Vec<&str> = text.lines().collect();
        let start = query.usize("start", 1)?.max(1);
        let default_end = start.saturating_add(MAX_SOURCE_WINDOW_LINES - 1);
        let requested_end = query.usize("end", default_end)?;
        if requested_end < start {
            return Err(ApiError::new(400, "end 不能小于 start"));
        }
        let end = requested_end.min(default_end);
        let first_index = start.saturating_sub(1).min(all_lines.len());
        let end_index = end.min(all_lines.len()).max(first_index);
        let lines: Vec<Value> = all_lines[first_index..end_index]
            .iter()
            .enumerate()
            .map(|(index, text)| json!({"number": first_index + index + 1, "text": text}))
            .collect();
        let actual_end = if lines.is_empty() {
            first_index
        } else {
            first_index + lines.len()
        };
        let joined = all_lines[first_index..end_index].join("\n");
        Ok(ApiResponse::json(
            200,
            json!({
                "file": relative.to_string_lossy().replace('\\', "/"),
                "start": start,
                "end": actual_end,
                "total_lines": all_lines.len(),
                "truncated": actual_end < all_lines.len(),
                "lines": lines,
                "text": joined,
            }),
        ))
    }

    fn git_diff(&self, query: &Query) -> Result<Value, ApiError> {
        let baseline = query.get("baseline").map_or("unstaged", str::trim);
        let range = match baseline {
            "" | "unstaged" => None,
            "head" => Some("HEAD".to_string()),
            "range" => {
                let base = query.required("base")?;
                let head = query.required("head")?;
                if !safe_git_revision(base) || !safe_git_revision(head) {
                    return Err(ApiError::new(400, "base/head 不是合法的 git 修订版本"));
                }
                Some(format!("{base}..{head}"))
            }
            _ => {
                return Err(ApiError::new(
                    400,
                    "baseline 必须是 unstaged / head / range",
                ));
            }
        };
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(display_path(&self.root))
            .args(["diff", "--name-only", "-z"]);
        if let Some(spec) = range.as_deref() {
            command.arg(spec);
        }
        let output = command.output();
        let Ok(output) = output else {
            return Ok(json!({"files": [], "available": false}));
        };
        if !output.status.success() {
            return Ok(json!({"files": [], "available": false}));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut files: Vec<String> = text
            .split('\0')
            .filter(|file| !file.is_empty())
            .map(|file| file.replace('\\', "/"))
            .collect();
        files.sort();
        files.dedup();
        Ok(json!({"files": files, "available": true}))
    }

    pub(super) fn static_resource(&self, target: &str) -> Result<ApiResponse, ApiError> {
        let Some(root) = &self.static_dir else {
            return Ok(ApiResponse::bytes(
                200,
                "text/html; charset=utf-8".into(),
                br#"<!doctype html><meta charset="utf-8"><title>karta</title><main><h1>karta Bridge</h1><p>API ready. Build web/ or pass --dev-ui.</p></main>"#.to_vec(),
            ));
        };
        let raw_path = target.split_once('?').map_or(target, |(path, _)| path);
        let decoded = percent_decode(raw_path)?;
        let trimmed = decoded.trim_start_matches('/');
        let requested = if trimmed.is_empty() {
            "index.html"
        } else {
            trimmed
        };
        let relative = safe_relative(requested)?;
        let mut path = root.join(&relative);
        if !path.is_file() && path.extension().is_none() {
            path = root.join("index.html");
        }
        let canonical =
            fs::canonicalize(&path).map_err(|_| ApiError::new(404, "静态资源不存在"))?;
        if !canonical.starts_with(root) || !canonical.is_file() {
            return Err(ApiError::new(403, "静态资源路径逃逸"));
        }
        let body = fs::read(&canonical)
            .map_err(|error| ApiError::new(500, format!("静态资源读取失败: {error}")))?;
        Ok(ApiResponse::bytes(200, mime(&canonical).to_string(), body))
    }
}

/// git 修订版本白名单（作为独立 argv 传入 `git diff`，绝不经过 shell）：
/// 允许分支/标签/SHA/`HEAD~3`/`@{...}`，拒绝选项注入、空格与范围拼接符 `..`。
pub(super) fn safe_git_revision(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && !value.starts_with('-')
        && !value.contains("..")
        && value.chars().all(|ch| {
            ch.is_ascii_alphanumeric()
                || matches!(
                    ch,
                    '/' | '_' | '-' | '.' | '~' | '^' | '@' | '{' | '}' | '+'
                )
        })
}

fn mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
    {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "wasm" => "application/wasm",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}
