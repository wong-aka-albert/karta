//! `karta-artifacts`:非 AST 制品的契约与数据模型提取(Phase 2A/2B)。
//!
//! 本 crate 只做「源码/工程制品 → [`FileFragment`]」,不实现图遍历、查询或落盘:
//! 文件发现、增量缓存与链接在 `karta-index`,查询、审计与投影在 `karta-analysis`/`karta-view`。组装层宿主(`karta-cli`)通过
//! [`registry`] 拿到统一的 [`ArtifactRegistry`],传给
//! `build_index_cached_with_artifacts` 即可;`karta-mcp` 不直接依赖本 crate。
//!
//! 本文件包含:
//! - [`ContractExtractor`] —2A 契约提取器(`ArtifactExtractor` 实现);
//! - [`DataExtractor`] —2B 数据模型提取器(`.sql`/Prisma/Diesel/SQLAlchemy/嵌入式 SQL);
//! - [`registry`] —宿主装配的唯一注册入口(`contracts` + `data` + `events`);
//! - 模块声明:词法工具、HTTP 服务端/客户端、MCP、`.proto`、OpenAPI、SQL/ORM 与数据分派。
//!
//! 覆盖范围(保守,宁漏不猜):
//! - **独立制品**:`.proto`(`package`/`service`/`rpc`)与白名单 OpenAPI/Swagger JSON
//!   (`paths` + HTTP 方法键,`operationId`/`summary` 进 `signature`);
//! - **HTTP 服务端**:Rust Axum `.route`(+静态 `.nest` 前缀,动态前缀整组丢弃)、
//!   Actix 属性宏、显式 `(method, path) =>` 分支;JS/TS Express/Fastify `.get/.post`
//!   (+`app.use(prefix, router)`);Python FastAPI/Flask 装饰器(+`APIRouter(prefix=)`
//!   /`include_router(prefix=)`);Go Gin 方法路由(+`Group(prefix)`);Java Spring
//!   `@GetMapping`/`@RequestMapping`(+类级 `@RequestMapping` 前缀);注册与调用两侧
//!   共用按 HTTP method 分桶的**段前缀 Trie**([`contracts::route_trie`],实现放在
//!   `karta_index::route`):逐段匹配、重复 pattern 去重、同精度多义直接放弃,不做跨段
//!   substring/regex 猜测;同一实现也供核心链接阶段做**跨文件**参数路由汇合;
//! - **HTTP 客户端**:JS/TS `fetch`/`axios.*`/封装型 `this.request(...)`,Rust
//!   `reqwest::get`/`reqwest::Client`/`.send()` 链;
//! - **MCP 工具**:`tools/list` 注册名与分发器匹配臂的交集;
//! - **请求管道**(`pipeline`):Axum/Tower、Gin、Spring Boot、FastAPI 的中间件顺序、
//!   DI 绑定与全局异常映射,以及 TS/JS axios 实例拦截器与 fetch 状态提示;
//! - **数据模型**:`.sql` DDL/迁移(Generic/PostgreSQL/MySQL/SQLite 保守回退)、
//!   Diesel `table!`/`joinable!`、Prisma `model`/`@@map`/`@relation`、SQLAlchemy
//!   `__tablename__`/`ForeignKey`,以及 Rust/TS/JS/Python 源码里的嵌入式 SQL。
//!
//! 依赖纪律:本 crate 是**唯一**允许依赖 `sqlparser` 的地方;四个引擎 crate 与
//! `karta-viz-web` 的依赖树里不得出现本 crate 或 `sqlparser`。

#![forbid(unsafe_code)]

mod contracts;
mod data;
mod events;
pub mod manifests;
mod pipeline;
mod support;

#[cfg(test)]
mod tests;

use std::path::Path;

use karta_index::{
    ArtifactExtractor, ArtifactFileKind, ArtifactRegistry, ExtractorRegistry, FileFragment,
    IndexCache, IndexManifest, IndexOptions, IndexResult, SourceFile,
    build_index_cached_with_artifacts_and_manifests,
};
use karta_model::{Graph, KartaError, Result};

pub use data::data::DataExtractor;
pub use events::events::EventExtractor;
pub use manifests::module_resolver;

/// 2A 契约提取器。
///
/// 无状态、可 `Send + Sync`;注册名 `contracts` 参与增量缓存口径,改名会强制全量重建。
#[derive(Debug, Default, Clone, Copy)]
pub struct ContractExtractor;

impl ContractExtractor {
    /// 稳定注册名(进清单 `extractor` 字段)。
    pub const NAME: &'static str = "contracts";

    /// 新建提取器。
    pub fn new() -> Self {
        Self
    }
}

