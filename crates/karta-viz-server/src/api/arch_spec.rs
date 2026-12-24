//! 架构配置读写与草案生成。

use std::fs;
use std::path::PathBuf;

use karta_model::KartaError;
use karta_view::{
    ARCH_SPEC_FILE, ArchInitOptions, ArchSpec, DomainAssignment, apply_arch_patch_atomic,
    arch_init_draft, human_patch, parse_arch_spec, preview_arch_patch, sha256_hex,
};
use serde::Deserialize;
use serde_json::json;

use crate::bridge::{ApiError, ApiResponse, Bridge, VizSnapshot};

use super::params::{Query, safe_relative};

impl Bridge {
    pub(super) fn get_arch_spec(&self) -> Result<ApiResponse, ApiError> {
        let path = self.root.join(ARCH_SPEC_FILE);
        let (text, spec, sha256) = match fs::read_to_string(&path) {
            Ok(text) => {
                let spec = parse_arch_spec(&text)
                    .map_err(|error| ApiError::new(400, error.to_string()))?;
                let sha256 = sha256_hex(text.as_bytes());
                (text, spec, sha256)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // 零配置仓库也能从审计队列预览/创建首份 v2 文件。
                (String::new(), ArchSpec::default(), "new".to_string())
            }
            Err(error) => {
                return Err(ApiError::new(
                    500,
                    format!("读取 {ARCH_SPEC_FILE} 失败: {error}"),
                ));
            }
        };
        self.store_spec(&sha256, spec.clone())?;
        Ok(ApiResponse::json(
            200,
            json!({
                "toml": text,
                "spec": spec,
                "sha256": sha256,
                "writable": self.allow_write,
            }),
        ))
    }

    pub(super) fn post_arch_spec_preview_diff(&self, body: &str) -> Result<ApiResponse, ApiError> {
        let assignments = parse_assignments(body)?;
        let patch = human_patch(&assignments);
        let path = self.root.join(ARCH_SPEC_FILE);
        let current = match fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(ApiError::new(500, error.to_string())),
        };
        let preview = preview_arch_patch(current.as_deref(), &patch)
            .map_err(|error| ApiError::new(400, error.to_string()))?;
        Ok(ApiResponse::json(200, preview))
    }

    pub(super) fn put_arch_spec(
        &self,
        body: &str,
        if_match: Option<&str>,
    ) -> Result<ApiResponse, ApiError> {
        if !self.allow_write {
            return Err(ApiError::new(
                403,
                "Bridge 默认只读；请用 `karta viz --allow-write` 显式启动后再写回",
            ));
        }
        let expected = if_match
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| ApiError::new(428, "缺少 If-Match SHA-256 请求头"))?;
        let assignments = parse_assignments(body)?;
        let patch = human_patch(&assignments);
        let path = self.writable_arch_path()?;
        // 整个「读盘 → If-Match 校验 → 原子替换 → 内存 spec 更新」在同一临界区里完成：
        // 同一份 If-Match 的并发写回只有一个能成功，其余必须拿到 412 而不是各写一遍。
        let _guard = self
            .arch_write
            .lock()
            .map_err(|_| ApiError::new(500, "架构配置写锁已中毒"))?;
        let result =
            apply_arch_patch_atomic(&path, expected, &patch).map_err(|error| match error {
                KartaError::PreconditionFailed(_) => ApiError::new(412, error.to_string()),
                KartaError::Config(_) => ApiError::new(400, error.to_string()),
                _ => ApiError::new(500, error.to_string()),
            })?;
        self.store_spec(&result.sha256, result.spec.clone())?;
        Ok(ApiResponse::json(200, result))
    }

    pub(super) fn get_arch_draft(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
        // 草案只读生成:不写磁盘,由用户复制或 `karta arch init` 落盘。
        let defaults = ArchInitOptions::default();
        let options = ArchInitOptions {
            hide_tests: query.flag_or("hide_tests", defaults.hide_tests),
            max_modules: query.usize("max_modules", defaults.max_modules)?,
            max_rules: query.usize("max_rules", defaults.max_rules)?,
        };
        let draft = arch_init_draft(&snapshot.graph, &options);
        Ok(ApiResponse::json(
            200,
            json!({
                "content": draft,
                "modules": draft.lines().filter(|line| line.starts_with("[domains.")).count(),
                "format": "toml",
            }),
        ))
    }

    /// 写回目标路径：固定 `<root>/karta.arch.toml`，父目录必须是规范根，文件本身不得是符号链接。
    fn writable_arch_path(&self) -> Result<PathBuf, ApiError> {
        let path = self.root.join(ARCH_SPEC_FILE);
        let root = fs::canonicalize(&self.root)
            .map_err(|error| ApiError::new(500, format!("工作区根不可用: {error}")))?;
        if root != self.root {
            return Err(ApiError::new(403, "工作区根已被替换为符号链接，拒绝写回"));
        }
        if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            return Err(ApiError::new(403, "拒绝通过符号链接写回 karta.arch.toml"));
        }
        Ok(path)
    }
}

#[derive(Deserialize)]
struct AssignmentsBody {
    assignments: Vec<DomainAssignment>,
}

fn parse_assignments(body: &str) -> Result<Vec<DomainAssignment>, ApiError> {
    let body: AssignmentsBody = serde_json::from_str(body)
        .map_err(|error| ApiError::new(400, format!("改派 JSON 无效: {error}")))?;
    if body.assignments.len() > 10_000 {
        return Err(ApiError::new(400, "单次最多提交 10000 条改派"));
    }
    for assignment in &body.assignments {
        safe_relative(&assignment.file)
            .map_err(|error| ApiError::new(400, format!("非法文件路径: {}", error.message)))?;
        if assignment.target.trim().is_empty() {
            return Err(ApiError::new(400, "改派 target 不能为空"));
        }
    }
    Ok(body.assignments)
}
