//! C/C++ 的导入路径策略:`#include` → 候选文件(纯字符串运算,零 I/O)。
//!
//! 本文件包含三件事:
//! - [`include_candidates`] —引号形式 `#include "x.h"` 的候选;
//! - [`include_fact`] —两种形式的**原始说明符事实**(`<x>` 与 `"x.h"` 都去外壳);
//! - 头文件 ↔ 实现文件配对表(`x.h` → `x.cpp`/`x.cc`/`x.c`/…),C++ 的调用通常写在
//!   头文件里、定义在实现文件里,少了这条候选就会把同名函数判成多义。
//!
//! `strip_quotes` / `dir_of` 复用 [`karta_analysis`](karta_analysis::strip_quotes) 的纪律层实现。
//!
//! 纪律:
//! - 候选不存在时由索引统一丢弃,所以这里可以宽容地多给几个;
//! - 引号形式先做路径归一(`./`、`../`),再按「引用方目录 → 逐级祖先 → `include/` 约定」
//!   给候选:`src/app/main.cpp` 里的 `#include "core/util.h"` 能找到 `src/core/util.h`;
//! - 引号形式的**原始说明符**同样交出去:候选只是相对路径兜底,只有
//!   `compile_commands.json` 的 `-iquote`/`-I` 表才知道真实搜索根(索引阶段补边);
//! - 尖括号形式**不展开源码根**:那要靠 `compile_commands.json` 的 `-I`/`-isystem` 表,
//!   单文件解析只保留原始说明符(索引阶段用它拼搜索路径),绝不按相对路径猜。

use karta_analysis::{dir_of, strip_quotes};

/// 头文件后缀 → 可能的实现文件后缀(C++ 的「调用→头文件→实现」常规路径)。
const IMPLEMENTATIONS: [(&str, &str); 12] = [
    (".h", ".cpp"),
    (".h", ".cc"),
    (".h", ".cxx"),
    (".h", ".c"),
    (".hpp", ".cpp"),
    (".hpp", ".cc"),
    (".hpp", ".cxx"),
    (".hpp", ".c"),
    (".hpp", ".ipp"),
    (".hpp", ".tcc"),
    (".hh", ".cpp"),
    (".hxx", ".cpp"),
];

/// C++ 的 `#include "x.h"` 候选(路径归一 + 同源根 + 头文件/实现文件配对)。
///
/// `#include <x>`(系统/第三方头)一律返回空:尖括号走 [`include_fact`],
/// 单文件视野里不做源码根猜测。
pub(crate) fn include_candidates(caller: &str, specifier: &str) -> Vec<String> {
    let specifier = strip_quotes(specifier);
    if specifier.is_empty() || specifier.starts_with('<') {
        return Vec::new();
    }
    // 以 `..` 开头的说明符已经指明「往上走」:`include/../x` 若参与归一就会凭空落到
    // 别处,所以 `include/` 约定只对普通相对路径生效。
    let explicit_parent = specifier.trim_start().starts_with("..");
    let mut bases: Vec<String> = Vec::new();
    // 原始说明符(工作区根相对):compile_commands.json 的 `-I` 表就是按它拼的。
    if let Some(raw) = normalize_include(specifier) {
        push_unique(&mut bases, raw);
    }
    // 引用方目录相对 + 逐级祖先(同源根):`src/app/main.cpp` → `src/app/…`、`src/…`。
    let mut prefix = dir_of(caller).to_string();
    while !prefix.is_empty() {
        if let Some(base) = join_include(&prefix, specifier) {
            push_unique(&mut bases, base);
        }
        // `include/` 约定:头文件常放在模块或仓库根的 include 目录下。
        if !explicit_parent
            && let Some(base) = join_include(&format!("{prefix}/include"), specifier)
        {
            push_unique(&mut bases, base);
        }
        prefix = dir_of(&prefix).to_string();
    }
    if !explicit_parent && let Some(base) = join_include("include", specifier) {
        push_unique(&mut bases, base);
    }

    let mut candidates = bases.clone();
    for base in &bases {
        for (header, implementation) in IMPLEMENTATIONS {
            if let Some(stem) = base.strip_suffix(header) {
                push_unique(&mut candidates, format!("{stem}{implementation}"));
            }
        }
    }
    candidates.retain(|candidate| candidate != caller);
    candidates.sort();
    candidates.dedup();
    candidates
}

/// include 的原始说明符事实:去掉 `<>` / `""` 外壳,**不做任何源码根展开**。
///
/// `-I`/`-isystem`/`-iquote` 搜索表来自 `compile_commands.json`,由索引装配阶段读入;
/// 单文件解析只保留原样,索引阶段据此拼出真实路径(工作区根恰好有同名文件时才会成边)。
/// 空说明符(`#include ""`、`#include <>`)返回 `None`:那只会是无效请求。
pub(crate) fn include_fact(specifier: &str) -> Option<String> {
    let specifier = strip_quotes(specifier)
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim();
    (!specifier.is_empty()).then(|| specifier.replace('\\', "/"))
}

