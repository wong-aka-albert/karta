//! `karta-go`:Go 的 tree-sitter 解析器(独立 provider crate)。
//!
//! 本文件包含:
//! - [`GoExtractor`] —[`Extractor`] 的 Go 实现;
//! - 测试模块声明。
//!
//! 模块划分:
//! - `walk` —Go 独有的 AST 遍历(包作用域、接收者、字段/嵌入类型、调用分派);
//! - `paths` —`import` 路径 → 包目录候选(按后缀展开);
//! - `builtins` —Go 预声明标识符/内建函数过滤表。
//!
//! 解析纪律与 ID/作用域/消歧规则由 [`karta_index::FragmentBuilder`] 提供,
//! 本 crate 只负责 Go 自己的 AST 判断与导入路径策略。
//!
//! 抽取范围:
//! - 节点:`func`/方法(接收者进 ID 作用域)、`type X struct` → `Struct`、
//!   `type X interface` → `Trait`、其余类型声明 → `TypeAlias`;
//! - `EXTRACTED` 边:`contains`、同文件 `calls`、结构体字段与嵌入类型的 `has_field`、
//!   参数/返回值的 `references`、文件级 `imports`(包目录);
//! - 跨文件目标只记名字([`karta_index::UnresolvedRef`]),由链接阶段落成 `INFERRED` 边;
//!   多义一律丢弃,receiver 类型不明的选择子直接丢;
//! - `*_test.go` 整文件的边与引用标 `EdgeScope::Test`,默认视图据此隔离测试依赖;
//! - 导入别名(`u "mod/pkg/util"`)与主版本目录(`/v2`)在文件内还原成包名,
//!   让限定路径与 `包名::类型::方法` 对得上(go.work `replace` 的全图链接由索引阶段做);
//! - `cfg` —按需业务 CFG 降级(err 折叠、`defer` LIFO、`switch`/`select` 扇出)。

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

/// Go 解析器。
#[derive(Debug, Default, Clone, Copy)]
pub struct GoExtractor;

impl GoExtractor {
    /// 新建解析器。
    pub fn new() -> Self {
        Self
    }
}

impl Extractor for GoExtractor {
    fn language(&self) -> Language {
        Language::Go
    }

    fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment> {
        let tree =
            karta_treesitter::parse(tree_sitter_go::LANGUAGE.into(), file.path, file.source)?;
        Ok(walk::extract(file.path, file.source, &tree))
    }
}

impl CfgExtractor for GoExtractor {
    fn language(&self) -> Language {
        Language::Go
    }

    fn lower_business_cfg(
        &self,
        file: &SourceFile<'_>,
        targets: &[FnCfgTarget],
    ) -> Result<Vec<BusinessCfg>> {
        cfg::lower(file, targets)
    }
}
