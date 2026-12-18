//! 视图共享叶子原语：路径作用域、规范图、文件级依赖图与架构规则模型。
//!
//! 这些原语只依赖图模型/分析层与 serde，不依赖任何具体视图投影；各子域直接消费
//! 本目录，避免通过上层门面往返形成子域聚合环。

pub(crate) mod arch_spec;
pub(crate) mod file_graph;
pub(crate) mod graph_util;
pub(crate) mod paths;
