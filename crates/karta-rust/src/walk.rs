//! Rust 语法树遍历:产出节点、确定的边与待解析引用。
//!
//! 本文件包含:
//! - [`extract`] —单文件入口(预扫描 → 收集条目 → 扫描函数体);
//! - [`Walker`] —遍历状态:待扫描函数体、当前作用域与 `impl`/`trait` 标记;
//! - 条目处理:`fn`/`impl`/`mod`/`trait`/`struct`/`enum`/`type`/`const`/`static`/`macro`;
//! - 引用处理:同文件能唯一定位就落 `EXTRACTED` 边,否则记 [`karta_index::UnresolvedRef`];
//! - 测试作用域:[`item_is_test_scope`] 沿属性回溯判 `#[cfg(test)]`/`#[test]`,
//!   该范围内发出的引用边与未解析引用标 [`EdgeScope::Test`]。
//!
//! 图谱纪律(稳定 ID、作用域消歧、内建过滤、统一产出)全部交给
//! [`karta_index::FragmentBuilder`];本文件只负责 Rust 的语法判断与路径策略。
//!
//! 纪律:
//! - **不做跨文件猜测**:函数体里解析不到的目标只留名字,交给 `karta_index::link`;
//! - **方法调用不跨文件推断**:receiver 类型未知时"名字像"不等于"就是这个",只在本
//!   文件内按作用域解析,解析不到就丢;
//! - **宏不展开**:`macro_rules!` 体与宏调用里的内容不产出节点/边;
//! - `impl` 块不单独建节点(方法直接挂在类型作用域下),避免和类型节点 ID 撞车。

use karta_index::{FileFragment, FragmentBuilder, LocalBindings, QualifierPolicy, make_symbol_id};
use karta_model::{EdgeScope, NodeId, NodeKind, Relation};
use karta_treesitter::{
    compact_text, compact_type_text, doc_summary, end_line_of, join_summary, line_of,
    named_children, signature_of, text_of, text_opt,
};
use tree_sitter::{Node as TsNode, Tree};

use crate::paths::{is_builtin_type, mod_files, module_files, type_name};

/// Rust 的限定路径策略(处理 `crate`/`self`/`super`/`Self` 前缀)。
const POLICY: QualifierPolicy = QualifierPolicy::RustPath;

/// 单文件抽取入口。
pub(crate) fn extract(file: &str, source: &str, tree: &Tree) -> FileFragment {
    let mut walker = Walker::new(file, source);
    // `#![cfg(test)]`:整份文件的条目都只进测试构建(`tests/` 目录之外的显式写法)。
    if named_children(tree.root_node())
        .into_iter()
        .filter(|child| child.kind() == "inner_attribute_item")
        .any(|attribute| attribute_implies_test(attribute, source))
    {
        walker.edge_scope = EdgeScope::Test;
    }
    walker.prescan(tree.root_node(), &mut Vec::new());
    walker.visit_container(tree.root_node(), &format!("file:{file}"));
    walker.scan_bodies();
    walker.finish()
}

/// 待扫描的函数体:条目处理完、符号表齐了再解析调用。
struct Body<'tree> {
    /// 函数节点(取参数与 `let` 绑定,过滤局部名字)。
    node: TsNode<'tree>,
    /// 所属函数/方法的节点 ID。
    owner: NodeId,
    /// 函数所在作用域(模块 + impl 类型)。
    scope: Vec<String>,
    /// 函数体里的引用属于哪个作用域(测试函数里发出的边一律 `Test`)。
    edge_scope: EdgeScope,
}

/// 遍历状态。
struct Walker<'a, 'tree> {
    /// 工作区相对路径。
    file: &'a str,
    /// 源文本。
    source: &'a str,
    /// 图谱纪律层(节点/边/引用/符号表)。
    builder: FragmentBuilder<'a>,
    /// 待扫描函数体。
    bodies: Vec<Body<'tree>>,
    /// 是否处在类型作用域内(impl/trait 体)。
    in_type_scope: bool,
    /// 同文件 inline `mod { … }` 的嵌套层数(`use super::…` 的解析要用)。
    mod_depth: usize,
    /// 当前条目发出的引用属于哪个作用域:`#[cfg(test)]`/`#[test]` 作用域内为 `Test`。
    edge_scope: EdgeScope,
    /// 本文件顶层声明的外部模块名（`mod date;`）。Rust 2018 uniform paths 里
    /// `pub use date::{…}` 首段指向这个兄弟模块，而不是外部 crate。
    sibling_modules: Vec<String>,
}

impl<'a, 'tree> Walker<'a, 'tree> {
    fn new(file: &'a str, source: &'a str) -> Self {
        Self {
            file,
            source,
            builder: FragmentBuilder::new(file, "rust"),
            bodies: Vec::new(),
            in_type_scope: false,
            mod_depth: 0,
            edge_scope: EdgeScope::Production,
            sibling_modules: Vec::new(),
        }
    }