/// include 路径归一:`./a.h` → `a.h`,`src/../core/a.h` → `core/a.h`。
///
/// 越过工作区根(`../a.h` 单独出现)返回 `None`:那不是工作区相对路径,任何候选都
/// 对不上真实文件,给出来只会制造误连。
fn normalize_include(path: &str) -> Option<String> {
    let normalized = path.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for segment in normalized.split('/') {
        match segment.trim() {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// `<prefix>/<specifier>` 的归一化结果。
fn join_include(prefix: &str, specifier: &str) -> Option<String> {
    normalize_include(&format!("{prefix}/{specifier}"))
}

/// 追加并保持首次出现顺序。
fn push_unique(out: &mut Vec<String>, candidate: String) {
    if !out.contains(&candidate) {
        out.push(candidate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_and_implementation_candidates() {
        // `utils.h` 只给一条基路径时,同名实现文件也要出现。
        let candidates = include_candidates("src/engine/core.cpp", "utils.h");
        for expected in [
            "utils.h",
            "utils.cpp",
            "utils.cc",
            "utils.cxx",
            "utils.c",
            "src/engine/utils.h",
            "src/engine/utils.cpp",
            "src/engine/utils.cc",
            "src/engine/utils.cxx",
            "src/engine/utils.c",
            "src/utils.h",
            "src/utils.cpp",
            "src/utils.cc",
            "src/utils.cxx",
            "src/utils.c",
            "include/utils.h",
            "include/utils.cpp",
            "src/engine/include/utils.h",
            "src/engine/include/utils.cpp",
            "src/include/utils.h",
            "src/include/utils.cpp",
        ] {
            assert!(
                candidates.contains(&expected.to_string()),
                "缺少候选 {expected}: {candidates:?}"
            );
        }
        assert!(
            !candidates.contains(&"src/engine/core.cpp".to_string()),
            "候选里不该出现引用方自己"
        );
    }

    #[test]
    fn include_paths_are_normalized_before_expanding() {
        let candidates = include_candidates("src/app/main.cpp", "../core/util.h");
        assert!(
            candidates.contains(&"src/core/util.h".to_string()),
            "`../core/util.h` 要归一成 `src/core/util.h`: {candidates:?}"
        );
        assert!(
            candidates.contains(&"src/core/util.cpp".to_string()),
            "头文件 → 实现文件配对要在归一化之后做: {candidates:?}"
        );
        assert!(
            !candidates.iter().any(|candidate| candidate.contains("..")),
            "候选里不该留下 `..`: {candidates:?}"
        );
        assert!(
            include_candidates("src/app/main.cpp", "../../../outside.h").is_empty(),
            "越过工作区根的 include 不给候选"
        );
        assert!(
            include_candidates("src/app/main.cpp", "./local.h")
                .contains(&"src/app/local.h".to_string())
        );
    }

    #[test]
    fn hpp_pairs_with_template_implementations() {
        let candidates = include_candidates("src/a.cpp", "core.hpp");
        for expected in [
            "core.hpp", "core.cpp", "core.cc", "core.c", "core.ipp", "core.tcc",
        ] {
            assert!(
                candidates.contains(&expected.to_string()),
                "缺少候选 {expected}: {candidates:?}"
            );
        }
    }

    #[test]
    fn includes_keep_raw_specifiers_and_empty_specifiers_are_skipped() {
        assert!(include_candidates("src/a.cpp", "<vector>").is_empty());
        assert!(include_candidates("src/a.cpp", "\"\"").is_empty());
        // 两种形式都留原始说明符,不做源码根展开。
        assert_eq!(include_fact("<vector>"), Some("vector".to_string()));
        assert_eq!(
            include_fact("<internal/core.h>"),
            Some("internal/core.h".to_string())
        );
        assert_eq!(include_fact("<>"), None);
        // 引号形式去掉引号后同样是原始说明符(`-iquote`/`-I` 表才知道真实搜索根)。
        assert_eq!(include_fact("\"util.h\""), Some("util.h".to_string()));
        assert_eq!(
            include_fact("\"../core\\util.h\""),
            Some("../core/util.h".to_string()),
            "反斜杠统一成 `/`,路径归一交给索引阶段"
        );
        assert_eq!(include_fact("\"\""), None, "空说明符不是有效请求");
        assert_eq!(include_fact(""), None);
        assert!(
            !include_candidates("util.h", "util.h").contains(&"util.h".to_string()),
            "候选里不该出现引用方自己"
        );
    }
}
