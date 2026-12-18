//! 清单与模块解析：工作区包清单静态解析、编译数据库与跨语言模块解析。
//!
//! 原 `manifests.rs` 的公开接口统一由本门面转出，保持 `karta_artifacts::manifests::*`
//! 既有路径不变；`module_resolver` 同时保留 crate 根历史别名。

#[allow(clippy::module_inception)]
pub(crate) mod manifests;
pub mod module_resolver;

pub use self::manifests::{
    CompilationUnit, CompileOptions, DEFAULT_MAX_MANIFEST_BYTES, PROVIDER_NAME,
    StaticManifestProvider, entry_candidates, is_manifest_path, manifest_language,
    parse_compile_commands, parse_compile_options, parse_manifests, refine_entry_files,
};