    /// 收尾:交出分片。
    fn finish(self) -> FileFragment {
        self.builder.finish()
    }

    // ---- 阶段 1:预扫描类型声明 ------------------------------------------------

    /// 先扫一遍类型/模块声明,这样"先引用后定义"也能在同文件内解析。
    fn prescan(&mut self, node: TsNode<'tree>, scope: &mut Vec<String>) {
        for child in named_children(node) {
            match child.kind() {
                "mod_item" => {
                    let Some(name) = self.name_of(child) else {
                        continue;
                    };
                    if let Some(body) = child.child_by_field_name("body") {
                        scope.push(name);
                        self.prescan(body, scope);
                        scope.pop();
                    } else if scope.is_empty() {
                        self.sibling_modules.push(name);
                    }
                }
                "struct_item" | "enum_item" | "trait_item" | "type_item" => {
                    self.record_type(child, scope);
                }
                _ => {}
            }
        }
    }

    fn record_type(&mut self, node: TsNode<'tree>, scope: &[String]) {
        let Some(name) = self.name_of(node) else {
            return;
        };
        let id = make_symbol_id(self.file, scope, &name);
        self.builder.prescan_type(&name, &id);
    }

    // ---- 阶段 2:收集条目 ------------------------------------------------------

    fn visit_container(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        for child in named_children(node) {
            self.visit_item(child, parent);
        }
    }

    fn visit_item(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        if matches!(node.kind(), "attribute_item" | "inner_attribute_item") {
            // 属性是条目在父节点里的**兄弟**:由 [`item_is_test_scope`] 回溯读取,
            // 遍历时不需要单独处理。
            return;
        }
        let outer_scope = self.edge_scope;
        if item_is_test_scope(node, self.source) {
            self.edge_scope = EdgeScope::Test;
        }
        match node.kind() {
            "function_item" | "function_signature_item" => self.visit_function(node, parent),
            "struct_item" => self.visit_type_item(node, parent, NodeKind::Struct),
            "enum_item" => self.visit_type_item(node, parent, NodeKind::Enum),
            "type_item" => self.visit_type_item(node, parent, NodeKind::TypeAlias),
            "const_item" => self.visit_type_item(node, parent, NodeKind::Const),
            "static_item" => self.visit_type_item(node, parent, NodeKind::Static),
            "macro_definition" => self.visit_type_item(node, parent, NodeKind::Macro),
            "trait_item" => self.visit_trait(node, parent),
            "impl_item" => self.visit_impl(node, parent),
            "mod_item" => self.visit_mod(node, parent),
            "use_declaration" => self.visit_use(node),
            _ => {}
        }
        self.edge_scope = outer_scope;
    }

    fn visit_function(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        let Some(name) = self.name_of(node) else {
            return;
        };
        let id = make_symbol_id(self.file, self.builder.scope(), &name);
        let kind = if self.in_type_scope {
            NodeKind::Method
        } else {
            NodeKind::Function
        };
        let line = line_of(node);
        let signature = signature_of(node, None, self.source, None);
        let (doc, deprecated) = rust_item_metadata(node, self.source);
        self.builder.push_symbol_with_meta(
            id.clone(),
            &name,
            kind,
            line,
            end_line_of(node),
            signature,
            doc,
            deprecated,
        );
        self.builder
            .push_edge(parent.clone(), id.clone(), Relation::Contains, line);

        if let Some(parameters) = node.child_by_field_name("parameters") {
            self.add_type_refs(&id, parameters);
        }
        if let Some(return_type) = node.child_by_field_name("return_type") {
            self.add_type_refs(&id, return_type);
        }
        if node.child_by_field_name("body").is_some() {
            self.bodies.push(Body {
                node,
                owner: id,
                scope: self.builder.scope().to_vec(),
                edge_scope: self.edge_scope,
            });
        }
    }

    fn visit_type_item(&mut self, node: TsNode<'tree>, parent: &NodeId, kind: NodeKind) {
        let Some(name) = self.name_of(node) else {
            return;
        };
        let id = make_symbol_id(self.file, self.builder.scope(), &name);
        let line = line_of(node);
        // 仅 Struct/Enum 写紧凑字段/变体摘要;TypeAlias/Const/Static/Macro 保持原签名口径。
        let signature = match kind {
            NodeKind::Struct => rust_struct_summary(node, self.source),
            NodeKind::Enum => rust_enum_summary(node, self.source),
            _ => node
                .child_by_field_name("type")
                .and_then(|type_node| text_opt(type_node, self.source)),
        };
        self.builder
            .push_symbol(id.clone(), &name, kind, line, end_line_of(node), signature);
        self.builder
            .push_edge(parent.clone(), id.clone(), Relation::Contains, line);

        match kind {
            NodeKind::Struct | NodeKind::Enum => {
                if let Some(body) = node.child_by_field_name("body") {
                    self.add_field_type_refs(&id, body);
                }
            }
            NodeKind::TypeAlias | NodeKind::Const | NodeKind::Static => {
                if let Some(type_node) = node.child_by_field_name("type") {
                    self.add_type_refs(&id, type_node);
                }
            }
            _ => {}
        }
    }

