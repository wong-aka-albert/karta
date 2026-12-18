//! 请求管道静态还原:五栈中间件、DI 绑定、异常映射与前端拦截器。
//!
//! 本文件是纯分派门面:只声明五个语言扫描子模块与共享原语模块,并把 `scan` 按语言
//! 分派给对应实现;共享类型与辅助函数集中在 `common` 子模块,避免子模块反向依赖
//! `mod.rs` 形成模块环。
//!
//! 纪律:
//! - 只读源码文本与既有节点的 `label`/`line`/`end_line`,不执行代码、不引入依赖、
//!   不猜测动态值;读不全就跳过(宁漏不猜);
//! - 所有列表由 [`karta_model::FlowFileFacts::normalize`] 统一排序去重;
//! - 生产路径不 `unwrap`/`expect`,扫描对畸形源码保守返回。

mod axum;
mod common;
mod fastapi;
mod gin;
mod spring;
mod ts_client;

#[cfg(test)]
mod tests;

use karta_index::{FileFragment, SourceFile};
use karta_model::{FlowFileFacts, Language};

/// 扫描一个源码文件里的请求管道事实。
///
/// `file.source` 是已按语言遮蔽过多行字符串/块注释的文本,`existing` 是主语言 AST
/// 已产出的分片(只用于按行定位所属函数/方法)。
pub(crate) fn scan(file: &SourceFile<'_>, existing: &FileFragment) -> FlowFileFacts {
    let mut facts = FlowFileFacts::default();
    match file.language {
        Language::Rust => axum::scan(file, existing, &mut facts),
        Language::Go => gin::scan(file, existing, &mut facts),
        Language::Java => spring::scan(file, existing, &mut facts),
        Language::Python => fastapi::scan(file, existing, &mut facts),
        Language::TypeScript | Language::JavaScript => ts_client::scan(file, existing, &mut facts),
        _ => {}
    }
    facts.normalize();
    facts
}
