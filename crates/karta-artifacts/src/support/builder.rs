//! 分片构造:规范端点节点、`handled_by` 边与 `calls_endpoint` 引用。
//!
//! 本文件包含:
//! - [`Builder`] —单个文件的构造上下文(所属文件、AST 既有节点、产出列表);
//! - [`Handler`] —处理方的三种来源(具名函数、注册处所属函数、文件);
//! - [`Builder::endpoint`] —产出语言无关的 `endpoint:` 节点(按 ID 去重);
//! - [`Builder::route`] —登记一条 HTTP 路由:端点节点 + [`karta_index::route`] 段前缀 Trie;
//! - [`Builder::calls_target`] —客户端调用的目标端点:先在本文件路由表里段级匹配;
//! - [`Builder::handled_by`] —`endpoint --[handled_by]--> 处理函数/文件`(方向固定);
//! - [`Builder::calls_endpoint`] —`函数/文件 --[calls_endpoint]--> endpoint` 的未解析引用;
//! - [`Builder::table_node`] —产出语言无关的 `table:` 节点(定义方专用);
//! - [`Builder::read_table`]/[`Builder::write_table`]/[`Builder::table_ref_from`] —
//!   `函数/文件 --[reads_table|writes_table]--> table:` 的未解析引用;
//! - [`Builder::foreign_key`] —`子表 --[foreign_key]--> 父表` 的未解析引用。
//!
//! 纪律:
//! - 只有定义方(路由/`.proto`/OpenAPI/MCP 注册/DDL/ORM Schema)产出规范节点;
//!   调用方、读写方只发引用,缺定义由链接阶段物化占位节点;
//! - 具名 handler 只认同文件唯一同名函数/方法,找不到就落到注册处所属函数,不猜跨文件同名;
//! - 所有列表按扫描顺序追加,去重只用 `BTreeSet`/`HashSet` 做成员判断,输出确定;
//! - **来源精度**:源码静态归一化得到的引用(`calls_endpoint`/`handled_by`/事件/表读写)
//!   标 [`Provenance::StaticNormalized`];schema 声明里的外键标
//!   [`Provenance::ContractAnchored`];只能靠"唯一同名 + 语言隔离"跨文件解析的具名
//!   handler/消费者保持 [`Provenance::HeuristicAst`](链接阶段会保留非默认档位)。

use std::collections::BTreeSet;

use karta_index::route::{RouteTrie, Segments};
use karta_index::{
    FileFragment, Mount, UnresolvedRef, canonical_node, canonical_node_with_meta, http_endpoint_id,
    normalize_http_method,
};
use karta_model::{
    Confidence, DataColumnFact, DataRelationFact, DataRelationKind, Edge, FlowFileFacts, Node,
    NodeKind, Provenance, Relation,
};

/// 源码静态事实的精度档位:路由注册表、字面量路径/主题、嵌入式 SQL 用法。
///
/// 这类引用都由静态字面量经段归一(与端点 ID 同一套口径)得到,可核实、可复算,
/// 但不是编译器给出的精确事实。
const STATIC_PROVENANCE: Provenance = Provenance::StaticNormalized;

/// 数据模型契约的精度档位:DDL `REFERENCES`、Prisma `@relation`、Diesel `joinable!`。
///
/// 外键**只**在 schema 声明里出现,是契约本身而不是用法:没有声明就没有这条边,
/// 所以标契约锚定;读写引用是用法,仍走 [`STATIC_PROVENANCE`]。
const SCHEMA_PROVENANCE: Provenance = Provenance::ContractAnchored;

/// 处理方来源。
#[derive(Debug, Clone, Copy)]
pub(crate) enum Handler<'a> {
    /// 具名 handler(可能带限定路径)。
    Named {
        /// 限定路径(可为空),如 `handlers::users`。
        qualifier: &'a str,
        /// 最后一段名字,如 `list_users`。
        name: &'a str,
    },
    /// 内联 handler(闭包/分发 arm):落到注册处所属函数,找不到才落到文件。
    Inline,
    /// 注解下方的第一个函数/方法(Spring `@KafkaListener`/`@RabbitListener`/`@EventListener`)。
    Next,
}

