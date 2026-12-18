//! Go 导入路径 → 包目录候选。
//!
//! Go 的 `import "example.com/mod/pkg/util"` 里,模块前缀(`example.com/mod`)只有读
//! `go.mod` 才知道,而解析器**不碰磁盘**:所以把路径的所有后缀都作为包目录候选交出去,
//! 由索引阶段按「工作区里真实存在的目录」筛选与去重。
//!
//! 候选一律以 `/` 结尾 —— [`karta_analysis::FragmentBuilder::push_file_import`] 原样拼接
//! `file:<target>`,由 `karta_analysis::index` 识别尾斜杠并归一化成 `dir:<path>` 包节点。

use karta_analysis::strip_quotes;

/// `import "example.com/mod/pkg/util"` → 包目录候选(按后缀,越长越精确)。
///
/// 引号由 [`strip_quotes`] 去掉;单段且不带域名视为标准库(`fmt`、`os`),本仓不可能有
/// 对应目录,直接返回空。
pub(crate) fn import_dirs(specifier: &str) -> Vec<String> {
    let specifier = strip_quotes(specifier);
    let segments: Vec<&str> = specifier
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.len() <= 1 && !segments.first().is_some_and(|first| first.contains('.')) {
        return Vec::new();
    }
    let mut dirs = Vec::with_capacity(segments.len());
    for start in 0..segments.len() {
        dirs.push(format!("{}/", segments[start..].join("/")));
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_segment_paths_are_stdlib() {
        assert!(import_dirs(r#""fmt""#).is_empty());
        assert!(import_dirs("").is_empty());
        // 单段但带域名(`gopkg.in`)仍可能是本仓目录前缀,不按标准库丢掉。
        assert_eq!(import_dirs(r#""gopkg.in""#), vec!["gopkg.in/".to_string()]);
    }

    #[test]
    fn multi_segment_paths_expand_from_longest_to_shortest() {
        assert_eq!(
            import_dirs(r#""os/exec""#),
            vec!["os/exec/".to_string(), "exec/".to_string()]
        );
    }
}
