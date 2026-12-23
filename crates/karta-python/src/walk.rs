//! Python 语法树遍历:产出节点、确定的边与待解析引用。
//!
//! 本文件包含:
//! - [`extract`] —单文件入口(收集条目 → 扫描函数体);
//! - [`Walker`] —遍历状态:待扫描函数体、当前作用域、类内标记与导入别名;
//! - 条目处理:`class` / `def` / 装饰器包装 / 导入;
//! - 字段处理:类体注解与 `__init__` 里 `self.x: T` 的 `has_field`;
//! - 调用处理:同文件能唯一定位就落 `EXTRACTED` 边,否则记
//!   [`karta_index::UnresolvedRef`]。
//!
//! 图谱纪律(稳定 ID、作用域消歧、限定路径防误连、内建过滤、统一产出)全部交给
//! [`karta_index::FragmentBuilder`];本文件只负责 Python 自己的语法判断与导入路径
//! 策略,不依赖任何跨语言 spec。
//!
//! 纪律:
//! - **不做跨文件猜测**:函数体里解析不到的目标只留名字,交给 `karta_index::link`;
//! - **receiver 类型未知的方法调用直接丢**:`store.save()` 里的 `store` 只是个名字,
//!   名字对上不等于同一个实体;
//! - **函数体不下钻**:函数体内联的 `def` / `class` 不是本文件的条目,它们内部的
//!   调用也不算外层函数的调用;
//! - 类体内的函数是 `method`,模块级函数是 `function`。
//!
//! 局部类型推导(L1–L3,单文件可判、歧义不猜):
//! - **L1**:`self.method()` / `cls.method()` 只绑当前类的方法,本类没有时按**直接基类**
//!   收窄(`class Store(Base)` → `Base::save`),不退化成「同文件唯一同名」;
//!   `self.attr.method()` 用类体注解 `attr: T`、`self.attr: T` 与方法体里的
//!   `self.attr = Ctor()` 推出来的属性类型;
//! - **L2**:参数与局部变量的注解(`x: UserService`、`Optional[T]` → `T`);
//!   `Union[A, B]` / `A | B` 属于多义,不取任何一个;
//! - **L3**:局部构造赋值 `svc = UserService()`(也认 `pkg.UserService()`)按类名大写
//!   约定推类型;同一个名字被赋成两种类型就退回「未知」,只留名字不落边。
//!
//! 导入事实:`import a.b as m` / `import a.b` / `from . import util` 记下
//! 「调用处限定名 → 模块短名」,`m.helper()` 才能被链接阶段按模块名收窄;
//! `__init__.py` 里的重导出仍按文件级 `imports` 边记录(传播由链接阶段做)。
//!
//! 与拆分前 `karta-langs` 的 Python 行为逐条一致,包括两处历史口径(本次拆分
//! 不改产出语义,故保留并在此写明):
//! - 基类列表(`class Child(Base)`)不产生 `inherits` 边:旧通用引擎按节点**种类**
//!   `superclasses` 匹配,而 tree-sitter-python 里基类节点的种类是 `argument_list`;
//! - `from a.b import C` 会先按模块 `a.b`、再按叶子 `a.b.C` 各展开一批候选文件
//!   (旧引擎对叶子的读取天然重复一次,重复边由索引的边去重吸收)。

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use karta_index::{FileFragment, FragmentBuilder, LocalBindings, QualifierPolicy, make_symbol_id};
use karta_model::{NodeId, NodeKind, Relation};
use karta_treesitter::{
    Tree, TsNode, compact_text, compact_type_text, doc_summary, end_line_of, join_summary, line_of,
    named_children, signature_of, text_of, text_opt,
};

use crate::builtins::is_builtin;
use crate::paths::dotted_candidates;

/// Python 的限定路径策略(`self` / `cls` 段过滤,限定段至少保留 1 个)。
const POLICY: QualifierPolicy = QualifierPolicy::Standard;

/// 节点上的语言标签(与 `karta_model::Language::Python` 的展示名一致)。
const LANGUAGE: &str = "python";

/// 单行签名口径:折叠空白后按 160 个字符截断(超出补 `...`)。
const SIGNATURE_LIMIT: Option<usize> = Some(160);

/// 单文件抽取入口。
pub(crate) fn extract(file: &str, source: &str, tree: &Tree) -> FileFragment {
    let mut walker = Walker::new(file, source);
    // 没有独立的预扫描:Python 唯一的类型声明(`class`)本身就是作用域容器,
    // 旧引擎的预扫描对它什么也不登记(先引用后定义的类名不参与同文件消歧)。
    walker.walk_container(tree.root_node(), &format!("file:{file}"));
    walker.scan_bodies();
    walker.finish()
}

/// 待扫描的函数体:条目处理完、符号表齐了再解析调用。
struct Body<'tree> {
    /// 函数节点(取参数与局部绑定,过滤局部名字)。
    node: TsNode<'tree>,
    /// 所属函数/方法的节点 ID。
    owner: NodeId,
    /// 函数所在作用域(类名链)。
    scope: Vec<String>,
    /// 所属类的属性类型(`self.x` → 类型);模块级函数为空。
    attrs: Bindings,
    /// 所属类的基类短名(本文件里能解析到的 `self.m()` 继承候选);模块级函数为空。
    bases: Vec<String>,
}

