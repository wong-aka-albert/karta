//! Go 语法树遍历:产出节点、确定的边与待解析引用。
//!
//! 本文件包含:
//! - [`extract`] —单文件入口(预扫描类型 → 压入包作用域 → 收集条目 → 扫描函数体);
//! - [`Walker`] —遍历状态:待扫描函数体、文件级包名;
//! - 条目处理:`func`/方法(接收者即作用域)、`type X struct|interface`、`import`;
//! - 引用处理:字段与嵌入类型(`has_field`)、参数/返回值类型引用、`pkg.Func()` 与同包调用;
//! - 导入处理:每个 `import_spec` 按后缀展开成包目录候选。
//!
//! 图谱纪律(稳定 ID、作用域消歧、限定路径收窄、内建过滤、统一产出)全部交给
//! [`karta_index::FragmentBuilder`];本文件只负责 Go 自己的语法判断与导入路径策略。
//!
//! Go 的口径(与拆分前逐条一致):
//! - **包名是所有符号的作用域前缀**:`pkg/util/util.go::util::Cache`;
//! - **接收者只是作用域段**:`func (c *Cache) Bump()` 的节点 ID 是
//!   `pkg/util/util.go::util::Cache::Bump`,标签是 `Bump`(节点种类沿用 `Function`);
//! - **无边限定的调用默认带包名**:同包跨文件调用靠它收窄;
//! - **外部选择子不落本地边**:`fmt.Errorf(...)` 与 `w.Header().Set(...)` 的 receiver
//!   既不是本仓的包也不是已知类型,本地解析不到就只留待链接的名字;
//! - **只认静态可判的 receiver 类型**:`var app App` / 参数 / 接收者这类显式标注,
//!   以及 `app := &App{}` 这种**复合字面量**都算(`App{}` 的类型写在源码里);
//!   `app := NewApp()` 这类函数返回值不推 —— 返回类型不在语法树上,猜就会误连;
//! - **测试作用域**:`*_test.go` 里发出的边与引用整文件标 `EdgeScope::Test`,
//!   默认视图据此把测试依赖与生产依赖分开;
//! - **导入别名与主版本目录**:`u "example.com/mod/pkg/util"` 的调用处 `u.Helper()`
//!   还原成包名 `util`;`example.com/mod/v2` 这类主版本目录的包名取前一段,
//!   这样链接阶段按包名/作用域尾段收窄时才对得上。

use std::collections::HashMap;

use karta_index::{
    FileFragment, FragmentBuilder, LocalBindings, QualifierPolicy, make_symbol_id, strip_quotes,
};
use karta_model::{EdgeScope, NodeId, NodeKind, Relation};
use karta_treesitter::{
    Tree, TsNode, compact_text, compact_type_text, doc_summary, end_line_of, join_summary, line_of,
    named_children, signature_of, text_of, text_opt,
};

use crate::builtins::is_builtin_type;
use crate::paths::import_dirs;

/// 限定路径策略:`store.Save()` 至少保留 1 个限定段,不得退化成「包名 + Save」。
const POLICY: QualifierPolicy = QualifierPolicy::Standard;

/// 签名口径:折叠空白后截断到 160 字符并追加 `"..."`(六门非 Rust 语言的统一口径)。
const SIGNATURE_CHARS: Option<usize> = Some(160);

/// 单文件抽取入口。
pub(crate) fn extract(file: &str, source: &str, tree: &Tree) -> FileFragment {
    let mut walker = Walker::new(file, source);
    walker.prescan_types(tree.root_node());
    walker.push_package_scope(tree.root_node());
    walker.visit_container(tree.root_node(), &format!("file:{file}"));
    walker.scan_bodies();
    let mut fragment = walker.builder.finish();
    // `*_test.go` 整个文件都是测试代码:文件发出的边与待链接引用统一标测试作用域。
    if is_test_file(file) {
        mark_scope(&mut fragment, EdgeScope::Test);
    }
    fragment
}

/// 是否是 Go 的测试文件(`*_test.go`)。
pub(crate) fn is_test_file(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .is_some_and(|name| name.ends_with("_test.go"))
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

/// 待扫描的函数体:条目处理完、符号表齐了再解析调用。
struct Body<'tree> {
    /// 函数声明节点(取参数、接收者、`var` 绑定)。
    node: TsNode<'tree>,
    /// 所属函数/方法的节点 ID。
    owner: NodeId,
    /// 函数所在作用域(包名 + 接收者类型)。
    scope: Vec<String>,
}