    fn visit_trait(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        let Some(name) = self.name_of(node) else {
            return;
        };
        let id = make_symbol_id(self.file, self.builder.scope(), &name);
        let line = line_of(node);
        self.builder.push_symbol(
            id.clone(),
            &name,
            NodeKind::Trait,
            line,
            end_line_of(node),
            None,
        );
        self.builder
            .push_edge(parent.clone(), id.clone(), Relation::Contains, line);

        if let Some(bounds) = node.child_by_field_name("bounds") {
            for supertrait in named_children(bounds) {
                let Some((qualifier, name)) = self.path_parts(supertrait) else {
                    continue;
                };
                self.push_reference(&id, Relation::Inherits, &name, &qualifier, line);
            }
        }

        let scope_len = self.builder.scope_len();
        let was_in_type = self.in_type_scope;
        self.builder.push_scope(name);
        self.in_type_scope = true;
        if let Some(body) = node.child_by_field_name("body") {
            self.visit_container(body, &id);
        }
        self.builder.truncate_scope(scope_len);
        self.in_type_scope = was_in_type;
    }

    fn visit_impl(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        let self_type = node
            .child_by_field_name("type")
            .and_then(|type_node| type_name(type_node, self.source));
        let trait_node = node.child_by_field_name("trait");
        let trait_name = trait_node.and_then(|type_node| type_name(type_node, self.source));
        let line = line_of(node);
        // 实现边的行号取 **trait 名所在行**:跨行的 `impl<...> Trait<...> for X` 里,
        // impl 起始行上是泛型参数,审计(和读者)在那里找不到 trait 名。
        let trait_line = trait_node.map_or(line, line_of);

        let defined_here = self_type
            .as_ref()
            .and_then(|name| self.builder.unique_type(name));
        if let (Some(type_id), Some(trait_name)) = (defined_here.clone(), trait_name.as_ref()) {
            self.push_reference(&type_id, Relation::Implements, trait_name, "", trait_line);
        }

        let Some(self_type) = self_type else {
            return;
        };
        let container = defined_here.unwrap_or_else(|| parent.clone());
        let scope_len = self.builder.scope_len();
        let was_in_type = self.in_type_scope;
        self.builder.push_scope(self_type);
        self.in_type_scope = true;
        if let Some(body) = node.child_by_field_name("body") {
            self.visit_container(body, &container);
        }
        self.builder.truncate_scope(scope_len);
        self.in_type_scope = was_in_type;
    }

    fn visit_mod(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        let Some(name) = self.name_of(node) else {
            return;
        };
        let Some(body) = node.child_by_field_name("body") else {
            // `mod foo;`:内容在别的文件里,只留文件级依赖,不建空模块节点。
            let line = line_of(node);
            for target in mod_files(self.file, &name) {
                self.builder
                    .push_file_import_scoped(&target, line, self.edge_scope);
            }
            return;
        };
        let id = make_symbol_id(self.file, self.builder.scope(), &name);
        let line = line_of(node);
        self.builder.push_symbol(
            id.clone(),
            &name,
            NodeKind::Module,
            line,
            end_line_of(node),
            None,
        );
        self.builder
            .push_edge(parent.clone(), id.clone(), Relation::Contains, line);
        self.builder.push_scope(name);
        self.mod_depth += 1;
        self.visit_container(body, &id);
        self.mod_depth -= 1;
        self.builder.pop_scope();
    }

    fn visit_use(&mut self, node: TsNode<'tree>) {
        let line = line_of(node);
        let reexport = node
            .named_child(0)
            .is_some_and(|child| child.kind() == "visibility_modifier");
        let mut reexported_targets: Vec<String> = Vec::new();
        let mut leaves: Vec<(Vec<String>, u32)> = Vec::new();
        // `pub use` 的第一个具名子节点是 `visibility_modifier`,`named_child(0)` 会
        // 抓到它而不是路径前缀,整条 re-export 就变成空叶子被丢掉。优先读 argument 字段。
        if let Some(argument) = node
            .child_by_field_name("argument")
            .or_else(|| node.named_child(0))
        {
            let mut prefix = Vec::new();
            self.flatten_use(argument, &mut prefix, &mut leaves);
        }
        for (leaf, leaf_line) in leaves {
            let mut segments: Vec<&str> = leaf.iter().map(String::as_str).collect();
            let wildcard = segments.last().is_some_and(|segment| *segment == "*");
            segments.retain(|segment| !segment.is_empty() && *segment != "*");
            if segments.is_empty() {
                continue;
            }
            // 顶层 `mod date;` 后写 `pub use date::{…}` 时，首段是当前文件的兄弟模块；
            // 用 `crate::date::…` 的同一解析路径，避免把它误判成外部 crate `date`。
            let sibling_scoped;
            let path_segments: &[&str] = if self.mod_depth == 0
                && self
                    .sibling_modules
                    .iter()
                    .any(|module| module == segments[0])
            {
                sibling_scoped = {
                    let mut scoped = Vec::with_capacity(segments.len() + 1);
                    scoped.push("crate");
                    scoped.extend(segments.iter().copied());
                    scoped
                };
                &sibling_scoped
            } else {
                &segments
            };
            if reexport && !wildcard && path_segments.len() >= 2 {
                let name = path_segments[path_segments.len() - 1];
                let qualifier = path_segments[..path_segments.len() - 1].join("::");
                self.builder.push_unresolved_scoped(
                    &format!("file:{}", self.file),
                    Relation::References,
                    name,
                    &qualifier,
                    leaf_line,
                    self.edge_scope,
                );
            }
            for target in module_files(self.file, path_segments, !wildcard, self.mod_depth) {
                self.builder
                    .push_file_import_scoped(&target, line, self.edge_scope);
                if reexport && wildcard && !reexported_targets.contains(&target) {
                    self.builder
                        .push_file_wildcard_reexport_scoped(&target, line, self.edge_scope);
                    reexported_targets.push(target);
                }
            }
        }
    }

