//! Java 语法树遍历:产出节点、确定的边与待解析引用。
//!
//! 本文件包含:
//! - [`extract`] —单文件入口(预扫描 → 收集条目 → 扫描方法体 → 测试作用域标注);
//! - [`Walker`] —遍历状态:待扫描方法体、当前作用域、类型作用域标记与静态导入事实;
//! - 条目处理:`class`/`interface`/`enum`/`record`/`@interface`、方法、构造、紧凑构造;
//! - 导入处理:`package`/`import`/`import static` → Maven/Gradle 源码根候选;
//! - 调用处理:`Helper.run()` 这类类型限定静态调用、`this.m()`/无 receiver 的隐式调用。
//!
//! 图谱纪律(稳定 ID、作用域消歧、限定路径收窄、内建过滤、统一产出)全部交给
//! [`karta_index::FragmentBuilder`];本文件只负责 Java 的语法判断与路径策略。
//!
//! 纪律:
//! - **不做跨文件猜测**:方法体里解析不到的目标只留名字,交给 `karta_index::link`;
//! - **receiver 类型未知就丢**:`store.save()` 的 `store` 是小写标识符、类型未知,
//!   名字对上也不落边;只有首字母大写的 `Helper.run()` 才当类型限定;
//! - **静态导入只补限定名**:`import static a.b.C.run;` 之后裸写的 `run()` 先按词法
//!   作用域解析,解析不到才把限定名补成 `C`(`*` 通配只在唯一时用),不猜别的类型;
//! - **测试作用域**:`src/test/**` 里发出的边与引用整文件标 `EdgeScope::Test`;
//! - **注解类型不下钻**:`@interface` 只建类型节点,体里的成员不再产出条目;
//! - **继承只看 `extends`/`implements` 子句**:Java 的 `interface A extends B` 用的是
//!   `extends_interfaces`,与 `class ... extends ...` 的 `superclass` 不同口径,
//!   本 walker 保持只认后者(与拆分前逐条等价)。

use std::collections::HashMap;

use karta_index::{FileFragment, FragmentBuilder, LocalBindings, QualifierPolicy, make_symbol_id};
use karta_model::{EdgeScope, NodeId, NodeKind, Relation};
use karta_treesitter::{
    Tree, TsNode, compact_text, compact_type_text, doc_summary, end_line_of, join_summary, line_of,
    named_children, signature_of, text_of, text_opt,
};

use crate::builtins::is_builtin;
use crate::paths::{
    caller_directory, java_import_candidates_for, static_import_candidates_for, static_member,
};

/// Java 的限定路径策略:通用作用域消歧(至少保留一个限定段)。
const POLICY: QualifierPolicy = QualifierPolicy::Standard;

/// 单行签名长度上限(Java/JS/TS/Python/Go/C++ 同一口径)。
const SIGNATURE_CHARS: usize = 160;

/// 单文件抽取入口。
pub(crate) fn extract(file: &str, source: &str, tree: &Tree) -> FileFragment {
    let mut walker = Walker::new(file, source);
    walker.prescan(tree.root_node(), &mut Vec::new());
    walker.visit_container(tree.root_node(), &format!("file:{file}"));
    walker.scan_bodies();
    let mut fragment = walker.finish();
    // `src/test/**` 整个文件都是测试代码:边与待链接引用统一标测试作用域。
    if is_test_file(file) {
        mark_scope(&mut fragment, EdgeScope::Test);
    }
    fragment
}

/// 是否是 Maven/Gradle 的测试源码(`<任何前缀>/src/test/**`)。
///
/// 只认 `src/test` 这两级目录:包名叫 `test`(`src/main/java/com/example/test/`)
/// 的生产代码不算测试。
pub(crate) fn is_test_file(path: &str) -> bool {
    let components: Vec<&str> = path.split('/').collect();
    components
        .windows(2)
        .any(|pair| pair[0] == "src" && pair[1] == "test")
}

/// 把本文件发出的全部边与引用标成指定使用场景。
fn mark_scope(fragment: &mut FileFragment, scope: EdgeScope) {
    for edge in &mut fragment.edges {
        edge.scope = scope;
    }
    for reference in &mut fragment.unresolved {
        reference.scope = scope;
    }
}

/// 待扫描的方法体:条目处理完、符号表齐了再解析调用。
struct Body<'tree> {
    /// 方法/构造节点(取参数与局部变量声明,过滤局部名字)。
    node: TsNode<'tree>,
    /// 所属方法/构造的节点 ID。
    owner: NodeId,
    /// 方法所在作用域(外层类型链)。
    scope: Vec<String>,
}

