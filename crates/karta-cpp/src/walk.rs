//! C/C++ 语法树遍历:产出节点、确定的边与待解析引用。
//!
//! 本文件包含:
//! - [`extract`] —单文件入口(预扫描 → 收集条目 → 扫描函数体);
//! - [`Walker`] —遍历状态:待扫描函数体、当前作用域与「是否在类型体内」标记;
//! - 条目处理:函数(含 `void Foo::bar() {}`)、`class`/`struct`/`union`/`enum`、
//!   `typedef`/`using`、`namespace`、模板包装、`#include`;
//! - 引用处理:同文件能唯一定位就落 `EXTRACTED` 边,否则记 [`karta_index::UnresolvedRef`]。
//!
//! 图谱纪律(稳定 ID、作用域消歧、内建过滤、统一产出)全部交给
//! [`karta_index::FragmentBuilder`];本文件只负责 C/C++ 自己的语法判断与路径策略:
//! - **名字在声明符里**:`function_definition` 先看 `name` 字段,否则沿 `declarator`
//!   链走到 `qualified_identifier`,把 `scope` 按 `::` 拆成作用域段、`name` 当名字;
//! - **成员调用不猜**:receiver 类型未知(`obj.method()` / `ptr->method()`)时丢弃,
//!   连未解析引用都不记——名字对上不等于同一个实体;
//! - **不做跨文件猜测**:函数体里解析不到的目标只留名字,交给 `karta_index::link`;
//! - **include 的两种形式都留原始说明符**:引号形式另有「引用方目录/祖先/`include/`」
//!   候选兜底,尖括号形式只靠 `compile_commands.json` 的搜索表(索引阶段补边)。

use karta_index::{FileFragment, FragmentBuilder, LocalBindings, QualifierPolicy, make_symbol_id};
use karta_model::{NodeId, NodeKind, Relation};
use karta_treesitter::{
    Tree, TsNode, compact_text, compact_type_text, end_line_of, join_summary, line_of,
    named_children, signature_of, text_of, text_opt,
};

use crate::builtins::is_builtin;
use crate::paths::{include_candidates, include_fact};

/// C/C++ 的限定路径策略(与 Go/Java/JS/Python 同为 `Standard`)。
const POLICY: QualifierPolicy = QualifierPolicy::Standard;

/// 图谱语言标签(与拆分前 `karta-langs::specs::CPP.tag` 一致)。
const LANGUAGE: &str = "cpp";

/// 签名截断长度(超出追加 `"..."`)。
const SIGNATURE_CHARS: usize = 160;

/// 单文件抽取入口。
pub(crate) fn extract(file: &str, source: &str, tree: &Tree) -> FileFragment {
    let mut walker = Walker::new(file, source);
    walker.prescan(tree.root_node(), &mut Vec::new());
    walker.visit_container(tree.root_node(), &format!("file:{file}"));
    walker.scan_bodies();
    walker.finish()
}

/// 待扫描的函数体:条目处理完、符号表齐了再解析调用。
struct Body<'tree> {
    /// 函数节点(取参数与局部声明,过滤局部名字)。
    node: TsNode<'tree>,
    /// 所属函数的节点 ID。
    owner: NodeId,
    /// 函数所在作用域(命名空间 + 限定定义里的类型段)。
    scope: Vec<String>,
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
    /// 是否处在类型作用域内(类/结构体体)。
    in_type_scope: bool,
}

impl<'a, 'tree> Walker<'a, 'tree> {
    fn new(file: &'a str, source: &'a str) -> Self {
        Self {
            file,
            source,
            builder: FragmentBuilder::new(file, LANGUAGE),
            bodies: Vec::new(),
            in_type_scope: false,
        }
    }

    /// 收尾:交出分片。
    fn finish(self) -> FileFragment {
        self.builder.finish()
    }

    // ---- 阶段 1:预扫描类型声明 ------------------------------------------------

