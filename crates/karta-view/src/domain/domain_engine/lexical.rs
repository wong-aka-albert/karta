//! ZBR 分区加权词法通道:纯内存词元化、TF-IDF 稀疏余弦与域命名词元提炼。
//!
//! 本文件包含:
//! - [`LexicalAffinity`] —每文件稀疏余弦邻接矩阵与每文件词元权重;
//! - [`build_lexical_affinity`] —从内存 [`Graph`] 派生词法亲和;
//! - [`top_domain_terms`] —域内聚合 TF-IDF 最高的可读领域词元。
//!
//! 纪律:
//! - **零源码读盘**:语料只来自 `Graph` 里已有的路径、节点名、签名与规范中间节点 ID,
//!   Native 与 `wasm32` 结果一致,不触碰文件系统;
//! - **ZBR 分区加权**:同一词元在不同分区出现时权重累加,分区内部的重复只计一次,
//!   防止某个高频局部变量把整篇向量拉偏;
//! - **确定性**:词元一律用 `BTreeSet`/`BTreeMap` 收集,浮点累加顺序由字典序固定,
//!   打乱节点与边的插入顺序不改变任何输出;
//! - **纯计算**:不读盘、不建边、不改图,只返回稀疏矩阵与词元权重供融合、命名与审计;
//! - 生产路径不做任何 `unwrap`/`expect`:缺节点、空语料、零向量都按空结果降级。

use std::collections::{BTreeMap, BTreeSet};

use karta_model::graph::{Graph, Node, NodeKind, Relation};

use super::types::SparseMatrix;

/// 路径与文件名词元权重(ZBR 路径分区)。
const WEIGHT_PATH: f64 = 1.5;
/// `Struct`/`Enum`/`Trait` 名与跨端表/路由/事件词元权重(ZBR 业务资产分区)。
const WEIGHT_ASSET: f64 = 3.0;
/// 函数/方法名与签名标识符权重(ZBR 符号分区)。
const WEIGHT_SYMBOL: f64 = 2.0;
/// 模块名、字段类型与引用名等弱词元权重(ZBR 成员分区)。
const WEIGHT_MEMBER: f64 = 0.8;
/// 最近邻余弦阈值:低于该值只算共用的噪声词元,不建立词法亲和。
const COSINE_THRESHOLD: f64 = 0.25;
/// 每文件保留的最近邻上限。
const TOP_NEIGHBORS: usize = 8;
/// 局部间隙截断:相邻相似度跌幅超过该比例即在断崖处截断。
const GAP_RATIO: f64 = 0.5;
/// 规范表节点 ID 前缀。
const TABLE_ID_PREFIX: &str = "table:";
/// 规范端点节点 ID 前缀。
const ENDPOINT_ID_PREFIX: &str = "endpoint:";
/// 规范事件节点 ID 前缀。
const EVENT_ID_PREFIX: &str = "event:";

/// 一个文件的词法亲和结果。
#[derive(Debug, Clone, Default)]
pub(crate) struct LexicalAffinity {
    /// 行下标对应稳定文件字典;列只保留 `cos >= 0.25` 的最近邻。候选按余弦降序选出并施加
    /// Top-8 与局部间隙截断,最终按下标升序存入稀疏表(便于审计、比较与行归一化)。
    pub matrix: super::types::SparseMatrix,
    /// 每文件 L2 归一化后的 TF-IDF 词元权重,供域命名与审计;长度与文件字典一致。
    pub terms: Vec<BTreeMap<String, f64>>,
}

/// 构建词法通道:ZBR 分区加权 → 去技术分层停用词 → TF-IDF 归一化 → 倒排桶余弦 Top-8。
///
/// `files` 是稳定文件字典(工作区相对路径),矩阵行下标与它一一对应。语料只取 `graph`
/// 中已经存在的节点信息,不读任何源码。
pub(crate) fn build_lexical_affinity(graph: &Graph, files: &[String]) -> LexicalAffinity {
    let zones = collect_zones(graph, files);
    let raw: Vec<BTreeMap<String, f64>> = zones.iter().map(Zones::raw_weights).collect();
    // 逆文档频次只处理词元到文档数的映射,不参与图的任何结构判断。
    let frequencies = document_frequencies(&raw);
    let documents = raw.len();
    let terms: Vec<BTreeMap<String, f64>> = raw
        .iter()
        .map(|weights| tfidf_vector(weights, &frequencies, documents))
        .collect();
    let matrix = cosine_neighbors(&terms);
    LexicalAffinity { matrix, terms }
}

/// 域内聚合 TF-IDF 最高的可读领域词元,供无显式规则的新域命名与审计。
///
/// 聚合分数 = 成员文件权重之和 × 该词元在成员内的覆盖率,既奖励强词元又奖励跨文件复现;
/// 平局按词元字典序裁决。越界的成员下标被忽略,`limit = 0` 返回空。
pub(crate) fn top_domain_terms(
    terms: &[BTreeMap<String, f64>],
    members: &[usize],
    limit: usize,
) -> Vec<String> {
    if limit == 0 || members.is_empty() {
        return Vec::new();
    }
    // 去重且排序,保证成员重复输入不改变覆盖率分母与累加顺序。
    let unique: BTreeSet<usize> = members
        .iter()
        .copied()
        .filter(|member| *member < terms.len())
        .collect();
    if unique.is_empty() {
        return Vec::new();
    }
    let member_count = unique.len() as f64;
    let mut totals: BTreeMap<&str, (f64, usize)> = BTreeMap::new();
    for &member in &unique {
        for (term, weight) in &terms[member] {
            let entry = totals.entry(term.as_str()).or_insert((0.0, 0));
            entry.0 += weight;
            entry.1 += 1;
        }
    }
    let mut ranked: Vec<(&str, f64)> = totals
        .into_iter()
        .map(|(term, (total, occurrences))| (term, total * (occurrences as f64 / member_count)))
        .filter(|(_, score)| score.is_finite() && *score > 0.0)
        .collect();
    // 分数降序、词元升序:同一个域在任何输入顺序下得到同一份命名建议。
    ranked.sort_by(|left, right| right.1.total_cmp(&left.1).then(left.0.cmp(right.0)));
    ranked
        .into_iter()
        .take(limit)
        .map(|(term, _)| term.to_string())
        .collect()
}

