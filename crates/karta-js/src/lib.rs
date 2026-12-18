//! `karta-js`:JavaScript / TypeScript 的 tree-sitter 解析器(独立 provider crate)。
//!
//! 本文件包含:
//! - [`JsExtractor`] / [`TsExtractor`] —[`Extractor`] 的 JS 与 TS 实现;
//! - [`extractors`] —宿主注册用的两个解析器;
//! - 语法选择:`.tsx` 用 TSX grammar,其余 TS 用 TypeScript grammar。
//!
//! 解析纪律与 ID/作用域/消歧规则由 [`karta_index::FragmentBuilder`] 提供,
//! 本 crate 只负责 JS/TS 自己的 AST 判断与导入路径策略。
//!
//! 使用场景标注(`docs/phase1-deps-plan.md` Step 4):
//! - 纯类型方位标 `EdgeScope::TypeOnly`:`import type …`、`import { type Foo }`、
//!   `export type { … } from`、类型注解/字段类型、`implements` 与接口 `extends`;
//! - `*.test.*`/`*.spec.*`/`__tests__/` 文件里发出的引用一律标 `EdgeScope::Test`
//!   (优先级高于 `TypeOnly`);
//! - barrel 重导出(`export { X } from "./a"`、`export * from "./b"`)与普通导入一样
//!   产出文件级 `imports` 边,说明符按原文展开;`tsconfig.json` 路径别名与
//!   `package.json#exports` 由索引期的内存解析负责,单文件抽取不碰磁盘;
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

/// JavaScript(`.js`/`.jsx`/`.mjs`/`.cjs`)解析器。
#[derive(Debug, Default, Clone, Copy)]
pub struct JsExtractor;

impl JsExtractor {
    /// 新建解析器。
    pub fn new() -> Self {
        Self
    }
}

impl Extractor for JsExtractor {
    fn language(&self) -> Language {
        Language::JavaScript
    }

    fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment> {
        let tree = karta_treesitter::parse(
            tree_sitter_javascript::LANGUAGE.into(),
            file.path,
            file.source,
        )?;
        Ok(walk::extract(
            walk::Mode::JavaScript,
            file.path,
            file.source,
            &tree,
        ))
    }
}

/// TypeScript(`.ts`/`.tsx`)解析器。
#[derive(Debug, Default, Clone, Copy)]
pub struct TsExtractor;

impl TsExtractor {
    /// 新建解析器。
    pub fn new() -> Self {
        Self
    }
}

impl Extractor for TsExtractor {
    fn language(&self) -> Language {
        Language::TypeScript
    }

    fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment> {
        let grammar = if file.path.ends_with(".tsx") {
            tree_sitter_typescript::LANGUAGE_TSX.into()
        } else {
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
        };
        let tree = karta_treesitter::parse(grammar, file.path, file.source)?;
        Ok(walk::extract(
            walk::Mode::TypeScript,
            file.path,
            file.source,
            &tree,
        ))
    }
}

/// 宿主注册用:JS 与 TS 两个解析器。
pub fn extractors() -> Vec<Box<dyn Extractor>> {
    vec![Box::new(JsExtractor::new()), Box::new(TsExtractor::new())]
}

impl CfgExtractor for JsExtractor {
    fn language(&self) -> Language {
        Language::JavaScript
    }

    fn lower_business_cfg(
        &self,
        file: &SourceFile<'_>,
        targets: &[FnCfgTarget],
    ) -> Result<Vec<BusinessCfg>> {
        cfg::lower(file, targets, Language::JavaScript)
    }
}

impl CfgExtractor for TsExtractor {
    fn language(&self) -> Language {
        Language::TypeScript
    }

    fn lower_business_cfg(
        &self,
        file: &SourceFile<'_>,
        targets: &[FnCfgTarget],
    ) -> Result<Vec<BusinessCfg>> {
        cfg::lower(file, targets, Language::TypeScript)
    }
}

/// 宿主注册用:JS 与 TS 两个 CFG 降级器。
pub fn cfg_extractors() -> Vec<Box<dyn CfgExtractor>> {
    vec![Box::new(JsExtractor::new()), Box::new(TsExtractor::new())]
}