    /// 先扫一遍类型声明:本文件定义了什么名字,决定内建过滤要不要放行。
    fn prescan(&mut self, node: TsNode<'tree>, scope: &mut Vec<String>) {
        for child in named_children(node) {
            if is_scope_kind(child.kind())
                && let Some((_, name)) = self.name_of(child)
            {
                // 容器体里的类型要带上容器名:`class A { struct B {}; }` → `A::B`。
                if let Some(body) = child.child_by_field_name("body") {
                    scope.push(name);
                    self.prescan(body, scope);
                    scope.pop();
                }
                continue;
            }
            if is_type_kind(child.kind())
                && let Some((_, name)) = self.name_of(child)
            {
                let id = make_symbol_id(self.file, scope, &name);
                self.builder.prescan_type(&name, &id);
            }
            self.prescan(child, scope);
        }
    }

    // ---- 阶段 2:收集条目 ------------------------------------------------------

    fn visit_container(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        for child in named_children(node) {
            self.visit_item(child, parent);
        }
    }

    fn visit_item(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        // `template <class T> ...`:模板包装本身不是条目,只对里面的定义感兴趣。
        if node.kind() == "template_declaration" {
            if let Some(inner) = named_children(node).into_iter().find(|child| {
                is_function_kind(child.kind())
                    || is_type_kind(child.kind())
                    || is_scope_kind(child.kind())
            }) {
                self.visit_item(inner, parent);
            }
            return;
        }
        if is_scope_kind(node.kind()) {
            self.visit_scope(node, parent);
            return;
        }
        if is_function_kind(node.kind()) {
            self.visit_function(node, parent);
            return;
        }
        if let Some(kind) = type_kind(node.kind()) {
            self.visit_type(node, parent, kind);
            return;
        }
        if node.kind() == "preproc_include" {
            self.visit_import(node);
        }
        // 其余节点继续往下找条目(`linkage_specification`、`preproc_ifdef`、
        // 类体内的成员声明等)。
        self.visit_container(node, parent);
    }

    /// 作用域容器:`class`/`struct`(结构体)与 `namespace`(模块)。
    fn visit_scope(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        let Some((_, name)) = self.name_of(node) else {
            return;
        };
        // 类/结构体在类型表里是 `Struct`;命名空间不是类型声明,落 `Module`。
        let kind = type_kind(node.kind()).unwrap_or(NodeKind::Module);
        let id = make_symbol_id(self.file, self.builder.scope(), &name);
        let line = line_of(node);
        // 仅 Struct(class/struct)改为字段摘要;命名空间(Module)保持旧签名口径。
        let signature = match kind {
            NodeKind::Struct => Self::cpp_type_summary(node, self.source),
            _ => signature_of(node, None, self.source, Some(SIGNATURE_CHARS)),
        };
        self.builder
            .push_symbol(id.clone(), &name, kind, line, end_line_of(node), signature);
        self.builder
            .push_edge(parent.clone(), id.clone(), Relation::Contains, line);
        // 名字先登记(定义感知的内建过滤要用),排在字段扫描之前 —— 与拆分前顺序一致。
        self.builder.prescan_type(&name, &id);
        self.record_fields(&id, node);

        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let scope_len = self.builder.scope_len();
        let was_in_type = self.in_type_scope;
        self.builder.push_scope(name);
        // 命名空间同样置位:命名空间里的函数按 `Method` 记 —— 这是拆分前的既有口径,
        // 属于对外可见的产出语义,不在这里单方面改。
        self.in_type_scope = true;
        self.visit_container(body, &id);
        self.builder.truncate_scope(scope_len);
        self.in_type_scope = was_in_type;
    }

    /// 函数/方法定义(含 `void Foo::bar() {}` 这类限定定义)。
    fn visit_function(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        let Some((qualifier, name)) = self.name_of(node) else {
            return;
        };
        // 类体内的方法,或带限定前缀的 `void Foo::bar()`:都是方法。
        let kind = if self.in_type_scope || !qualifier.is_empty() {
            NodeKind::Method
        } else {
            NodeKind::Function
        };
        // 限定定义里的作用域段直接压进 ID:`void Foo::bar()` → `...::Foo::bar`。
        let mut id_scope = self.builder.scope().to_vec();
        id_scope.extend(qualifier);
        let id = make_symbol_id(self.file, &id_scope, &name);
        let line = line_of(node);
        let signature = signature_of(node, None, self.source, Some(SIGNATURE_CHARS));
        self.builder
            .push_symbol(id.clone(), &name, kind, line, end_line_of(node), signature);
        self.builder
            .push_edge(parent.clone(), id.clone(), Relation::Contains, line);
        self.builder.prescan_type(&name, &id);

        // 参数类型引用:C++ 的 `function_definition` 没有 `parameters` 字段(参数挂在
        // `declarator` 里的 `function_declarator` 上),这段通常不触发;保留它是为了让
        // 语法哪天把参数挪到 definition 上时也不会漏引用。
        if let Some(parameters) = node.child_by_field_name("parameters") {
            for parameter in named_children(parameters) {
                if let Some(ty) = parameter.child_by_field_name("type") {
                    self.add_type_refs(&id, ty);
                }
            }
        }
        // 返回类型:C++ 的字段名是 `type`。
        for field in ["return_type", "result", "type"] {
            if let Some(ty) = node.child_by_field_name(field) {
                self.add_type_refs(&id, ty);
            }
        }
        if node.child_by_field_name("body").is_some() {
            self.bodies.push(Body {
                node,
                owner: id,
                scope: id_scope,
            });
        }
    }