/// ZBR 分区:同一词元跨分区出现时权重累加。
#[derive(Clone, Copy)]
enum Zone {
    /// 相对路径目录与文件名。
    Path,
    /// 类型名与跨端业务资产(表、路由、事件)。
    Asset,
    /// 函数/方法名与签名。
    Symbol,
    /// 模块名、字段类型与引用名。
    Member,
}

impl Zone {
    /// 该分区的词元权重。
    fn weight(self) -> f64 {
        match self {
            Self::Path => WEIGHT_PATH,
            Self::Asset => WEIGHT_ASSET,
            Self::Symbol => WEIGHT_SYMBOL,
            Self::Member => WEIGHT_MEMBER,
        }
    }
}

/// 单文件四个分区的去重词元集合。
#[derive(Clone, Default)]
struct Zones {
    path: BTreeSet<String>,
    asset: BTreeSet<String>,
    symbol: BTreeSet<String>,
    member: BTreeSet<String>,
}

impl Zones {
    /// 取分区集合的独占引用。
    fn select(&mut self, zone: Zone) -> &mut BTreeSet<String> {
        match zone {
            Zone::Path => &mut self.path,
            Zone::Asset => &mut self.asset,
            Zone::Symbol => &mut self.symbol,
            Zone::Member => &mut self.member,
        }
    }

    /// 按分区权重累加原始词元权重;分区内已去重,故同一词元最多每分区计一次。
    fn raw_weights(&self) -> BTreeMap<String, f64> {
        let mut weights: BTreeMap<String, f64> = BTreeMap::new();
        // 固定分区顺序:浮点累加顺序确定,结果与图插入顺序无关。
        for (zone, tokens) in [
            (Zone::Path, &self.path),
            (Zone::Asset, &self.asset),
            (Zone::Symbol, &self.symbol),
            (Zone::Member, &self.member),
        ] {
            let weight = zone.weight();
            for token in tokens {
                *weights.entry(token.clone()).or_insert(0.0) += weight;
            }
        }
        weights
    }
}

/// 从内存图收集每个文件的四分区词元。
fn collect_zones(graph: &Graph, files: &[String]) -> Vec<Zones> {
    let mut zones: Vec<Zones> = vec![Zones::default(); files.len()];
    // 字典序索引表:节点/边的遍历顺序不参与输出,只用来定位行下标。
    let mut index: BTreeMap<&str, usize> = BTreeMap::new();
    for (position, path) in files.iter().enumerate() {
        index.entry(path.as_str()).or_insert(position);
        zones[position].path = path_tokens(path);
    }
    // 一、单节点分区:类型名 3.0、函数/方法名与签名 2.0、模块/字段/常量 0.8。
    for node in graph.nodes() {
        let Some(&position) = index.get(node.file.as_str()) else {
            continue;
        };
        match node.kind {
            // 路径分区已覆盖文件自身名字,不再重复计入。
            NodeKind::File => {}
            NodeKind::Struct | NodeKind::Enum | NodeKind::Trait => {
                let tokens = zones[position].select(Zone::Asset);
                tokenize_into(tokens, &node.label);
                if let Some(signature) = node.signature.as_deref() {
                    tokenize_into(tokens, signature);
                }
            }
            NodeKind::Function | NodeKind::Method => {
                let tokens = zones[position].select(Zone::Symbol);
                tokenize_into(tokens, &node.label);
                if let Some(signature) = node.signature.as_deref() {
                    tokenize_into(tokens, signature);
                }
            }
            NodeKind::Module
            | NodeKind::Impl
            | NodeKind::TypeAlias
            | NodeKind::Const
            | NodeKind::Static
            | NodeKind::Macro
            | NodeKind::Unknown => {
                tokenize_into(zones[position].select(Zone::Member), &node.label);
            }
            // 规范中间节点:定义方文件(DDL、路由注册、AsyncAPI)拥有该资源语义。
            NodeKind::ApiEndpoint | NodeKind::DbTable | NodeKind::EventChannel => {
                let tokens = zones[position].select(Zone::Asset);
                canonical_into(tokens, node);
            }
        }
    }
    // 二、跨文件分区:表/路由/事件参与者 3.0,类型与字段引用名 0.8。
    for edge in graph.edges() {
        // 订阅端不参与域拉偏:异步消费者的业务词元会把它拖进发布者的域。
        if edge.relation == Relation::SubscribesEvent {
            continue;
        }
        let (Some(source), Some(target)) = (graph.node(&edge.src), graph.node(&edge.dst)) else {
            // 悬空边(端点不在节点表里)直接跳过,不猜测语义。
            continue;
        };
        match (source.kind.is_canonical(), target.kind.is_canonical()) {
            // 参与方 → 规范资源:读写表、调用路由、发布事件的业务词元归参与方文件。
            (false, true) => {
                if let Some(&position) = index.get(source.file.as_str()) {
                    let tokens = zones[position].select(Zone::Asset);
                    canonical_into(tokens, target);
                }
            }
            // 规范资源 → 处理方:路由到 Handler,处理方文件同样拥有该路由语义。
            (true, false) => {
                if let Some(&position) = index.get(target.file.as_str()) {
                    let tokens = zones[position].select(Zone::Asset);
                    canonical_into(tokens, source);
                }
            }
            // 普通引用:只取类型/字段/继承这类稳定名字,`Calls` 的动词噪声太大。
            (false, false) => {
                let related = matches!(
                    edge.relation,
                    Relation::References
                        | Relation::Uses
                        | Relation::HasField
                        | Relation::Implements
                        | Relation::Inherits
                );
                if !related || source.file == target.file || !target.kind.is_symbol() {
                    continue;
                }
                if let Some(&position) = index.get(source.file.as_str()) {
                    let tokens = zones[position].select(Zone::Member);
                    tokenize_into(tokens, &target.label);
                }
            }
            // 表 → 表外键等跨端关系不产出文件词元。
            (true, true) => {}
        }
    }
    zones
}

