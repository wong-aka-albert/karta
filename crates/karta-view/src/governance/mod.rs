//! 规则配置、反射校验、基线棘轮与 SARIF 输出。
//!
//! 子模块直接依赖 `arch_spec` / `paths` 等叶子模块；门面仅做声明与重导出。

mod arch_baseline;
mod arch_sarif;
#[cfg(feature = "fs")]
pub(crate) mod arch_toml;
mod reflexion;

pub use crate::domain::shared::arch_spec::{
    ALLOWLIST_VIOLATION_REASON, ARCH_SPEC_FILE, ARCH_SPEC_VERSION, AbsentRule, AllowedDepSpec,
    ApiSurfaceCheck, ArchDomain, ArchDomainKind, ArchMode, ArchModule, ArchRule, ArchSpec,
    DEFAULT_MODULE_FILES, DEFAULT_REFLEXION_LIMIT, DEFAULT_UNMAPPED_LIMIT, DiscoveryConfig,
    DomainAnchors, DomainTree, ReflexionEdge, ReflexionEdgeStates, ReflexionEvaluation,
    ReflexionModule, ReflexionOptions, ReflexionState, ReflexionSummary, ReflexionView,
    UnmappedFile, evaluate_reflexion, glob_match, reflexion_view, relation_token,
};
pub use arch_baseline::{
    ARCH_BASELINE_FILE, ARCH_BASELINE_SCHEMA, ArchBaseline, BaselineDiff, BaselineEntry,
    compare_baseline,
};
#[cfg(feature = "fs")]
pub use arch_baseline::{load_arch_baseline, save_arch_baseline_atomic};
pub use arch_sarif::{
    RULE_ALLOWLIST, RULE_BASELINE, RULE_FORBID, reflexion_to_sarif, stable_fingerprint,
};
#[cfg(feature = "fs")]
pub use arch_toml::{
    ApplyArchResult, ArchDiffPreview, apply_arch_patch_atomic, find_arch_spec, load_arch_spec,
    parse_arch_spec, preview_arch_patch, sha256_hex,
};
pub use reflexion::{
    ArchInitOptions, ProposedCheckRequest, ProposedCheckResult, ProposedVerdict, arch_init_draft,
    check_proposed_dependency,
};