    fn visit_type(&mut self, node: TsNode<'tree>, parent: &NodeId, kind: NodeKind) {
        let Some((_, name)) = self.name_of(node) else {
            return;
        };
        let id = make_symbol_id(self.file, self.builder.scope(), &name);
        let line = line_of(node);
        // Struct(union)/Enum 写字段/枚举名摘要;TypeAlias 保持原签名口径。
        let signature = match kind {
            NodeKind::Struct | NodeKind::Enum => Self::cpp_type_summary(node, self.source),
            _ => signature_of(node, None, self.source, Some(SIGNATURE_CHARS)),
        };
        self.builder
            .push_symbol(id.clone(), &name, kind, line, end_line_of(node), signature);
        self.builder
            .push_edge(parent.clone(), id.clone(), Relation::Contains, line);
        self.builder.prescan_type(&name, &id);
        self.record_fields(&id, node);
    }

    /// 类型体里的字段关系(函数、嵌套类型与初始化表达式都跳过)。
    fn record_fields(&mut self, owner: &NodeId, node: TsNode<'tree>) {
        if let Some(body) = node
            .child_by_field_name("body")
            .or_else(|| node.child_by_field_name("value"))
        {
            self.record_field_declarations(owner, body);
        }
    }

    /// 扫描字段列表;遇到方法、嵌套类型或初始化表达式就停止下钻。
    fn record_field_declarations(&mut self, owner: &NodeId, container: TsNode<'tree>) {
        for child in named_children(container) {
            match child.kind() {
                "field_declaration" => {
                    if let Some(ty) = child.child_by_field_name("type") {
                        self.add_type_refs_with_relation(owner, ty, Relation::HasField);
                    }
                }
                "field_declaration_list"
                | "class_body"
                | "interface_body"
                | "object_type"
                | "struct_type" => self.record_field_declarations(owner, child),
                _ => {}
            }
        }
    }

    // ---- 类型字段/枚举摘要 -----------------------------------------------------

    /// `class X { int a; }` → `a: int`;`enum E { A, B }` → `A, B`;无成员 → `None`。
    fn cpp_type_summary(node: TsNode<'_>, source: &str) -> Option<String> {
        match node.kind() {
            "enum_specifier" => {
                let body = node.child_by_field_name("body")?;
                let names: Vec<String> = named_children(body)
                    .into_iter()
                    .filter(|child| child.kind() == "enumerator")
                    .filter_map(|child| child.child_by_field_name("name"))
                    .filter_map(|name| compact_text(&text_of(name, source)))
                    .collect();
                join_summary(&names)
            }
            "class_specifier" | "struct_specifier" | "union_specifier" => {
                let body = node.child_by_field_name("body")?;
                let mut items = Vec::new();
                for member in named_children(body) {
                    if member.kind() == "field_declaration" {
                        Self::cpp_collect_field(&member, source, &mut items);
                    }
                }
                join_summary(&items)
            }
            _ => None,
        }
    }