/// 遍历状态。
struct Walker<'a, 'tree> {
    /// 源文本。
    source: &'a str,
    /// 图谱纪律层(节点/边/引用/符号表)。
    builder: FragmentBuilder<'a>,
    /// 待扫描函数体。
    bodies: Vec<Body<'tree>>,
    /// 是否处在类体里(决定 `def` 落在 `method` 还是 `function`)。
    in_class: bool,
    /// 类属性类型栈:内层类优先,`self.x` 的接收者类型由此而来。
    class_attrs: Vec<Bindings>,
    /// 类基类栈(与 [`Self::class_attrs`] 同步):`self.m()` 在本类找不到时按基类收窄。
    class_bases: Vec<Vec<String>>,
    /// 导入事实:调用处的限定名(别名或点分模块路径)→ 模块短名。
    module_aliases: HashMap<String, String>,
}

impl<'a, 'tree> Walker<'a, 'tree> {
    fn new(file: &'a str, source: &'a str) -> Self {
        Self {
            source,
            builder: FragmentBuilder::new(file, LANGUAGE),
            bodies: Vec::new(),
            in_class: false,
            class_attrs: Vec::new(),
            class_bases: Vec::new(),
            module_aliases: HashMap::new(),
        }
    }

    /// 收尾:交出分片。
    fn finish(self) -> FileFragment {
        self.builder.finish()
    }

    // ---- 条目 ---------------------------------------------------------------

    fn walk_container(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        for child in named_children(node) {
            self.walk_item(child, parent);
        }
    }

    fn walk_item(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        match node.kind() {
            // 装饰器包装:只对里面的定义感兴趣(`@decorator` 本身不是条目)。
            "decorated_definition" => {
                let inner = node.child_by_field_name("definition").or_else(|| {
                    named_children(node)
                        .into_iter()
                        .find(|child| is_item_kind(child.kind()))
                });
                if let Some(inner) = inner {
                    self.walk_item(inner, parent);
                }
            }
            "class_definition" => self.visit_class(node, parent),
            "function_definition" => self.visit_function(node, parent),
            "import_statement" | "import_from_statement" => {
                self.visit_import(node);
                // 导入语句下的名字不是条目,继续下钻只为与旧引擎同序兜底。
                self.walk_container(node, parent);
            }
            // 其余节点(块、`if`、表达式语句……)继续往下找条目。
            _ => self.walk_container(node, parent),
        }
    }

    fn visit_class(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        let Some(name) = self.name_of(node) else {
            return;
        };
        let id = make_symbol_id(self.builder.file(), self.builder.scope(), &name);
        let line = line_of(node);
        let signature = python_class_summary(node, self.source);
        self.builder.push_symbol(
            id.clone(),
            &name,
            NodeKind::Struct,
            line,
            end_line_of(node),
            signature,
        );
        self.builder
            .push_edge(parent.clone(), id.clone(), Relation::Contains, line);
        self.note_type(&name, &id);
        // 基类列表(`bases`)不发射 `inherits`:拆分前的通用引擎按节点种类
        // `superclasses` 匹配,tree-sitter-python 里基类节点是 `argument_list`,
        // 从来没匹配上。本次拆分不改产出语义,详见模块文档。
        self.record_class_fields(&id, node);

        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let attrs = class_attribute_types(node, self.source);
        let bases = class_bases(node, self.source);
        let scope_len = self.builder.scope_len();
        let was_in_class = self.in_class;
        self.builder.push_scope(name);
        self.in_class = true;
        self.class_attrs.push(attrs);
        self.class_bases.push(bases);
        self.walk_container(body, &id);
        self.class_bases.pop();
        self.class_attrs.pop();
        self.builder.truncate_scope(scope_len);
        self.in_class = was_in_class;
    }

    fn visit_function(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        let Some(name) = self.name_of(node) else {
            return;
        };
        let kind = if self.in_class {
            NodeKind::Method
        } else {
            NodeKind::Function
        };
        let scope = self.builder.scope().to_vec();
        let id = make_symbol_id(self.builder.file(), &scope, &name);
        let line = line_of(node);
        let signature = signature_of(node, None, self.source, SIGNATURE_LIMIT);
        let (doc, deprecated) = self.python_function_metadata(node);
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
        self.note_type(&name, &id);

        // 参数类型与返回类型上的引用(`x: User`、`-> User`)。
        if let Some(parameters) = node.child_by_field_name("parameters") {
            for parameter in named_children(parameters) {
                if let Some(ty) = parameter.child_by_field_name("type") {
                    self.add_type_refs(&id, ty);
                }
            }
        }
        if let Some(return_type) = node.child_by_field_name("return_type") {
            self.add_type_refs(&id, return_type);
        }
        if node.child_by_field_name("body").is_some() {
            // 类属性类型跟着方法走:`self.x` 的接收者类型只在本类里成立。
            let attrs = if self.in_class {
                self.class_attrs.last().cloned().unwrap_or_default()
            } else {
                Bindings::default()
            };
            let bases = if self.in_class {
                self.class_bases.last().cloned().unwrap_or_default()
            } else {
                Vec::new()
            };
            self.bodies.push(Body {
                node,
                owner: id,
                scope,
                attrs,
                bases,
            });
        }
    }

