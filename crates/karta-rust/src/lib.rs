//! `karta-rust`:Rust 语言的 tree-sitter 解析器(provider crate)。
//!
//! 本文件包含:
//! - [`RustExtractor`] —[`Extractor`] 的 Rust 实现,同时实现 [`CfgExtractor`];
//! - 解析器生命周期(按文件创建,不持有全局可变状态);
//! - 模块声明:`walk`(AST 遍历)、`paths`(模块文件候选)、`cfg`(按需业务 CFG 降级)、`tests`。
//!
//! 位置:`karta-index` 只定义 [`Extractor`] 接口,不绑定任何语法;本 crate 是
//! "parser provider" 层,依赖 `karta-analysis`/`karta-index`/`karta-model` 与 tree-sitter,由宿主(CLI/MCP)在启动时注册进
//! [`karta_index::ExtractorRegistry`]。
//!
//! 抽取范围(v1,见 `docs/design.md` §6.2):
//! - 节点:`fn`/方法、`struct`/`enum`/`trait`/`type`/`const`/`static`/`macro_rules!`、内联 `mod`;
//! - `EXTRACTED` 边:`contains`、同文件 `calls`、同文件类型 `references`、`implements`、`inherits`、
//!   文件级 `imports`;
//! - 使用场景:`#[cfg(test)]` / `#[test]` 作用域内发出的引用边与未解析引用标
//!   [`karta_model::EdgeScope::Test`](`docs/phase1-deps-plan.md` Step 4);
//!   测试路径文件(`tests/`、`*_test.rs`)仍由核心 `hide_tests` 的路径启发式兜底;
//! - 跨文件目标只记名字([`karta_index::UnresolvedRef`]),由图合并后的链接阶段
//!   落成 `INFERRED` 边;多义一律丢弃。
//!
//! 不做:宏展开、trait 动态派发、泛型实例化、`#[cfg]` 求值(只判 `test` 是否被必然要求)、
//! 跨 crate re-export 链。

#![forbid(unsafe_code)]

mod cfg;
mod paths;
mod walk;

#[cfg(test)]
mod tests;

use karta_analysis::{BusinessCfg, CfgExtractor, FnCfgTarget};
use karta_index::{Extractor, FileFragment, SourceFile};
use karta_model::{KartaError, Language, Result};
use tree_sitter::Parser;

/// Rust 解析器。
///
/// 无状态:每个文件新建一个 tree-sitter `Parser`,不缓存、不并发共享语法树。
#[derive(Debug, Default, Clone, Copy)]
pub struct RustExtractor;

impl RustExtractor {
    /// 新建解析器。
    pub fn new() -> Self {
        Self
    }
}

impl Extractor for RustExtractor {
    fn language(&self) -> Language {
        Language::Rust
    }

    fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .map_err(|error| KartaError::Unsupported(format!("Rust 语法加载失败: {error:?}")))?;
        let Some(tree) = parser.parse(file.source, None) else {
            return Err(KartaError::Unsupported(format!(
                "{}: tree-sitter 无法解析(源码为空或超出限制)",
                file.path
            )));
        };
        Ok(walk::extract(file.path, file.source, &tree))
    }
}

impl CfgExtractor for RustExtractor {
    fn language(&self) -> Language {
        Language::Rust
    }

    fn lower_business_cfg(
        &self,
        file: &SourceFile<'_>,
        targets: &[FnCfgTarget],
    ) -> Result<Vec<BusinessCfg>> {
        cfg::lower(file, targets)
    }
}