/// 遍历状态。
struct Walker<'a, 'tree> {
    /// 工作区相对路径。
    file: &'a str,
    /// 源文本。
    source: &'a str,
    /// 图谱纪律层(节点/边/引用/符号表/作用域栈)。
    builder: FragmentBuilder<'a>,
    /// 待扫描函数体。
    bodies: Vec<Body<'tree>>,
    /// 文件级包名(`package x`);用作无限定调用的默认限定。
    package: Option<String>,
    /// 导入包名事实:调用处的限定名(别名,或路径末段)→ 包名。
    package_aliases: HashMap<String, String>,
}

impl<'a, 'tree> Walker<'a, 'tree> {
    fn new(file: &'a str, source: &'a str) -> Self {
        Self {
            file,
            source,
            builder: FragmentBuilder::new(file, "go"),
            bodies: Vec::new(),
            package: None,
            package_aliases: HashMap::new(),
        }
    }

    // ---- 阶段 1:预扫描类型声明 ------------------------------------------------

    /// 先扫一遍类型声明:这样「先引用后定义」也能在同文件内解析,内建名过滤也能
    /// 感知到本文件确实声明了同名类型。
    fn prescan_types(&mut self, node: TsNode<'tree>) {
        for child in named_children(node) {
            if child.kind() == "type_spec"
                && let Some(name) = self.name_of(child)
            {
                let id = make_symbol_id(self.file, &[], &name);
                self.builder.prescan_type(&name, &id);
            }
            self.prescan_types(child);
        }
    }

    /// 把文件级包名压进作用域:包内符号的 ID 都带包名。
    fn push_package_scope(&mut self, root: TsNode<'tree>) {
        let Some(clause) = named_children(root)
            .into_iter()
            .find(|child| child.kind() == "package_clause")
        else {
            return;
        };
        // Go 语法的 `package_clause` 没有 `name` 字段,名字是 `package_identifier` 子节点。
        let Some(name) = clause
            .child_by_field_name("name")
            .and_then(|name| text_opt(name, self.source))
            .or_else(|| {
                named_children(clause)
                    .into_iter()
                    .find(|child| child.kind() == "package_identifier")
                    .and_then(|child| text_opt(child, self.source))
            })
        else {
            return;
        };
        self.package = Some(name.clone());
        self.builder.push_scope(name);
    }

    // ---- 阶段 2:收集条目 ------------------------------------------------------

    fn visit_container(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        for child in named_children(node) {
            self.visit_item(child, parent);
        }
    }

    fn visit_item(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        match node.kind() {
            "function_declaration" | "method_declaration" => {
                self.visit_function(node, parent);
                return;
            }
            "type_spec" => {
                self.visit_type(node, parent);
                return;
            }
            "import_declaration" => {
                self.visit_import(node);
                // `import` 里没有条目,但保持与其余分支一致的继续下钻(无副作用)。
                self.visit_container(node, parent);
                return;
            }
            // `package_clause` 不产生导入边:包内文件由包目录节点 `contains`。
            _ => {}
        }
        // 其余节点继续往下找条目:`type_declaration` 里的 `type_spec`、块里的声明等。
        self.visit_container(node, parent);
    }

