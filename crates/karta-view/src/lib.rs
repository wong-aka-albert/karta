//! `karta-view`:只读图投影、物理架构反射与图导出。
//!
//! 根门面只声明六个子域模块并转出稳定 API；子域内部直接消费叶子模块与下层
//! [`karta_analysis`] / [`karta_index`] / [`karta_model`] 类型。关闭默认 `fs`
//! 特性时完全不引入 TOML/文件系统依赖，可在 WASM 中运行纯内存投影。

#![forbid(unsafe_code)]

pub mod arch;
pub mod boundaries;
pub mod domain;
pub mod export;
pub mod flow;
pub mod governance;

pub use karta_analysis::*;
pub use karta_model::filter::FilterOptions;
pub use karta_model::hierarchy::group_of;

pub use arch::*;
pub use boundaries::*;
pub use domain::*;
pub use export::{
    ExportDocument, ExportFormat, ExportRequest, ExportView, ExportViewOptions, ViewSnapshot,
    export, export_view,
};
pub use flow::*;
pub use governance::*;