/// 调用里 receiver 能确定到什么程度。
enum Receiver {
    /// `this.x()` 或无 receiver 的 `x()`:在当前类型作用域里找。
    SelfScope,
    /// receiver 是已知类型名(`Helper.run()`):按限定路径收窄。
    Qualified(String),
    /// receiver 类型未知(`store.save()`):丢掉。
    Unknown,
}

/// 遍历状态。
struct Walker<'a, 'tree> {
    /// 工作区相对路径。
    file: &'a str,
    /// 源文本。
    source: &'a str,
    /// 图谱纪律层(节点/边/引用/符号表)。
    builder: FragmentBuilder<'a>,
    /// 待扫描的方法体。
    bodies: Vec<Body<'tree>>,
    /// 是否处在类型作用域内(类/接口/枚举/记录体):命中时函数条目是方法。
    in_type_scope: bool,
    /// `import static a.b.C.run;` 的「成员名 → 声明类型短名」;`None` = 同名多类型。
    static_members: HashMap<String, Option<String>>,
    /// `import static a.b.C.*;` 的声明类型短名(去重,保序)。
    static_wildcards: Vec<String>,
}

impl<'a, 'tree> Walker<'a, 'tree> {
    fn new(file: &'a str, source: &'a str) -> Self {
        Self {
            file,
            source,
            builder: FragmentBuilder::new(file, "java"),
            bodies: Vec::new(),
            in_type_scope: false,
            static_members: HashMap::new(),
            static_wildcards: Vec::new(),
        }
    }

    /// 收尾:交出分片。
    fn finish(self) -> FileFragment {
        self.builder.finish()
    }

    // ---- 阶段 1:预扫描类型声明 ------------------------------------------------