    fn visit_function(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        let Some(name) = self.name_of(node) else {
            return;
        };
        // 接收者(`func (c *Cache) Bump()`)是 ID 的作用域段,不是标签的一部分。
        let mut id_scope = self.builder.scope().to_vec();
        if let Some(receiver) = self.receiver_type(node) {
            id_scope.push(receiver);
        }
        let id = make_symbol_id(self.file, &id_scope, &name);
        let line = line_of(node);
        let signature = signature_of(node, None, self.source, SIGNATURE_CHARS);
        let (doc, deprecated) = go_function_metadata(node, self.source);
        self.builder.push_symbol_with_meta(
            id.clone(),
            &name,
            NodeKind::Function,
            line,
            end_line_of(node),
            signature,
            doc,
            deprecated,
        );
        self.builder
            .push_edge(parent.clone(), id.clone(), Relation::Contains, line);
        // 与拆分前一致:函数名也登记进「本文件已声明的名字」表。
        self.builder.prescan_type(&name, &id);

        // 参数类型引用:`(w http.ResponseWriter)` 只认 `type` 子节点。
        if let Some(parameters) = node.child_by_field_name("parameters") {
            for parameter in named_children(parameters) {
                if let Some(ty) = parameter.child_by_field_name("type") {
                    self.record_type_refs(&id, ty, Relation::References);
                }
            }
        }
        // 返回值:`result`(Go)/`return_type`(Java/TS)/`type`(C++)。
        for field in ["return_type", "result", "type"] {
            if let Some(ty) = node.child_by_field_name(field) {
                self.record_type_refs(&id, ty, Relation::References);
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

    /// `type X struct{}` → `Struct`,`type X interface{}` → `Trait`,其余 → `TypeAlias`。
    fn visit_type(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        let Some(name) = self.name_of(node) else {
            return;
        };
        let declared = node.child_by_field_name("type");
        let kind = match declared.map(|ty| ty.kind()) {
            Some("interface_type") => NodeKind::Trait,
            Some("struct_type") => NodeKind::Struct,
            _ => NodeKind::TypeAlias,
        };
        let id = make_symbol_id(self.file, self.builder.scope(), &name);
        let line = line_of(node);
        // 仅 Struct 写字段摘要;interface(Trait)与其余(TypeAlias)保持原签名口径。
        let signature = match kind {
            NodeKind::Struct => go_struct_summary(declared, self.source),
            _ => signature_of(node, None, self.source, SIGNATURE_CHARS),
        };
        self.builder
            .push_symbol(id.clone(), &name, kind, line, end_line_of(node), signature);
        self.builder
            .push_edge(parent.clone(), id.clone(), Relation::Contains, line);
        self.builder.prescan_type(&name, &id);

        // 只有结构体的字段与嵌入类型算组合关系;interface 方法签名不建节点。
        if let Some(struct_type) = declared.filter(|ty| ty.kind() == "struct_type") {
            self.record_field_declarations(&id, struct_type);
        }
    }

    /// 扫描字段列表:命名字段与嵌入类型的类型都算 `has_field`。
    fn record_field_declarations(&mut self, owner: &NodeId, container: TsNode<'tree>) {
        for child in named_children(container) {
            match child.kind() {
                "field_declaration" => {
                    if let Some(ty) = child.child_by_field_name("type") {
                        self.record_type_refs(owner, ty, Relation::HasField);
                    }
                }
                "field_declaration_list" => self.record_field_declarations(owner, child),
                _ => {}
            }
        }
    }

    // ---- 导入 ------------------------------------------------------------------

    fn visit_import(&mut self, node: TsNode<'tree>) {
        let line = line_of(node);
        for spec in self.import_specs(node) {
            self.builder.push_unresolved(
                &format!("file:{}", self.file),
                Relation::Imports,
                &spec.path,
                "",
                line,
            );
            // `u "example.com/mod/pkg/util"`:调用处写 `u.Helper()`,链接阶段认的是包名。
            if let Some(alias) = spec.alias {
                self.package_aliases.insert(alias, spec.package);
            }
            for target in import_dirs(&spec.path) {
                self.builder.push_file_import(&target, line);
            }
        }
    }

    /// 一个 `import_declaration` 下的全部导入事实(原始路径 + 别名 + 包名)。
    fn import_specs(&self, node: TsNode<'tree>) -> Vec<ImportSpec> {
        let mut specs = Vec::new();
        for child in named_children(node) {
            match child.kind() {
                "import_spec" => push_import_spec(child, self.source, &mut specs),
                "import_spec_list" => {
                    for spec in named_children(child) {
                        push_import_spec(spec, self.source, &mut specs);
                    }
                }
                _ => {}
            }
        }
        specs
    }

    // ---- 阶段 3:函数体里的调用 ------------------------------------------------

    fn scan_bodies(&mut self) {
        let bodies = std::mem::take(&mut self.bodies);
        for body in bodies {
            let mut locals = LocalBindings::new();
            // 接收者与参数都是局部名字:同名自由调用不得连到全局函数。
            for field in ["parameters", "receiver"] {
                if let Some(node) = body.node.child_by_field_name(field) {
                    collect_locals(node, self.source, &mut locals);
                }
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
            // 嵌套声明归它自己那条记录,不算进当前函数体。
            if is_declaration_kind(child.kind()) {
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
        // 行号指向**被调用的名字**,不是整条链的起点:多行链式调用否则会指到第一行。
        let Some((name, receiver, line)) = self.call_target(function, locals) else {
            return;
        };
        let check_locals = receiver.checks_locals();
        let qualifier = match receiver {
            // receiver 类型不明:`store.save()` 名字对上也不算调用。
            Receiver::Unknown => return,
            Receiver::Free | Receiver::SelfScope => String::new(),
            Receiver::Qualified(qualifier) => qualifier,
        };
        // 同包接收者方法:本文件里 `包名::类型::方法` 确实存在时直接落边。
        // 否则 `c.Save()` 只能靠链接阶段按作用域尾段收窄,白白多一轮。
        if let Some(target) = self.same_package_method(&qualifier, &name) {
            self.builder
                .push_edge(owner.clone(), target, Relation::Calls, line);
            return;
        }
        // Go 的包内符号默认带包名:同包跨文件调用靠它收窄。
        let qualifier = if qualifier.is_empty() {
            self.package.clone().unwrap_or_default()
        } else {
            // 别名 `u "mod/pkg/util"` 的调用处写 `u.Helper()`,还原成包名 `util`。
            self.package_aliases
                .get(&qualifier)
                .cloned()
                .unwrap_or(qualifier)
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

    /// 同包接收者方法的精确目标:本文件声明过该类型,且 `包名::类型::方法` 节点确在。
    ///
    /// 只认精确 ID,不做「作用域 + 名字」的退化匹配:`c.Missing()` 不许连到同包的
    /// 自由函数 `Missing`,也不许连到别的类型上的同名方法。
    fn same_package_method(&self, ty: &str, name: &str) -> Option<NodeId> {
        let ty = ty.trim();
        if ty.is_empty() || !self.builder.has_local_type(ty) {
            return None;
        }
        let package = self.package.clone()?;
        let id = make_symbol_id(self.file, &[package, ty.to_string()], name);
        self.builder.contains_node(&id).then_some(id)
    }

    /// 调用的名字、receiver 与行号;`function` 不是能识别的形状时返回 `None`。
    fn call_target(
        &self,
        function: TsNode<'tree>,
        locals: &LocalBindings,
    ) -> Option<(String, Receiver, u32)> {
        match function.kind() {
            "identifier" => Some((
                text_of(function, self.source),
                Receiver::Free,
                line_of(function),
            )),
            "selector_expression" => {
                let field = function.child_by_field_name("field")?;
                let operand = function.child_by_field_name("operand");
                Some((
                    text_of(field, self.source),
                    operand.map_or(Receiver::Unknown, |operand| {
                        self.classify_receiver(operand, locals)
                    }),
                    line_of(field),
                ))
            }
            // `f[int](x)`、`(f)(x)`、`handlers[0](x)`:选择子形状不明,不猜。
            _ => None,
        }
    }

    /// receiver 能确定到什么程度。
    fn classify_receiver(&self, receiver: TsNode<'tree>, locals: &LocalBindings) -> Receiver {
        let text = text_of(receiver, self.source);
        if text == "this" || text == "self" {
            return Receiver::SelfScope;
        }
        if let Some(ty) = locals.type_of(&text) {
            return Receiver::Qualified(ty.to_string());
        }
        // 只有**裸标识符**才可能是包名:`w.Header().Set(...)` 的 receiver 是调用结果,
        // `fmt.Errorf` 的 receiver 是外部包,都不能当本仓的限定名用。
        if !matches!(
            receiver.kind(),
            "identifier" | "package_identifier" | "type_identifier"
        ) {
            return Receiver::Unknown;
        }
        Receiver::Qualified(normalize_type(&text))
    }

    // ---- 类型引用 -------------------------------------------------------------

    /// 递归解包指针/切片/映射/函数/泛型容器,只对内层用户类型发射指定关系。
    fn record_type_refs(&mut self, owner: &NodeId, node: TsNode<'tree>, relation: Relation) {
        // 参数声明只认 `type` 子节点:`(a, b, c string)` 里的名字不是类型引用,
        // 函数类型字段(`Run func(Thing) Thing`)也照此收窄。
        if node.kind() == "parameter_declaration" {
            if let Some(ty) = node.child_by_field_name("type") {
                self.record_type_refs(owner, ty, relation);
            }
            return;
        }
        match node.kind() {
            "type_identifier" | "identifier" | "qualified_type" => {
                let Some((qualifier, name)) = self.type_path_parts(node) else {
                    return;
                };
                // `u.Cache` 与调用处同一条纪律:别名要还原成包名。
                let qualifier = self
                    .package_aliases
                    .get(&qualifier)
                    .cloned()
                    .unwrap_or(qualifier);
                let line = line_of(node);
                self.builder.emit_type_relation(
                    owner,
                    &name,
                    &qualifier,
                    relation,
                    line,
                    is_builtin_type(&name),
                    POLICY,
                );
            }
            _ => {
                // 只递归「类型」位置:字段/变量的 `name` 子节点是名字不是类型。
                // `generic_type` 例外——它的 `type` 字段就是被参数化的类型本身。
                let name_child = (node.kind() != "generic_type")
                    .then(|| node.child_by_field_name("name"))
                    .flatten();
                for child in named_children(node) {
                    if Some(child) == name_child {
                        continue;
                    }
                    self.record_type_refs(owner, child, relation);
                }
            }
        }
    }

    // ---- 小工具 ---------------------------------------------------------------

    fn name_of(&self, node: TsNode<'tree>) -> Option<String> {
        node.child_by_field_name("name")
            .and_then(|name| text_opt(name, self.source))
    }

    /// 类型节点的限定部分与名字(`pkg.Type` → 限定 `pkg`、名字 `Type`)。
    fn type_path_parts(&self, node: TsNode<'tree>) -> Option<(String, String)> {
        let text = text_opt(node, self.source)?;
        Some(match text.rsplit_once('.') {
            Some((qualifier, name)) => (qualifier.to_string(), name.to_string()),
            None => (String::new(), text),
        })
    }

    /// 方法声明的方法接收者类型:`func (s *Server) Start()` → `Server`。
    fn receiver_type(&self, node: TsNode<'tree>) -> Option<String> {
        if node.kind() != "method_declaration" {
            return None;
        }
        let receiver = node.child_by_field_name("receiver")?;
        let parameter = named_children(receiver).into_iter().next()?;
        // 接收者通常是 `(c *Cache)`:类型字段优先,退化时才读名字字段(错误恢复用)。
        let ty = parameter
            .child_by_field_name("type")
            .or_else(|| parameter.child_by_field_name("name"))?;
        let name = normalize_type(&text_of(ty, self.source));
        (!name.is_empty()).then_some(name)
    }
}

/// Go `struct_type` → `字段: 类型` 摘要;嵌入字段写其类型文本;无字段 → `None`。
fn go_struct_summary(struct_type: Option<TsNode<'_>>, source: &str) -> Option<String> {
    let struct_type = struct_type?;
    let list = named_children(struct_type)
        .into_iter()
        .find(|child| child.kind() == "field_declaration_list")?;
    let mut items = Vec::new();
    for field in named_children(list) {
        if field.kind() != "field_declaration" {
            continue;
        }
        let Some(type_node) = field.child_by_field_name("type") else {
            continue;
        };
        // 嵌入指针字段 `*pkg.Embedded` 的 `*` 是类型节点之外的匿名兄弟。
        let mut stars = 0;
        let mut cursor = field.walk();
        for child in field.children(&mut cursor) {
            if !child.is_named() && child.kind() == "*" {
                stars += 1;
            }
        }
        let raw_type = format!("{}{}", "*".repeat(stars), text_of(type_node, source));
        let Some(ty) = compact_type_text(&raw_type) else {
            continue;
        };
        let names: Vec<String> = named_children(field)
            .into_iter()
            .filter(|child| child.kind() == "field_identifier")
            .filter_map(|child| compact_text(&text_of(child, source)))
            .collect();
        if names.is_empty() {
            items.push(ty);
        } else {
            for name in names {
                items.push(format!("{name}: {ty}"));
            }
        }
    }
    join_summary(&items)
}

/// 读取 Go 声明紧邻上方的注释首句与标准 `Deprecated:` 标记。
fn go_function_metadata(node: TsNode<'_>, source: &str) -> (Option<String>, bool) {
    let start_line = line_of(node);
    let Some(block) = go_comment_block_above(source, start_line) else {
        return (None, false);
    };
    let deprecated = block
        .lines()
        .any(|line| line.trim_start().starts_with("Deprecated:"));
    (doc_summary(&block), deprecated)
}

/// 取 `start_line` 正上方紧邻的 Go 注释块(`//` 连续行或 `/* … */`),普通代码/空行返回 `None`。
fn go_comment_block_above(source: &str, start_line: u32) -> Option<String> {
    if start_line <= 1 {
        return None;
    }
    let lines: Vec<&str> = source.lines().collect();
    let mut index = usize::try_from(start_line - 2).ok()?;
    let trimmed = lines.get(index)?.trim();
    if trimmed.starts_with("//") {
        let mut collected: Vec<String> = Vec::new();
        while let Some(rest) = lines
            .get(index)
            .and_then(|line| line.trim_start().strip_prefix("//"))
        {
            collected.push(rest.trim().to_string());
            if index == 0 {
                break;
            }
            index -= 1;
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
    None
}

/// `obj.method()` 里 receiver 能确定到什么程度。
enum Receiver {
    /// 自由调用(`Helper()`):在本包/当前作用域里找。
    Free,
    /// `self.`/`this.`:在本作用域里找。
    SelfScope,
    /// receiver 类型或包名已知:用限定路径收窄。
    Qualified(String),
    /// receiver 类型未知:丢掉。
    Unknown,
}

impl Receiver {
    /// 是否要按局部绑定遮蔽(自由调用与 `self.` 共享这条纪律)。
    fn checks_locals(&self) -> bool {
        matches!(self, Receiver::Free | Receiver::SelfScope)
    }
}

/// 嵌套声明节点:扫描函数体时跳过,避免把嵌套函数算进调用方。
fn is_declaration_kind(kind: &str) -> bool {
    matches!(
        kind,
        "function_declaration" | "method_declaration" | "type_spec"
    )
}

/// 一条 `import_spec` 的原始事实:完整导入路径、可选别名与包名。
struct ImportSpec {
    /// `u "example.com/mod/pkg/util"` 里的 `u`;`_`、`.` 与无别名都是 `None`。
    alias: Option<String>,
    /// 去引号后的完整导入路径(go.work `replace` 的全图链接要用它)。
    path: String,
    /// 包名(路径末段;`/v2` 这类主版本目录取前一段)。
    package: String,
}

/// 解析一条 `import_spec` 成 [`ImportSpec`]。
fn push_import_spec(spec: TsNode<'_>, source: &str, out: &mut Vec<ImportSpec>) {
    let Some(path) = spec
        .child_by_field_name("path")
        .map(|path| strip_quotes(&text_of(path, source)).to_string())
        .filter(|path| !path.is_empty())
    else {
        return;
    };
    // `name` 字段是别名;`_` / `.` 不引入包名限定,不算别名。
    let alias = spec
        .child_by_field_name("name")
        .filter(|name| name.kind() == "package_identifier")
        .map(|name| text_of(name, source))
        .filter(|alias| !alias.is_empty());
    out.push(ImportSpec {
        alias,
        package: go_package_name(&path),
        path,
    });
}

/// Go 导入路径 → 包名:末段;`/v2` 这类主版本目录取前一段。
///
/// 真实包名写在被导入包的 `package` 子句里(单文件看不到),按 Go 的路径约定取末段;
/// `example.com/mod/v2` 这种主版本目录本身不是包名,退一段才是。
pub(crate) fn go_package_name(path: &str) -> String {
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let mut last = segments.last().copied().unwrap_or_default();
    if is_major_version(last) && segments.len() >= 2 {
        last = segments[segments.len() - 2];
    }
    last.to_string()
}

/// 是否 Go 的主版本目录(`v2`、`v10`)。
pub(crate) fn is_major_version(segment: &str) -> bool {
    segment.len() >= 2
        && segment.starts_with('v')
        && segment[1..].chars().all(|ch| ch.is_ascii_digit())
}

/// 收集参数、接收者、`var` 声明与短变量声明里的局部名字和静态类型。
fn collect_locals(node: TsNode<'_>, source: &str, out: &mut LocalBindings) {
    match node.kind() {
        "parameter_declaration" | "var_spec" => {
            // `var app App`:显式标注优先;`var app = &App{}` 退回复合字面量。
            let ty = node
                .child_by_field_name("type")
                .map(|ty| normalize_type(&text_of(ty, source)))
                .or_else(|| {
                    node.child_by_field_name("value")
                        .and_then(|value| constructed_type(value, source))
                });
            if let Some(name) = declaration_name(node, source) {
                out.note(&name, ty);
            }
        }
        // `app := &App{}`:类型写在复合字面量里,属于静态可判的事实。
        "short_var_declaration" => collect_short_var(node, source, out),
        // `var` 块与声明语句本身没有 `type` 字段时,名字先入表(遮蔽用)。
        "field_declaration" | "var_declaration" => {
            let ty = node
                .child_by_field_name("type")
                .map(|ty| normalize_type(&text_of(ty, source)));
            for child in named_children(node) {
                if let Some(name) = declaration_name(child, source) {
                    out.note(&name, ty.clone());
                }
                for inner in named_children(child) {
                    if let Some(name) = declaration_name(inner, source) {
                        out.note(&name, ty.clone());
                    }
                }
            }
        }
        _ => {}
    }
    for child in named_children(node) {
        collect_locals(child, source, out);
    }
}

/// `app := &App{}` / `a, b := &A{}, &B{}`:按位置对齐后逐个登记类型。
///
/// 值比名字少(`x, err := make()`):多出来的名字只入表,不推类型。
fn collect_short_var(node: TsNode<'_>, source: &str, out: &mut LocalBindings) {
    let (Some(left), Some(right)) = (
        node.child_by_field_name("left"),
        node.child_by_field_name("right"),
    ) else {
        return;
    };
    let names = named_children(left);
    let values = named_children(right);
    for (index, name) in names.iter().enumerate() {
        let ty = values
            .get(index)
            .and_then(|value| constructed_type(*value, source));
        let name = normalize_type(&text_of(*name, source));
        out.note(&name, ty);
    }
}

/// 复合字面量构造出的类型名:`&App{}` / `App{}` / `pkg.App{}`。
///
/// 只认**具名类型**(`type_identifier` / `qualified_type`):`map[string]int{}`、
/// `[]Item{}`、`struct{...}{}` 这些匿名类型不产生 receiver 类型;函数调用的返回值
/// 也不在语法树上,一律不猜。
fn constructed_type(node: TsNode<'_>, source: &str) -> Option<String> {
    match node.kind() {
        // `&App{}` / `*App{}` 的取地址/解引用不改变类型。
        "unary_expression" => node
            .child_by_field_name("operand")
            .and_then(|operand| constructed_type(operand, source)),
        "composite_literal" => {
            let ty = node.child_by_field_name("type")?;
            matches!(ty.kind(), "type_identifier" | "qualified_type")
                .then(|| normalize_type(&text_of(ty, source)))
                .filter(|ty| !ty.is_empty())
        }
        _ => None,
    }
}

/// 声明里的名字:`name` 字段 → 第一个标识符。
fn declaration_name(node: TsNode<'_>, source: &str) -> Option<String> {
    if let Some(name) = node.child_by_field_name("name") {
        let text = normalize_type(&text_of(name, source));
        if !text.is_empty() {
            return Some(text);
        }
    }
    named_children(node)
        .into_iter()
        .find(|child| matches!(child.kind(), "identifier" | "field_identifier"))
        .map(|child| text_of(child, source))
}

/// 类型文本归一:`*pkg.Foo` → `Foo`(取最后一段、去掉指针/下标/泛型)。
///
/// 裁剪的字符集(`<>&?[]*`)与拆分前逐字一致:Go 只用到 `*`、`[]` 与 `[T]`,
/// 其余是当年为 Java/TS/C++ 一并写的,保留是为了产出不变。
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
