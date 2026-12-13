//! 错误类型:核心层只返回错误,不打印。
//!
//! 本文件包含:
//! - [`KartaError`] —I/O、JSON、图数据非法、未找到、索引失败等;
//! - [`Result`] —本 crate 的统一返回类型。

use std::path::PathBuf;

use thiserror::Error;

/// 本 crate 的统一返回类型。
pub type Result<T> = std::result::Result<T, KartaError>;

/// 核心层错误。
///
/// 约定:库代码不 `println!`/`eprintln!`;错误文本由 CLI/MCP 层决定怎么展示。
#[derive(Debug, Error)]
pub enum KartaError {
    /// 文件读写失败。
    #[error("I/O 失败: {0}")]
    Io(#[from] std::io::Error),

    /// JSON 序列化/反序列化失败。
    #[error("JSON 解析失败: {0}")]
    Json(#[from] serde_json::Error),

    /// 图数据不自洽(悬空边、字段缺失等)。
    #[error("图数据非法: {0}")]
    InvalidGraph(String),

    /// 不支持的格式、语言或版本。
    #[error("不支持: {0}")]
    Unsupported(String),

    /// 目标不存在(图文件、符号、目录等)。
    #[error("未找到: {0}")]
    NotFound(String),

    /// 索引构建失败(带路径上下文)。
    #[error("索引失败 {path}: {message}")]
    Index { path: PathBuf, message: String },

    /// 构建被取消(取消信号置位);调用方应保留旧图、不写盘。
    #[error("构建已取消")]
    Cancelled,

    /// 配置文件(`karta.arch.toml` 等)非法或读取失败。
    #[error("配置无效: {0}")]
    Config(String),

    /// If-Match 等并发前置条件失败；HTTP 宿主映射为 412。
    #[error("前置条件失败: {0}")]
    PreconditionFailed(String),
}