    /// 展开 `use` 树:`a::b::{c, d as e, *}` → 若干条完整路径。
    fn flatten_use(
        &self,
        node: TsNode<'tree>,
        prefix: &mut Vec<String>,
        out: &mut Vec<(Vec<String>, u32)>,
    ) {
        match node.kind() {
            "scoped_use_list" => {
                let saved = prefix.len();
                let path = node
                    .child_by_field_name("path")
                    .or_else(|| node.named_child(0));
                if let Some(path) = path {
                    prefix.extend(path_segments(path, self.source));
                }
                if let Some(list) = node.child_by_field_name("list") {
                    self.flatten_use(list, prefix, out);
                }
                prefix.truncate(saved);
            }
            "use_list" => {
                for child in named_children(node) {
                    self.flatten_use(child, prefix, out);
                }
            }
            "use_as_clause" => {
                let mut path = prefix.clone();
                let Some(path_node) = node
                    .child_by_field_name("path")
                    .or_else(|| node.named_child(0))
                else {
                    return;
                };
                let leaf_line = line_of(path_node);
                path.extend(path_segments(path_node, self.source));
                out.push((path, leaf_line));
            }
            "use_wildcard" => {
                let mut path = prefix.clone();
                let Some(path_node) = node
                    .child_by_field_name("path")
                    .or_else(|| node.named_child(0))
                else {
                    return;
                };
                let leaf_line = line_of(path_node);
                path.extend(path_segments(path_node, self.source));
                path.push("*".into());
                out.push((path, leaf_line));
            }
            _ => {
                let mut path = prefix.clone();
                let segments = path_segments(node, self.source);
                if segments.is_empty() {
                    return;
                }
                path.extend(segments);
                out.push((path, line_of(node)));
            }
        }
    }

    // ---- 阶段 3:函数体里的调用 -------------------------------------------------

    fn scan_bodies(&mut self) {
        let bodies = std::mem::take(&mut self.bodies);
        for body in bodies {
            let mut locals = LocalBindings::new();
            if let Some(parameters) = body.node.child_by_field_name("parameters") {
                collect_locals(parameters, self.source, &mut locals);
            }
            collect_let_locals(body.node, self.source, &mut locals);
            self.edge_scope = body.edge_scope;
            self.scan_calls(body.node, &body.owner, &body.scope, &locals);
        }
    }

    fn scan_calls(
        &mut self,
        node: TsNode<'tree>,
        owner: &NodeId,
        scope: &[String],
        locals: &LocalBindings,
    ) {
        for child in named_children(node) {
            if is_item_kind(child.kind()) {
                continue;
            }
            if child.kind() == "call_expression" {
                self.record_call(child, owner, scope, locals);
            }
            self.scan_calls(child, owner, scope, locals);
        }
    }

