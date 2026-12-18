//! `karta-java`:Java 的 tree-sitter 解析器(独立 provider crate)。
//!
//! 本文件包含:
//! - [`JavaExtractor`] —[`Extractor`] 的 Java 实现;
//! - 模块声明:`walk`(AST 遍历)、`paths`(导入候选)、`builtins`(JDK 名字过滤)、`tests`。
//!
//! 解析纪律与 ID/作用域/消歧规则由 [`karta_index::FragmentBuilder`] 提供,
//! 本 crate 只负责 Java 自己的 AST 判断与导入路径策略。
//!
//! 抽取范围:
//! - 节点:类/接口/枚举/记录/`@interface`、方法、构造与紧凑构造;
//! - `EXTRACTED` 边:`contains`、同文件 `calls`、字段与 record component 的 `has_field`、
//!   参数/返回类型/继承子句的 `references`/`inherits`/`implements`、文件级 `imports`;
//! - 导入候选按**同源根**推导(`src/main/java`、`src/test/java`、`src` 与多模块仓的
//!   模块前缀);`import static` 的目标是声明类文件,裸成员调用补「成员名 → 类型短名」;
//! - `src/test/**` 整文件的边与引用标 `EdgeScope::Test`;
//! - `cfg` —按需业务 CFG 降级(`try/catch/finally` 单副本、分支与回边)。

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

/// Java 解析器。
#[derive(Debug, Default, Clone, Copy)]
pub struct JavaExtractor;

impl JavaExtractor {
    /// 新建解析器。
    pub fn new() -> Self {
        Self
    }
}

impl Extractor for JavaExtractor {
    fn language(&self) -> Language {
        Language::Java
    }

    fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment> {
        let tree =
            karta_treesitter::parse(tree_sitter_java::LANGUAGE.into(), file.path, file.source)?;
        Ok(walk::extract(file.path, file.source, &tree))
    }
}

impl CfgExtractor for JavaExtractor {
    fn language(&self) -> Language {
        Language::Java
    }

    fn lower_business_cfg(
        &self,
        file: &SourceFile<'_>,
        targets: &[FnCfgTarget],
    ) -> Result<Vec<BusinessCfg>> {
        cfg::lower(file, targets)
    }
}
