//! 视图共享的路径作用域原语。
//!
//! 只做字符串归一化与目录边界判断，不依赖任何视图实现；`schema`、`arch`、`dsm` 等
//! 同层模块直接引用这里，避免经由门面重导出反向依赖 `mod.rs`。

/// 归一化目录作用域：修剪空白、`\` 转 `/`、去掉首尾 `/`；空串或 `"."` 视为无作用域。
pub(crate) fn normalize_scope(raw: Option<&str>) -> Option<String> {
    let raw = raw?.trim().replace('\\', "/");
    let trimmed = raw.trim_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// 文件是否落在指定目录作用域内；`scope == None` 时全部命中。
pub(crate) fn file_in_scope(file: &str, scope: Option<&str>) -> bool {
    match scope {
        None => true,
        Some(prefix) => {
            file == prefix
                || file
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
        }
    }
}

/// 文件相对于所属容器的逻辑路径(不含容器前缀)。
pub(crate) fn relative_in_group<'a>(group: &str, file: &'a str) -> &'a str {
    file.strip_prefix(group)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(file)
}