    /// 一条数据成员声明 → 每个 declarator 一项 `name: Type`;跳过 `static` 成员与方法声明。
    fn cpp_collect_field<'d>(field: &TsNode<'d>, source: &str, out: &mut Vec<String>) {
        if named_children(*field).into_iter().any(|child| {
            child.kind() == "storage_class_specifier"
                && text_of(child, source)
                    .split_whitespace()
                    .any(|token| token == "static")
        }) {
            return;
        }
        let Some(type_node) = field.child_by_field_name("type") else {
            return;
        };
        let mut parts = Vec::new();
        for child in named_children(*field) {
            if (child.id() == type_node.id() || child.kind() == "type_qualifier")
                && let Some(text) = compact_text(&text_of(child, source))
            {
                parts.push(text);
            }
        }
        let base = parts.join(" ");
        if base.is_empty() {
            return;
        }
        let mut cursor = field.walk();
        let declarators: Vec<TsNode<'d>> = field
            .children_by_field_name("declarator", &mut cursor)
            .collect();
        for declarator in declarators {
            let Some((name, suffix)) = Self::cpp_declarator_parts(declarator, source) else {
                continue;
            };
            let Some(name) = compact_text(&name) else {
                continue;
            };
            let raw = if suffix.is_empty() {
                base.clone()
            } else {
                format!("{base}{suffix}")
            };
            if let Some(ty) = compact_type_text(&raw) {
                out.push(format!("{name}: {ty}"));
            }
        }
    }

    fn cpp_declarator_child<'d>(node: TsNode<'d>) -> Option<TsNode<'d>> {
        node.child_by_field_name("declarator").or_else(|| {
            named_children(node).into_iter().find(|child| {
                child.kind().ends_with("declarator")
                    || matches!(child.kind(), "field_identifier" | "identifier")
            })
        })
    }

    /// 拆出声明符里的字段名与指针/引用/数组后缀;函数声明符返回 `None`(方法跳过)。
    fn cpp_declarator_parts<'d>(node: TsNode<'d>, source: &str) -> Option<(String, String)> {
        match node.kind() {
            "field_identifier" | "identifier" => Some((text_of(node, source), String::new())),
            "function_declarator" | "template_method" | "operator_name" => None,
            "pointer_declarator" => {
                let (name, suffix) =
                    Self::cpp_declarator_parts(Self::cpp_declarator_child(node)?, source)?;
                Some((name, format!("{suffix}*")))
            }
            "reference_declarator" => {
                let (name, suffix) =
                    Self::cpp_declarator_parts(Self::cpp_declarator_child(node)?, source)?;
                let marker = if text_of(node, source).starts_with("&&") {
                    "&&"
                } else {
                    "&"
                };
                Some((name, format!("{suffix}{marker}")))
            }
            "array_declarator" => {
                let inner = node.child_by_field_name("declarator")?;
                let (name, suffix) = Self::cpp_declarator_parts(inner, source)?;
                let size = node
                    .child_by_field_name("size")
                    .map(|size| text_of(size, source))
                    .and_then(|size| compact_text(&size))
                    .unwrap_or_default();
                Some((name, format!("{suffix}[{size}]")))
            }
            "attributed_declarator" | "parenthesized_declarator" => {
                Self::cpp_declarator_parts(Self::cpp_declarator_child(node)?, source)
            }
            _ => None,
        }
    }

    /// `#include "x.h"` / `#include <x>` → 原始请求(两种形式都发)。
    ///
    /// 原始说明符只做「去外壳」:真实搜索根(`-iquote`/`-I`/`-isystem`)只有
    /// `compile_commands.json` 知道,单文件解析碰不到磁盘。引号形式另外给相对候选
    /// (引用方目录 → 祖先 → `include/` 约定)兜底;编译数据库命中时两条边各自成立。
    fn visit_import(&mut self, node: TsNode<'tree>) {
        let Some(path) = node.child_by_field_name("path") else {
            return;
        };
        let line = line_of(node);
        let specifier = text_of(path, self.source);
        match path.kind() {
            // 引号形式:原始请求 + 相对候选(兜底)。
            "string_literal" => {
                if let Some(fact) = include_fact(&specifier) {
                    self.builder.push_unresolved(
                        &format!("file:{}", self.file),
                        Relation::Imports,
                        &fact,
                        "",
                        line,
                    );
                }
                for target in include_candidates(self.file, &specifier) {
                    self.builder.push_file_import(&target, line);
                }
            }
            // 尖括号形式:原始说明符就是全部事实,`-I`/`-isystem` 表留给索引阶段。
            "system_lib_string" => {
                if let Some(fact) = include_fact(&specifier) {
                    self.builder.push_unresolved(
                        &format!("file:{}", self.file),
                        Relation::Imports,
                        &fact,
                        "",
                        line,
                    );
                }
            }
            _ => {}
        }
    }

    // ---- 阶段 3:函数体里的调用 -------------------------------------------------

    fn scan_bodies(&mut self) {
        let bodies = std::mem::take(&mut self.bodies);
        for body in bodies {
            let mut locals = LocalBindings::new();
            // 参数与局部声明都在这棵子树里,一次遍历全收。
            collect_locals(body.node, self.source, &mut locals);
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
            // 嵌套定义里的调用归它自己那条 `bodies` 记录,这里不重复算。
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
        // 行号指向**被调用的名字**,不是整条链的起点——agent 要跳的就是那一行。
        let target = match function.kind() {
            "identifier" | "type_identifier" => Some((
                text_of(function, self.source),
                Receiver::None,
                line_of(function),
            )),
            "field_expression" => {
                let field = function.child_by_field_name("field");
                let argument = function.child_by_field_name("argument");
                field.map(|field| {
                    (
                        text_of(field, self.source),
                        argument.map_or(Receiver::Unknown, |argument| {
                            self.classify_receiver(argument, locals)
                        }),
                        line_of(field),
                    )
                })
            }
            "qualified_identifier" => {
                // `Foo::bar()`:限定段收窄到 `Foo`,不是「当前作用域 + bar」。
                let name = function.child_by_field_name("name");
                let scope_name = function
                    .child_by_field_name("scope")
                    .and_then(|scope| text_opt(scope, self.source));
                name.map(|name| {
                    (
                        text_of(name, self.source),
                        Receiver::Qualified(normalize_type(&scope_name.unwrap_or_default())),
                        line_of(name),
                    )
                })
            }
            "field_identifier" | "property_identifier" => Some((
                text_of(function, self.source),
                Receiver::None,
                line_of(function),
            )),
            "template_function" => function
                .child_by_field_name("name")
                .or_else(|| function.named_child(0))
                .map(|inner| (text_of(inner, self.source), Receiver::None, line_of(inner))),
            _ => None,
        };
        let Some((name, receiver, line)) = target else {
            return;
        };
        self.emit_call(owner, scope, locals, name, receiver, line);
    }

    /// receiver 能确定到什么程度:`this->` 是本作用域,已标注类型的局部变量是限定调用,
    /// 其余一律未知(不猜)。
    fn classify_receiver(&self, receiver: TsNode<'tree>, locals: &LocalBindings) -> Receiver {
        let text = text_of(receiver, self.source);
        if matches!(receiver.kind(), "this" | "super") || text == "this" || text == "self" {
            return Receiver::SelfScope;
        }
        if let Some(ty) = locals.type_of(&text) {
            return Receiver::Qualified(ty.to_string());
        }
        // `obj.method()` / `ptr->method()`:receiver 类型不明,名字对上也不能算调用。
        Receiver::Unknown
    }

    fn emit_call(
        &mut self,
        owner: &NodeId,
        scope: &[String],
        locals: &LocalBindings,
        name: String,
        receiver: Receiver,
        line: u32,
    ) {
        if name.is_empty() {
            return;
        }
        let (qualifier, check_locals) = match receiver {
            // 类型未知的成员调用:连未解析引用都不记。
            Receiver::Unknown => return,
            // 自由调用/`this->`:局部变量同名时不得连到同名全局函数。
            Receiver::None | Receiver::SelfScope => (String::new(), true),
            Receiver::Qualified(qualifier) => (qualifier, false),
        };
        self.builder.emit_call(
            owner,
            scope,
            locals,
            check_locals,
            &name,
            &qualifier,
            line,
            POLICY,
        );
    }

    // ---- 引用与边 -------------------------------------------------------------

    /// 参数/返回类型等普通类型位置上的引用。
    fn add_type_refs(&mut self, owner: &NodeId, node: TsNode<'tree>) {
        self.add_type_refs_with_relation(owner, node, Relation::References);
    }

    /// 递归解包模板/指针/引用等容器,只对内层用户类型发射指定关系。
    fn add_type_refs_with_relation(
        &mut self,
        owner: &NodeId,
        node: TsNode<'tree>,
        relation: Relation,
    ) {
        // 参数节点只认它的 `type` 子节点,递归下去会把名字当成类型引用。
        if matches!(
            node.kind(),
            "parameter"
                | "parameter_declaration"
                | "formal_parameter"
                | "required_parameter"
                | "optional_parameter"
                | "typed_parameter"
                | "typed_default_parameter"
        ) {
            if let Some(ty) = node.child_by_field_name("type") {
                self.add_type_refs_with_relation(owner, ty, relation);
            }
            return;
        }
        // `std::vector<Item>` 外层是 qualified_identifier,名字字段是 template_type。
        // 只处理名字与其实参,忽略命名空间,避免把 `vector<Item>` 整段当成类型名。
        if node.kind() == "qualified_identifier"
            && let Some(name) = node.child_by_field_name("name")
        {
            self.add_type_refs_with_relation(owner, name, relation);
            return;
        }
        match node.kind() {
            "type_identifier"
            | "identifier"
            | "qualified_identifier"
            | "scoped_type_identifier"
            | "nested_type_identifier" => {
                let Some((qualifier, name)) = self.name_parts(node) else {
                    return;
                };
                self.push_reference(owner, &name, &qualifier, relation, line_of(node));
            }
            "predefined_type" | "primitive_type" | "string" | "comment" | "number" => {}
            _ => {
                // 只递归「类型」位置:字段/变量的 `name` 子节点是名字不是类型。
                // `template_type` 自身的 name 例外,否则 `vector<Item>` 里的 Item 也会丢。
                let name_child = (node.kind() != "generic_type" && node.kind() != "template_type")
                    .then(|| node.child_by_field_name("name"))
                    .flatten();
                for child in named_children(node) {
                    if Some(child) == name_child {
                        continue;
                    }
                    self.add_type_refs_with_relation(owner, child, relation);
                }
            }
        }
    }

    /// 一条类型关系:同文件唯一就落 `EXTRACTED` 边,内建名只在本地定义时才算。
    fn push_reference(
        &mut self,
        owner: &NodeId,
        name: &str,
        qualifier: &str,
        relation: Relation,
        line: u32,
    ) {
        self.builder.emit_type_relation(
            owner,
            name,
            qualifier,
            relation,
            line,
            is_builtin(name),
            POLICY,
        );
    }

    // ---- 小工具 ---------------------------------------------------------------

    /// 条目的名字与限定前缀(C++ 的名字在声明符里,见 [`cpp_name`])。
    fn name_of(&self, node: TsNode<'tree>) -> Option<(Vec<String>, String)> {
        cpp_name(node, self.source)
    }

    /// 类型节点的限定部分与名字(`std::vector` → `std` + `vector`)。
    fn name_parts(&self, node: TsNode<'tree>) -> Option<(String, String)> {
        let text = text_opt(node, self.source)?;
        let text = text.trim();
        // `a::B`、`a.B`(限定类型)与 `a->B` 都取最后一段当名字。
        let split = text
            .rsplit_once("::")
            .or_else(|| text.rsplit_once('.'))
            .or_else(|| text.rsplit_once("->"));
        Some(match split {
            Some((qualifier, name)) => (qualifier.to_string(), name.to_string()),
            None => (String::new(), text.to_string()),
        })
    }
}