    fn record_call(
        &mut self,
        call: TsNode<'tree>,
        owner: &NodeId,
        scope: &[String],
        locals: &LocalBindings,
    ) {
        let Some(function) = call.child_by_field_name("function") else {
            return;
        };
        // 行号指向"被调用的名字",不是整条链的起点——agent 要跳的就是那一行。
        let (name, qualifier, method, line, receiver_type, receiver_is_self) = match function.kind()
        {
            "identifier" => (
                text_opt(function, self.source).unwrap_or_default(),
                String::new(),
                false,
                line_of(function),
                None,
                false,
            ),
            "scoped_identifier" => {
                let (qualifier, name) = self.split_path(function);
                let line = function
                    .child_by_field_name("name")
                    .map_or_else(|| line_of(function), line_of);
                (name, qualifier, false, line, None, false)
            }
            "field_expression" => {
                let Some(field) = function.child_by_field_name("field") else {
                    return;
                };
                let Some(value) = function.child_by_field_name("value") else {
                    return;
                };
                let receiver_is_self = value.kind() == "self";
                let receiver_type = self.receiver_type(value, scope, locals);
                (
                    text_opt(field, self.source).unwrap_or_default(),
                    String::new(),
                    true,
                    line_of(field),
                    receiver_type,
                    receiver_is_self,
                )
            }
            "generic_function" => {
                let Some(inner) = function.child_by_field_name("function") else {
                    return;
                };
                match inner.kind() {
                    "identifier" => (
                        text_opt(inner, self.source).unwrap_or_default(),
                        String::new(),
                        false,
                        line_of(inner),
                        None,
                        false,
                    ),
                    "scoped_identifier" => {
                        let (qualifier, name) = self.split_path(inner);
                        let line = inner
                            .child_by_field_name("name")
                            .map_or_else(|| line_of(inner), line_of);
                        (name, qualifier, false, line, None, false)
                    }
                    _ => return,
                }
            }
            _ => return,
        };
        if name.is_empty() || name == "Self" {
            return;
        }
        if method {
            // 方法调用只在 receiver 类型确定时解析:`self.x()` 或显式类型标注的变量。
            // 同文件直接落边；跨文件交给链接器按 owner + Method + 可达且唯一解析。
            let Some(receiver_type) = receiver_type else {
                return;
            };
            if receiver_is_self {
                let target = make_symbol_id(self.file, scope, &name);
                if self.builder.contains_node(&target) {
                    self.builder.push_scoped_edge(
                        owner.clone(),
                        target,
                        Relation::Calls,
                        line,
                        self.edge_scope,
                    );
                    return;
                }
            }
            let target = make_symbol_id(self.file, std::slice::from_ref(&receiver_type), &name);
            if self.builder.contains_node(&target) {
                self.builder.push_scoped_edge(
                    owner.clone(),
                    target,
                    Relation::Calls,
                    line,
                    self.edge_scope,
                );
                return;
            }
            if is_builtin_type(&receiver_type) && !self.builder.has_local_type(&receiver_type) {
                return;
            }
            self.builder.push_method_unresolved_scoped(
                owner,
                &name,
                &receiver_type,
                line,
                self.edge_scope,
            );
            return;
        }
        // 局部变量/参数的调用是闭包或函数指针,名字撞上同名函数也不是同一条边。
        if locals.contains(&name) {
            return;
        }
        self.emit_call(owner, scope, &name, &qualifier, line);
    }

    /// 发射一条调用边或未解析引用,并带上当前作用域。
    ///
    /// 消歧(词法作用域链 → 限定路径 → 同文件唯一)仍全部由
    /// [`FragmentBuilder::resolve_in_file`] 决定;这里只补作用域标注。
    fn emit_call(
        &mut self,
        owner: &NodeId,
        scope: &[String],
        name: &str,
        qualifier: &str,
        line: u32,
    ) {
        let edge_scope = self.edge_scope;
        match self
            .builder
            .resolve_in_file(name, qualifier, scope, Relation::Calls, POLICY)
        {
            Some(target) => {
                self.builder.push_scoped_edge(
                    owner.clone(),
                    target,
                    Relation::Calls,
                    line,
                    edge_scope,
                );
            }
            None => self.builder.push_unresolved_scoped(
                owner,
                Relation::Calls,
                name,
                qualifier,
                line,
                edge_scope,
            ),
        }
    }

    /// receiver 的静态类型:`self` → 当前 impl/trait 类型;标识符 → 显式类型标注。
    fn receiver_type(
        &self,
        value: TsNode<'tree>,
        scope: &[String],
        locals: &LocalBindings,
    ) -> Option<String> {
        match value.kind() {
            "self" => scope.last().cloned(),
            "identifier" => locals
                .type_of(&text_opt(value, self.source)?)
                .map(str::to_string),
            // `&x` / `&mut x`
            "reference_expression" => value
                .child_by_field_name("value")
                .and_then(|inner| self.receiver_type(inner, scope, locals)),
            // `*x`
            "unary_expression" => value
                .named_child(0)
                .and_then(|inner| self.receiver_type(inner, scope, locals)),
            _ => None,
        }
    }

    // ---- 引用与边 -------------------------------------------------------------

    /// 收集某个语法子树里的普通类型引用(参数表、返回类型、where 约束)。
    fn add_type_refs(&mut self, owner: &NodeId, node: TsNode<'tree>) {
        self.add_type_refs_with_relation(owner, node, Relation::References);
    }

    /// 递归解包泛型与引用容器，并按调用位置发射指定关系。
    fn add_type_refs_with_relation(
        &mut self,
        owner: &NodeId,
        node: TsNode<'tree>,
        relation: Relation,
    ) {
        match node.kind() {
            "type_identifier" | "primitive_type" | "scoped_type_identifier" => {
                let Some((qualifier, name)) = self.path_parts(node) else {
                    return;
                };
                let line = line_of(node);
                self.push_reference(owner, relation, &name, &qualifier, line);
            }
            "field_identifier" | "lifetime" => {}
            _ => {
                for child in named_children(node) {
                    self.add_type_refs_with_relation(owner, child, relation);
                }
            }
        }
    }