impl ArtifactExtractor for ContractExtractor {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    /// 复用核心白名单,但 2A 只认领 `.proto` 与 OpenAPI JSON。
    ///
    /// `.sql`/`.prisma` 留给 Phase 2B 的数据模型提取器:现在认领却产不出任何节点,
    /// 会让覆盖度谎报"已抽取"。
    fn detect_artifact(&self, path: &str) -> Option<ArtifactFileKind> {
        match ArtifactFileKind::from_path(path)? {
            ArtifactFileKind::Proto => Some(ArtifactFileKind::Proto),
            ArtifactFileKind::OpenApiJson => Some(ArtifactFileKind::OpenApiJson),
            ArtifactFileKind::Sql | ArtifactFileKind::Prisma | ArtifactFileKind::AsyncApiJson => {
                None
            }
        }
    }

    fn extract_artifact(&self, path: &str, source: &str) -> Result<FileFragment> {
        match ArtifactFileKind::from_path(path) {
            Some(ArtifactFileKind::Proto) => Ok(contracts::proto::extract(path, source)),
            Some(ArtifactFileKind::OpenApiJson) => contracts::openapi::extract(path, source),
            Some(
                ArtifactFileKind::Sql | ArtifactFileKind::Prisma | ArtifactFileKind::AsyncApiJson,
            ) => Err(KartaError::Unsupported(format!(
                "{path}: 契约提取器不处理 SQL/Prisma/AsyncAPI"
            ))),
            None => Err(KartaError::Unsupported(format!("{path}: 不是契约制品文件"))),
        }
    }

    fn enrich_source(
        &self,
        file: &SourceFile<'_>,
        existing: &FileFragment,
    ) -> Result<FileFragment> {
        // 先遮蔽多行字符串/块注释:测试夹具与文档里的示例路由不能变成真实端点。
        let masked = support::mask::mask(file.language, file.source);
        let masked_file = SourceFile {
            path: file.path,
            source: masked.as_ref(),
            language: file.language,
        };
        let mut builder = support::builder::Builder::new(file.path, &existing.nodes);
        contracts::routes::scan(&masked_file, &mut builder);
        contracts::clients::scan(&masked_file, &mut builder);
        contracts::mcp::scan(&masked_file, &mut builder);
        let mut fragment = builder.finish();
        // 请求管道/DI/异常/前端拦截器:只读文本与既有 AST 元数据,不执行被索引代码。
        // 与主语言提取器已产出的流程事实合并(排序与去重由 `FlowFileFacts::merge` 保证)。
        fragment
            .flow_facts
            .merge(pipeline::scan(&masked_file, existing));
        fragment
            .flow_facts
            .merge(data::state_effects::extract(file, existing));
        Ok(fragment)
    }
}

/// 宿主(`karta-cli`)装配的制品提取器集合(`contracts` + `data` + `events`)。
///
/// 宿主只应调用本函数,不要各自注册:注册名一旦分叉,增量缓存口径就会不一致。
/// `karta-mcp` 不依赖本 crate,只消费宿主装配并落盘后的图。
/// 注册集合(名字)进清单 `extractor` 字段,新增 `data`/`events` 会让旧缓存自然全量重建。
pub fn registry() -> ArtifactRegistry {
    let mut registry = ArtifactRegistry::new();
    registry.register(Box::new(ContractExtractor::new()));
    registry.register(Box::new(DataExtractor::new()));
    registry.register(Box::new(EventExtractor::new()));
    registry
}

/// 全量索引入口:语言解析器由宿主注入,制品提取器固定为 [`registry`]。
///
/// 这是"带契约/数据提取的索引"的唯一共享入口;宿主自己调 core 的
/// `build_index_with_artifacts` 时也必须传 [`registry`],否则契约与表读写边会缺失。
pub fn build_index(
    root: &Path,
    options: &IndexOptions,
    languages: &ExtractorRegistry,
) -> Result<(Graph, IndexManifest)> {
    let provider = manifests::StaticManifestProvider::new();
    build_index_cached_with_artifacts_and_manifests(
        root,
        options,
        languages,
        &registry(),
        Some(&provider),
        &IndexCache::default(),
    )
    .map(|result| (result.graph, result.manifest))
}

/// 增量索引入口(取消、缓存与增量口径由 core 保证),始终带上 [`registry`]。
pub fn build_index_cached(
    root: &Path,
    options: &IndexOptions,
    languages: &ExtractorRegistry,
    cache: &IndexCache,
) -> Result<IndexResult> {
    let provider = manifests::StaticManifestProvider::new();
    build_index_cached_with_artifacts_and_manifests(
        root,
        options,
        languages,
        &registry(),
        Some(&provider),
        cache,
    )
}