/// `obj.method()` 里 receiver 能确定到什么程度。
enum Receiver {
    /// 自由调用(`foo()`),或 `Foo::bar()` 的限定调用。
    None,
    /// `this->` / `self`:在本作用域里找。
    SelfScope,
    /// receiver 类型已知:用限定路径收窄。
    Qualified(String),
    /// receiver 类型未知:丢掉。
    Unknown,
}

/// 是否是函数定义。
fn is_function_kind(kind: &str) -> bool {
    kind == "function_definition"
}

/// 是否是作用域容器(类/结构体/命名空间)。
fn is_scope_kind(kind: &str) -> bool {
    matches!(
        kind,
        "class_specifier" | "struct_specifier" | "namespace_definition"
    )
}

/// 是否是单独建节点的类型声明。
fn is_type_kind(kind: &str) -> bool {
    type_kind(kind).is_some()
}

/// 类型声明种类 → 节点种类。
fn type_kind(kind: &str) -> Option<NodeKind> {
    match kind {
        "class_specifier" | "struct_specifier" | "union_specifier" => Some(NodeKind::Struct),
        "enum_specifier" => Some(NodeKind::Enum),
        "type_definition" | "alias_declaration" => Some(NodeKind::TypeAlias),
        _ => None,
    }
}

/// 是否是需要跳过的条目节点(扫描函数体时用,避免把嵌套定义算进调用方)。
fn is_item_kind(kind: &str) -> bool {
    is_function_kind(kind) || is_scope_kind(kind) || is_type_kind(kind)
}

