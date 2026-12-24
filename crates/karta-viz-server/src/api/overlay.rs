//! 审计与影响面 Overlay。

use karta_view::{audit_overlay, impact_overlay};
use serde_json::Value;

use crate::bridge::{ApiError, ApiResponse, Bridge, VizSnapshot};

impl Bridge {
    pub(super) fn get_overlay_audit(
        &self,
        snapshot: &VizSnapshot,
    ) -> Result<ApiResponse, ApiError> {
        Ok(ApiResponse::json(
            200,
            audit_overlay(&snapshot.graph, &snapshot.graph_file, &snapshot.manifest),
        ))
    }

    pub(super) fn post_overlay_impact(
        &self,
        snapshot: &VizSnapshot,
        body: &str,
    ) -> Result<ApiResponse, ApiError> {
        let value: Value = serde_json::from_str(body)
            .map_err(|error| ApiError::new(400, format!("JSON 无效: {error}")))?;
        let values = value
            .get("targets")
            .and_then(Value::as_array)
            .ok_or_else(|| ApiError::new(400, "缺少 targets 字符串数组"))?;
        let mut targets = Vec::new();
        for value in values {
            let target = value
                .as_str()
                .ok_or_else(|| ApiError::new(400, "targets 必须是字符串数组"))?;
            match self.resolve(snapshot, target) {
                Ok(target) => targets.push(target),
                // git diff 常含未纳入索引的文件；这些文件没有图内波及面。
                Err(_) if target.starts_with("file:") => continue,
                Err(error) => return Err(error),
            }
        }
        let depth = value
            .get("depth")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(3);
        let limit = value
            .get("limit")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(50);
        Ok(ApiResponse::json(
            200,
            impact_overlay(&snapshot.graph, &targets, depth, limit),
        ))
    }
}
