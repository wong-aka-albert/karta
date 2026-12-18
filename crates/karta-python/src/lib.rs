//! `karta-python`:Python 的 tree-sitter 解析器(独立 provider crate)。
//!
//! 本文件包含:
//! - [`PythonExtractor`] —[`Extractor`] 的 Python 实现;
//! - 测试模块声明。
//!
//! 解析纪律与 ID/作用域/消歧规则由 [`karta_index::FragmentBuilder`] 提供,
//! 本 crate 只负责 Python 自己的 AST 判断与导入路径策略。
//!
//! 模块划分:
//! - `walk` —AST 遍历(类/函数条目、字段、调用 receiver 的 L1–L3 类型推导);
//! - `paths` —点分模块与相对导入 → 候选文件(纯字符串,零 I/O);
//! - `builtins` —内建类型/函数过滤表。
//!
//! 抽取范围:
//! - 节点:`class` → `Struct`、`def` → `Function`/`Method`、装饰器包装照常下钻;
//! - `EXTRACTED` 边:`contains`、同文件 `calls`、类体/`__init__` 注解字段的 `has_field`、
//!   参数与返回值的 `references`、文件级 `imports`;
//! - receiver 类型只从**单文件可判**的事实来:`self`/`cls`、参数与变量注解、
//!   `self.attr` 的类体注解/构造赋值、局部构造赋值 `svc = UserService()`;
//!   `Union[A, B]`、`A | B`、函数返回值与同名不同类型一律不猜;
//! - `__init__.py` 的重导出按文件级 `imports` 边记录,跨文件传播由链接阶段完成;
//! - `cfg` —按需业务 CFG 降级(`try/except/finally` 单副本、分支与回边)。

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

/// Python 解析器。
#[derive(Debug, Default, Clone, Copy)]
pub struct PythonExtractor;

impl PythonExtractor {
    /// 新建解析器。
    pub fn new() -> Self {
        Self
    }
}

impl Extractor for PythonExtractor {
    fn language(&self) -> Language {
        Language::Python
    }

    fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment> {
        let tree =
            karta_treesitter::parse(tree_sitter_python::LANGUAGE.into(), file.path, file.source)?;
        Ok(walk::extract(file.path, file.source, &tree))
    }
}

impl CfgExtractor for PythonExtractor {
    fn language(&self) -> Language {
        Language::Python
    }

    fn lower_business_cfg(
        &self,
        file: &SourceFile<'_>,
        targets: &[FnCfgTarget],
    ) -> Result<Vec<BusinessCfg>> {
        cfg::lower(file, targets)
    }
}