/// C++ 的名字在声明符里:`void Foo::bar() {}` → 作用域 `[Foo]`,名字 `bar`。
fn cpp_name(node: TsNode<'_>, source: &str) -> Option<(Vec<String>, String)> {
    if let Some(name) = node
        .child_by_field_name("name")
        .and_then(|name| text_opt(name, source))
    {
        return Some((Vec::new(), name));
    }
    let mut declarator = node.child_by_field_name("declarator")?;
    loop {
        match declarator.kind() {
            // `T p()`、`T* p()`、`T& p()`:沿声明符链往里走。
            "function_declarator" | "pointer_declarator" | "reference_declarator" => {
                declarator = declarator.child_by_field_name("declarator").or_else(|| {
                    named_children(declarator)
                        .into_iter()
                        .find(|child| child.kind().ends_with("declarator"))
                })?;
            }
            "qualified_identifier" => {
                let name = declarator
                    .child_by_field_name("name")
                    .and_then(|name| text_opt(name, source))?;
                let scope = declarator
                    .child_by_field_name("scope")
                    .and_then(|scope| text_opt(scope, source))
                    .map(|scope| scope.split("::").map(str::to_string).collect::<Vec<_>>())
                    .unwrap_or_default();
                return Some((scope, name));
            }
            _ => return text_opt(declarator, source).map(|name| (Vec::new(), name)),
        }
    }
}