    // ---- 函数文档与废弃标记 ---------------------------------------------------

    /// 读取 Python 函数的 docstring 首句与显式废弃标记。
    ///
    /// - 文档:函数体首个语句若是字符串字面量,取规范化首句;
    /// - 废弃:`@deprecated` / `@warnings.deprecated` / `@typing_extensions.deprecated`
    ///   装饰器,或 docstring 首段 `Deprecated:` 标记。
    fn python_function_metadata(&self, node: TsNode<'tree>) -> (Option<String>, bool) {
        let mut deprecated = false;
        if let Some(parent) = node.parent()
            && parent.kind() == "decorated_definition"
        {
            for decorator in named_children(parent) {
                if decorator.kind() == "decorator"
                    && python_deprecation_decorator(&text_of(decorator, self.source))
                {
                    deprecated = true;
                }
            }
        }
        let Some(raw) = python_docstring(node, self.source) else {
            return (None, deprecated);
        };
        if raw
            .lines()
            .any(|line| line.trim_start().starts_with("Deprecated:"))
        {
            deprecated = true;
        }
        (doc_summary(&raw), deprecated)
    }

    // ---- 字段 ---------------------------------------------------------------

    /// 类体上的注解字段与 `__init__` 里的 `self.x: T` 都是组合关系。
    ///
    /// 只从这两个位置取,不把普通参数或局部变量混进 `has_field`。
    fn record_class_fields(&mut self, owner: &NodeId, node: TsNode<'tree>) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        for statement in named_children(body) {
            match statement.kind() {
                // `items: list[Item]`:类体里的裸注解(左侧必须是裸名字)。
                "expression_statement" => {
                    for assignment in named_children(statement) {
                        if assignment.kind() == "assignment"
                            && assignment
                                .child_by_field_name("left")
                                .is_some_and(|left| left.kind() == "identifier")
                            && let Some(ty) = assignment.child_by_field_name("type")
                        {
                            self.add_type_refs_with_relation(owner, ty, Relation::HasField);
                        }
                    }
                }
                // `def __init__(...): self.owner: User = user`
                "function_definition" => {
                    let is_init = statement
                        .child_by_field_name("name")
                        .is_some_and(|name| text_of(name, self.source) == "__init__");
                    if is_init && let Some(init_body) = statement.child_by_field_name("body") {
                        self.record_init_fields(owner, init_body);
                    }
                }
                _ => {}
            }
        }
    }

    fn record_init_fields(&mut self, owner: &NodeId, node: TsNode<'tree>) {
        for child in named_children(node) {
            // 嵌套函数/类里的 `self.x` 不属于本类的构造字段。
            if matches!(child.kind(), "function_definition" | "class_definition") {
                continue;
            }
            if child.kind() == "assignment"
                && child.child_by_field_name("left").is_some_and(|left| {
                    left.kind() == "attribute"
                        && left
                            .child_by_field_name("object")
                            .is_some_and(|object| text_of(object, self.source) == "self")
                })
                && let Some(ty) = child.child_by_field_name("type")
            {
                self.add_type_refs_with_relation(owner, ty, Relation::HasField);
            }
            self.record_init_fields(owner, child);
        }
    }

    // ---- 导入 ---------------------------------------------------------------

    fn visit_import(&mut self, node: TsNode<'tree>) {
        let line = line_of(node);
        for target in self.dotted_targets(node) {
            self.builder.push_file_import(&target, line);
        }
        self.note_module_aliases(node);
    }

    /// 记下「调用处限定名 → 模块短名」。
    ///
    /// - `import a.b` → `a`→`a`、`a.b`→`b`(`a.b.helper()` 的 receiver 是 `a.b`);
    /// - `import a.b as m` → `m` → `b`;
    /// - `from . import util` / `from pkg import util [as u]` → `util`/`u` → `util`
    ///   (只对小写叶子登记:大写是类,不是模块);
    /// - `from pkg.util import *` 不登记(名字集合未知,不猜)。
    fn note_module_aliases(&mut self, node: TsNode<'tree>) {
        match node.kind() {
            "import_statement" => {
                let specs: Vec<String> = named_children(node)
                    .into_iter()
                    .map(|child| text_of(child, self.source))
                    .collect();
                for spec in specs {
                    let (module, alias) = split_alias(&spec);
                    self.note_module_path(&module, alias);
                }
            }
            "import_from_statement" => {
                let module_node = node.child_by_field_name("module_name");
                let mut leaves: Vec<String> = Vec::new();
                for child in named_children(node) {
                    if Some(child) == module_node {
                        continue;
                    }
                    if matches!(
                        child.kind(),
                        "dotted_name" | "aliased_import" | "identifier"
                    ) {
                        leaves.push(text_of(child, self.source));
                    }
                }
                for leaf in leaves {
                    let (name, alias) = split_alias(&leaf);
                    let Some(short) = name.rsplit('.').next().filter(|short| !short.is_empty())
                    else {
                        continue;
                    };
                    // 小写叶子按模块登记;大写是类/常量,方法调用交给类型限定路径。
                    if !short.chars().next().is_some_and(char::is_lowercase) {
                        continue;
                    }
                    let key = alias.unwrap_or_else(|| short.to_string());
                    self.module_aliases.insert(key, short.to_string());
                }
            }
            _ => {}
        }
    }

    /// 点分模块路径 → 逐段登记(`a`→`a`、`a.b`→`b`);显式别名只登记整条路径。
    fn note_module_path(&mut self, module: &str, alias: Option<String>) {
        let segments: Vec<&str> = module
            .split('.')
            .map(str::trim)
            .filter(|segment| !segment.is_empty())
            .collect();
        let Some(last) = segments.last() else {
            return;
        };
        if let Some(alias) = alias {
            self.module_aliases.insert(alias, (*last).to_string());
            return;
        }
        for end in 1..=segments.len() {
            self.module_aliases
                .insert(segments[..end].join("."), segments[end - 1].to_string());
        }
    }

    /// `import a.b` / `import a.b as c` / `from a.b import C` / `from . import x`。
    fn dotted_targets(&self, node: TsNode<'tree>) -> Vec<String> {
        let file = self.builder.file();
        let mut targets: Vec<String> = Vec::new();
        match node.kind() {
            "import_statement" => {
                for child in named_children(node) {
                    let text = text_of(child, self.source);
                    let module = text.split(" as ").next().unwrap_or(text.as_str());
                    targets.extend(dotted_candidates(file, module, 0));
                }
            }
            "import_from_statement" => {
                let (module, dots) = match node.child_by_field_name("module_name") {
                    Some(module_node) if module_node.kind() == "relative_import" => {
                        let text = text_of(module_node, self.source);
                        let dots = text.chars().take_while(|ch| *ch == '.').count();
                        (text.trim_start_matches('.').to_string(), dots)
                    }
                    Some(module_node) => (text_of(module_node, self.source), 0),
                    None => (String::new(), 1),
                };
                targets.extend(dotted_candidates(file, &module, dots));

                // 被导入的叶子:`name` 字段(0.25 语法里可重复,取第一个),
                // 再逐个展开它自己的子节点。`names` 字段与 `import_list` 节点在
                // 当前语法里都不存在,读取顺序保持与旧引擎一致,便于日后核对。
                let mut leaves: Vec<String> = Vec::new();
                for field in ["name", "names"] {
                    if let Some(names) = node.child_by_field_name(field) {
                        leaves.push(text_of(names, self.source));
                        for name in named_children(names) {
                            leaves.push(text_of(name, self.source));
                        }
                    }
                }
                for child in named_children(node) {
                    if child.kind() == "import_list" {
                        for name in named_children(child) {
                            leaves.push(text_of(name, self.source));
                        }
                    }
                }
                for leaf in leaves {
                    let leaf = leaf
                        .split(" as ")
                        .next()
                        .unwrap_or(leaf.as_str())
                        .trim()
                        .to_string();
                    if leaf.is_empty() || leaf == "*" {
                        continue;
                    }
                    let combined = if module.is_empty() {
                        leaf
                    } else {
                        format!("{module}.{leaf}")
                    };
                    targets.extend(dotted_candidates(file, &combined, dots));
                }
            }
            _ => {}
        }
        targets
    }

    // ---- 函数体里的调用 -----------------------------------------------------

    fn scan_bodies(&mut self) {
        let bodies = std::mem::take(&mut self.bodies);
        for body in bodies {
            let bindings = collect_bindings(body.node, self.source);
            let locals = bindings.to_locals(&body.attrs);
            self.scan_calls(body.node, &body.owner, &body.scope, &body.bases, &locals);
        }
    }

    fn scan_calls(
        &mut self,
        node: TsNode<'tree>,
        owner: &NodeId,
        scope: &[String],
        bases: &[String],
        locals: &LocalBindings,
    ) {
        for child in named_children(node) {
            if is_item_kind(child.kind()) {
                continue;
            }
            if child.kind() == "call" {
                self.record_call(child, owner, scope, bases, locals);
            }
            self.scan_calls(child, owner, scope, bases, locals);
        }
    }

    fn record_call(
        &mut self,
        call: TsNode<'tree>,
        owner: &NodeId,
        scope: &[String],
        bases: &[String],
        locals: &LocalBindings,
    ) {
        let Some(function) = call.child_by_field_name("function") else {
            return;
        };
        // 行号指向**被调用的名字**,不是整条链的起点。
        let (name, receiver, line) = match function.kind() {
            "identifier" => (
                text_of(function, self.source),
                Receiver::Free,
                line_of(function),
            ),
            "attribute" => {
                let Some(attribute) = function.child_by_field_name("attribute") else {
                    return;
                };
                let receiver = function
                    .child_by_field_name("object")
                    .map_or(Receiver::Unknown, |object| {
                        self.classify_receiver(object, locals)
                    });
                (
                    text_of(attribute, self.source),
                    receiver,
                    line_of(attribute),
                )
            }
            _ => return,
        };
        match receiver {
            Receiver::SelfScope => self.emit_self_call(owner, scope, bases, locals, &name, line),
            receiver => self.emit_call(owner, scope, locals, &name, receiver, line),
        }
    }

    /// `self.m()` / `cls.m()`:只绑**当前类**的方法;本类没有时按本文件里的直接基类收窄。
    ///
    /// 为什么不用 [`karta_index::FragmentBuilder::emit_call`] 的空限定路径:它最后会退到
    /// 「本文件唯一同名」,把 `self.save()` 连到另一个类的 `save`(甚至模块级自由函数)。
    /// L1 的语义是「self 就是当前实例」,候选只有当前类与它的基类。
    fn emit_self_call(
        &mut self,
        owner: &NodeId,
        scope: &[String],
        bases: &[String],
        locals: &LocalBindings,
        name: &str,
        line: u32,
    ) {
        let name = name.trim();
        if name.is_empty() || locals.contains(name) {
            return;
        }
        let mut candidates: Vec<Vec<String>> = Vec::new();
        if !scope.is_empty() {
            candidates.push(scope.to_vec());
        }
        // 直接基类只认本文件模块级的定义:跨文件基类由链接阶段按类型限定路径处理。
        for base in bases {
            candidates.push(vec![base.clone()]);
        }
        for candidate_scope in candidates {
            let id = make_symbol_id(self.builder.file(), &candidate_scope, name);
            if self.builder.contains_node(&id) {
                self.builder
                    .push_edge(owner.clone(), id, Relation::Calls, line);
                return;
            }
        }
        // 本类与已知基类都没有这个方法:留裸名字(动态属性/跨文件基类交给链接阶段)。
        self.builder
            .push_unresolved(owner, Relation::Calls, name, "", line);
    }

    /// receiver 能确定到什么程度:`self`/`cls` → 当前类作用域;已知静态类型的变量或
    /// 类属性 → 该类型;导入的模块名 → 模块短名;其余(局部变量、调用结果、外部包)
    /// 一律未知。
    fn classify_receiver(&self, receiver: TsNode<'tree>, locals: &LocalBindings) -> Receiver {
        let text = text_of(receiver, self.source);
        if text == "self" || text == "cls" {
            return Receiver::SelfScope;
        }
        if let Some(ty) = locals.type_of(&text) {
            return Receiver::Qualified(ty.to_string());
        }
        // 局部变量/参数会遮蔽同名模块:遮蔽时不能退回模块名。
        if locals.contains(&text) {
            return Receiver::Unknown;
        }
        if let Some(module) = self.module_aliases.get(&text) {
            return Receiver::Qualified(module.clone());
        }
        Receiver::Unknown
    }

    fn emit_call(
        &mut self,
        owner: &NodeId,
        scope: &[String],
        locals: &LocalBindings,
        name: &str,
        receiver: Receiver,
        line: u32,
    ) {
        if name.is_empty() {
            return;
        }
        // receiver 已知类型时走限定路径,不做局部名过滤(名字本来就不是局部变量);
        // 自由调用与 `self.` 调用才需要用局部绑定挡住同名的全局函数。
        let (qualifier, check_locals) = match receiver {
            Receiver::Unknown => return,
            Receiver::Free | Receiver::SelfScope => (String::new(), true),
            Receiver::Qualified(qualifier) => (qualifier, false),
        };
        self.builder.emit_call(
            owner,
            scope,
            locals,
            check_locals,
            name,
            &qualifier,
            line,
            POLICY,
        );
    }

    // ---- 类型引用 -----------------------------------------------------------

    /// 普通类型位置上的引用(参数/返回/字段):唯一命中落边,否则交给链接阶段。
    fn add_type_refs(&mut self, owner: &NodeId, node: TsNode<'tree>) {
        self.add_type_refs_with_relation(owner, node, Relation::References);
    }

    /// 递归解包注解容器(`list[Item]`、`A | B`)后发射指定关系。
    fn add_type_refs_with_relation(
        &mut self,
        owner: &NodeId,
        node: TsNode<'tree>,
        relation: Relation,
    ) {
        match node.kind() {
            "identifier" => {
                if let Some((qualifier, name)) = self.name_parts(node) {
                    self.push_type_relation(owner, &name, &qualifier, relation, line_of(node));
                }
            }
            // 字符串注解(`x: "User"`)与字面量不算类型引用。
            "string" | "comment" | "number" => {}
            _ => {
                // 只递归类型位置:字段/变量的 `name` 子节点是名字不是类型。
                let name_child = node.child_by_field_name("name");
                for child in named_children(node) {
                    if Some(child) == name_child {
                        continue;
                    }
                    self.add_type_refs_with_relation(owner, child, relation);
                }
            }
        }
    }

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

    // ---- 小工具 -------------------------------------------------------------

    fn name_of(&self, node: TsNode<'tree>) -> Option<String> {
        node.child_by_field_name("name")
            .and_then(|name| text_opt(name, self.source))
    }

    /// 类型文本的限定部分与名字(`a.B` → 限定 `a`、名字 `B`)。
    fn name_parts(&self, node: TsNode<'tree>) -> Option<(String, String)> {
        let text = text_opt(node, self.source)?;
        let text = text.trim();
        let split = text
            .rsplit_once("::")
            .or_else(|| text.rsplit_once('.'))
            .or_else(|| text.rsplit_once("->"));
        Some(match split {
            Some((qualifier, name)) => (qualifier.to_string(), name.to_string()),
            None => (String::new(), text.to_string()),
        })
    }

    /// 把条目名登记进本文件符号表(内建过滤要用「本文件是否声明了同名类型」)。
    ///
    /// 注意登记时机是**遍历到条目时**,不是提前预扫描:先引用后定义的类名
    /// 不参与同文件消歧,这一点与拆分前完全一致。
    fn note_type(&mut self, name: &str, id: &NodeId) {
        self.builder.prescan_type(name, id);
    }
}

