//! Python 的导入路径 → 候选文件(纯字符串运算,不碰 I/O)。
//!
//! 本文件只保留 Python 自己的那条映射:[`dotted_candidates`]。
//! `dir_of` / `strip_quotes` 这类通用纯函数直接用 [`karta_analysis`] 的公共版本,
//! 不再本地复制一份。
//!
//! 候选不存在时由索引统一丢弃,所以这里可以宽容地多给几个
//! (`a/b.py`、`a/b/__init__.py`)。
//!
//! 事实口径:
//! - 绝对导入从工作区根算;相对导入(`.`/`..`/`...`)从引用方文件所在目录逐级向上,
//!   越过工作区根的相对导入是非法 Python,**不给任何候选**(否则会凭空连到根上的同名模块);
//! - `from a.b import C` 既给模块候选(`a/b.py`、`a/b/__init__.py`),也给叶子候选
//!   (`a/b/C.py`);`__init__.py` 因此始终是被导入包的门面文件 —— 它里面的
//!   `from .core import Thing` 会落成 `file:pkg/__init__.py --imports--> file:pkg/core.py`,
//!   这就是「重导出事实」,跨文件的再导出传播由链接阶段(`link.rs`)完成。

use karta_analysis::dir_of;

/// Python 点分模块 → 候选文件。
///
/// `relative_dots` 是 `from .` 里点的个数(0 = 绝对导入):每个点向上退一级目录。
/// `a.b` 会展开成 `a/b.py` 与 `a/b/__init__.py`。
///
/// - 绝对导入从工作区根算;
/// - 相对导入从引用方文件所在目录算,再看 `..` 逐级退;越过工作区根时返回空;
/// - `from . import a`:模块自己是包,候选补上包的 `__init__.py`。
pub(crate) fn dotted_candidates(caller: &str, module: &str, relative_dots: usize) -> Vec<String> {
    let module = module.trim();
    let mut base = if relative_dots == 0 {
        String::new()
    } else {
        dir_of(caller).to_string()
    };
    for _ in 0..relative_dots.saturating_sub(1) {
        // 已经到工作区根还要再退一级:`from ... import x` 这类非法相对导入,不猜。
        if base.is_empty() {
            return Vec::new();
        }
        base = dir_of(&base).to_string();
    }
    let mut path = base.clone();
    if !module.is_empty() {
        for segment in module.split('.').filter(|segment| !segment.is_empty()) {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(segment);
        }
    }
    let mut candidates = if path.is_empty() {
        Vec::new()
    } else {
        vec![format!("{path}.py"), format!("{path}/__init__.py")]
    };
    // `from . import a`:模块自己是包,叶子在下面。
    if module.is_empty() && !base.is_empty() {
        candidates.push(format!("{base}/__init__.py"));
    }
    candidates.sort();
    candidates.dedup();
    candidates.retain(|candidate| !candidate.is_empty() && candidate != caller);
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_imports_walk_up_from_the_caller_directory() {
        assert_eq!(
            dotted_candidates("pkg/sub/app.py", "util", 1),
            vec![
                "pkg/sub/util.py".to_string(),
                "pkg/sub/util/__init__.py".to_string()
            ]
        );
        assert_eq!(
            dotted_candidates("pkg/sub/app.py", "", 2),
            vec!["pkg.py".to_string(), "pkg/__init__.py".to_string()],
            "`from .. import x` 的模块部分指向上一级包"
        );
        assert_eq!(
            dotted_candidates("pkg/sub/app.py", "core", 2),
            vec![
                "pkg/core.py".to_string(),
                "pkg/core/__init__.py".to_string()
            ]
        );
        assert!(
            dotted_candidates("pkg/sub/app.py", "x", 4).is_empty(),
            "越过工作区根的相对导入必须为空,否则会连到根上的同名模块"
        );
        assert!(
            dotted_candidates("app.py", "x", 2).is_empty(),
            "根文件没有上级包"
        );
    }
}