/// 收集参数、局部变量、字段里的名字与类型(用于 `obj.method()` 的 receiver)。
fn collect_locals(node: TsNode<'_>, source: &str, locals: &mut LocalBindings) {
    match node.kind() {
        "formal_parameter"
        | "parameter_declaration"
        | "required_parameter"
        | "optional_parameter"
        | "typed_parameter"
        | "typed_default_parameter"
        | "spread_parameter"
        | "receiver"
        | "variable_declarator"
        | "var_spec"
        | "assignment" => {
            let ty = node
                .child_by_field_name("type")
                .map(|ty| normalize_type(&text_of(ty, source)));
            if let Some(name) = declaration_name(node, source) {
                locals.note(&name, ty);
            }
        }
        "local_variable_declaration"
        | "field_declaration"
        | "var_declaration"
        | "constant_declaration"
        | "lexical_declaration" => {
            let ty = node
                .child_by_field_name("type")
                .map(|ty| normalize_type(&text_of(ty, source)));
            for child in named_children(node) {
                if let Some(name) = declaration_name(child, source) {
                    locals.note(&name, ty.clone());
                }
                for inner in named_children(child) {
                    if let Some(name) = declaration_name(inner, source) {
                        locals.note(&name, ty.clone());
                    }
                }
            }
        }
        _ => {}
    }
    for child in named_children(node) {
        collect_locals(child, source, locals);
    }
}

/// 声明里的名字:`name` 字段 → `declarator` 字段 → 第一个标识符。
fn declaration_name(node: TsNode<'_>, source: &str) -> Option<String> {
    if let Some(name) = node.child_by_field_name("name") {
        let text = normalize_type(&text_of(name, source));
        if !text.is_empty() {
            return Some(text);
        }
    }
    if let Some(declarator) = node.child_by_field_name("declarator") {
        return declaration_name(declarator, source);
    }
    named_children(node)
        .into_iter()
        .find(|child| {
            matches!(
                child.kind(),
                "identifier" | "package_identifier" | "field_identifier" | "property_identifier"
            )
        })
        .map(|child| text_of(child, source))
}

/// 类型文本归一:`*pkg.Foo<T>[]` → `Foo`(取最后一段、去掉泛型/指针/下标)。
fn normalize_type(text: &str) -> String {
    let mut text = text.trim();
    if let Some(index) = text.find('<') {
        text = &text[..index];
    }
    let text = text
        .trim_end_matches(['*', '&', '?', ']', '[', ' '])
        .trim_start_matches(['*', '&', ' ']);
    let text = text.rsplit(['.', ':']).next().unwrap_or(text);
    text.trim().to_string()
}