/// Python class → 类体直接级属性摘要:`x: T` → `x: T`,`x = ...` → `x`;无属性 → `None`。
///
/// 只看类体直接语句里的裸标识符赋值;方法、文档字符串、嵌套类与 `self.x` 都不算。
fn python_class_summary(node: TsNode<'_>, source: &str) -> Option<String> {
    let body = node.child_by_field_name("body")?;
    let mut items = Vec::new();
    for statement in named_children(body) {
        if statement.kind() != "expression_statement" {
            continue;
        }
        for child in named_children(statement) {
            if child.kind() != "assignment" {
                continue;
            }
            let Some(left) = child.child_by_field_name("left") else {
                continue;
            };
            if left.kind() != "identifier" {
                continue;
            }
            let Some(name) = compact_text(&text_of(left, source)) else {
                continue;
            };
            let item = match child.child_by_field_name("type") {
                Some(ty) => match compact_type_text(&text_of(ty, source)) {
                    Some(ty) => format!("{name}: {ty}"),
                    None => continue,
                },
                None => name,
            };
            items.push(item);
        }
    }
    join_summary(&items)
}

/// 类定义里的直接基类短名(`class Store(Base, mixins.Mixin)` → `["Base", "Mixin"]`)。
///
/// 单文件只可能解析到模块级的类节点:点分基类取最后一段,泛型基类去掉 `[...]`,
/// 关键字实参(`metaclass=Meta`)与内建 `object` 直接跳过。
fn class_bases(node: TsNode<'_>, source: &str) -> Vec<String> {
    let Some(superclasses) = node.child_by_field_name("superclasses") else {
        return Vec::new();
    };
    let mut bases: Vec<String> = Vec::new();
    for base in named_children(superclasses) {
        if base.kind() == "keyword_argument" {
            continue;
        }
        let text = text_of(base, source);
        let text = text.split(['[', '(']).next().unwrap_or(&text);
        let Some(name) = text.trim().rsplit('.').next() else {
            continue;
        };
        let name = name.trim();
        if name.is_empty()
            || name == "object"
            || !name
                .chars()
                .next()
                .is_some_and(|ch| ch.is_alphabetic() || ch == '_')
        {
            continue;
        }
        if !bases.iter().any(|existing| existing == name) {
            bases.push(name.to_string());
        }
    }
    bases
}