/// 规范中间节点的业务词元:表名、路由业务段、RPC 服务名、事件 topic。
fn canonical_into(tokens: &mut BTreeSet<String>, node: &Node) {
    if let Some(rest) = node.id.strip_prefix(TABLE_ID_PREFIX) {
        tokenize_into(tokens, rest);
        return;
    }
    if let Some(rest) = node.id.strip_prefix(ENDPOINT_ID_PREFIX) {
        let (scheme, tail) = rest.split_once(':').unwrap_or((rest, ""));
        match scheme {
            // `endpoint:http:<METHOD>:<path>`:只取路径里的静态业务段。
            "http" => {
                let path = tail.split_once(':').map_or(tail, |(_, path)| path);
                for segment in path.split('/') {
                    if segment.is_empty() || is_route_placeholder(segment) {
                        continue;
                    }
                    tokenize_into(tokens, segment);
                }
            }
            // `endpoint:rpc:<Package.Service/Method>`:只取服务名段,方法名是协议细节。
            "rpc" => {
                let service = tail.split('/').next().unwrap_or(tail);
                let name = service.rsplit('.').next().unwrap_or(service);
                tokenize_into(tokens, name);
            }
            // `endpoint:mcp:<tool>`:工具名本身就是业务动作。
            "mcp" => tokenize_into(tokens, tail),
            _ => tokenize_into(tokens, rest),
        }
        return;
    }
    if let Some(rest) = node.id.strip_prefix(EVENT_ID_PREFIX) {
        // `event:<broker>:<topic>`:只取 topic,消息中间件是实现细节。
        let topic = rest.split_once(':').map_or(rest, |(_, topic)| topic);
        tokenize_into(tokens, topic);
        return;
    }
    // 非规范 ID(外部导入图):退回展示名,仍可贡献业务词元。
    tokenize_into(tokens, &node.label);
}

/// 路由占位段:`{param}`、`:id`、`<id>` 与通配段都不是业务词元。
fn is_route_placeholder(segment: &str) -> bool {
    segment.starts_with('{')
        || segment.starts_with(':')
        || segment.starts_with('<')
        || segment.contains('*')
}

/// 相对路径分区词元:目录段 + 文件名主干(去扩展名)。
fn path_tokens(path: &str) -> BTreeSet<String> {
    let mut tokens = BTreeSet::new();
    let normalized = path.replace('\\', "/");
    let mut segments: Vec<&str> = normalized
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    // 文件名单独处理:只取最后一个点之前的主干,避免语言扩展名(`rs`/`ts`/`py`)入词表。
    if let Some(last) = segments.pop() {
        let stem = last.rsplit_once('.').map_or(last, |(stem, _)| stem);
        tokenize_into(&mut tokens, stem);
    }
    for segment in segments {
        tokenize_into(&mut tokens, segment);
    }
    tokens
}

/// 标识符切词:`CamelCase`、`snake_case`、`kebab-case`、点号与路径分隔符,统一小写。
fn tokenize_into(tokens: &mut BTreeSet<String>, text: &str) {
    for chunk in text.split(|character: char| !character.is_ascii_alphanumeric()) {
        if chunk.is_empty() {
            continue;
        }
        split_camel(tokens, chunk);
    }
}

/// CamelCase 与连续大写缩写切分:`OrderItem` → `order` `item`,`HTTPServer` → `http` `server`。
fn split_camel(tokens: &mut BTreeSet<String>, chunk: &str) {
    let characters: Vec<char> = chunk.chars().collect();
    if characters.is_empty() {
        return;
    }
    let mut start = 0usize;
    for index in 1..characters.len() {
        let previous = characters[index - 1];
        let current = characters[index];
        let boundary = (previous.is_lowercase() && current.is_uppercase())
            || (previous.is_ascii_digit() && current.is_uppercase())
            || (previous.is_uppercase()
                && current.is_uppercase()
                && characters
                    .get(index + 1)
                    .is_some_and(|next| next.is_lowercase()));
        if boundary {
            push_token(tokens, &characters[start..index]);
            start = index;
        }
    }
    push_token(tokens, &characters[start..]);
}