    /// 结构体/枚举字段的类型引用。
    fn add_field_type_refs(&mut self, owner: &NodeId, node: TsNode<'tree>) {
        match node.kind() {
            "field_declaration" => {
                if let Some(type_node) = node.child_by_field_name("type") {
                    self.add_type_refs_with_relation(owner, type_node, Relation::HasField);
                }
            }
            "ordered_field_declaration_list" => {
                for child in named_children(node) {
                    self.add_type_refs_with_relation(owner, child, Relation::HasField);
                }
            }
            _ => {
                for child in named_children(node) {
                    self.add_field_type_refs(owner, child);
                }
            }
        }
    }

    /// 一条类型引用:同文件唯一就落 `EXTRACTED` 边,内建名只在本地定义时才算。
    ///
    /// 内建过滤、名字/种类消歧全部由 [`FragmentBuilder`] 决定,这里只把当前作用域
    /// (测试作用域内的引用不算生产依赖)带进边/未解析引用。
    fn push_reference(
        &mut self,
        owner: &NodeId,
        relation: Relation,
        name: &str,
        qualifier: &str,
        line: u32,
    ) {
        if name.is_empty() || matches!(name, "Self" | "self" | "cls" | "this") {
            return;
        }
        if is_builtin_type(name) && !self.builder.has_local_type(name) {
            return;
        }
        let edge_scope = self.edge_scope;
        let scope = self.builder.scope().to_vec();
        match self
            .builder
            .resolve_in_file(name, qualifier, &scope, relation, POLICY)
        {
            Some(target) if target != *owner => {
                self.builder
                    .push_scoped_edge(owner.clone(), target, relation, line, edge_scope);
            }
            Some(_) => {}
            None => self
                .builder
                .push_unresolved_scoped(owner, relation, name, qualifier, line, edge_scope),
        }
    }

    // ---- 小工具 ---------------------------------------------------------------

    fn name_of(&self, node: TsNode<'tree>) -> Option<String> {
        node.child_by_field_name("name")
            .or_else(|| {
                node.named_child(0)
                    .filter(|child| child.kind() == "identifier")
            })
            .and_then(|name| text_opt(name, self.source))
    }

    /// 路径节点的限定部分与名字。
    fn path_parts(&self, node: TsNode<'tree>) -> Option<(String, String)> {
        let text = text_opt(node, self.source)?;
        let text = text.split_whitespace().collect::<String>();
        Some(match text.rsplit_once("::") {
            Some((qualifier, name)) => (qualifier.to_string(), name.to_string()),
            None => (String::new(), text),
        })
    }

    /// `a::b::c` → 限定 `a::b`、名字 `c`。
    fn split_path(&self, node: TsNode<'tree>) -> (String, String) {
        self.path_parts(node).unwrap_or_default()
    }
}

/// 是否是条目节点(扫描函数体时跳过,避免把嵌套函数算进调用方)。
fn is_item_kind(kind: &str) -> bool {
    matches!(
        kind,
        "function_item"
            | "impl_item"
            | "trait_item"
            | "mod_item"
            | "struct_item"
            | "enum_item"
            | "type_item"
            | "const_item"
            | "static_item"
            | "macro_definition"
            | "function_signature_item"
    )
}

// ---- 文档与废弃标记 -----------------------------------------------------------

/// 读取紧邻条目上方的 Rust 文档注释(`///` / `/** … */`)与 `#[deprecated…]` 属性。
///
/// tree-sitter 把属性与注释都放在条目的兄弟位置;普通 `//` 注释或空行会打断文档连续性,
/// 属性(如 `#[inline]`)不妨碍继续向上找 `#[deprecated]` 与 doc 注释。
fn rust_item_metadata(node: TsNode<'_>, source: &str) -> (Option<String>, bool) {
    let mut deprecated = false;
    let mut docs: Vec<String> = Vec::new();
    let mut previous = node.prev_sibling();
    while let Some(sibling) = previous {
        match sibling.kind() {
            "attribute_item" | "inner_attribute_item" => {
                if rust_attribute_is_deprecated(&text_of(sibling, source)) {
                    deprecated = true;
                }
            }
            "line_comment" => {
                let text = text_of(sibling, source);
                if let Some(rest) = text.strip_prefix("///") {
                    if text.starts_with("////") {
                        break;
                    }
                    docs.push(rest.trim().to_string());
                } else {
                    break;
                }
            }
            "block_comment" => {
                let text = text_of(sibling, source);
                let Some(inner) = text
                    .strip_prefix("/**")
                    .and_then(|rest| rest.strip_suffix("*/"))
                else {
                    break;
                };
                if text.starts_with("/***") {
                    break;
                }
                let cleaned: Vec<String> = inner
                    .lines()
                    .map(|line| {
                        let line = line.trim();
                        line.strip_prefix('*').map_or(line, str::trim).to_string()
                    })
                    .collect();
                docs.push(cleaned.join("\n"));
                break;
            }
            _ => break,
        }
        previous = sibling.prev_sibling();
    }
    docs.reverse();
    (doc_summary(&docs.join("\n")), deprecated)
}