/// 是否是条目节点(扫描函数体时跳过,避免把嵌套定义算进调用方)。
fn is_item_kind(kind: &str) -> bool {
    matches!(kind, "function_definition" | "class_definition")
}

/// `obj.method()` 里 receiver 能确定到什么程度。
enum Receiver {
    /// 自由调用(`foo()`、`pkg.func()`)。
    Free,
    /// `self.` 开头的调用:在本作用域里找。
    SelfScope,
    /// receiver 的静态类型已知:用限定路径收窄。
    Qualified(String),
    /// receiver 类型未知:丢掉。
    Unknown,
}

/// 函数体内的名字 → 静态类型(只保留无歧义的类型)。
///
/// 合并规则按源码顺序推进:
/// - 同一个名字出现两种**不同的**已知类型(`x = A()` 之后又 `x = B()`)→ 多义(`None`),
///   宁可丢边也不猜;
/// - 先赋未知值再赋构造出来的类型(`x = f()` → `x = A()`)→ 用最新的已知类型;
/// - `x = None` 这类空值只登记名字,不抹掉已知类型。
#[derive(Debug, Default, Clone)]
struct Bindings {
    types: HashMap<String, Option<String>>,
}

impl Bindings {
    /// 登记一个名字与可选类型(本次赋值是类型事实)。
    fn note(&mut self, name: &str, ty: Option<String>) {
        self.merge(name, ty, true);
    }