/// 词元过滤:单字母、纯数字、编号、语言关键字、技术分层与工程路径停用词一律丢弃。
fn push_token(tokens: &mut BTreeSet<String>, characters: &[char]) {
    // 单字母词元没有业务信息,直接丢弃。
    if characters.len() < 2 {
        return;
    }
    let mut token = String::with_capacity(characters.len());
    for character in characters {
        // 只保留 ASCII 标识符词元:非 ASCII 片段会污染词表。
        if !character.is_ascii_alphanumeric() {
            return;
        }
        token.push(character.to_ascii_lowercase());
    }
    // 数字开头的编号(`2fa`、`404page`)不是领域词元。
    if token.starts_with(|character: char| character.is_ascii_digit()) {
        return;
    }
    let token = singularize(&token);
    if is_version_or_width(&token) || is_noise_token(&token) {
        return;
    }
    tokens.insert(token);
}

/// 版本号与位宽词元:`v1`、`v2beta`、`i32`、`u64`、`f64`。token 保证是 ASCII。
fn is_version_or_width(token: &str) -> bool {
    let bytes = token.as_bytes();
    let Some((first, rest)) = bytes.split_first() else {
        return false;
    };
    matches!(*first, b'v' | b'i' | b'u' | b'f')
        && !rest.is_empty()
        && rest.iter().all(u8::is_ascii_digit)
}

/// 轻量单数化:剥掉普通复数词尾 `s`,保留 `ss`/`us`/`is`/`as`/`os` 结尾(`status`/`address`)。
///
/// 目的是让路由段的 `orders` 与表名、类型名的 `order` 落进同一词元,降低同义稀疏。
fn singularize(token: &str) -> String {
    if token.len() < 4 {
        return token.to_string();
    }
    let Some(stem) = token.strip_suffix('s') else {
        return token.to_string();
    };
    let Some(previous) = stem.as_bytes().last() else {
        return token.to_string();
    };
    if matches!(*previous, b's' | b'u' | b'i' | b'a' | b'o') {
        return token.to_string();
    }
    stem.to_string()
}

/// 停用词判定:语言关键字 + 技术分层停用词 + 通用技术词元 + 工程路径噪声。
fn is_noise_token(token: &str) -> bool {
    is_language_keyword(token)
        || is_layering_stopword(token)
        || is_generic_noise_token(token)
        || is_path_noise(token)
}

/// 六语言(Rust/TS-JS/Python/Go/Java/C-C++)关键字与内建类型名。
fn is_language_keyword(token: &str) -> bool {
    matches!(
        token,
        // Rust
        "as" | "async" | "await" | "become" | "box" | "break" | "const" | "continue" | "crate"
            | "dyn" | "else" | "enum" | "extern" | "false" | "fn" | "for" | "if" | "in" | "let"
            | "loop" | "macro" | "match" | "move" | "mut" | "priv" | "pub" | "ref" | "return"
            | "self" | "static" | "struct" | "super" | "trait" | "true" | "try" | "type"
            | "typeof" | "union" | "unsafe" | "unsized" | "use" | "virtual" | "where" | "while"
            | "yield"
            // TypeScript / JavaScript
            | "boolean" | "case" | "catch" | "class" | "debugger" | "declare" | "default"
            | "delete" | "do" | "export" | "extends" | "finally" | "from" | "function" | "get"
            | "implements" | "import" | "instanceof" | "interface" | "of" | "package" | "private"
            | "protected" | "public" | "readonly" | "require" | "set" | "string" | "switch"
            | "symbol" | "this" | "throw" | "undefined" | "var" | "with"
            // Python
            | "and" | "assert" | "def" | "del" | "elif" | "except" | "global" | "is" | "lambda"
            | "none" | "nonlocal" | "not" | "or" | "pass" | "raise"
            // Go
            | "chan" | "defer" | "fallthrough" | "func" | "go" | "goto" | "iota" | "nil"
            | "range" | "select"
            // Java
            | "byte" | "final" | "float" | "int" | "long" | "native" | "short" | "synchronized"
            | "throws" | "transient" | "volatile" | "record" | "sealed" | "permits"
            // C / C++
            | "alignas" | "alignof" | "asm" | "auto" | "bool" | "char" | "constexpr" | "decltype"
            | "double" | "explicit" | "friend" | "inline" | "mutable" | "noexcept" | "operator"
            | "register" | "signed" | "sizeof" | "template" | "typedef" | "typename" | "unsigned"
            | "using" | "wchar_t" | "include" | "define" | "ifdef" | "ifndef" | "endif" | "pragma"
            | "std"
            // 通用内建与容器名:跨语言的高频技术噪声。
            | "str" | "bytes" | "usize" | "isize" | "vec" | "list" | "dict" | "hashmap" | "array"
            | "object" | "any" | "option" | "result" | "some" | "ok" | "err" | "map" | "vector"
            | "print" | "println" | "namespace" | "new" | "null" | "number" | "void"
    )
}

/// 通用技术词元:标识符、字段名与占位词,任何业务域都会出现。
fn is_generic_noise_token(token: &str) -> bool {
    matches!(
        token,
        "id" | "ids"
            | "by"
            | "key"
            | "keys"
            | "value"
            | "values"
            | "val"
            | "name"
            | "names"
            | "path"
            | "paths"
            | "file"
            | "files"
            | "data"
            | "info"
            | "meta"
            | "tmp"
            | "temp"
            | "foo"
            | "bar"
            | "baz"
            | "demo"
            | "sample"
            | "example"
    )
}

/// 技术分层停用词:分层目录与架构角色不能当作业务领域证据。
fn is_layering_stopword(token: &str) -> bool {
    matches!(
        token,
        "controller"
            | "controllers"
            | "service"
            | "services"
            | "handler"
            | "handlers"
            | "repo"
            | "repository"
            | "repositories"
            | "model"
            | "models"
            | "entity"
            | "entities"
            | "dto"
            | "dtos"
            | "vo"
            | "util"
            | "utils"
            | "helper"
            | "helpers"
            | "impl"
            | "manager"
            | "common"
            | "base"
            | "api"
            | "rest"
            | "http"
            | "rpc"
            | "client"
            | "server"
            | "test"
            | "tests"
            | "spec"
            | "mod"
            | "lib"
            | "index"
            | "main"
    )
}