/// 属性文本是否是 `#[deprecated]` / `#[deprecated(note = "…")]`(不含 `#[allow(deprecated)]`)。
fn rust_attribute_is_deprecated(text: &str) -> bool {
    let Some(rest) = text.trim().strip_prefix("#[") else {
        return false;
    };
    let Some(rest) = rest.trim_start().strip_prefix("deprecated") else {
        return false;
    };
    rest.chars()
        .next()
        .is_none_or(|ch| matches!(ch, '(' | '=' | ']') || ch.is_whitespace())
}

// ---- 类型字段/变体摘要 -------------------------------------------------------

/// `struct X { a: T }` → `a: T`;`struct X(T)` → `0: T`;无字段/unit → `None`。
fn rust_struct_summary(node: TsNode<'_>, source: &str) -> Option<String> {
    let body = node.child_by_field_name("body")?;
    let items = match body.kind() {
        "field_declaration_list" => rust_named_fields(body, source),
        "ordered_field_declaration_list" => rust_tuple_fields(body, source),
        _ => Vec::new(),
    };
    join_summary(&items)
}

fn rust_named_fields(list: TsNode<'_>, source: &str) -> Vec<String> {
    let mut fields = Vec::new();
    for field in named_children(list) {
        if field.kind() != "field_declaration" {
            continue;
        }
        let Some(name) = field
            .child_by_field_name("name")
            .and_then(|name| compact_text(&text_of(name, source)))
        else {
            continue;
        };
        let Some(ty) = field
            .child_by_field_name("type")
            .and_then(|ty| compact_type_text(&text_of(ty, source)))
        else {
            continue;
        };
        fields.push(format!("{name}: {ty}"));
    }
    fields
}

/// 元组字段/元组变体载荷的类型文本(跳过属性与可见性修饰)。
fn rust_tuple_types(list: TsNode<'_>, source: &str) -> Vec<String> {
    named_children(list)
        .into_iter()
        .filter(|child| {
            !matches!(
                child.kind(),
                "attribute_item" | "visibility_modifier" | "line_comment" | "block_comment"
            )
        })
        .filter_map(|child| compact_type_text(&text_of(child, source)))
        .collect()
}

fn rust_tuple_fields(list: TsNode<'_>, source: &str) -> Vec<String> {
    rust_tuple_types(list, source)
        .into_iter()
        .enumerate()
        .map(|(index, ty)| format!("{index}: {ty}"))
        .collect()
}

/// `enum E { A, B(T) }` → `A, B(T)`;`C { x: T }` → `C { x: T }`。
fn rust_enum_summary(node: TsNode<'_>, source: &str) -> Option<String> {
    let body = node.child_by_field_name("body")?;
    let mut variants = Vec::new();
    for variant in named_children(body) {
        if variant.kind() != "enum_variant" {
            continue;
        }
        let Some(name) = variant
            .child_by_field_name("name")
            .and_then(|name| compact_text(&text_of(name, source)))
        else {
            continue;
        };
        let item = match variant.child_by_field_name("body") {
            Some(payload) if payload.kind() == "ordered_field_declaration_list" => {
                let types = rust_tuple_types(payload, source);
                if types.is_empty() {
                    name
                } else {
                    format!("{name}({})", types.join(", "))
                }
            }
            Some(payload) if payload.kind() == "field_declaration_list" => {
                let fields = rust_named_fields(payload, source);
                if fields.is_empty() {
                    name
                } else {
                    format!("{name} {{ {} }}", fields.join(", "))
                }
            }
            _ => name,
        };
        variants.push(item);
    }
    join_summary(&variants)
}

// ---- 测试作用域 ---------------------------------------------------------------

/// 该条目是否只会在测试构建里存在:`#[cfg(test)]` / `#[test]`(含 `#[tokio::test]` 等)。
///
/// tree-sitter 把属性放在**条目在父节点里的兄弟位置**(`attribute_item`),所以这里
/// 沿 `prev_sibling` 回溯;文档注释夹在属性与条目之间时不能中断回溯。
/// 嵌套条目由遍历器按"外层是测试作用域则内层也是"继承,不需要重复判断。
fn item_is_test_scope(node: TsNode<'_>, source: &str) -> bool {
    let mut previous = node.prev_sibling();
    while let Some(attribute) = previous {
        match attribute.kind() {
            "attribute_item" | "inner_attribute_item" => {
                if attribute_implies_test(attribute, source) {
                    return true;
                }
            }
            "line_comment" | "block_comment" => {}
            _ => break,
        }
        previous = attribute.prev_sibling();
    }
    false
}