    /// 只登记名字:`x = None` 不改变已知类型。
    fn note_name(&mut self, name: &str) {
        self.merge(name, None, false);
    }

    fn merge(&mut self, name: &str, ty: Option<String>, authoritative: bool) {
        let name = normalize_name(name);
        if name.is_empty() {
            return;
        }
        match self.types.entry(name) {
            Entry::Vacant(entry) => {
                entry.insert(ty);
            }
            Entry::Occupied(mut entry) => {
                if !authoritative {
                    return;
                }
                let next = match (entry.get().clone(), ty) {
                    (Some(current), Some(next)) if current != next => None,
                    (_, next) => next,
                };
                entry.insert(next);
            }
        }
    }

    /// 合并成 [`LocalBindings`]:类属性(`self.x`)与局部名字一起进表。
    fn to_locals(&self, attrs: &Bindings) -> LocalBindings {
        let mut locals = LocalBindings::new();
        for (name, ty) in &self.types {
            locals.note(name, ty.clone());
        }
        for (name, ty) in &attrs.types {
            locals.note(name, ty.clone());
        }
        locals
    }
}

/// 收集一个函数的参数与局部变量类型事实(L2 + L3)。
fn collect_bindings(function: TsNode<'_>, source: &str) -> Bindings {
    let mut bindings = Bindings::default();
    if let Some(parameters) = function.child_by_field_name("parameters") {
        collect_parameter_bindings(parameters, source, &mut bindings);
    }
    if let Some(body) = function.child_by_field_name("body") {
        collect_local_bindings(body, source, &mut bindings);
    }
    bindings
}

