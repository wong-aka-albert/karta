//! JS/TS 导入说明符 → 候选文件(纯字符串运算,不碰 I/O)。
//!
//! 本文件包含:
//! - [`MODULE_EXTENSIONS`] —相对导入可以省略(或写错)的扩展名;
//! - [`INDEXES`] —目录索引文件名(`./x` 也可能是 `x/index.js`);
//! - [`relative_candidates`] —`./x`、`../y` 这类相对说明符展开成候选文件。
//!
//! 候选不存在时由索引统一丢弃,所以这里可以宽容地多给几个
//! (`x`、`x.js`、`x/index.js`)。

use karta_analysis::{dir_of, strip_quotes};

/// JS/TS 相对导入可以省略的扩展名。
pub(crate) const MODULE_EXTENSIONS: &[&str] = &["js", "jsx", "mjs", "cjs", "ts", "tsx", "d.ts"];

/// 目录索引文件:`./x` 也可能指 `x/index.js` 或 `x/mod.js`。
pub(crate) const INDEXES: &[&str] = &["index", "mod"];

/// 相对说明符 → 候选文件。
///
/// `./util` 在 `src/app/main.js` 里解析成 `src/app/util`,再按 `extensions` 与
/// `indexes` 展开。不以 `.` 开头的说明符(裸模块名)返回空——那是第三方包。
pub(crate) fn relative_candidates(
    caller: &str,
    specifier: &str,
    extensions: &[&str],
    indexes: &[&str],
) -> Vec<String> {
    let specifier = strip_quotes(specifier);
    if !(specifier.starts_with("./") || specifier.starts_with("../")) {
        return Vec::new();
    }
    let mut base = dir_of(caller).to_string();
    for segment in specifier.split('/') {
        match segment {
            "." => {}
            ".." => {
                base = dir_of(&base).to_string();
            }
            "" => {}
            other => {
                if !base.is_empty() {
                    base.push('/');
                }
                base.push_str(other);
            }
        }
    }
    let mut candidates = vec![base.clone()];
    for extension in extensions {
        candidates.push(format!("{base}.{extension}"));
    }
    // TypeScript ESM 习惯写 `./x.js` 指代 `x.ts`;两条都给,不存在的会被索引丢掉。
    for extension in ["js", "jsx", "mjs", "cjs"] {
        if let Some(stem) = base.strip_suffix(&format!(".{extension}")) {
            for replacement in ["ts", "tsx"] {
                candidates.push(format!("{stem}.{replacement}"));
            }
        }
    }
    for index in indexes {
        for extension in extensions {
            candidates.push(format!("{base}/{index}.{extension}"));
        }
    }
    candidates.sort();
    candidates.dedup();
    candidates.retain(|candidate| !candidate.is_empty() && candidate != caller);
    candidates
}