/// 工程与基础设施路径词:源码布局目录和运行底座不是业务领域。
fn is_path_noise(token: &str) -> bool {
    matches!(
        token,
        "src"
            | "source"
            | "sources"
            | "pkg"
            | "package"
            | "packages"
            | "internal"
            | "crates"
            | "view"
            | "views"
            | "page"
            | "pages"
            | "component"
            | "components"
            | "module"
            | "modules"
            | "feature"
            | "features"
            | "shared"
            | "app"
            | "apps"
            | "domain"
            | "domains"
            | "core"
            | "infra"
            | "infrastructure"
            | "support"
            | "misc"
            | "tool"
            | "tools"
            | "tooling"
            | "script"
            | "scripts"
            | "config"
            | "configs"
            | "settings"
            | "docs"
            | "doc"
    )
}

/// 词元 → 出现该词元的文档数(逆文档频次的分子来源)。
fn document_frequencies(raw: &[BTreeMap<String, f64>]) -> BTreeMap<&str, usize> {
    let mut frequencies: BTreeMap<&str, usize> = BTreeMap::new();
    for weights in raw {
        for term in weights.keys() {
            *frequencies.entry(term.as_str()).or_insert(0) += 1;
        }
    }
    frequencies
}

/// 单文件 TF-IDF 向量并做 L2 归一化;零向量返回空表,后续不会出现除零。
fn tfidf_vector(
    raw: &BTreeMap<String, f64>,
    frequencies: &BTreeMap<&str, usize>,
    documents: usize,
) -> BTreeMap<String, f64> {
    let mut vector: BTreeMap<String, f64> = BTreeMap::new();
    if documents == 0 {
        return vector;
    }
    let document_count = documents as f64;
    for (term, weight) in raw {
        if !weight.is_finite() || *weight <= 0.0 {
            continue;
        }
        let Some(&appearances) = frequencies.get(term.as_str()) else {
            continue;
        };
        if appearances == 0 {
            continue;
        }
        // 全仓通用词元(每篇都有)零区分度:剔除它,避免通用业务动词把无关文件拉在一起。
        // 单文件语料没有“每篇都有”的概念,保留全部词元。
        if documents >= 2 && appearances >= documents {
            continue;
        }
        let idf = ((1.0 + document_count) / (1.0 + appearances as f64)).ln() + 1.0;
        let value = weight * idf;
        if value.is_finite() && value > 0.0 {
            vector.insert(term.clone(), value);
        }
    }
    // L2 归一化:余弦只依赖方向,归一化后不同规模的文件可比。
    let squared: f64 = vector.values().map(|value| value * value).sum();
    let norm = squared.sqrt();
    if !norm.is_finite() || norm <= 0.0 {
        return BTreeMap::new();
    }
    for value in vector.values_mut() {
        *value /= norm;
    }
    vector
}

/// 倒排桶余弦:只遍历同词元桶,每文件保留阈值以上的 Top-8 并做局部间隙截断。
fn cosine_neighbors(terms: &[BTreeMap<String, f64>]) -> SparseMatrix {
    let mut matrix: SparseMatrix = vec![BTreeMap::new(); terms.len()];
    if terms.len() < 2 {
        // 单文件语料不存在跨文件相似度。
        return matrix;
    }
    let mut postings: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (position, vector) in terms.iter().enumerate() {
        for term in vector.keys() {
            postings.entry(term.as_str()).or_default().push(position);
        }
    }
    for (position, vector) in terms.iter().enumerate() {
        if vector.is_empty() {
            continue;
        }
        let mut scores: BTreeMap<usize, f64> = BTreeMap::new();
        // 词元升序遍历:余弦的浮点累加顺序确定,与图插入顺序无关。
        for (term, weight) in vector {
            let Some(bucket) = postings.get(term.as_str()) else {
                continue;
            };
            for &other in bucket {
                if other == position {
                    continue;
                }
                let Some(other_weight) = terms[other].get(term) else {
                    continue;
                };
                *scores.entry(other).or_insert(0.0) += weight * other_weight;
            }
        }
        matrix[position] = select_neighbors(scores);
    }
    matrix
}

