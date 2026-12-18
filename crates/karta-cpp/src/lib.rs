//! `karta-cpp`:C/C++ 的 tree-sitter 解析器(独立 provider crate)。
//!
//! 本文件包含:
//! - [`CppExtractor`] —[`Extractor`] 的 C/C++ 实现;
//! - 模块装配:`walk`(AST 遍历)、`paths`(`#include` → 候选文件)、`builtins`(内建名表);
//! - 测试模块声明。
//!
//! 解析纪律与 ID/作用域/消歧规则由 [`karta_index::FragmentBuilder`] 提供,
//! 本 crate 只负责 C/C++ 自己的 AST 判断与导入路径策略。
//!
//! 抽取范围:
//! - 节点:函数(含 `void Foo::bar() {}`)、`class`/`struct`/`union`/`enum`、`typedef`/
//!   `using`、`namespace`、模板包装;
//! - `EXTRACTED` 边:`contains`、同文件 `calls`、字段的 `has_field`、参数/返回值的
//!   `references`、文件级 `imports`;
//! - `#include "x.h"`:路径归一(`./`、`../`)+ 引用方目录/逐级祖先/`include/` 约定 +
//!   头文件 ↔ 实现文件配对(`.h` → `.cpp`/`.cc`/`.cxx`/`.c` 等);
//! - `#include <x>`:只留**原始说明符**作为编译数据库可消费的事实,不做源码根猜测
//!   (`-I`/`-isystem` 表由索引装配阶段从 `compile_commands.json` 读入);
//! - `cfg` —按需业务 CFG 降级(分支/循环/`try`-`catch`,模板与宏安全落 opaque)。

#![forbid(unsafe_code)]

mod builtins;
mod cfg;
mod paths;
mod walk;

#[cfg(test)]
mod tests;

use karta_analysis::{BusinessCfg, CfgExtractor, FnCfgTarget};
use karta_index::{Extractor, FileFragment, SourceFile};
use karta_model::{Language, Result};

/// C/C++ 解析器。
#[derive(Debug, Default, Clone, Copy)]
pub struct CppExtractor;

impl CppExtractor {
    /// 新建解析器。
    pub fn new() -> Self {
        Self
    }
}

impl Extractor for CppExtractor {
    fn language(&self) -> Language {
        Language::Cpp
    }

    fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment> {
        let tree =
            karta_treesitter::parse(tree_sitter_cpp::LANGUAGE.into(), file.path, file.source)?;
        Ok(walk::extract(file.path, file.source, &tree))
    }
}

impl CfgExtractor for CppExtractor {
    fn language(&self) -> Language {
        Language::Cpp
    }

    fn lower_business_cfg(
        &self,
        file: &SourceFile<'_>,
        targets: &[FnCfgTarget],
    ) -> Result<Vec<BusinessCfg>> {
        cfg::lower(file, targets)
    }
}
