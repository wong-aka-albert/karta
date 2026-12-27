//! 引擎无关的单文件抽取纪律层。
//!
//! 本文件包含:
//! - [`make_symbol_id`]/[`dir_of`]/[`strip_quotes`] —稳定 ID 与路径字符串纯函数;
//! - [`LocalBindings`] —局部绑定与显式类型标注;
//! - [`FragmentBuilder`] —作用域栈、本文件符号表、同文件消歧与统一产出(去重由索引层完成)。
//!
//! 边界:不感知任何 AST 节点、语法库或磁盘路径。语言 crate 各自驱动遍历,
//! 只把「这个符号叫什么、在哪一行、属于哪个作用域」交给本模块,由它保证
//! 图谱协议(稳定 ID、`EXTRACTED` 边、多义丢弃、内建过滤)在六门语言间一致。

use std::collections::{HashMap, HashSet};

use crate::extract::{FileFragment, UnresolvedRef};
use karta_model::graph::{
    Confidence, Edge, EdgeScope, Node, NodeId, NodeKind, Provenance, Relation,
};

/// 限定路径解析策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualifierPolicy {
    /// 通用策略(JS/TS/Python/C++/Java/Go):
    /// `qualifier` 至少保留 1 个限定段(禁止退化成「当前作用域 + 名字」),
    /// 过滤 `self` / `cls` 段后匹配 `scope + qualifier[..depth]` 与 `qualifier.last()`。
    Standard,
    /// Rust 路径策略:
    /// 处理前导 `crate`(清零基作用域并允许退到根)、`self`(保留当前基作用域并允许退到根)、
    /// `super`(弹栈并允许退到根)、`Self`(展开当前类型作用域并允许退到根);
    /// 不含上述显式前缀时同样强制至少保留 1 个限定段,防止 `Cell::new()` 误连 `App::new`。
    RustPath,
}

/// 本文件已登记的一个符号摘要(只读查询用)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredItem {
    /// 短名。
    pub name: String,
    /// 稳定节点 ID。
    pub id: NodeId,
    /// 种类。
    pub kind: NodeKind,
}

/// 函数/方法体内的局部变量与显式类型标注。
#[derive(Debug, Default, Clone)]
pub struct LocalBindings {
    names: HashSet<String>,
    types: HashMap<String, String>,
}

impl LocalBindings {
    /// 空绑定表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录局部名与可选静态类型;跳过空名与非字母/下划线开头的噪声文本。
    pub fn note(&mut self, name: &str, ty: Option<String>) {
        let name = name.trim();
        if name.is_empty()
            || !name
                .chars()
                .next()
                .is_some_and(|ch| ch.is_alphabetic() || ch == '_')
        {
            return;
        }
        if let Some(ty) = ty.filter(|ty| !ty.is_empty()) {
            self.types.insert(name.to_string(), ty);
        }
        self.names.insert(name.to_string());
    }

    /// 是否是当前函数体内的局部变量/参数/闭包绑定(命中时自由调用不得连到同名全局函数)。
    pub fn contains(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    /// 查询变量的显式类型短名(用于 `store.get()` 等已知 receiver 方法调用)。
    pub fn type_of(&self, name: &str) -> Option<&str> {
        self.types.get(name).map(String::as_str)
    }
}

/// 工作区相对路径的目录部分(`/` 分隔,无目录返回 `""`)。
pub fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// 去掉字面量首尾成对单/双引号(并 trim 空白)。
pub fn strip_quotes(text: &str) -> &str {
    let text = text.trim();
    text.strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            text.strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        })
        .unwrap_or(text)
}

/// 由文件相对路径、作用域链与符号名拼装稳定 [`NodeId`]。
///
/// - `scope` 为空 → `<file>::<name>`
/// - `scope` 非空 → `<file>::<scope.join("::")>::<name>`
pub fn make_symbol_id(file: &str, scope: &[String], name: &str) -> NodeId {
    if scope.is_empty() {
        format!("{file}::{name}")
    } else {
        format!("{file}::{scope}::{name}", scope = scope.join("::"))
    }
}