/// 参数:`x: T` 取注解;裸参数只登记名字。
fn collect_parameter_bindings(node: TsNode<'_>, source: &str, out: &mut Bindings) {
    for parameter in named_children(node) {
        match parameter.kind() {
            "typed_parameter" | "typed_default_parameter" => {
                let ty = parameter
                    .child_by_field_name("type")
                    .and_then(|ty| annotation_type(&text_of(ty, source)));
                if let Some(name) = declaration_name(parameter, source) {
                    out.note(&name, ty);
                }
            }
            "default_parameter" => {
                if let Some(name) = parameter.child_by_field_name("name") {
                    out.note(&text_of(name, source), None);
                }
            }
            "identifier" => out.note(&text_of(parameter, source), None),
            _ => {}
        }
    }
}

/// 局部变量:`x: T = ...` 取注解,`x = UserService()` 取构造类型(L3)。
///
/// 嵌套函数/类里的名字不属于当前函数体:它们的形参与局部变量有自己的作用域。
fn collect_local_bindings(node: TsNode<'_>, source: &str, out: &mut Bindings) {
    for child in named_children(node) {
        if matches!(child.kind(), "function_definition" | "class_definition") {
            continue;
        }
        if child.kind() == "assignment" {
            let ty = child
                .child_by_field_name("type")
                .and_then(|ty| annotation_type(&text_of(ty, source)))
                .or_else(|| {
                    child
                        .child_by_field_name("right")
                        .and_then(|right| constructed_type(right, source))
                });
            if let Some(name) = declaration_name(child, source) {
                // `x = None` 只是占位:别把已知类型抹掉。
                match child.child_by_field_name("right") {
                    Some(right) if right.kind() == "none" => out.note_name(&name),
                    _ => out.note(&name, ty),
                }
            }
        }
        collect_local_bindings(child, source, out);
    }
}

/// 类属性 → 静态类型(`self.x`,含类体注解、类体构造赋值与方法体里的赋值)。
///
/// 只从三类可判位置取:类体 `x: T`、类体 `x = Ctor()`、方法体 `self.x: T` /
/// `self.x = Ctor()`;其它写法(参数传给某个函数、返回值)不猜。
fn class_attribute_types(node: TsNode<'_>, source: &str) -> Bindings {
    let mut attrs = Bindings::default();
    let Some(body) = node.child_by_field_name("body") else {
        return attrs;
    };
    for statement in named_children(body) {
        match statement.kind() {
            "expression_statement" => {
                for assignment in named_children(statement) {
                    if assignment.kind() != "assignment" {
                        continue;
                    }
                    let name = assignment
                        .child_by_field_name("left")
                        .filter(|left| left.kind() == "identifier")
                        .map(|left| format!("self.{}", text_of(left, source)));
                    note_attribute(&mut attrs, assignment, name, source);
                }
            }
            // 方法体里的 `self.x: T` / `self.x = Ctor()`:同名不同类型由合并规则判多义。
            "function_definition" => {
                if let Some(method_body) = statement.child_by_field_name("body") {
                    collect_self_assignments(method_body, source, &mut attrs);
                }
            }
            _ => {}
        }
    }
    attrs
}

/// `self.x: T` / `self.x = Ctor()`(递归,跳过嵌套函数与类)。
fn collect_self_assignments(node: TsNode<'_>, source: &str, out: &mut Bindings) {
    for child in named_children(node) {
        if matches!(child.kind(), "function_definition" | "class_definition") {
            continue;
        }
        if child.kind() == "assignment" {
            let name = child
                .child_by_field_name("left")
                .filter(|left| left.kind() == "attribute")
                .and_then(|left| {
                    let object = left.child_by_field_name("object")?;
                    if text_of(object, source) != "self" {
                        return None;
                    }
                    let attribute = left.child_by_field_name("attribute")?;
                    Some(format!("self.{}", text_of(attribute, source)))
                });
            note_attribute(out, child, name, source);
        }
        collect_self_assignments(child, source, out);
    }
}

/// 把一个赋值语句的类型写进属性表;合并规则与局部变量一致(多义不猜)。
fn note_attribute(
    attrs: &mut Bindings,
    assignment: TsNode<'_>,
    name: Option<String>,
    source: &str,
) {
    let Some(name) = name else {
        return;
    };
    let ty = assignment
        .child_by_field_name("type")
        .and_then(|ty| annotation_type(&text_of(ty, source)))
        .or_else(|| {
            assignment
                .child_by_field_name("right")
                .and_then(|right| constructed_type(right, source))
        });
    match assignment.child_by_field_name("right") {
        Some(right) if right.kind() == "none" => attrs.note_name(&name),
        _ => attrs.note(&name, ty),
    }
}