/// 单文件的契约分片构造器。
pub(crate) struct Builder<'a> {
    file: &'a str,
    existing: &'a [Node],
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    unresolved: Vec<UnresolvedRef>,
    endpoints: BTreeSet<String>,
    handled: BTreeSet<(String, String, u32)>,
    handled_refs: BTreeSet<(String, String, u32)>,
    calls: BTreeSet<(String, String, u32)>,
    tables: BTreeSet<String>,
    table_uses: BTreeSet<(String, &'static str, String, u32)>,
    foreign_keys: BTreeSet<(String, String, u32)>,
    events: BTreeSet<String>,
    event_uses: BTreeSet<(String, &'static str, String, u32)>,
    mounts: Vec<Mount>,
    data_columns: Vec<DataColumnFact>,
    data_relations: Vec<DataRelationFact>,
    /// 本文件已登记的 HTTP 路由(按 method 分桶的段前缀 Trie)。
    ///
    /// 注册与调用在同一个文件里时才有用:客户端拿字面量路径来查这张表,逐段命中
    /// 注册过的 pattern(例如 `/users/42` 命中 `/users/{param}`),把 `calls_endpoint`
    /// 直接指向真实端点。
    ///
    /// **跨文件**的参数路由不在这里解决:单文件视野看不到别的文件注册了什么,查不到就
    /// 保留调用处自己的规范 ID,由核心链接阶段用同一套段语义查**全仓**路由表
    /// (`karta_index::route`),仍然没有定义才物化成契约漂移占位。
    routes: RouteTrie,
}

impl<'a> Builder<'a> {
    /// 新建构造器;`existing` 是本文件主语言 AST 已产出的节点。
    pub(crate) fn new(file: &'a str, existing: &'a [Node]) -> Self {
        Self {
            file,
            existing,
            nodes: Vec::new(),
            edges: Vec::new(),
            unresolved: Vec::new(),
            endpoints: BTreeSet::new(),
            handled: BTreeSet::new(),
            handled_refs: BTreeSet::new(),
            calls: BTreeSet::new(),
            tables: BTreeSet::new(),
            table_uses: BTreeSet::new(),
            foreign_keys: BTreeSet::new(),
            events: BTreeSet::new(),
            event_uses: BTreeSet::new(),
            mounts: Vec::new(),
            data_columns: Vec::new(),
            data_relations: Vec::new(),
            routes: RouteTrie::default(),
        }
    }

    /// 记录一条跨文件路由挂载事实(`.nest("/api", routes::public::router())`)。
    ///
    /// 单文件视野只到"目标是一条函数路径"为止;前缀由 `karta_index::mount` 在全图合并后
    /// 落到该函数产出的端点上。`prefix` 为 `None` 表示动态/多义,链接阶段不猜。
    pub(crate) fn mount(
        &mut self,
        prefix: Option<String>,
        target: &str,
        parent: Option<&str>,
        line: u32,
    ) {
        self.mounts.push(Mount {
            prefix,
            target: target.to_string(),
            parent: parent.map(str::to_string),
            file: self.file.to_string(),
            line,
        });
    }

    /// 产出端点节点;同一 ID 只留第一次(扫描按行序,故保留最早定义行),并透传
    /// 契约文档摘要与显式废弃标记。
    ///
    /// 返回 `true` 表示本次新加,调用方可以据此决定是否继续补边。
    pub(crate) fn endpoint_with_meta(
        &mut self,
        id: &str,
        line: u32,
        signature: Option<&str>,
        doc: Option<&str>,
        deprecated: bool,
    ) -> bool {
        if !self.endpoints.insert(id.to_string()) {
            return false;
        }
        let Some(node) = canonical_node_with_meta(
            NodeKind::ApiEndpoint,
            id,
            self.file,
            line,
            signature,
            doc,
            deprecated,
        ) else {
            self.endpoints.remove(id);
            return false;
        };
        self.nodes.push(node);
        true
    }

    /// 登记一条 HTTP 路由:端点节点 + 段前缀 Trie 一次性完成,并透传路由注册处的
    /// 显式废弃标记等元数据。
    ///
    /// 返回 `(端点 ID, 是否首次注册)`。归一之后相同的 pattern(`/users/:id` 与
    /// `/users/{userId}`)只留第一次,调用方据此不再补第二条 `handled_by`;
    /// 端点身份仍由 [`karta_index::http_endpoint_id`] 决定:段归一读不全时**只是不参与
    /// 段匹配**,端点本身照常产出(宁漏不猜,但不丢可核实的端点)。
    pub(crate) fn route_with_meta(
        &mut self,
        method: &str,
        raw_path: &str,
        line: u32,
        doc: Option<&str>,
        deprecated: bool,
    ) -> Option<(String, bool)> {
        let method = normalize_http_method(method)?;
        let id = http_endpoint_id(&method, raw_path)?;
        // 段归一读不全的路径不参与匹配(`None` 视为"这次没有段级新信息"),
        // 端点身份仍由 `http_endpoint_id` 决定,可核实的端点照常产出。
        let pattern_new =
            Segments::parse(raw_path).is_none_or(|segments| self.routes.insert(&method, &segments));
        let first = self.endpoint_with_meta(&id, line, None, doc, deprecated) && pattern_new;
        Some((id, first))
    }

    /// 客户端调用的目标端点 ID。
    ///
    /// 先在本文件已登记的路由里逐段匹配:命中就用注册的 pattern(例如 `/users/42`
    /// 落到 `/users/{param}`),让 `calls_endpoint` 一次连上真实端点;没命中就保留调用处
    /// 自己的规范路径——**跨文件**参数路由由核心链接阶段的全仓段 Trie 汇合,两边都没命中
    /// 才成为盲区。绝不跨段猜一条相近的路由。
    pub(crate) fn calls_target(&self, method: &str, canonical_path: &str) -> Option<String> {
        let method = normalize_http_method(method)?;
        if let Some(segments) = Segments::parse(canonical_path)
            && let Some(pattern) = self.routes.lookup(&method, &segments)
            && let Some(id) = http_endpoint_id(&method, pattern)
        {
            return Some(id);
        }
        http_endpoint_id(&method, canonical_path)
    }

    /// 产出 `endpoint --[handled_by]--> 处理函数/文件`。
    ///
    /// - 具名 handler 在本文件唯一同名函数/方法时直接落 `EXTRACTED` 边;
    /// - 本文件找不到(或多义)时发 [`Relation::HandledBy`] 未解析引用,交给链接阶段按
    ///   "唯一名 + 语言隔离"跨文件解析;多义/无候选就**不落边**,既不猜也不制造
    ///   无法核实的 `handled_by`;
    /// - 内联分发(闭包/表达式/分发 arm)落到注册处所属函数,找不到才落到文件节点。
    pub(crate) fn handled_by(&mut self, endpoint: &str, line: u32, handler: Handler<'_>) {
        let Handler::Named { qualifier, name } = handler else {
            let owner = if matches!(handler, Handler::Next) {
                self.owner_after(line)
            } else {
                self.owner(line)
            };
            self.handled_edge(endpoint, line, owner);
            return;
        };
        if let Some(dst) = self.same_file_symbol(name) {
            self.handled_edge(endpoint, line, dst);
            return;
        }
        let key = (endpoint.to_string(), name.to_string(), line);
        if !self.handled_refs.insert(key) {
            return;
        }
        // handler 只能靠"唯一同名 + 语言隔离"跨文件解析:这是名称启发式,不抬精度。
        self.unresolved.push(UnresolvedRef {
            scope: Default::default(),
            provenance: Provenance::HeuristicAst,
            src: endpoint.to_string(),
            relation: Relation::HandledBy,
            name: name.to_string(),
            qualifier: qualifier.to_string(),
            method_owner: None,
            file: self.file.to_string(),
            line,
        });
    }

    /// 落一条 `EXTRACTED` 的 `handled_by` 边。
    fn handled_edge(&mut self, endpoint: &str, line: u32, dst: String) {
        let key = (endpoint.to_string(), dst.clone(), line);
        if !self.handled.insert(key) {
            return;
        }
        self.edges.push(Edge {
            scope: Default::default(),
            provenance: STATIC_PROVENANCE,
            src: endpoint.to_string(),
            dst,
            relation: Relation::HandledBy,
            confidence: Confidence::Extracted,
            file: Some(self.file.to_string()),
            line,
        });
    }

    /// 产出 `函数/文件 --[calls_endpoint]--> endpoint` 的未解析引用。
    ///
    /// 目标 ID 由调用处字面量路径经段归一/段级匹配得到,属静态归一化事实。
    pub(crate) fn calls_endpoint(&mut self, id: &str, line: u32) {
        let src = self.owner(line);
        let key = (src.clone(), id.to_string(), line);
        if !self.calls.insert(key) {
            return;
        }
        self.unresolved.push(UnresolvedRef {
            scope: Default::default(),
            provenance: STATIC_PROVENANCE,
            src,
            relation: Relation::CallsEndpoint,
            name: id.to_string(),
            qualifier: String::new(),
            method_owner: None,
            file: self.file.to_string(),
            line,
        });
    }

    /// 产出语言无关的 `table:` 节点;同一 ID 只留第一次(保留最早定义行)。
    ///
    /// 只有定义方(DDL/ORM Schema)可以调用;读写方一律发引用,避免多端互相覆盖。
    pub(crate) fn table_node(&mut self, id: &str, line: u32, signature: Option<&str>) -> bool {
        if !self.tables.insert(id.to_string()) {
            return false;
        }
        let Some(node) = canonical_node(NodeKind::DbTable, id, self.file, line, signature) else {
            self.tables.remove(id);
            return false;
        };
        self.nodes.push(node);
        true
    }

    /// 读表引用:src 取最内层所属函数/方法,找不到落文件节点。
    pub(crate) fn read_table(&mut self, id: &str, line: u32) {
        let src = self.owner(line);
        self.table_ref_from(&src, Relation::ReadsTable, id, line);
    }

    /// 写表引用:src 取最内层所属函数/方法,找不到落文件节点。
    pub(crate) fn write_table(&mut self, id: &str, line: u32) {
        let src = self.owner(line);
        self.table_ref_from(&src, Relation::WritesTable, id, line);
    }

    /// 显式指定 src 的表读写引用(迁移脚本固定为 `file:<path>`)。
    ///
    /// 同一 `src + 关系 + 表 + 行` 只发一次:多方言回退或重复扫描不会造重复边。
    /// 读写是**用法**不是契约,精度固定 [`STATIC_PROVENANCE`]。
    pub(crate) fn table_ref_from(&mut self, src: &str, relation: Relation, id: &str, line: u32) {
        let key = (src.to_string(), relation.as_str(), id.to_string(), line);
        if !self.table_uses.insert(key) {
            return;
        }
        self.unresolved.push(UnresolvedRef {
            scope: Default::default(),
            provenance: STATIC_PROVENANCE,
            src: src.to_string(),
            relation,
            name: id.to_string(),
            qualifier: String::new(),
            method_owner: None,
            file: self.file.to_string(),
            line,
        });
    }

    /// 外键引用:子表 → 父表(两端都是规范 `table:` ID)。
    ///
    /// 子表节点必须已经存在(定义方或其它文件的分片);真正缺失时由链接阶段丢弃,
    /// 不会凭空造一条没有起点的边。自引用外键由核心链接阶段跳过,这里直接不发。
    ///
    /// 外键只可能来自 schema 声明,是数据模型契约本身,精度固定 [`SCHEMA_PROVENANCE`]。
    pub(crate) fn foreign_key(&mut self, child: &str, parent: &str, line: u32) {
        if child == parent {
            return;
        }
        let key = (child.to_string(), parent.to_string(), line);
        if !self.foreign_keys.insert(key) {
            return;
        }
        self.unresolved.push(UnresolvedRef {
            scope: Default::default(),
            provenance: SCHEMA_PROVENANCE,
            src: child.to_string(),
            relation: Relation::ForeignKey,
            name: parent.to_string(),
            qualifier: String::new(),
            method_owner: None,
            file: self.file.to_string(),
            line,
        });
    }

    /// 登记一条结构化列事实；`table` 为规范 `table:` ID。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn data_column(
        &mut self,
        table: &str,
        name: &str,
        ty: &str,
        primary_key: bool,
        foreign_key: bool,
        ordinal: u32,
        total_columns: u32,
        line: u32,
    ) {
        self.data_columns.push(DataColumnFact {
            table: table.to_string(),
            name: name.to_string(),
            ty: ty.to_string(),
            primary_key,
            foreign_key,
            ordinal,
            total_columns,
            file: self.file.to_string(),
            line,
        });
    }

    /// 登记一条带列级绑定的外键 / SQL JOIN 事实。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn data_relation(
        &mut self,
        kind: DataRelationKind,
        src_table: &str,
        dst_table: &str,
        source_column: Option<&str>,
        target_column: Option<&str>,
        line: u32,
    ) {
        if src_table == dst_table {
            return;
        }
        self.data_relations.push(DataRelationFact {
            kind,
            src_table: src_table.to_string(),
            dst_table: dst_table.to_string(),
            source_column: source_column.map(str::to_string),
            target_column: target_column.map(str::to_string),
            file: self.file.to_string(),
            line,
        });
    }

    /// 产出权威事件通道节点;同一 ID 只留第一次(AsyncAPI 定义方专用)。
    ///
    /// 与 [`Self::table_node`] 同口径:源码里的发布方/消费方只发引用,缺定义由链接阶段
    /// 物化占位节点,避免多端互相覆盖。
    pub(crate) fn event_channel(&mut self, id: &str, line: u32, signature: Option<&str>) -> bool {
        if !self.events.insert(id.to_string()) {
            return false;
        }
        let Some(node) = canonical_node(NodeKind::EventChannel, id, self.file, line, signature)
        else {
            self.events.remove(id);
            return false;
        };
        self.nodes.push(node);
        true
    }

    /// 发布事件:`函数/文件 --[publishes_event]--> event:<broker>:<topic>`。
    ///
    /// 通道可能还没被任何 AsyncAPI 定义,链接阶段会按"字典序首个发布方"物化占位。
    pub(crate) fn publishes_event(&mut self, id: &str, line: u32) {
        let src = self.owner(line);
        let key = (
            src.clone(),
            Relation::PublishesEvent.as_str(),
            id.to_string(),
            line,
        );
        if !self.event_uses.insert(key) {
            return;
        }
        self.unresolved.push(UnresolvedRef {
            scope: Default::default(),
            provenance: STATIC_PROVENANCE,
            src,
            relation: Relation::PublishesEvent,
            name: id.to_string(),
            qualifier: String::new(),
            method_owner: None,
            file: self.file.to_string(),
            line,
        });
    }

    /// 订阅事件:`event:<broker>:<topic> --[subscribes_event]--> 消费函数/文件`。
    ///
    /// 与其它引用相反:这里的 `src` 是规范通道(可能尚未存在),`name` 才是要解析的
    /// 消费方符号。链接阶段先按"字典序首个发布方、否则首个消费方"物化通道,再按普通
    /// 符号解析消费者——否则孤儿消费者(没有发布方)整条边会丢。
    ///
    /// 内联/下一函数消费者写的是**节点 ID**,属静态归一化事实;具名回调只能靠名称
    /// 跨文件解析,保持 [`Provenance::HeuristicAst`] 不抬精度。
    pub(crate) fn subscribes_event(&mut self, id: &str, line: u32, consumer: Handler<'_>) {
        // 内联消费者直接把**节点 ID** 写成引用目标(链接阶段优先按 ID 命中),
        // 具名回调才走"名字 + 限定路径"的普通符号解析。
        let (name, qualifier, provenance): (String, String, Provenance) = match consumer {
            Handler::Named { name, qualifier } => (
                name.to_string(),
                qualifier.to_string(),
                Provenance::HeuristicAst,
            ),
            Handler::Inline => (self.owner(line), String::new(), STATIC_PROVENANCE),
            Handler::Next => (self.owner_after(line), String::new(), STATIC_PROVENANCE),
        };
        let key = (
            id.to_string(),
            Relation::SubscribesEvent.as_str(),
            name.to_string(),
            line,
        );
        if !self.event_uses.insert(key) {
            return;
        }
        self.unresolved.push(UnresolvedRef {
            scope: Default::default(),
            provenance,
            src: id.to_string(),
            relation: Relation::SubscribesEvent,
            name,
            qualifier,
            method_owner: None,
            file: self.file.to_string(),
            line,
        });
    }

    /// 注解下方的第一个函数/方法(行号 ≥ `line` 的最小者),没有就退回 [`Self::owner`]。
    ///
    /// Spring 的 `@KafkaListener` 写在方法上方,注解行本身不属于任何函数;用"下方第一个"
    /// 才能把消费者落到真实方法上,而不是落到类或文件。
    pub(crate) fn owner_after(&self, line: u32) -> String {
        let mut best: Option<&Node> = None;
        for node in self.existing {
            if node.file != self.file
                || !matches!(node.kind, NodeKind::Function | NodeKind::Method)
                || node.line < line
            {
                continue;
            }
            let better = match best {
                None => true,
                Some(current) => {
                    (node.line, node.id.as_str()) < (current.line, current.id.as_str())
                }
            };
            if better {
                best = Some(node);
            }
        }
        best.map_or_else(|| self.owner(line), |node| node.id.clone())
    }

    /// 最内层所属函数/方法;没有就落到文件节点。
    pub(crate) fn owner(&self, line: u32) -> String {
        let mut best: Option<&Node> = None;
        for node in self.existing {
            if node.file != self.file
                || !matches!(node.kind, NodeKind::Function | NodeKind::Method)
                || node.line == 0
                || node.line > line
                || line > node.end_line.max(node.line)
            {
                continue;
            }
            let better = match best {
                None => true,
                Some(current) => {
                    (
                        node.line,
                        std::cmp::Reverse(node.end_line),
                        node.id.as_str(),
                    ) > (
                        current.line,
                        std::cmp::Reverse(current.end_line),
                        current.id.as_str(),
                    )
                }
            };
            if better {
                best = Some(node);
            }
        }
        best.map_or_else(|| format!("file:{}", self.file), |node| node.id.clone())
    }

    /// 本文件唯一的同名函数/方法;0 个或多个返回 `None`。
    fn same_file_symbol(&self, name: &str) -> Option<String> {
        let mut found: Option<&Node> = None;
        for node in self.existing {
            if node.file != self.file
                || node.label != name
                || !matches!(node.kind, NodeKind::Function | NodeKind::Method)
            {
                continue;
            }
            if found.is_some() {
                // 同名重载/重复定义:不猜。
                return None;
            }
            found = Some(node);
        }
        found.map(|node| node.id.clone())
    }

    /// 完成分片。
    pub(crate) fn finish(self) -> FileFragment {
        FileFragment {
            nodes: self.nodes,
            edges: self.edges,
            unresolved: self.unresolved,
            flow_facts: FlowFileFacts {
                data_columns: self.data_columns,
                data_relations: self.data_relations,
                ..FlowFileFacts::default()
            },
            mounts: self.mounts,
        }
    }
}