/// 单文件抽取构建器(封装图谱协议纪律,不持有遍历控制流)。
#[derive(Debug)]
pub struct FragmentBuilder<'a> {
    file: &'a str,
    language: &'static str,
    scope: Vec<String>,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    unresolved: Vec<UnresolvedRef>,
    items: Vec<DeclaredItem>,
    known: HashSet<NodeId>,
    types: HashMap<String, Vec<NodeId>>,
}

impl<'a> FragmentBuilder<'a> {
    /// 新建构建器。
    pub fn new(file: &'a str, language: &'static str) -> Self {
        Self {
            file,
            language,
            scope: Vec::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
            unresolved: Vec::new(),
            items: Vec::new(),
            known: HashSet::new(),
            types: HashMap::new(),
        }
    }

    /// 本文件的工作区相对路径。
    pub fn file(&self) -> &'a str {
        self.file
    }

    // ---- 作用域栈管理(各语言遍历器自主驱动) ---------------------------------

    /// 当前作用域链。
    pub fn scope(&self) -> &[String] {
        &self.scope
    }

    /// 压入一段作用域。
    pub fn push_scope(&mut self, segment: String) {
        self.scope.push(segment);
    }

    /// 弹出最后一段作用域。
    pub fn pop_scope(&mut self) -> Option<String> {
        self.scope.pop()
    }

    /// 当前作用域深度。
    pub fn scope_len(&self) -> usize {
        self.scope.len()
    }

    /// 截断到指定深度(容器遍历提前返回时复位用)。
    pub fn truncate_scope(&mut self, len: usize) {
        self.scope.truncate(len);
    }

    // ---- 符号表与预扫描 -------------------------------------------------------

    /// 在预扫描阶段登记「本文件定义的类型名 → 节点 ID」(供定义感知内建过滤与 `impl` 归属)。
    pub fn prescan_type(&mut self, name: &str, id: &NodeId) {
        self.types
            .entry(name.to_string())
            .or_default()
            .push(id.clone());
    }

    /// 本文件是否声明了同名类型(命中时即使名字在内建表中也不得过滤)。
    pub fn has_local_type(&self, name: &str) -> bool {
        self.types.contains_key(name)
    }

    /// 若本文件恰有一个同名类型,返回其 [`NodeId`](Rust 跨/同文件 `impl` 归属判定)。
    pub fn unique_type(&self, name: &str) -> Option<NodeId> {
        match self.types.get(name)?.as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        }
    }

    /// 当前是否已产出该 [`NodeId`]。
    pub fn contains_node(&self, id: &NodeId) -> bool {
        self.known.contains(id)
    }

    /// 构造标准 [`NodeId`] 并写入节点,同时登记到本文件符号表。
    ///
    /// `end_line` 至少等于 `line`,`language` 取构建器创建时的语言标签。
    pub fn push_symbol(
        &mut self,
        id: NodeId,
        name: &str,
        kind: NodeKind,
        line: u32,
        end_line: u32,
        signature: Option<String>,
    ) -> NodeId {
        self.push_symbol_with_meta(id, name, kind, line, end_line, signature, None, false)
    }

    /// 同 [`Self::push_symbol`],并透传源码文档摘要与显式废弃标记。
    #[allow(clippy::too_many_arguments)]
    pub fn push_symbol_with_meta(
        &mut self,
        id: NodeId,
        name: &str,
        kind: NodeKind,
        line: u32,
        end_line: u32,
        signature: Option<String>,
        doc: Option<String>,
        deprecated: bool,
    ) -> NodeId {
        self.nodes.push(Node {
            id: id.clone(),
            label: name.to_string(),
            kind,
            file: self.file.to_string(),
            line,
            end_line: end_line.max(line),
            signature,
            language: Some(self.language.to_string()),
            doc,
            deprecated,
        });
        self.known.insert(id.clone());
        self.items.push(DeclaredItem {
            name: name.to_string(),
            id: id.clone(),
            kind,
        });
        id
    }

    // ---- 边与未解析引用 -------------------------------------------------------

    /// 写入一条置信度为 `EXTRACTED` 的生产代码边。
    pub fn push_edge(&mut self, src: NodeId, dst: NodeId, relation: Relation, line: u32) {
        self.push_scoped_edge(src, dst, relation, line, EdgeScope::Production);
    }

    /// 写入一条带使用场景的 `EXTRACTED` 边。
    pub fn push_scoped_edge(
        &mut self,
        src: NodeId,
        dst: NodeId,
        relation: Relation,
        line: u32,
        scope: EdgeScope,
    ) {
        self.edges.push(Edge {
            src,
            dst,
            relation,
            confidence: Confidence::Extracted,
            file: Some(self.file.to_string()),
            line,
            scope,
            provenance: Provenance::HeuristicAst,
        });
    }

    /// `add_scoped_edge` 为方案约定的别名，语义与 [`Self::push_scoped_edge`] 相同。
    pub fn add_scoped_edge(
        &mut self,
        src: NodeId,
        dst: NodeId,
        relation: Relation,
        line: u32,
        scope: EdgeScope,
    ) {
        self.push_scoped_edge(src, dst, relation, line, scope);
    }

    /// 写入文件级导入边:`file:<self.file>` --[imports]--> `file:<target>`。
    ///
    /// `target` 原样拼接,**不剥离尾斜杠**:Go/Java 的包级目录候选以 `/` 结尾,
    /// 由 `karta_index::index` 负责归一化成 `dir:<path>`。
    pub fn push_file_import(&mut self, target: &str, line: u32) {
        self.push_file_import_scoped(target, line, EdgeScope::Production);
    }

    /// 写入带使用场景的文件级导入边。
    pub fn push_file_import_scoped(&mut self, target: &str, line: u32, scope: EdgeScope) {
        self.edges.push(Edge {
            src: format!("file:{}", self.file),
            dst: format!("file:{target}"),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some(self.file.to_string()),
            line,
            scope,
            provenance: Provenance::HeuristicAst,
        });
    }

    /// 写入通配重导出依赖：`file:<self.file>` --[references]--> `file:<target>`。
    ///
    /// `mod x;` 只是把子模块挂进模块树；`pub use x::*` 则真实依赖并转发子模块全部声明。
    /// 通配没有单一符号可指向，只能记文件级事实；具名重导出走常规符号级 `references`。
    pub fn push_file_wildcard_reexport_scoped(
        &mut self,
        target: &str,
        line: u32,
        scope: EdgeScope,
    ) {
        self.edges.push(Edge {
            src: format!("file:{}", self.file),
            dst: format!("file:{target}"),
            relation: Relation::References,
            confidence: Confidence::Extracted,
            file: Some(self.file.to_string()),
            line,
            scope,
            provenance: Provenance::HeuristicAst,
        });
    }

    /// 压入一条待跨文件链接的 [`UnresolvedRef`]。
    pub fn push_unresolved(
        &mut self,
        src: &NodeId,
        relation: Relation,
        name: &str,
        qualifier: &str,
        line: u32,
    ) {
        self.push_unresolved_scoped(src, relation, name, qualifier, line, EdgeScope::Production);
    }

    /// 压入一条带使用场景的待跨文件链接引用。
    pub fn push_unresolved_scoped(
        &mut self,
        src: &NodeId,
        relation: Relation,
        name: &str,
        qualifier: &str,
        line: u32,
        scope: EdgeScope,
    ) {
        self.unresolved.push(UnresolvedRef {
            src: src.clone(),
            relation,
            name: name.to_string(),
            qualifier: qualifier.to_string(),
            method_owner: None,
            file: self.file.to_string(),
            line,
            scope,
            provenance: Provenance::HeuristicAst,
        });
    }

    /// 压入一条带静态接收者类型的跨文件方法引用。
    pub fn push_method_unresolved_scoped(
        &mut self,
        src: &NodeId,
        name: &str,
        owner: &str,
        line: u32,
        scope: EdgeScope,
    ) {
        self.unresolved.push(UnresolvedRef {
            src: src.clone(),
            relation: Relation::Calls,
            name: name.to_string(),
            qualifier: owner.to_string(),
            method_owner: Some(owner.to_string()),
            file: self.file.to_string(),
            line,
            scope,
            provenance: Provenance::HeuristicAst,
        });
    }

    // ---- 统一消歧与发射原语 ---------------------------------------------------

    /// 按「词法作用域链(`qualifier` 为空)→ 限定路径([`QualifierPolicy`])→ 本文件唯一同名」
    /// 在本文件内解析兼容种类的目标节点:
    /// - [`Relation::Calls`] 仅匹配 `Function | Method`
    /// - 其余关系仅匹配 `Struct | Enum | Trait | TypeAlias`
    pub fn resolve_in_file(
        &self,
        name: &str,
        qualifier: &str,
        scope: &[String],
        relation: Relation,
        policy: QualifierPolicy,
    ) -> Option<NodeId> {
        let accepts = |kind: NodeKind| match relation {
            Relation::Calls => matches!(kind, NodeKind::Function | NodeKind::Method),
            _ => matches!(
                kind,
                NodeKind::Struct | NodeKind::Enum | NodeKind::Trait | NodeKind::TypeAlias
            ),
        };
        let known_accepts = |id: &str| {
            self.known.contains(id)
                && self
                    .items
                    .iter()
                    .any(|item| item.id == id && accepts(item.kind))
        };
        if qualifier.is_empty() {
            for depth in (0..=scope.len()).rev() {
                let id = make_symbol_id(self.file, &scope[..depth], name);
                if known_accepts(&id) {
                    return Some(id);
                }
            }
            let matches: Vec<&DeclaredItem> = self
                .items
                .iter()
                .filter(|item| item.name == name && accepts(item.kind))
                .collect();
            return match matches.len() {
                1 => Some(matches[0].id.clone()),
                _ => None,
            };
        }
        match policy {
            QualifierPolicy::Standard => {
                let segments: Vec<String> = qualifier
                    .split("::")
                    .map(str::trim)
                    .filter(|segment| !segment.is_empty())
                    .filter(|segment| !matches!(*segment, "self" | "cls"))
                    .map(str::to_string)
                    .collect();
                // 至少保留一个限定段:退到 0 会变成「当前作用域 + 名字」,
                // 把 `util.Helper()` 错连成同包的 `Helper`,或把 `Cell::new()` 连成 `App::new`。
                for depth in (1..=segments.len()).rev() {
                    let mut full = scope.to_vec();
                    full.extend(segments[..depth].iter().cloned());
                    let id = make_symbol_id(self.file, &full, name);
                    if known_accepts(&id) {
                        return Some(id);
                    }
                }
                if let Some(last) = segments.last() {
                    let id = make_symbol_id(self.file, std::slice::from_ref(last), name);
                    if known_accepts(&id) {
                        return Some(id);
                    }
                }
                None
            }
            QualifierPolicy::RustPath => {
                let mut base: Vec<String> = scope.to_vec();
                // 只有带 `crate`/`self`/`super`/`Self` 前缀时,「路径为空」才有意义;
                // 普通类型限定(`Cell::new`)退到 depth 0 会变成「当前作用域 + 名字」,
                // 把 `Cell::new()` 错连成外层的 `App::new`。
                let mut path_prefixed = false;
                let mut segments: Vec<String> = qualifier
                    .split("::")
                    .map(str::trim)
                    .filter(|segment| !segment.is_empty())
                    .map(str::to_string)
                    .collect();
                while let Some(first) = segments.first().cloned() {
                    match first.as_str() {
                        "crate" => {
                            segments.remove(0);
                            base.clear();
                            path_prefixed = true;
                        }
                        "self" => {
                            segments.remove(0);
                            path_prefixed = true;
                        }
                        "super" => {
                            segments.remove(0);
                            base.pop();
                            path_prefixed = true;
                        }
                        "Self" => {
                            path_prefixed = true;
                            segments.remove(0);
                            if let Some(owner) = scope.last() {
                                base = scope[..scope.len() - 1].to_vec();
                                segments.insert(0, owner.clone());
                            }
                        }
                        _ => break,
                    }
                }
                let shallowest = usize::from(!path_prefixed);
                for depth in (shallowest..=segments.len()).rev() {
                    let mut full = base.clone();
                    full.extend(segments[..depth].iter().cloned());
                    let id = make_symbol_id(self.file, &full, name);
                    if known_accepts(&id) {
                        return Some(id);
                    }
                }
                if let Some(last) = segments.last() {
                    let id = make_symbol_id(self.file, std::slice::from_ref(last), name);
                    if known_accepts(&id) {
                        return Some(id);
                    }
                }
                None
            }
        }
    }

    /// 统一发射调用边或未解析引用。
    ///
    /// - 空名直接返回;
    /// - `check_locals == true` 且命中 [`LocalBindings::contains`] 时直接丢弃(局部变量/闭包防撞车);
    /// - 否则 [`Self::resolve_in_file`] 命中落 `EXTRACTED` 边,未命中记录 [`UnresolvedRef`]。
    #[allow(clippy::too_many_arguments)]
    pub fn emit_call(
        &mut self,
        owner: &NodeId,
        scope: &[String],
        locals: &LocalBindings,
        check_locals: bool,
        name: &str,
        qualifier: &str,
        line: u32,
        policy: QualifierPolicy,
    ) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        if check_locals && locals.contains(name) {
            return;
        }
        if let Some(target) = self.resolve_in_file(name, qualifier, scope, Relation::Calls, policy)
        {
            self.push_edge(owner.clone(), target, Relation::Calls, line);
            return;
        }
        self.push_unresolved(owner, Relation::Calls, name, qualifier, line);
    }

    /// 统一发射类型关系(`references` / `has_field` / `implements` / `inherits`)。
    ///
    /// - 空名或 `Self`/`self`/`cls`/`this` 跳过;
    /// - 定义感知过滤:若 `is_builtin` 为真且 [`Self::has_local_type`] 为假则跳过;
    /// - 命中且 `target != *owner` 落 `EXTRACTED` 边,否则记录 [`UnresolvedRef`];
    /// - `target == *owner` 时直接跳过且不记引用(避免自引用循环噪音)。
    #[allow(clippy::too_many_arguments)]
    pub fn emit_type_relation(
        &mut self,
        owner: &NodeId,
        name: &str,
        qualifier: &str,
        relation: Relation,
        line: u32,
        is_builtin: bool,
        policy: QualifierPolicy,
    ) {
        let name = name.trim();
        if name.is_empty() || matches!(name, "Self" | "self" | "cls" | "this") {
            return;
        }
        if is_builtin && !self.has_local_type(name) {
            return;
        }
        let scope = self.scope.clone();
        if let Some(target) = self.resolve_in_file(name, qualifier, &scope, relation, policy) {
            if target != *owner {
                self.push_edge(owner.clone(), target, relation, line);
            }
            return;
        }
        self.push_unresolved(owner, relation, name, qualifier, line);
    }

    /// 结束单文件抽取,返回 [`FileFragment`]。
    pub fn finish(self) -> FileFragment {
        FileFragment {
            nodes: self.nodes,
            edges: self.edges,
            unresolved: self.unresolved,
            flow_facts: karta_model::pipeline::FlowFileFacts::default(),
            mounts: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_string()).collect()
    }

    fn builder_with_items() -> FragmentBuilder<'static> {
        let mut builder = FragmentBuilder::new("src/lib.rs", "rust");
        builder.push_symbol(
            "src/lib.rs::App".into(),
            "App",
            NodeKind::Struct,
            1,
            9,
            None,
        );
        builder.push_symbol(
            "src/lib.rs::App::new".into(),
            "new",
            NodeKind::Method,
            2,
            4,
            None,
        );
        builder.push_symbol(
            "src/lib.rs::Cell".into(),
            "Cell",
            NodeKind::Struct,
            11,
            19,
            None,
        );
        builder.push_symbol(
            "src/lib.rs::Cell::new".into(),
            "new",
            NodeKind::Method,
            12,
            14,
            None,
        );
        builder
    }

    fn scope_with_outer_new() -> FragmentBuilder<'static> {
        let mut builder = FragmentBuilder::new("src/lib.rs", "rust");
        builder.push_symbol(
            "src/lib.rs::new".into(),
            "new",
            NodeKind::Function,
            1,
            3,
            None,
        );
        builder.push_symbol(
            "src/lib.rs::App".into(),
            "App",
            NodeKind::Struct,
            5,
            9,
            None,
        );
        builder.push_symbol(
            "src/lib.rs::App::new".into(),
            "new",
            NodeKind::Method,
            6,
            8,
            None,
        );
        builder.push_symbol(
            "src/lib.rs::Cell".into(),
            "Cell",
            NodeKind::Struct,
            11,
            19,
            None,
        );
        builder.push_symbol(
            "src/lib.rs::Cell::new".into(),
            "new",
            NodeKind::Method,
            12,
            14,
            None,
        );
        builder
    }

    #[test]
    fn make_symbol_id_is_stable() {
        assert_eq!(make_symbol_id("a.rs", &[], "f"), "a.rs::f");
        assert_eq!(make_symbol_id("a.rs", &scope(&["M"]), "f"), "a.rs::M::f");
    }

    #[test]
    fn dir_and_quotes() {
        assert_eq!(dir_of("src/app/main.js"), "src/app");
        assert_eq!(dir_of("main.js"), "");
        assert_eq!(strip_quotes("\"x/y\""), "x/y");
        assert_eq!(strip_quotes("'x'"), "x");
        assert_eq!(strip_quotes("x"), "x");
    }

    #[test]
    fn local_bindings_filter_noise() {
        let mut locals = LocalBindings::new();
        locals.note("store", Some("Store".into()));
        locals.note("42", None);
        locals.note("", None);
        assert!(locals.contains("store"));
        assert_eq!(locals.type_of("store"), Some("Store"));
        assert!(!locals.contains("42"));
        assert!(!locals.contains(""));
        assert_eq!(locals.type_of("missing"), None);
    }

    #[test]
    fn scope_chain_finds_nested_symbol() {
        let builder = builder_with_items();
        let hit = builder.resolve_in_file(
            "new",
            "",
            &scope(&["App"]),
            Relation::Calls,
            QualifierPolicy::RustPath,
        );
        assert_eq!(hit.as_deref(), Some("src/lib.rs::App::new"));
    }

    #[test]
    fn kind_filter_keeps_calls_off_types() {
        let builder = builder_with_items();
        // `App` 是类型,`Calls` 只认函数/方法,不能连。
        assert!(
            builder
                .resolve_in_file("App", "", &[], Relation::Calls, QualifierPolicy::RustPath)
                .is_none()
        );
        assert_eq!(
            builder
                .resolve_in_file(
                    "App",
                    "",
                    &[],
                    Relation::References,
                    QualifierPolicy::RustPath
                )
                .as_deref(),
            Some("src/lib.rs::App")
        );
    }

    #[test]
    fn rust_path_needs_explicit_prefix_to_reach_root() {
        let builder = scope_with_outer_new();
        // `Cell::new()` 连到 `Cell::new`,不得退化成「当前作用域 + new」。
        assert_eq!(
            builder
                .resolve_in_file(
                    "new",
                    "Cell",
                    &scope(&["App"]),
                    Relation::Calls,
                    QualifierPolicy::RustPath
                )
                .as_deref(),
            Some("src/lib.rs::Cell::new")
        );
        // 带 `crate::` 前缀才允许落到根作用域。
        assert_eq!(
            builder
                .resolve_in_file(
                    "new",
                    "crate",
                    &scope(&["App"]),
                    Relation::Calls,
                    QualifierPolicy::RustPath
                )
                .as_deref(),
            Some("src/lib.rs::new")
        );
    }

    #[test]
    fn super_pops_scope() {
        let builder = scope_with_outer_new();
        assert_eq!(
            builder
                .resolve_in_file(
                    "new",
                    "super",
                    &scope(&["App"]),
                    Relation::Calls,
                    QualifierPolicy::RustPath
                )
                .as_deref(),
            Some("src/lib.rs::new")
        );
    }

    #[test]
    fn standard_policy_drops_depth_zero() {
        // `util.Helper()` 不能连到同包 `Helper`(限定段至少保留 1 个)。
        let mut builder = FragmentBuilder::new("pkg/app/app.go", "go");
        builder.push_symbol(
            "pkg/app/app.go::app::Helper".into(),
            "Helper",
            NodeKind::Function,
            3,
            5,
            None,
        );
        assert!(
            builder
                .resolve_in_file(
                    "Helper",
                    "util",
                    &scope(&["app"]),
                    Relation::Calls,
                    QualifierPolicy::Standard
                )
                .is_none()
        );
    }

    #[test]
    fn unique_name_fallback_only_when_unambiguous() {
        let mut builder = FragmentBuilder::new("a.js", "javascript");
        builder.push_symbol("a.js::only".into(), "only", NodeKind::Function, 1, 1, None);
        builder.push_symbol("a.js::A::dup".into(), "dup", NodeKind::Function, 2, 2, None);
        builder.push_symbol("a.js::B::dup".into(), "dup", NodeKind::Function, 3, 3, None);
        assert_eq!(
            builder
                .resolve_in_file("only", "", &[], Relation::Calls, QualifierPolicy::Standard)
                .as_deref(),
            Some("a.js::only")
        );
        // 两个不同作用域里的同名函数:任何一条都不是唯一答案,只能丢。
        assert!(
            builder
                .resolve_in_file(
                    "dup",
                    "",
                    &scope(&["C"]),
                    Relation::Calls,
                    QualifierPolicy::Standard
                )
                .is_none()
        );
    }

    #[test]
    fn emit_call_masks_locals_and_records_unresolved() {
        let mut builder = builder_with_items();
        let owner = "src/lib.rs::App::new".to_string();
        let mut locals = LocalBindings::new();
        locals.note("helper", None);

        // 局部变量同名:不落边也不记引用。
        builder.emit_call(
            &owner,
            &scope(&["App"]),
            &locals,
            true,
            "helper",
            "",
            3,
            QualifierPolicy::RustPath,
        );
        let fragment = builder.finish();
        assert!(fragment.edges.is_empty());
        assert!(fragment.unresolved.is_empty());

        let mut builder = builder_with_items();
        builder.emit_call(
            &owner,
            &scope(&["App"]),
            &LocalBindings::new(),
            true,
            "gone",
            "",
            3,
            QualifierPolicy::RustPath,
        );
        let fragment = builder.finish();
        assert!(fragment.edges.is_empty());
        assert_eq!(fragment.unresolved.len(), 1);
        assert_eq!(fragment.unresolved[0].name, "gone");
        assert_eq!(fragment.unresolved[0].relation, Relation::Calls);
    }

    #[test]
    fn emit_type_relation_filters_builtins_unless_locally_defined() {
        let mut builder = FragmentBuilder::new("a.ts", "typescript");
        let owner = builder.push_symbol("a.ts::A".into(), "A", NodeKind::Struct, 1, 1, None);
        builder.emit_type_relation(
            &owner,
            "String",
            "",
            Relation::References,
            1,
            true,
            QualifierPolicy::Standard,
        );
        assert!(builder.finish().unresolved.is_empty());

        // 本文件定义了同名类型时,内建名不过滤。
        let mut builder = FragmentBuilder::new("a.ts", "typescript");
        let string_id = builder.push_symbol(
            "a.ts::String".into(),
            "String",
            NodeKind::Struct,
            1,
            1,
            None,
        );
        builder.prescan_type("String", &string_id);
        let owner = builder.push_symbol("a.ts::A".into(), "A", NodeKind::Struct, 2, 2, None);
        builder.emit_type_relation(
            &owner,
            "String",
            "",
            Relation::HasField,
            2,
            true,
            QualifierPolicy::Standard,
        );
        let fragment = builder.finish();
        assert_eq!(fragment.edges.len(), 1);
        assert_eq!(fragment.edges[0].relation, Relation::HasField);
        assert_eq!(fragment.edges[0].dst, "a.ts::String");
    }

    #[test]
    fn emit_type_relation_skips_self_reference_without_recording() {
        let mut builder = FragmentBuilder::new("a.ts", "typescript");
        let owner = builder.push_symbol("a.ts::A".into(), "A", NodeKind::Struct, 1, 1, None);
        builder.emit_type_relation(
            &owner,
            "A",
            "",
            Relation::References,
            1,
            false,
            QualifierPolicy::Standard,
        );
        let fragment = builder.finish();
        assert!(fragment.edges.is_empty());
        assert!(fragment.unresolved.is_empty());
    }

    #[test]
    fn file_import_keeps_trailing_slash() {
        let mut builder = FragmentBuilder::new("pkg/app/app.go", "go");
        builder.push_file_import("pkg/util/", 4);
        let fragment = builder.finish();
        assert_eq!(fragment.edges[0].dst, "file:pkg/util/");
        assert_eq!(fragment.edges[0].src, "file:pkg/app/app.go");
    }

    #[test]
    fn push_symbol_normalizes_end_line_and_language() {
        let mut builder = FragmentBuilder::new("a.py", "python");
        builder.push_symbol("a.py::f".into(), "f", NodeKind::Function, 7, 3, None);
        let fragment = builder.finish();
        assert_eq!(fragment.nodes[0].end_line, 7);
        assert_eq!(fragment.nodes[0].language.as_deref(), Some("python"));
        assert!(fragment.nodes[0].signature.is_none());
    }

    #[test]
    fn push_symbol_with_meta_passes_doc_and_deprecated() {
        let mut builder = FragmentBuilder::new("a.rs", "rust");
        builder.push_symbol_with_meta(
            "a.rs::old".into(),
            "old",
            NodeKind::Function,
            3,
            5,
            Some("fn old()".into()),
            Some("Old API.".into()),
            true,
        );
        builder.push_symbol("a.rs::new".into(), "new", NodeKind::Function, 7, 9, None);
        let fragment = builder.finish();
        let old = fragment
            .nodes
            .iter()
            .find(|node| node.id == "a.rs::old")
            .expect("old node");
        assert_eq!(old.doc.as_deref(), Some("Old API."));
        assert!(old.deprecated);
        let new = fragment
            .nodes
            .iter()
            .find(|node| node.id == "a.rs::new")
            .expect("new node");
        assert_eq!(new.doc, None);
        assert!(!new.deprecated);
    }
}