/// 单条属性是否把条目限定在测试构建里。
fn attribute_implies_test(attribute_item: TsNode<'_>, source: &str) -> bool {
    // `#![cfg(test)]` 与 `#[cfg(test)]` 的具名子节点都是 `attribute`。
    let Some(attribute) = attribute_item.named_child(0) else {
        return false;
    };
    let Some(path) = named_children(attribute).into_iter().next() else {
        return false;
    };
    let path = text_of(path, source);
    if path == "cfg" {
        return attribute
            .child_by_field_name("arguments")
            .is_some_and(|arguments| cfg_implies_test(&text_of(arguments, source)));
    }
    // `#[test]`:函数本身只在测试构建里跑;`#[tokio::test]`/`#[async_std::test]` 同理。
    // `#[cfg_attr(test, …)]` 不走这里(它不是 `cfg`),也不会把条目限定成测试。
    path == "test" || path.ends_with("::test")
}

/// `cfg(…)` 的谓词文本是否**必然**含 `test`(即该条目只存在于测试构建)。
///
/// - `test` → 是;`all(a, b)` → 任一分支必然含 test 即为是;
/// - `any(a, b)` → 所有分支都必然含 test 才是(否则生产构建里也存在);
/// - `not(…)` / `feature = "x"` / `unix` 等 → 否。
///
/// 参数文本形如 `(all(test, unix))`(带最外层括号),递归前先剥掉一层。
fn cfg_implies_test(predicate: &str) -> bool {
    let predicate = predicate.trim();
    let predicate = predicate
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
        .map_or(predicate, str::trim);
    let (name, args) = match predicate.split_once('(') {
        Some((name, rest)) => match rest.strip_suffix(')') {
            Some(rest) => (name.trim(), split_cfg_args(rest)),
            None => (predicate, Vec::new()),
        },
        None => (predicate, Vec::new()),
    };
    match name {
        "test" => args.is_empty(),
        "all" => !args.is_empty() && args.iter().any(|arg| cfg_implies_test(arg)),
        "any" => !args.is_empty() && args.iter().all(|arg| cfg_implies_test(arg)),
        _ => false,
    }
}

/// 按顶层逗号切分 `cfg` 谓词的参数(嵌套括号与字符串里的逗号不切)。
fn split_cfg_args(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quoted = false;
    for ch in text.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                current.push(ch);
            }
            '(' if !quoted => {
                depth += 1;
                current.push(ch);
            }
            ')' if !quoted => {
                depth = depth.saturating_sub(1);
                current.push(ch);
            }
            ',' if !quoted && depth == 0 => {
                args.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    args.push(current.trim().to_string());
    args.retain(|arg| !arg.is_empty());
    args
}

/// 路径节点的各段(`a::b::c` → `[a, b, c]`)。
fn path_segments(node: TsNode<'_>, source: &str) -> Vec<String> {
    text_opt(node, source)
        .map(|text| {
            text.split("::")
                .map(str::trim)
                .filter(|segment| !segment.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// 收集参数:名字 + 类型标注。
fn collect_locals(node: TsNode<'_>, source: &str, out: &mut LocalBindings) {
    for child in named_children(node) {
        match child.kind() {
            "parameter" => {
                if let Some(pattern) = child.child_by_field_name("pattern") {
                    collect_pattern_names(pattern, source, out);
                    if pattern.kind() == "identifier"
                        && let (Some(name), Some(type_name)) = (
                            text_opt(pattern, source),
                            child
                                .child_by_field_name("type")
                                .and_then(|type_node| type_name(type_node, source)),
                        )
                    {
                        out.note(&name, Some(type_name));
                    }
                }
            }
            "self_parameter" => {}
            _ => collect_locals(child, source, out),
        }
    }
}

/// 收集 `let` 绑定:名字 + 显式类型标注。
fn collect_let_locals(node: TsNode<'_>, source: &str, out: &mut LocalBindings) {
    for child in named_children(node) {
        if is_item_kind(child.kind()) {
            continue;
        }
        if child.kind() == "let_declaration"
            && let Some(pattern) = child.child_by_field_name("pattern")
        {
            collect_pattern_names(pattern, source, out);
            if pattern.kind() == "identifier"
                && let (Some(name), Some(type_name)) = (
                    text_opt(pattern, source),
                    child
                        .child_by_field_name("type")
                        .and_then(|type_node| type_name(type_node, source)),
                )
            {
                out.note(&name, Some(type_name));
            }
        }
        collect_let_locals(child, source, out);
    }
}

/// 收集模式里的标识符(参数、`let` 绑定)。
fn collect_pattern_names(node: TsNode<'_>, source: &str, out: &mut LocalBindings) {
    if node.kind() == "identifier"
        && let Some(name) = text_opt(node, source)
    {
        out.note(&name, None);
        return;
    }
    for child in named_children(node) {
        collect_pattern_names(child, source, out);
    }
}