/// 阈值过滤 → 余弦降序 → 局部间隙截断 → Top-8。
fn select_neighbors(scores: BTreeMap<usize, f64>) -> BTreeMap<usize, f64> {
    let mut ranked: Vec<(usize, f64)> = scores
        .into_iter()
        .filter(|(_, score)| score.is_finite() && *score >= COSINE_THRESHOLD)
        // 浮点累加可能略超 1,裁剪到余弦的数学上界。
        .map(|(other, score)| (other, score.min(1.0)))
        .collect();
    // 余弦降序、下标升序裁决平局,保证同一图在任何输入顺序下输出一致。
    ranked.sort_by(|left, right| right.1.total_cmp(&left.1).then(left.0.cmp(&right.0)));
    // 局部间隙截断:相邻跌幅超过一半即视为断崖,砍掉后面的噪声拖尾。
    let mut keep = ranked.len();
    if let Some(gap) = ranked
        .windows(2)
        .position(|pair| pair[1].1 < pair[0].1 * GAP_RATIO)
    {
        keep = gap + 1;
    }
    ranked.truncate(keep.min(TOP_NEIGHBORS));
    ranked.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use karta_model::graph::{Confidence, Edge, EdgeScope, Provenance};

    const ORDER_CONTROLLER: &str = "controllers/order_controller.rs";
    const USER_CONTROLLER: &str = "controllers/user_controller.rs";
    const ORDER_SERVICE: &str = "services/order_service.rs";
    const USER_SERVICE: &str = "services/user_service.rs";
    const ORDER_REPOSITORY: &str = "repositories/order_repository.rs";
    const USER_REPOSITORY: &str = "repositories/user_repository.rs";

    /// 构造带文件的节点;`file` 字段是归属文件的唯一依据。
    fn node(path: &str, kind: NodeKind, name: &str) -> Node {
        Node {
            doc: None,
            deprecated: false,
            id: format!("{path}::{name}"),
            label: name.to_string(),
            kind,
            file: path.to_string(),
            line: 1,
            end_line: 2,
            signature: None,
            language: Some("rust".to_string()),
        }
    }

    /// 构造规范中间节点(表/路由/事件),它们不属于任何文件。
    fn canonical(id: &str, kind: NodeKind) -> Node {
        Node {
            doc: None,
            deprecated: false,
            id: id.to_string(),
            label: id.to_string(),
            kind,
            file: String::new(),
            line: 1,
            end_line: 1,
            signature: None,
            language: None,
        }
    }

    /// 构造最小边,只关心端点与关系。
    fn edge(source: &str, target: &str, relation: Relation) -> Edge {
        Edge {
            src: source.to_string(),
            dst: target.to_string(),
            relation,
            confidence: Confidence::Extracted,
            file: None,
            line: 1,
            scope: EdgeScope::Production,
            provenance: Provenance::HeuristicAst,
        }
    }

    fn dictionary(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| (*path).to_string()).collect()
    }

    fn file_index(files: &[String], path: &str) -> usize {
        files
            .iter()
            .position(|file| file == path)
            .unwrap_or_else(|| panic!("夹具缺少文件 {path}"))
    }

    /// 三分层(controller/service/repository)× 两业务域(order/user)夹具:
    /// 每篇都带 `create_*`/`list_*`/`update_*` 通用业务动词,同域两篇共享 `cancel`/`deactivate`。
    fn order_user_graph() -> Graph {
        let mut nodes = Vec::new();
        for path in [
            ORDER_CONTROLLER,
            USER_CONTROLLER,
            ORDER_SERVICE,
            USER_SERVICE,
            ORDER_REPOSITORY,
            USER_REPOSITORY,
        ] {
            nodes.push(Node::file(path));
        }
        nodes.push(node(ORDER_CONTROLLER, NodeKind::Struct, "OrderController"));
        nodes.push(node(USER_CONTROLLER, NodeKind::Struct, "UserController"));
        nodes.push(node(ORDER_SERVICE, NodeKind::Struct, "OrderService"));
        nodes.push(node(USER_SERVICE, NodeKind::Struct, "UserService"));
        nodes.push(node(ORDER_REPOSITORY, NodeKind::Struct, "OrderRepository"));
        nodes.push(node(USER_REPOSITORY, NodeKind::Struct, "UserRepository"));
        // 通用业务动词出现在全部六篇里(df == N),词法通道必须把它们降噪掉。
        for (path, domain) in [
            (ORDER_CONTROLLER, "order"),
            (USER_CONTROLLER, "user"),
            (ORDER_SERVICE, "order"),
            (USER_SERVICE, "user"),
            (ORDER_REPOSITORY, "order"),
            (USER_REPOSITORY, "user"),
        ] {
            nodes.push(node(path, NodeKind::Function, &format!("create_{domain}")));
            nodes.push(node(path, NodeKind::Function, &format!("list_{domain}s")));
            nodes.push(node(path, NodeKind::Function, &format!("update_{domain}")));
        }
        // 域内专属动词只在同域的三篇里出现。
        for path in [ORDER_CONTROLLER, ORDER_SERVICE, ORDER_REPOSITORY] {
            nodes.push(node(path, NodeKind::Function, "cancel_order"));
        }
        for path in [USER_CONTROLLER, USER_SERVICE, USER_REPOSITORY] {
            nodes.push(node(path, NodeKind::Function, "deactivate_user"));
        }
        Graph::from_parts(nodes, Vec::new())
    }

    fn order_user_files() -> Vec<String> {
        dictionary(&[
            ORDER_CONTROLLER,
            USER_CONTROLLER,
            ORDER_SERVICE,
            USER_SERVICE,
            ORDER_REPOSITORY,
            USER_REPOSITORY,
        ])
    }

    #[test]
    fn technical_layers_do_not_link_order_and_user() {
        let files = order_user_files();
        let affinity = build_lexical_affinity(&order_user_graph(), &files);
        assert_eq!(affinity.matrix.len(), files.len());
        assert_eq!(affinity.terms.len(), files.len());

        let order_controller = file_index(&files, ORDER_CONTROLLER);
        let row = &affinity.matrix[order_controller];
        // 分层停用词(controller/service/repository)与通用业务动词都不该跨域拉边。
        for path in [USER_CONTROLLER, USER_SERVICE, USER_REPOSITORY] {
            let user = file_index(&files, path);
            let similarity = row.get(&user).copied().unwrap_or(0.0);
            assert!(
                similarity < 0.01,
                "order 与 user 的词法相似度应接近 0,实际 {path} = {similarity}"
            );
        }
        // 词元表里不允许残留分层词与通用动词。
        for (term, weight) in &affinity.terms[order_controller] {
            assert!(
                !is_layering_stopword(term),
                "分层停用词 `{term}` 不应进入词表"
            );
            assert!(weight.is_finite() && *weight > 0.0, "词元权重必须为正");
        }
        for forbidden in [
            "controller",
            "controllers",
            "service",
            "services",
            "repository",
        ] {
            assert!(
                !affinity.terms[order_controller].contains_key(forbidden),
                "`{forbidden}` 必须被剔除"
            );
        }
        for generic_verb in ["create", "list", "update"] {
            assert!(
                affinity
                    .terms
                    .iter()
                    .all(|vector| !vector.contains_key(generic_verb)),
                "全仓通用动词 `{generic_verb}` 必须被逆文档频次降噪掉"
            );
        }
    }

    #[test]
    fn order_stays_similar_across_technical_layers() {
        let files = order_user_files();
        let affinity = build_lexical_affinity(&order_user_graph(), &files);
        let order_controller = file_index(&files, ORDER_CONTROLLER);
        // controller → service → repository 三层同域文件必须互相进入 Top-8。
        for path in [ORDER_SERVICE, ORDER_REPOSITORY] {
            let other = file_index(&files, path);
            let similarity = affinity.matrix[order_controller]
                .get(&other)
                .copied()
                .unwrap_or(0.0);
            assert!(
                similarity >= 0.6,
                "order 跨层相似度应远高于阈值,实际 {path} = {similarity}"
            );
            let reverse = affinity.matrix[other]
                .get(&order_controller)
                .copied()
                .unwrap_or(0.0);
            assert!(
                (similarity - reverse).abs() < 1e-12,
                "截断后仍应在同域内对称"
            );
        }
        // 领域词元提炼:order 域的前两个词元是 order 与 cancel。
        let order_members = [
            order_controller,
            file_index(&files, ORDER_SERVICE),
            file_index(&files, ORDER_REPOSITORY),
        ];
        let terms = top_domain_terms(&affinity.terms, &order_members, 3);
        assert_eq!(terms.first().map(String::as_str), Some("order"));
        assert!(terms.contains(&"cancel".to_string()), "实际词元:{terms:?}");
        assert!(terms.len() <= 3);
    }

    #[test]
    fn vectors_are_normalized_and_thresholded() {
        let files = order_user_files();
        let affinity = build_lexical_affinity(&order_user_graph(), &files);
        for vector in &affinity.terms {
            if vector.is_empty() {
                continue;
            }
            let norm = vector
                .values()
                .map(|value| value * value)
                .sum::<f64>()
                .sqrt();
            assert!((norm - 1.0).abs() < 1e-9, "L2 归一化失效:{norm}");
        }
        for row in &affinity.matrix {
            assert!(row.len() <= TOP_NEIGHBORS, "每文件最多 Top-8 最近邻");
            for (target, similarity) in row {
                assert!(*target < affinity.matrix.len());
                assert!(*similarity >= COSINE_THRESHOLD && *similarity <= 1.0);
            }
        }
    }

    #[test]
    fn cross_boundary_assets_feed_vectors_and_subscribers_are_isolated() {
        let handler = "handlers/dispatch_handler.rs";
        let writer = "repos/write_repo.rs";
        let publisher = "jobs/publish_job.rs";
        let subscriber = "listeners/audit_listener.rs";
        let files = dictionary(&[handler, writer, publisher, subscriber]);

        let route = "endpoint:http:POST:/api/v1/orders/{param}";
        let table = "table:order_items";
        let topic = "event:kafka:order.created";
        let mut nodes = vec![
            Node::file(handler),
            Node::file(writer),
            Node::file(publisher),
            Node::file(subscriber),
            canonical(route, NodeKind::ApiEndpoint),
            canonical(table, NodeKind::DbTable),
            canonical(topic, NodeKind::EventChannel),
        ];
        nodes.push(node(handler, NodeKind::Function, "dispatch"));
        let edges = vec![
            edge(&format!("file:{handler}"), route, Relation::CallsEndpoint),
            // 路由 → 处理方:处理方文件同样拥有该路由的业务词元。
            edge(route, &format!("file:{handler}"), Relation::HandledBy),
            edge(&format!("file:{writer}"), table, Relation::WritesTable),
            edge(
                &format!("file:{publisher}"),
                topic,
                Relation::PublishesEvent,
            ),
            // 订阅关系被显式排除,异步消费者不得被拖进发布域。
            edge(
                topic,
                &format!("file:{subscriber}"),
                Relation::SubscribesEvent,
            ),
        ];
        let affinity = build_lexical_affinity(&Graph::from_parts(nodes, edges), &files);

        let handler_terms = &affinity.terms[file_index(&files, handler)];
        assert!(
            handler_terms.contains_key("order"),
            "路由业务段应进入处理方词表:{handler_terms:?}"
        );
        let writer_terms = &affinity.terms[file_index(&files, writer)];
        assert!(
            writer_terms.contains_key("order"),
            "表名词元缺失:{writer_terms:?}"
        );
        assert!(
            writer_terms.contains_key("item"),
            "表名复数应单数化归并:{writer_terms:?}"
        );
        let publisher_terms = &affinity.terms[file_index(&files, publisher)];
        assert!(
            publisher_terms.contains_key("created"),
            "事件 topic 词元缺失:{publisher_terms:?}"
        );
        let subscriber_terms = &affinity.terms[file_index(&files, subscriber)];
        for forbidden in ["order", "created"] {
            assert!(
                !subscriber_terms.contains_key(forbidden),
                "订阅端不应继承发布域词元 `{forbidden}`:{subscriber_terms:?}"
            );
        }
        assert!(subscriber_terms.contains_key("audit"));
    }

    #[test]
    fn tokenizer_splits_camel_snake_kebab_and_drops_noise() {
        // CamelCase 分词:`OrderLineItem` → order/line/item。
        let mut tokens = BTreeSet::new();
        tokenize_into(&mut tokens, "OrderLineItem");
        assert_eq!(
            tokens,
            BTreeSet::from(["order".to_string(), "line".to_string(), "item".to_string()])
        );

        // 连续大写缩写按边界切分;`http` 本身属于技术分层停用词,仍被剔除。
        let mut tokens = BTreeSet::new();
        tokenize_into(&mut tokens, "HTTPOrderItem");
        assert_eq!(
            tokens,
            BTreeSet::from(["order".to_string(), "item".to_string()])
        );

        // snake_case / kebab-case / 复数一律归并,`id`/`by` 等通用词元被剔除。
        let mut tokens = BTreeSet::new();
        tokenize_into(&mut tokens, "order_items-by-id.orders");
        assert_eq!(
            tokens,
            BTreeSet::from(["order".to_string(), "item".to_string()])
        );

        // 单字母、语言关键字、分层停用词与位宽标识全部被剔除。
        let mut tokens = BTreeSet::new();
        tokenize_into(
            &mut tokens,
            "a fn i32 u64 controller services src main v2 self",
        );
        assert!(tokens.is_empty(), "残留词元:{tokens:?}");
    }

    #[test]
    fn gap_and_top_neighbors_truncate_the_noise_tail() {
        // 0.80 → 0.36 跌幅超过一半,断崖处截断为两个最近邻。
        let scores = BTreeMap::from([(1usize, 0.90), (2, 0.80), (3, 0.36), (4, 0.30)]);
        let neighbors = select_neighbors(scores);
        assert_eq!(neighbors.keys().copied().collect::<Vec<_>>(), vec![1, 2]);

        // 跌幅平缓时按 Top-8 截断。
        let mut scores: BTreeMap<usize, f64> = BTreeMap::new();
        for index in 0..10 {
            scores.insert(index + 1, 0.90 - index as f64 * 0.01);
        }
        let neighbors = select_neighbors(scores);
        assert_eq!(neighbors.len(), TOP_NEIGHBORS);

        // 低于阈值的邻居不进入结果。
        let neighbors = select_neighbors(BTreeMap::from([(7usize, 0.20)]));
        assert!(neighbors.is_empty());
    }

    #[test]
    fn output_is_deterministic_under_reordered_graph() {
        let files = dictionary(&[
            ORDER_CONTROLLER,
            ORDER_SERVICE,
            ORDER_REPOSITORY,
            USER_CONTROLLER,
        ]);
        let table = "table:order_items";
        let mut nodes = vec![
            Node::file(ORDER_CONTROLLER),
            Node::file(ORDER_SERVICE),
            Node::file(ORDER_REPOSITORY),
            Node::file(USER_CONTROLLER),
            canonical(table, NodeKind::DbTable),
            node(ORDER_CONTROLLER, NodeKind::Struct, "OrderController"),
            node(ORDER_SERVICE, NodeKind::Struct, "OrderService"),
            node(ORDER_REPOSITORY, NodeKind::Struct, "OrderRepository"),
            node(USER_CONTROLLER, NodeKind::Struct, "UserController"),
        ];
        let edges = vec![
            edge(
                &format!("file:{ORDER_SERVICE}"),
                table,
                Relation::WritesTable,
            ),
            edge(
                &format!("file:{ORDER_REPOSITORY}"),
                table,
                Relation::ReadsTable,
            ),
        ];
        let forward =
            build_lexical_affinity(&Graph::from_parts(nodes.clone(), edges.clone()), &files);
        nodes.reverse();
        let mut edges = edges;
        edges.reverse();
        let backward = build_lexical_affinity(&Graph::from_parts(nodes, edges), &files);
        assert_eq!(forward.matrix, backward.matrix);
        assert_eq!(forward.terms, backward.terms);
    }

    #[test]
    fn empty_and_stopword_only_inputs_are_safe() {
        // 空语料:矩阵与词表都为空,不做任何除法。
        let empty = build_lexical_affinity(&Graph::new(), &[]);
        assert!(empty.matrix.is_empty() && empty.terms.is_empty());

        // 全部词元都是停用词的语料:每行留空而不是 panic。
        let files = dictionary(&["src/main.rs", "lib/index.rs"]);
        let affinity = build_lexical_affinity(&Graph::new(), &files);
        assert_eq!(affinity.matrix.len(), 2);
        assert!(affinity.terms.iter().all(BTreeMap::is_empty));
        assert!(affinity.matrix.iter().all(BTreeMap::is_empty));

        // 单文件语料:不存在自相似边。
        let single = dictionary(&[ORDER_SERVICE]);
        let graph = Graph::from_parts(
            vec![node(ORDER_SERVICE, NodeKind::Struct, "OrderService")],
            Vec::new(),
        );
        let affinity = build_lexical_affinity(&graph, &single);
        assert_eq!(affinity.matrix.len(), 1);
        assert!(affinity.matrix[0].is_empty());
        assert!(affinity.terms[0].contains_key("order"));

        // 命名提炼的边界:空成员、越界下标、零上限。
        assert!(top_domain_terms(&affinity.terms, &[], 3).is_empty());
        assert!(top_domain_terms(&affinity.terms, &[9], 3).is_empty());
        assert!(top_domain_terms(&affinity.terms, &[0], 0).is_empty());
    }
}