    /// 先扫一遍类型声明,这样"先引用后定义"与内建名过滤也能看到本文件的类型。
    ///
    /// 与条目遍历的口径差异是刻意的:预扫描只关心"这个名字在本文件出现过",
    /// 嵌套在方法体/注解体里的类型也登记(它们不会被建成节点,但仍代表本地定义)。
    fn prescan(&mut self, node: TsNode<'tree>, scope: &mut Vec<String>) {
        for child in named_children(node) {
            if is_scope(child.kind())
                && let Some(name) = self.name_of(child)
            {
                if let Some(body) = child.child_by_field_name("body") {
                    scope.push(name);
                    self.prescan(body, scope);
                    scope.pop();
                }
                continue;
            }
            if is_type(child.kind())
                && let Some(name) = self.name_of(child)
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
        match node.kind() {
            kind if is_scope(kind) => {
                self.visit_scope(node, parent);
                return;
            }
            kind if is_function(kind) => {
                self.visit_function(node, parent);
                return;
            }
            "annotation_type_declaration" => {
                self.visit_type(node, parent, NodeKind::Trait);
                return;
            }
            kind if is_import(kind) => {
                self.visit_import(node);
            }
            _ => {}
        }
        // 导入语句与其余节点(块、成员列表、匿名类体等)继续往下找条目。
        self.visit_container(node, parent);
    }

    /// 类型作用域(类/接口/枚举/记录):建节点并把成员挂到它下面。
    fn visit_scope(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        let Some(name) = self.name_of(node) else {
            return;
        };
        let kind = match node.kind() {
            "enum_declaration" => NodeKind::Enum,
            "interface_declaration" => NodeKind::Trait,
            _ => NodeKind::Struct,
        };
        let id = make_symbol_id(self.file, self.builder.scope(), &name);
        let line = line_of(node);
        // 仅 Struct(class/record)与 Enum 写字段/变体摘要;interface(Trait)保持旧签名口径。
        let signature = match kind {
            NodeKind::Struct | NodeKind::Enum => java_type_summary(node, self.source),
            _ => signature_of(node, None, self.source, Some(SIGNATURE_CHARS)),
        };
        self.builder
            .push_symbol(id.clone(), &name, kind, line, end_line_of(node), signature);
        self.builder
            .push_edge(parent.clone(), id.clone(), Relation::Contains, line);
        // 类型名也要进本文件符号表:内建表里的名字被本地定义时不得过滤。
        self.builder.prescan_type(&name, &id);
        self.record_heritage(&id, node);
        self.record_fields(&id, node);

        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let scope_len = self.builder.scope_len();
        let was_in_type = self.in_type_scope;
        self.builder.push_scope(name);
        self.in_type_scope = true;
        self.visit_container(body, &id);
        self.builder.truncate_scope(scope_len);
        self.in_type_scope = was_in_type;
    }

    /// 方法/构造/紧凑构造:类内即方法,参数类型与返回类型落 `references` 边。
    fn visit_function(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        let Some(name) = self.name_of(node) else {
            return;
        };
        let kind = if self.in_type_scope {
            NodeKind::Method
        } else {
            NodeKind::Function
        };
        let id = make_symbol_id(self.file, self.builder.scope(), &name);
        let line = line_of(node);
        let signature = signature_of(node, None, self.source, Some(SIGNATURE_CHARS));
        let (doc, deprecated) = java_function_metadata(node, self.source);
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
        self.builder.prescan_type(&name, &id);

        if let Some(parameters) = node.child_by_field_name("parameters") {
            for parameter in named_children(parameters) {
                if let Some(ty) = parameter.child_by_field_name("type") {
                    self.add_type_refs(&id, ty);
                }
            }
        }
        // 方法的返回类型在 `type` 字段;构造没有返回类型。
        if let Some(ty) = node.child_by_field_name("type") {
            self.add_type_refs(&id, ty);
        }
        if node.child_by_field_name("body").is_some() {
            self.bodies.push(Body {
                node,
                owner: id,
                scope: self.builder.scope().to_vec(),
            });
        }
    }

    /// 只建节点、不下钻的类型声明(`@interface`):体里的成员不再产出条目。
    fn visit_type(&mut self, node: TsNode<'tree>, parent: &NodeId, kind: NodeKind) {
        let Some(name) = self.name_of(node) else {
            return;
        };
        let id = make_symbol_id(self.file, self.builder.scope(), &name);
        let line = line_of(node);
        let signature = signature_of(node, None, self.source, Some(SIGNATURE_CHARS));
        self.builder
            .push_symbol(id.clone(), &name, kind, line, end_line_of(node), signature);
        self.builder
            .push_edge(parent.clone(), id.clone(), Relation::Contains, line);
        self.builder.prescan_type(&name, &id);
        self.record_heritage(&id, node);
        self.record_fields(&id, node);
    }

    // ---- 继承与字段 -----------------------------------------------------------

    /// `extends` → `inherits`,`implements` → `implements`。
    fn record_heritage(&mut self, owner: &NodeId, node: TsNode<'tree>) {
        let mut clauses: Vec<(TsNode<'tree>, Relation)> = Vec::new();
        for child in named_children(node) {
            match child.kind() {
                "super_interfaces" => clauses.push((child, Relation::Implements)),
                "superclass" => clauses.push((child, Relation::Inherits)),
                _ => {}
            }
        }
        for (clause, relation) in clauses {
            self.add_relation_refs(owner, clause, relation);
        }
    }

    /// 类字段与 record component 的 `has_field` 组合关系。
    ///
    /// 只从字段位置提取,不把方法参数或局部变量混入;record 的 component
    /// 语义上就是字段,所以 `record Pair(User user, Item item)` 落两条 `has_field`。
    fn record_fields(&mut self, owner: &NodeId, node: TsNode<'tree>) {
        if node.kind() == "record_declaration"
            && let Some(parameters) = node.child_by_field_name("parameters")
        {
            for parameter in named_children(parameters) {
                if parameter.kind() == "formal_parameter"
                    && let Some(ty) = parameter.child_by_field_name("type")
                {
                    self.add_type_refs_with_relation(owner, ty, Relation::HasField);
                }
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.record_field_declarations(owner, body);
        }
    }

    /// 扫描成员列表里的字段声明;遇到方法、嵌套类型或初始化表达式就停止下钻。
    fn record_field_declarations(&mut self, owner: &NodeId, container: TsNode<'tree>) {
        for child in named_children(container) {
            match child.kind() {
                "field_declaration" => {
                    if let Some(ty) = child.child_by_field_name("type") {
                        self.add_type_refs_with_relation(owner, ty, Relation::HasField);
                    }
                }
                "class_body" | "interface_body" => {
                    self.record_field_declarations(owner, child);
                }
                _ => {}
            }
        }
    }

    // ---- 导入 ----------------------------------------------------------------

    /// `package a.b;` → 同包目录导入;`import a.b.C;` → 源码根候选文件;
    /// `import a.b.*;` → 源码根候选目录;`import static a.b.C.m|*;` → 声明类文件候选。
    fn visit_import(&mut self, node: TsNode<'tree>) {
        let line = line_of(node);
        if node.kind() == "package_declaration" {
            for directory in self.package_directories(node) {
                // 目录候选保留尾斜杠:`file:a/b/` 交给索引归一化成 `dir:a/b`。
                self.builder.push_file_import(&directory, line);
            }
            return;
        }
        let text = text_of(node, self.source);
        let specifier = import_specifier(&text);
        if is_static_import(&text) {
            for target in static_import_candidates_for(self.file, &specifier) {
                self.builder.push_file_import(&target, line);
            }
            self.note_static_member(&specifier);
            return;
        }
        let (files, directories) = java_import_candidates_for(self.file, &specifier);
        for target in files {
            self.builder.push_file_import(&target, line);
        }
        for directory in directories {
            self.builder.push_file_import(&directory, line);
        }
    }

    /// 同包目录候选:引用方自己的目录(精确事实)在前,包名推导的源码根候选在后。
    fn package_directories(&self, node: TsNode<'tree>) -> Vec<String> {
        let text = text_of(node, self.source);
        let name = text
            .trim_start_matches("package")
            .trim()
            .trim_end_matches(';')
            .trim();
        let mut directories: Vec<String> = caller_directory(self.file).into_iter().collect();
        let (_, package_directories) = java_import_candidates_for(self.file, &format!("{name}.*"));
        for directory in package_directories {
            if !directories.contains(&directory) {
                directories.push(directory);
            }
        }
        directories
    }

    /// 记下 `import static` 引入的名字事实(成员名/通配 + 声明类型短名)。
    fn note_static_member(&mut self, specifier: &str) {
        let Some(member) = static_member(specifier) else {
            return;
        };
        if member.member == "*" {
            if !self
                .static_wildcards
                .iter()
                .any(|name| name == member.type_name)
            {
                self.static_wildcards.push(member.type_name.to_string());
            }
            return;
        }
        // 同名成员来自两个声明类型是非法 Java:真的出现就记多义,不猜。
        let entry = self
            .static_members
            .entry(member.member.to_string())
            .or_insert_with(|| Some(member.type_name.to_string()));
        if entry.as_deref() != Some(member.type_name) {
            *entry = None;
        }
    }

    /// 静态导入事实给出的限定名;多义时返回空串(不猜)。
    fn static_qualifier(&self, name: &str) -> String {
        if let Some(declaring) = self.static_members.get(name) {
            return declaring.clone().unwrap_or_default();
        }
        match self.static_wildcards.as_slice() {
            [only] => only.clone(),
            _ => String::new(),
        }
    }

    // ---- 阶段 3:方法体里的调用 -------------------------------------------------

    fn scan_bodies(&mut self) {
        let bodies = std::mem::take(&mut self.bodies);
        for body in bodies {
            let mut locals = LocalBindings::new();
            if let Some(parameters) = body.node.child_by_field_name("parameters") {
                collect_locals(parameters, self.source, &mut locals);
            }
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
            // 嵌套条目(方法/类型)里的调用不归当前方法:它们有自己的 `bodies` 记录,
            // 或者干脆没有节点(注解体里的成员)。
            if is_function(child.kind()) || is_type(child.kind()) {
                continue;
            }
            if is_call(child.kind()) {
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
        if call.kind() == "method_invocation" {
            // Java 把名字放在 `name`、receiver 放在 `object`。
            let Some(name_node) = call.child_by_field_name("name") else {
                return;
            };
            let name = text_of(name_node, self.source);
            let line = line_of(name_node);
            let receiver = match call.child_by_field_name("object") {
                Some(object) => self.classify_receiver(object, locals),
                // `bump()` / `this.bump()`:在当前类型作用域里找。
                None => Receiver::SelfScope,
            };
            self.emit_method_call(owner, scope, locals, &name, receiver, line);
            return;
        }
        // `new Foo()` 不是调用而是指向类型的引用。
        let Some(type_node) = call.child_by_field_name("type") else {
            return;
        };
        // 只有裸类型名能当引用目标:`new ArrayList<Item>()` / `new a.b.Foo()` 的
        // 泛型实参与包名不在这里猜。
        if !matches!(type_node.kind(), "identifier" | "type_identifier") {
            return;
        }
        let name = text_of(type_node, self.source);
        let line = line_of(type_node);
        self.emit_creation_ref(owner, scope, locals, &name, line);
    }

    /// receiver 能确定到什么程度。
    fn classify_receiver(&self, receiver: TsNode<'tree>, locals: &LocalBindings) -> Receiver {
        let text = text_of(receiver, self.source);
        if matches!(receiver.kind(), "this" | "super") || text == "this" || text == "self" {
            return Receiver::SelfScope;
        }
        if let Some(ty) = locals.type_of(&text) {
            return Receiver::Qualified(ty.to_string());
        }
        // 只有**裸标识符**才可能是类型名:`fetch().go()` 的 receiver 是调用结果,
        // `items.get(0)` 的 receiver 是字段,都不能当限定名用。
        let bare = matches!(
            receiver.kind(),
            "identifier" | "type_identifier" | "package_identifier"
        );
        if !bare {
            return Receiver::Unknown;
        }
        // `Helper.run()` 是类型限定静态调用;`store.save()` 的 `store` 是小写标识符,
        // 类型未知,名字对上也不能算调用。
        if text.chars().next().is_some_and(char::is_uppercase) {
            Receiver::Qualified(normalize_type(&text))
        } else {
            Receiver::Unknown
        }
    }

    /// 方法调用:落 `calls` 边或 `calls` 未解析引用。
    fn emit_method_call(
        &mut self,
        owner: &NodeId,
        scope: &[String],
        locals: &LocalBindings,
        name: &str,
        receiver: Receiver,
        line: u32,
    ) {
        let qualifier = match receiver {
            Receiver::Unknown => return,
            Receiver::SelfScope => {
                // 无 receiver / `this.`:先按词法作用域找,找不到再用静态导入事实收窄。
                self.emit_unqualified_call(owner, scope, locals, name, line);
                return;
            }
            // 限定调用是"类型名.成员",与同名局部变量无关。
            Receiver::Qualified(qualifier) => qualifier,
        };
        self.builder
            .emit_call(owner, scope, locals, false, name, &qualifier, line, POLICY);
    }

    /// 无 receiver 的调用(`run()` / `this.run()` / `bump()`)。
    ///
    /// 先按词法作用域在本文件解析(同类方法、`this.`、同文件唯一同名);解析不到时,
    /// 若本文件确实 `import static` 了这个名字(或只有唯一一处 `import static ...*`),
    /// 就把限定名补成声明类型短名。链接阶段只认「名字 + 限定名」,裸名字永远连不到
    /// `Helper::run` 这种方法;补上类型名才可能在 import 覆盖到的类里精确收窄。
    fn emit_unqualified_call(
        &mut self,
        owner: &NodeId,
        scope: &[String],
        locals: &LocalBindings,
        name: &str,
        line: u32,
    ) {
        let name = name.trim();
        if name.is_empty() || locals.contains(name) {
            return;
        }
        if let Some(target) = self
            .builder
            .resolve_in_file(name, "", scope, Relation::Calls, POLICY)
        {
            self.builder
                .push_edge(owner.clone(), target, Relation::Calls, line);
            return;
        }
        let qualifier = self.static_qualifier(name);
        self.builder
            .push_unresolved(owner, Relation::Calls, name, &qualifier, line);
    }

    /// `new Foo()`:落 `references` 边或 `references` 未解析引用。
    ///
    /// 与 [`Self::emit_method_call`] 同一套纪律(局部遮蔽 → 同文件解析 → 交给链接),
    /// 只是关系是 `references` 而不是 `calls`,所以不复用 `FragmentBuilder::emit_call`。
    fn emit_creation_ref(
        &mut self,
        owner: &NodeId,
        scope: &[String],
        locals: &LocalBindings,
        name: &str,
        line: u32,
    ) {
        if name.is_empty() || locals.contains(name) {
            return;
        }
        if let Some(target) =
            self.builder
                .resolve_in_file(name, "", scope, Relation::References, POLICY)
        {
            self.builder
                .push_edge(owner.clone(), target, Relation::References, line);
            return;
        }
        self.builder
            .push_unresolved(owner, Relation::References, name, "", line);
    }

    // ---- 引用与边 -------------------------------------------------------------

    /// 普通类型位置上的引用(参数类型、返回类型)。
    fn add_type_refs(&mut self, owner: &NodeId, node: TsNode<'tree>) {
        self.add_type_refs_with_relation(owner, node, Relation::References);
    }

    /// 递归解包泛型/数组/通配等容器,只对内层用户类型发射指定关系。
    ///
    /// 调用方传进来的永远是**类型**节点(参数/字段的 `type` 字段、record component
    /// 的类型、返回类型),所以这里不需要再回头剥参数包装。
    fn add_type_refs_with_relation(
        &mut self,
        owner: &NodeId,
        node: TsNode<'tree>,
        relation: Relation,
    ) {
        match node.kind() {
            "type_identifier" | "identifier" | "scoped_type_identifier" => {
                let Some((qualifier, name)) = self.type_parts(node) else {
                    return;
                };
                let line = line_of(node);
                self.push_type_relation(owner, &name, &qualifier, relation, line);
            }
            _ => {
                // 只递归"类型"位置:`generic_type` 的 `name` 也是类型
                // (`List<Item>` 的 `List` 要按内建过滤,而不是连名字一起跳过)。
                let name_child = (node.kind() != "generic_type")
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

    /// 继承子句里的类型引用(`extends Base` / `implements Runnable`)。
    fn add_relation_refs(&mut self, owner: &NodeId, node: TsNode<'tree>, relation: Relation) {
        match node.kind() {
            "type_identifier" | "identifier" | "scoped_type_identifier" => {
                let Some((qualifier, name)) = self.type_parts(node) else {
                    return;
                };
                let line = line_of(node);
                self.push_type_relation(owner, &name, &qualifier, relation, line);
            }
            _ => {
                for child in named_children(node) {
                    self.add_relation_refs(owner, child, relation);
                }
            }
        }
    }

    /// 一条类型引用:同文件唯一就落 `EXTRACTED` 边,内建名只在本地定义时才算。
    fn push_type_relation(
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

    fn name_of(&self, node: TsNode<'tree>) -> Option<String> {
        node.child_by_field_name("name")
            .and_then(|name| text_opt(name, self.source))
    }

    /// 类型节点的限定部分与名字:`a.b.Foo` → (`a.b`, `Foo`)。
    fn type_parts(&self, node: TsNode<'tree>) -> Option<(String, String)> {
        let text = text_opt(node, self.source)?;
        let text = text.trim();
        // `a.B`(Java/TS 的限定类型)与 `a::B`(Rust/C++)都取最后一段当名字。
        Some(
            match text.rsplit_once('.').or_else(|| text.rsplit_once("::")) {
                Some((qualifier, name)) => (qualifier.to_string(), name.to_string()),
                None => (String::new(), text.to_string()),
            },
        )
    }
}

/// Java 类型摘要:class 取非 static 实例字段,record 取 components,enum 取常量名。
fn java_type_summary(node: TsNode<'_>, source: &str) -> Option<String> {
    match node.kind() {
        "class_declaration" => java_class_summary(node, source),
        "record_declaration" => java_record_summary(node, source),
        "enum_declaration" => java_enum_summary(node, source),
        _ => None,
    }
}

fn java_enum_summary(node: TsNode<'_>, source: &str) -> Option<String> {
    let body = node.child_by_field_name("body")?;
    let names: Vec<String> = named_children(body)
        .into_iter()
        .filter(|child| child.kind() == "enum_constant")
        .filter_map(|child| child.child_by_field_name("name"))
        .filter_map(|name| compact_text(&text_of(name, source)))
        .collect();
    join_summary(&names)
}

fn java_record_summary(node: TsNode<'_>, source: &str) -> Option<String> {
    let parameters = node.child_by_field_name("parameters")?;
    let mut items = Vec::new();
    for parameter in named_children(parameters) {
        match parameter.kind() {
            "formal_parameter" => {
                let Some(name) = parameter
                    .child_by_field_name("name")
                    .and_then(|name| compact_text(&text_of(name, source)))
                else {
                    continue;
                };
                let Some(type_node) = parameter.child_by_field_name("type") else {
                    continue;
                };
                let mut raw = compact_text(&text_of(type_node, source)).unwrap_or_default();
                if let Some(dims) = parameter
                    .child_by_field_name("dimensions")
                    .and_then(|dims| compact_text(&text_of(dims, source)))
                {
                    raw.push_str(&dims);
                }
                if let Some(ty) = compact_type_text(&raw) {
                    items.push(format!("{name}: {ty}"));
                }
            }
            "spread_parameter" => {
                // 记录组件可变参数 `String... args`:类型文本取类型起点到声明符名字前的原文。
                let children = named_children(parameter);
                let Some(declarator) = children
                    .iter()
                    .copied()
                    .find(|child| child.kind() == "variable_declarator")
                else {
                    continue;
                };
                let Some(name) = declarator
                    .child_by_field_name("name")
                    .and_then(|name| compact_text(&text_of(name, source)))
                else {
                    continue;
                };
                let Some(type_node) = children.iter().copied().find(|child| {
                    !matches!(
                        child.kind(),
                        "variable_declarator" | "modifiers" | "annotation" | "marker_annotation"
                    )
                }) else {
                    continue;
                };
                let end = declarator.start_byte().max(type_node.end_byte());
                let Some(raw) = source.get(type_node.start_byte()..end.min(source.len())) else {
                    continue;
                };
                if let Some(ty) = compact_type_text(raw) {
                    items.push(format!("{name}: {ty}"));
                }
            }
            _ => {}
        }
    }
    join_summary(&items)
}

fn java_class_summary(node: TsNode<'_>, source: &str) -> Option<String> {
    let body = node.child_by_field_name("body")?;
    let mut items = Vec::new();
    for member in named_children(body) {
        if member.kind() != "field_declaration" || java_has_static_modifier(member, source) {
            continue;
        }
        let Some(type_node) = member.child_by_field_name("type") else {
            continue;
        };
        let Some(base) = compact_text(&text_of(type_node, source)) else {
            continue;
        };
        let mut cursor = member.walk();
        let declarators: Vec<TsNode<'_>> = member
            .children_by_field_name("declarator", &mut cursor)
            .collect();
        for declarator in declarators {
            let Some(name) = declarator
                .child_by_field_name("name")
                .and_then(|name| compact_text(&text_of(name, source)))
            else {
                continue;
            };
            let dims = declarator
                .child_by_field_name("dimensions")
                .and_then(|dims| compact_text(&text_of(dims, source)))
                .unwrap_or_default();
            let raw = format!("{base}{dims}");
            if let Some(ty) = compact_type_text(&raw) {
                items.push(format!("{name}: {ty}"));
            }
        }
    }
    join_summary(&items)
}

fn java_has_static_modifier(node: TsNode<'_>, source: &str) -> bool {
    named_children(node).into_iter().any(|child| {
        child.kind() == "modifiers"
            && text_of(child, source)
                .split_whitespace()
                .any(|token| token == "static")
    })
}

/// 读取 Java 方法的 Javadoc/注释首句与 `@Deprecated` 注解。
fn java_function_metadata(node: TsNode<'_>, source: &str) -> (Option<String>, bool) {
    let deprecated = java_has_deprecated_annotation(node, source);
    let doc = java_comment_block_above(source, line_of(node)).and_then(|block| doc_summary(&block));
    (doc, deprecated)
}

/// 方法修饰符里是否有 `@Deprecated`(含 `@java.lang.Deprecated`)。
fn java_has_deprecated_annotation(node: TsNode<'_>, source: &str) -> bool {
    for child in named_children(node) {
        match child.kind() {
            "marker_annotation" | "annotation" if java_annotation_is_deprecated(child, source) => {
                return true;
            }
            "modifiers"
                if named_children(child).into_iter().any(|annotation| {
                    matches!(annotation.kind(), "marker_annotation" | "annotation")
                        && java_annotation_is_deprecated(annotation, source)
                }) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// 注解节点的名字最后一段是否是 `Deprecated`。
fn java_annotation_is_deprecated(node: TsNode<'_>, source: &str) -> bool {
    let text = text_of(node, source);
    let Some(body) = text.trim().strip_prefix('@') else {
        return false;
    };
    let end = body
        .find(|ch: char| !(ch.is_alphanumeric() || matches!(ch, '_' | '.' | '$')))
        .unwrap_or(body.len());
    body.get(..end).and_then(|path| path.rsplit('.').next()) == Some("Deprecated")
}

/// 取 `start_line` 正上方紧邻的 Java 注释块(Javadoc `/** … */` 或连续 `//` 行)。
///
/// 若方法声明行前还有简单注解行(`@Override`/`@Deprecated` 等),跳过它们继续找注释;
/// 空行或普通代码会打断紧邻关系。
fn java_comment_block_above(source: &str, start_line: u32) -> Option<String> {
    if start_line <= 1 {
        return None;
    }
    let lines: Vec<&str> = source.lines().collect();
    let mut index = usize::try_from(start_line - 2).ok()?;
    loop {
        let trimmed = lines.get(index)?.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with('@') {
            index = index.checked_sub(1)?;
            continue;
        }
        if trimmed.starts_with("//") {
            let mut collected: Vec<String> = Vec::new();
            while let Some(rest) = lines
                .get(index)
                .and_then(|line| line.trim_start().strip_prefix("//"))
            {
                collected.push(rest.trim().to_string());
                let Some(previous) = index.checked_sub(1) else {
                    break;
                };
                index = previous;
            }
            collected.reverse();
            return Some(collected.join("\n"));
        }
        if trimmed.ends_with("*/") {
            let end = index;
            loop {
                let line = lines.get(index)?.trim();
                if line.contains("/*") {
                    let block = lines.get(index..=end)?.join("\n");
                    let inner = block.split_once("/*")?.1.rsplit_once("*/")?.0;
                    let cleaned: Vec<String> = inner
                        .lines()
                        .map(|line| {
                            let line = line.trim();
                            line.strip_prefix('*').map_or(line, str::trim).to_string()
                        })
                        .collect();
                    return Some(cleaned.join("\n"));
                }
                if index == 0 {
                    return None;
                }
                index -= 1;
            }
        }
        return None;
    }
}

/// 是否是作用域容器(类/接口/枚举/记录)。
fn is_scope(kind: &str) -> bool {
    matches!(
        kind,
        "class_declaration" | "interface_declaration" | "enum_declaration" | "record_declaration"
    )
}

/// 是否是类型声明(含不下钻的 `@interface`)。
fn is_type(kind: &str) -> bool {
    is_scope(kind) || kind == "annotation_type_declaration"
}

/// 是否是函数条目(方法、构造、记录的紧凑构造)。
fn is_function(kind: &str) -> bool {
    matches!(
        kind,
        "method_declaration" | "constructor_declaration" | "compact_constructor_declaration"
    )
}

/// 是否是导入语句。
fn is_import(kind: &str) -> bool {
    matches!(kind, "import_declaration" | "package_declaration")
}

/// 是否是 `import static ...`。
///
/// `static` 必须自成关键字(`import staticfoo.Bar;` 只是普通导入一个叫 `staticfoo`
/// 的包,不能当静态导入处理)。
fn is_static_import(text: &str) -> bool {
    keyword_rest(text, "import")
        .and_then(|rest| keyword_rest(rest, "static"))
        .is_some()
}

/// `import static a.b.C.m;` → `a.b.C.m`(去掉 `import`/`static` 与分号)。
///
/// 两个关键字都按「独立关键字」收口,避免把 `staticfoo` 这类包名截断。
fn import_specifier(text: &str) -> String {
    let rest = keyword_rest(text.trim(), "import").unwrap_or_else(|| text.trim());
    let rest = keyword_rest(rest, "static").unwrap_or(rest);
    rest.trim().trim_end_matches(';').trim().to_string()
}

/// `text` 以独立关键字 `keyword` 开头时返回其后剩余文本(已 trim 前导空白)。
fn keyword_rest<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let text = text.trim_start();
    let after = text.strip_prefix(keyword)?;
    let mut chars = after.chars();
    match chars.next() {
        // 关键是后面必须跟空白(`import a.b.C` / `import static a.b.C`),不能是字母/点。
        Some(ch) if ch.is_whitespace() => Some(after.trim_start()),
        None => Some(after),
        Some(_) => None,
    }
}

/// 是否是调用表达式(`new Foo()` 也在其中,关系由调用处决定)。
fn is_call(kind: &str) -> bool {
    matches!(kind, "method_invocation" | "object_creation_expression")
}

/// 收集参数、局部变量与字段里的名字与类型标注。
fn collect_locals(node: TsNode<'_>, source: &str, locals: &mut LocalBindings) {
    match node.kind() {
        "formal_parameter" | "variable_declarator" => {
            let ty = node
                .child_by_field_name("type")
                .map(|ty| normalize_type(&text_of(ty, source)));
            if let Some(name) = declaration_name(node, source) {
                locals.note(&name, ty);
            }
        }
        // 一条声明里的多个声明符共用同一个类型。
        "local_variable_declaration" | "field_declaration" => {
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
        .find(|child| matches!(child.kind(), "identifier" | "field_identifier"))
        .map(|child| text_of(child, source))
}

/// 类型文本归一:`Map<String, List<Foo>>[]` → `Map`(去掉泛型/数组/通配)。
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