/// 注解文本 → 类型短名;多义与匿名容器不猜。
///
/// - `Optional[T]` / `Annotated[T, ...]` 取内层 `T`;
/// - `Union[A, B]` / `A | B` 是多义,返回 `None`;
/// - 其余容器(`list[Item]`、`dict[K, V]`)取外层名,供 `items.append(...)` 这类
///   接收者类型使用(内置容器名不会连到站内类);
/// - 只有**首字母大写**的名字才当类型:Python 的模块/函数是小写,不该拿来收窄。
fn annotation_type(text: &str) -> Option<String> {
    let text = text.trim().trim_matches(['"', '\'']).trim();
    if text.is_empty() || text.contains('|') {
        return None;
    }
    if let Some((outer, inner)) = text.split_once('[') {
        let outer = outer
            .trim()
            .rsplit('.')
            .next()
            .unwrap_or(outer)
            .trim()
            .to_string();
        let inner = inner.trim().trim_end_matches(']');
        return match outer.as_str() {
            "Optional" => annotation_type(inner),
            "Annotated" => annotation_type(inner.split(',').next().unwrap_or(inner)),
            "Union" => None,
            _ => short_type_name(&outer),
        };
    }
    short_type_name(text)
}

/// 类型文本的最后一段;只保留首字母大写的名字(类约)。
fn short_type_name(text: &str) -> Option<String> {
    let name = text.trim().rsplit('.').next().unwrap_or(text).trim();
    name.chars()
        .next()
        .filter(|ch| ch.is_uppercase())
        .map(|_| name.to_string())
}

/// 构造赋值右值 → 类型:`UserService()` / `pkg.UserService()`;其余表达式不猜。
///
/// 只认首字母大写的被调名:Python 的类是类名大写,`build_service()` 这种函数返回
/// 什么类型语法树上看不出来。
fn constructed_type(node: TsNode<'_>, source: &str) -> Option<String> {
    if node.kind() != "call" {
        return None;
    }
    let function = node.child_by_field_name("function")?;
    let name = match function.kind() {
        "identifier" => text_of(function, source),
        "attribute" => text_of(function.child_by_field_name("attribute")?, source),
        _ => return None,
    };
    short_type_name(&name)
}

/// 装饰器是否显式声明废弃(仅认标准/常用路径,不猜自定义名字)。
fn python_deprecation_decorator(text: &str) -> bool {
    let Some(body) = text.trim().strip_prefix('@') else {
        return false;
    };
    let end = body
        .find(|ch: char| !(ch.is_alphanumeric() || matches!(ch, '_' | '.')))
        .unwrap_or(body.len());
    matches!(
        body.get(..end),
        Some("deprecated" | "warnings.deprecated" | "typing_extensions.deprecated")
    )
}

/// 取函数体首条语句的 docstring 内容(去引号与 `r`/`u` 前缀)。
fn python_docstring(node: TsNode<'_>, source: &str) -> Option<String> {
    let body = node.child_by_field_name("body")?;
    for statement in named_children(body) {
        match statement.kind() {
            "comment" => continue,
            "expression_statement" => {
                let string = named_children(statement)
                    .into_iter()
                    .find(|child| child.kind() == "string")?;
                let raw = text_of(string, source);
                return python_string_content(&raw);
            }
            _ => return None,
        }
    }
    None
}

/// Python 字符串字面量 → 内容(支持三引号/单双引号与 `r`/`u`/`R`/`U` 前缀)。
fn python_string_content(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let body = trimmed.trim_start_matches(['r', 'R', 'u', 'U']);
    for quote in ["\"\"\"", "'''", "\"", "'"] {
        if let Some(rest) = body.strip_prefix(quote) {
            let inner = rest.strip_suffix(quote)?;
            return Some(inner.to_string());
        }
    }
    None
}

/// 声明里的名字:`name` 字段 → `declarator` 字段 → 第一个标识符。
fn declaration_name(node: TsNode<'_>, source: &str) -> Option<String> {
    if let Some(name) = node.child_by_field_name("name") {
        let text = normalize_name(&text_of(name, source));
        if !text.is_empty() {
            return Some(text);
        }
    }
    if let Some(declarator) = node.child_by_field_name("declarator") {
        return declaration_name(declarator, source);
    }
    named_children(node)
        .into_iter()
        .find(|child| child.kind() == "identifier")
        .map(|child| text_of(child, source))
}

/// 名字归一:去掉首尾空白;非字母/下划线开头的一律当噪声丢弃。
fn normalize_name(text: &str) -> String {
    let name = text.trim();
    if name.is_empty()
        || !name
            .chars()
            .next()
            .is_some_and(|ch| ch.is_alphabetic() || ch == '_')
    {
        return String::new();
    }
    name.to_string()
}

/// `import a.b as m` → (`a.b`, `Some(m)`);无别名时别名为 `None`。
fn split_alias(text: &str) -> (String, Option<String>) {
    let text = text.trim();
    match text.split_once(" as ") {
        Some((module, alias)) => (
            module.trim().to_string(),
            Some(alias.trim().to_string()).filter(|alias| !alias.is_empty()),
        ),
        None => (text.to_string(), None),
    }
}
