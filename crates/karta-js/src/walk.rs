//! JavaScript / TypeScript 语法树遍历:产出节点、确定的边与待解析引用。
//!
//! 本文件包含:
//! - [`extract`] —单文件入口(预扫描 → 收集条目 → 扫描函数体);
//! - [`Mode`] —JS 与 TS 的差异表(条目种类、内建名、`language` tag);
//! - [`Walker`] —遍历状态:待扫描函数体、类型作用域标记;
//! - 条目处理:`class`/`abstract class`/`interface`/`type`/`enum`/`namespace`、
//!   函数与方法、`const f = () => {}`、导入;
//! - 引用处理:同文件能唯一定位就落 `EXTRACTED` 边,否则记
//!   [`karta_index::UnresolvedRef`] 交给链接阶段;
//! - 作用域标注:纯类型位置(`import type`、`import { type Foo }`、类型注解、
//!   `implements`/接口 `extends`)标 [`EdgeScope::TypeOnly`];`*.test.*` /
//!   `*.spec.*` / `__tests__` 文件里发出的引用一律标 [`EdgeScope::Test`]
//!   (测试文件优先于纯类型)。
//!
//! 图谱纪律(稳定 ID、作用域消歧、内建过滤、统一产出)全部交给
//! [`karta_index::FragmentBuilder`];本文件只负责 JS/TS 的语法判断与路径策略。
//!
//! 纪律:
//! - **不做跨文件猜测**:解析不到的目标只留名字,交给 `karta_index::link`;
//! - **成员调用不猜 receiver 类型**:`obj.save()` 里 receiver 类型未知时直接丢,
//!   只有 `this.`/`super.` 与带显式类型标注的局部变量才收窄;
//! - **JSX 只认大写开头**的组件名(`<div>` 是 HTML 标签,不是调用);
//! - **不展开** `enum` 成员、装饰器与表达式体。

use karta_index::{FileFragment, FragmentBuilder, LocalBindings, QualifierPolicy, make_symbol_id};
use karta_model::{EdgeScope, NodeId, NodeKind, Relation};
use karta_treesitter::{
    Tree, TsNode, compact_text, compact_type_text, doc_summary, end_line_of, join_summary, line_of,
    named_children, signature_of, text_of, text_opt,
};

use crate::builtins;
use crate::paths::{INDEXES, MODULE_EXTENSIONS, relative_candidates};

/// JS/TS 的限定路径策略:至少保留 1 个限定段
/// (`util.Helper()` 不得退化成「当前作用域 + Helper」)。
const POLICY: QualifierPolicy = QualifierPolicy::Standard;

/// 单行签名的字符上限(超出加 `...`)。
const SIGNATURE_CHARS: usize = 160;

/// 一门 JS 家族语言:遍历逻辑共用,差异只在节点种类表与内建名表。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// JavaScript(`.js`/`.jsx`/`.mjs`/`.cjs`)。
    JavaScript,
    /// TypeScript(`.ts`/`.tsx`)。
    TypeScript,
}

impl Mode {
    /// 节点 `language` 字段的 tag。
    const fn tag(self) -> &'static str {
        match self {
            Self::JavaScript => "javascript",
            Self::TypeScript => "typescript",
        }
    }

    /// 语法种类是否是函数定义。
    fn is_function(self, kind: &str) -> bool {
        match kind {
            "function_declaration"
            | "generator_function_declaration"
            | "method_definition"
            | "function_expression"
            | "generator_function" => true,
            // 接口里的方法声明(`run(): void;`)与抽象方法只在 TS 里有。
            "method_signature" | "abstract_method_signature" => self == Self::TypeScript,
            _ => false,
        }
    }

    /// 语法种类对应的节点种类。
    fn type_kind(self, kind: &str) -> Option<NodeKind> {
        match (self, kind) {
            (_, "class_declaration") => Some(NodeKind::Struct),
            (Self::TypeScript, "abstract_class_declaration") => Some(NodeKind::Struct),
            (Self::TypeScript, "interface_declaration") => Some(NodeKind::Trait),
            (Self::TypeScript, "type_alias_declaration") => Some(NodeKind::TypeAlias),
            (Self::TypeScript, "enum_declaration") => Some(NodeKind::Enum),
            _ => None,
        }
    }

    /// 语法种类是否是作用域容器。
    fn scope_style(self, kind: &str) -> Option<ScopeStyle> {
        match (self, kind) {
            (_, "class_declaration") => Some(ScopeStyle::Class),
            (Self::TypeScript, "abstract_class_declaration" | "interface_declaration") => {
                Some(ScopeStyle::Class)
            }
            // `namespace N {}` / `module N {}`
            (Self::TypeScript, "internal_module") => Some(ScopeStyle::Namespace),
            _ => None,
        }
    }

    /// 是否是调用表达式(含 JSX 组件使用)。
    fn is_call(kind: &str) -> bool {
        matches!(
            kind,
            "call_expression"
                | "new_expression"
                | "jsx_opening_element"
                | "jsx_self_closing_element"
        )
    }

    /// 是否是导入语句(`export ... from "x"` 也会带 `source` 字段)。
    fn is_import(kind: &str) -> bool {
        matches!(kind, "import_statement" | "export_statement")
    }

    /// 是否是内建名字(内建过滤是定义感知的,见 [`karta_index::FragmentBuilder`])。
    fn is_builtin(self, name: &str) -> bool {
        match self {
            Self::JavaScript => builtins::JS_BUILTINS.contains(&name),
            Self::TypeScript => builtins::TS_BUILTINS.contains(&name),
        }
    }
}

/// 声明起始行:把 `export` / `const` 包裹层也算进去,让 JSDoc 紧贴在真正的声明首行上方。
fn js_declaration_start_line(node: TsNode<'_>) -> u32 {
    let mut line = line_of(node);
    let mut current = node;
    while let Some(parent) = current.parent() {
        if !matches!(
            parent.kind(),
            "export_statement"
                | "lexical_declaration"
                | "variable_declaration"
                | "ambient_declaration"
        ) {
            break;
        }
        line = line.min(line_of(parent));
        current = parent;
    }
    line
}

/// 读取紧邻声明上方 JSDoc(`/** … */`)的首句摘要与 `@deprecated` 标记。
fn js_declaration_metadata(node: TsNode<'_>, source: &str) -> (Option<String>, bool) {
    let start_line = js_declaration_start_line(node);
    let Some(block) = preceding_jsdoc(source, start_line) else {
        return (None, false);
    };
    let deprecated = block.lines().any(js_tag_is_deprecated);
    let doc = doc_summary(&block);
    (doc, deprecated)
}

/// JSDoc 行是否是 `@deprecated` 标签(允许后接空格或 `(` 参数)。
fn js_tag_is_deprecated(line: &str) -> bool {
    let Some(rest) = line.trim_start().strip_prefix("@deprecated") else {
        return false;
    };
    rest.is_empty()
        || rest
            .chars()
            .next()
            .is_some_and(|ch| ch.is_whitespace() || ch == '(')
}

/// 取 `start_line` 正上方紧邻的 JSDoc 块(去 `/**`、`*/` 与行首 `*`);普通 `/*` 或空行返回 `None`。
fn preceding_jsdoc(source: &str, start_line: u32) -> Option<String> {
    if start_line <= 1 {
        return None;
    }
    let lines: Vec<&str> = source.lines().collect();
    let mut index = usize::try_from(start_line - 2).ok()?;
    // TS/JS 装饰器可能夹在 JSDoc 与声明之间;跳过简单的 `@decorator` 行。
    while lines.get(index)?.trim_start().starts_with('@') {
        index = index.checked_sub(1)?;
    }
    if !lines.get(index)?.trim().ends_with("*/") {
        return None;
    }
    let end = index;
    let mut top = index;
    let mut opened = false;
    loop {
        let line = lines.get(top)?.trim();
        if line.contains("/**") {
            opened = true;
            break;
        }
        if line.contains("/*") {
            return None;
        }
        if top == 0 {
            break;
        }
        top -= 1;
    }
    if !opened {
        return None;
    }
    let block = lines.get(top..=end)?.join("\n");
    let inner = block.split_once("/**")?.1.rsplit_once("*/")?.0;
    let mut cleaned: Vec<String> = Vec::new();
    for line in inner.lines() {
        let line = line.trim();
        let line = line.strip_prefix('*').map_or(line, str::trim);
        cleaned.push(line.to_string());
    }
    Some(cleaned.join("\n"))
}

/// 作用域容器:类式(名字即类型名)与命名空间式(TS 的 `namespace`/`module`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeStyle {
    /// `class`/`interface`:内容挂在该类型名下。
    Class,
    /// `namespace`:内容挂在该命名空间名下(`Module` 节点)。
    Namespace,
}

/// `obj.method()` 里 receiver 能确定到什么程度。
enum Receiver {
    /// 自由调用(`foo()`)。
    None,
    /// `this.` / `super.`:在本作用域里找。
    SelfScope,
    /// receiver 类型已知:用限定路径收窄。
    Qualified(String),
    /// receiver 类型未知:丢掉。
    Unknown,
}

/// 待扫描的函数体:条目处理完、符号表齐了再解析调用。
struct Body<'tree> {
    /// 函数节点(取参数与局部变量,过滤局部名字);箭头函数变量取箭头本身。
    node: TsNode<'tree>,
    /// 所属函数/方法的节点 ID。
    owner: NodeId,
    /// 函数所在作用域(模块 + 类/命名空间)。
    scope: Vec<String>,
}

/// 单文件抽取入口。
pub(crate) fn extract(mode: Mode, file: &str, source: &str, tree: &Tree) -> FileFragment {
    let mut walker = Walker::new(mode, file, source);
    walker.prescan(tree.root_node(), &mut Vec::new());
    walker.visit_container(tree.root_node(), &format!("file:{file}"));
    walker.scan_bodies();
    walker.finish()
}

/// 遍历状态。
struct Walker<'a, 'tree> {
    /// 语言模式(JS / TS)。
    mode: Mode,
    /// 工作区相对路径。
    file: &'a str,
    /// 源文本。
    source: &'a str,
    /// 图谱纪律层(节点/边/引用/符号表)。
    builder: FragmentBuilder<'a>,
    /// 待扫描函数体。
    bodies: Vec<Body<'tree>>,
    /// 是否处在类型作用域内(类/接口/命名空间体内)。
    in_type_scope: bool,
    /// 本文件是否是被测试运行器直接加载的测试文件(`*.test.*` 等):
    /// 为真时所有引用都标 [`EdgeScope::Test`],优先级高于 `TypeOnly`。
    test_file: bool,
}

impl<'a, 'tree> Walker<'a, 'tree> {
    fn new(mode: Mode, file: &'a str, source: &'a str) -> Self {
        Self {
            mode,
            file,
            source,
            builder: FragmentBuilder::new(file, mode.tag()),
            bodies: Vec::new(),
            in_type_scope: false,
            test_file: is_test_file(file),
        }
    }

    /// 当前发出的引用属于哪个作用域:测试文件优先,其次纯类型位置。
    fn edge_scope(&self, type_only: bool) -> EdgeScope {
        if self.test_file {
            EdgeScope::Test
        } else if type_only {
            EdgeScope::TypeOnly
        } else {
            EdgeScope::Production
        }
    }

    /// 收尾:交出分片。
    fn finish(self) -> FileFragment {
        self.builder.finish()
    }

    // ---- 阶段 1:预扫描类型声明 ------------------------------------------------

    /// 先扫一遍类型/作用域声明,这样「先引用后定义」也能在同文件内解析。
    fn prescan(&mut self, node: TsNode<'tree>, scope: &mut Vec<String>) {
        for child in named_children(node) {
            if self.mode.scope_style(child.kind()).is_some()
                && let Some(name) = self.name_of(child)
            {
                if let Some(body) = child.child_by_field_name("body") {
                    scope.push(name);
                    self.prescan(body, scope);
                    scope.pop();
                }
                continue;
            }
            if self.mode.type_kind(child.kind()).is_some()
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
        if self.mode.scope_style(node.kind()).is_some() {
            self.visit_scope(node, parent);
            return;
        }
        if self.mode.is_function(node.kind()) {
            if method_definition_outside_class(node) {
                return;
            }
            self.visit_function(node, parent, None);
            return;
        }
        if let Some(kind) = self.mode.type_kind(node.kind()) {
            self.visit_type(node, parent, kind);
            return;
        }
        if Mode::is_import(node.kind()) {
            self.visit_import(node);
            // `export class X {}` / `export function f() {}` 里的条目,继续往下走。
            self.visit_container(node, parent);
            return;
        }
        // `const f = () => {}`:声明即函数条目。
        if matches!(node.kind(), "variable_declarator" | "field_definition")
            && let Some(value) = node.child_by_field_name("value")
            && matches!(
                value.kind(),
                "arrow_function" | "function_expression" | "generator_function"
            )
        {
            self.visit_function(node, parent, Some(value));
            return;
        }
        // 其余节点继续往下找条目(块、声明列表、`if` 里的函数声明等)。
        self.visit_container(node, parent);
    }

    fn visit_scope(&mut self, node: TsNode<'tree>, parent: &NodeId) {
        let Some(style) = self.mode.scope_style(node.kind()) else {
            return;
        };
        let Some(name) = self.name_of(node) else {
            return;
        };
        let kind = self.mode.type_kind(node.kind()).unwrap_or(match style {
            ScopeStyle::Class => NodeKind::Struct,
            ScopeStyle::Namespace => NodeKind::Module,
        });
        let id = make_symbol_id(self.file, self.builder.scope(), &name);
        let line = line_of(node);
        // 仅 class/abstract class(Struct)写实例字段摘要;interface/namespace 保持旧签名口径。
        let signature = match kind {
            NodeKind::Struct => js_class_summary(node, self.source),
            _ => signature_of(node, None, self.source, Some(SIGNATURE_CHARS)),
        };
        self.builder
            .push_symbol(id.clone(), &name, kind, line, end_line_of(node), signature);
        self.builder
            .push_edge(parent.clone(), id.clone(), Relation::Contains, line);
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

    fn visit_function(
        &mut self,
        node: TsNode<'tree>,
        parent: &NodeId,
        value: Option<TsNode<'tree>>,
    ) {
        let Some(name) = self.name_of(node) else {
            return;
        };
        let kind = if self.in_type_scope {
            NodeKind::Method
        } else {
            NodeKind::Function
        };
        let scope = self.builder.scope().to_vec();
        let id = make_symbol_id(self.file, &scope, &name);
        let line = line_of(node);
        let signature = signature_of(node, value, self.source, Some(SIGNATURE_CHARS));
        let (doc, deprecated) = js_declaration_metadata(node, self.source);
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

        // 参数类型/返回类型上的引用。
        if let Some(parameters) = node.child_by_field_name("parameters") {
            for parameter in named_children(parameters) {
                if let Some(ty) = parameter.child_by_field_name("type") {
                    self.add_type_refs(&id, ty);
                }
            }
        }
        for field in ["return_type", "result", "type"] {
            if let Some(ty) = node.child_by_field_name(field) {
                self.add_type_refs(&id, ty);
            }
        }
        let body = value
            .and_then(|value| value.child_by_field_name("body"))
            .or_else(|| node.child_by_field_name("body"));
        if body.is_some() {
            self.bodies.push(Body {
                node: value.unwrap_or(node),
                owner: id,
                scope,
            });
        }
    }

    fn visit_type(&mut self, node: TsNode<'tree>, parent: &NodeId, kind: NodeKind) {
        let Some(name) = self.name_of(node) else {
            return;
        };
        let id = make_symbol_id(self.file, self.builder.scope(), &name);
        let line = line_of(node);
        // 仅 TS enum(Enum)写成员名摘要;type alias(TypeAlias)保持旧签名口径。
        let signature = match kind {
            NodeKind::Enum => js_enum_summary(node, self.source),
            _ => signature_of(node, None, self.source, Some(SIGNATURE_CHARS)),
        };
        self.builder
            .push_symbol(id.clone(), &name, kind, line, end_line_of(node), signature);
        self.builder
            .push_edge(parent.clone(), id.clone(), Relation::Contains, line);
        self.builder.prescan_type(&name, &id);
        self.record_heritage(&id, node);
        self.record_fields(&id, node);
    }

    /// 只从类型声明的字段位置提取组合关系,不把普通参数或局部变量混入。
    fn record_fields(&mut self, owner: &NodeId, node: TsNode<'tree>) {
        let Some(body) = node
            .child_by_field_name("body")
            .or_else(|| node.child_by_field_name("value"))
        else {
            return;
        };
        self.record_field_declarations(owner, body);
        self.record_parameter_properties(owner, body);
    }

    /// 扫描字段列表;遇到方法、嵌套类型或初始化表达式就停止下钻。
    fn record_field_declarations(&mut self, owner: &NodeId, container: TsNode<'tree>) {
        for child in named_children(container) {
            match child.kind() {
                "field_declaration"
                | "property_signature"
                | "public_field_definition"
                | "field_definition" => {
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

    /// TypeScript 构造函数参数属性也是字段,但必须有显式可访问性或 `readonly` 修饰。
    fn record_parameter_properties(&mut self, owner: &NodeId, body: TsNode<'tree>) {
        for member in named_children(body) {
            if member.kind() != "method_definition"
                || member
                    .child_by_field_name("name")
                    .map(|name| text_of(name, self.source))
                    .as_deref()
                    != Some("constructor")
            {
                continue;
            }
            let Some(parameters) = member.child_by_field_name("parameters") else {
                continue;
            };
            for parameter in named_children(parameters) {
                if !matches!(
                    parameter.kind(),
                    "required_parameter" | "optional_parameter"
                ) {
                    continue;
                }
                let is_property = named_children(parameter).into_iter().any(|child| {
                    child.kind() == "accessibility_modifier"
                        || text_of(child, self.source) == "readonly"
                });
                if is_property && let Some(ty) = parameter.child_by_field_name("type") {
                    self.add_type_refs_with_relation(owner, ty, Relation::HasField);
                }
            }
        }
    }

    fn visit_import(&mut self, node: TsNode<'tree>) {
        let line = line_of(node);
        // `import type …` / `import { type Foo }` / `export type { … } from`:纯类型导入。
        let edge_scope = self.edge_scope(statement_is_type_only(node));
        for target in self.relative_targets(node) {
            self.builder
                .push_file_import_scoped(&target, line, edge_scope);
        }
    }

    /// `import ... from "x"` / `export ... from "x"` / `import A = require("x")` 的候选文件。
    ///
    /// 候选一律由**原始模块说明符**展开(`./a.js` 与 `./a.ts` 都给),不读 tsconfig、
    /// 不做路径别名归一——别名解析属于索引期上下文,单文件抽取不碰磁盘。
    fn relative_targets(&mut self, node: TsNode<'tree>) -> Vec<String> {
        let mut targets = Vec::new();
        let mut requests = std::collections::BTreeSet::new();
        let mut sources: Vec<TsNode<'tree>> = Vec::new();
        for field in ["source", "source_module"] {
            if let Some(source) = node.child_by_field_name(field) {
                sources.push(source);
            }
        }
        // `import A = require("./a")`:说明符挂在 import_require_clause 上。
        for child in named_children(node) {
            if child.kind() == "import_require_clause"
                && let Some(source) = child.child_by_field_name("source")
            {
                sources.push(source);
            }
        }
        for source in sources {
            let text = text_of(source, self.source);
            requests.insert(
                text.trim()
                    .trim_matches(|ch| matches!(ch, '"' | '\'' | '`'))
                    .to_string(),
            );
            targets.extend(relative_candidates(
                self.file,
                &text,
                MODULE_EXTENSIONS,
                INDEXES,
            ));
        }
        for specifier in requests.into_iter().filter(|value| !value.is_empty()) {
            self.builder.push_unresolved_scoped(
                &format!("file:{}", self.file),
                Relation::Imports,
                &specifier,
                "",
                line_of(node),
                self.edge_scope(statement_is_type_only(node)),
            );
        }
        targets
    }

    // ---- 阶段 3:函数体里的调用 -------------------------------------------------

    fn scan_bodies(&mut self) {
        let bodies = std::mem::take(&mut self.bodies);
        for body in bodies {
            let mut locals = LocalBindings::new();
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
            if self.mode.is_function(child.kind())
                || self.mode.type_kind(child.kind()).is_some()
                || self.mode.scope_style(child.kind()).is_some()
            {
                continue;
            }
            if Mode::is_call(child.kind()) {
                self.record_call(child, owner, scope, locals);
            }
            if matches!(child.kind(), "arrow_function" | "function_expression") {
                // 嵌套函数里的调用归它自己那条 `bodies` 记录,这里不重复算。
                continue;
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
        if matches!(
            call.kind(),
            "jsx_opening_element" | "jsx_self_closing_element"
        ) {
            self.record_jsx(call, owner, scope, locals);
            return;
        }

        // `new Foo()` 是指向类型的引用,不是调用。
        let relation = if call.kind() == "new_expression" {
            Relation::References
        } else {
            Relation::Calls
        };
        let field = if call.kind() == "new_expression" {
            "constructor"
        } else {
            "function"
        };
        let Some(function) = call.child_by_field_name(field) else {
            return;
        };
        // 行号取**名字**所在行:多行链式调用(`x.a()\n .b()`)否则会指到第一行去。
        let target = match function.kind() {
            "identifier" | "type_identifier" => Some((
                text_of(function, self.source),
                Receiver::None,
                line_of(function),
            )),
            "member_expression" => {
                let property = function.child_by_field_name("property");
                let object = function.child_by_field_name("object");
                property.map(|property| {
                    (
                        text_of(property, self.source),
                        object.map_or(Receiver::Unknown, |object| {
                            self.classify_receiver(object, locals)
                        }),
                        line_of(property),
                    )
                })
            }
            "field_identifier" | "property_identifier" => Some((
                text_of(function, self.source),
                Receiver::None,
                line_of(function),
            )),
            "generic_function" => function
                .child_by_field_name("function")
                .or_else(|| function.named_child(0))
                .map(|inner| (text_of(inner, self.source), Receiver::None, line_of(inner))),
            _ => None,
        };
        let Some((name, receiver, line)) = target else {
            return;
        };
        self.emit_call(owner, scope, locals, name, receiver, relation, line);
    }

    /// JSX 组件使用:只认大写开头的名字,`<div>` 是 HTML 标签不是调用。
    fn record_jsx(
        &mut self,
        call: TsNode<'tree>,
        owner: &NodeId,
        scope: &[String],
        locals: &LocalBindings,
    ) {
        let Some(name_node) = call.child_by_field_name("name") else {
            return;
        };
        let target = match name_node.kind() {
            "identifier" => {
                let name = text_of(name_node, self.source);
                starts_uppercase(&name).then(|| (name, Receiver::None, line_of(name_node)))
            }
            "member_expression" | "nested_identifier" => {
                let property = name_node.child_by_field_name("property");
                let object = name_node.child_by_field_name("object");
                property.and_then(|property| {
                    let name = text_of(property, self.source);
                    starts_uppercase(&name).then(|| {
                        let qualifier = object
                            .and_then(|object| text_opt(object, self.source))
                            .map(|object| normalize_type(&object))
                            .unwrap_or_default();
                        let receiver = if qualifier.is_empty() {
                            Receiver::Unknown
                        } else {
                            Receiver::Qualified(qualifier)
                        };
                        (name, receiver, line_of(property))
                    })
                })
            }
            _ => None,
        };
        if let Some((name, receiver, line)) = target {
            self.emit_call(owner, scope, locals, name, receiver, Relation::Calls, line);
        }
    }

    /// receiver 能确定到什么程度。JS/TS 的成员调用默认直接丢。
    fn classify_receiver(&self, receiver: TsNode<'tree>, locals: &LocalBindings) -> Receiver {
        let text = text_of(receiver, self.source);
        if matches!(receiver.kind(), "this" | "super") || text == "this" || text == "self" {
            return Receiver::SelfScope;
        }
        // 只有显式类型标注的局部变量才收窄:`store.save()` 里的 `store` 类型未知时
        // 名字对上也不能算调用。
        if let Some(ty) = locals.type_of(&text) {
            return Receiver::Qualified(ty.to_string());
        }
        Receiver::Unknown
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_call(
        &mut self,
        owner: &NodeId,
        scope: &[String],
        locals: &LocalBindings,
        name: String,
        receiver: Receiver,
        relation: Relation,
        line: u32,
    ) {
        if name.is_empty() {
            return;
        }
        let qualifier = match receiver {
            Receiver::Unknown => return,
            Receiver::None | Receiver::SelfScope => {
                // 局部变量/闭包/函数值:不落边,避免名字撞车。
                if locals.contains(&name) {
                    return;
                }
                String::new()
            }
            Receiver::Qualified(qualifier) => qualifier,
        };
        // 局部检查在调用处已完成;消歧交给 `resolve_in_file`,这里只补作用域标注。
        let edge_scope = self.edge_scope(false);
        let target = self
            .builder
            .resolve_in_file(&name, &qualifier, scope, relation, POLICY);
        match target {
            Some(target) => {
                self.builder
                    .push_scoped_edge(owner.clone(), target, relation, line, edge_scope);
            }
            None => {
                self.builder
                    .push_unresolved_scoped(owner, relation, &name, &qualifier, line, edge_scope);
            }
        }
    }

    // ---- 引用与边 -------------------------------------------------------------

    /// 普通类型位置上的引用(参数表、返回类型、字段类型)。
    fn add_type_refs(&mut self, owner: &NodeId, node: TsNode<'tree>) {
        self.add_type_refs_with_relation(owner, node, Relation::References);
    }

    /// 递归解包泛型/数组/联合等容器,只对内层用户类型发射指定关系。
    fn add_type_refs_with_relation(
        &mut self,
        owner: &NodeId,
        node: TsNode<'tree>,
        relation: Relation,
    ) {
        // 参数节点只认它的 `type` 子节点:函数类型 `(a: Foo) => Bar` 里的参数名 `a`
        // 不是类型引用。
        if matches!(
            node.kind(),
            "required_parameter" | "optional_parameter" | "formal_parameter"
        ) {
            if let Some(ty) = node.child_by_field_name("type") {
                self.add_type_refs_with_relation(owner, ty, relation);
            }
            return;
        }
        match node.kind() {
            "type_identifier"
            | "identifier"
            | "nested_type_identifier"
            | "scoped_type_identifier" => {
                let Some((qualifier, name)) = self.name_parts(node) else {
                    return;
                };
                self.push_type_relation(owner, &name, &qualifier, relation, line_of(node), true);
            }
            "predefined_type" | "primitive_type" | "string" | "comment" | "number" => {}
            _ => {
                // 只递归「类型」位置:字段/变量的 `name` 子节点是名字不是类型。
                // `generic_type` 自身的 name 例外,否则 `Array<Item>` 连 `Item` 也会丢。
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

    /// `extends` / `implements` 子句。
    ///
    /// 类的 `extends` 是运行期原型链(`Production`);`implements` 与接口的
    /// `extends` 只存在于编译期,标 `TypeOnly`。
    fn record_heritage(&mut self, owner: &NodeId, node: TsNode<'tree>) {
        let mut clauses: Vec<(TsNode<'tree>, Relation, bool)> = Vec::new();
        for child in named_children(node) {
            match child.kind() {
                "implements_clause" | "super_interfaces" => {
                    clauses.push((child, Relation::Implements, true));
                }
                "extends_type_clause" => clauses.push((child, Relation::Inherits, true)),
                "extends_clause" | "superclasses" | "superclass" => {
                    clauses.push((child, Relation::Inherits, false));
                }
                "class_heritage" => {
                    for sub in named_children(child) {
                        match sub.kind() {
                            "implements_clause" => clauses.push((sub, Relation::Implements, true)),
                            "extends_type_clause" => {
                                clauses.push((sub, Relation::Inherits, true));
                            }
                            "extends_clause" => {
                                clauses.push((sub, Relation::Inherits, false));
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        for (clause, relation, type_only) in clauses {
            self.add_relation_refs(owner, clause, relation, type_only);
        }
    }

    fn add_relation_refs(
        &mut self,
        owner: &NodeId,
        node: TsNode<'tree>,
        relation: Relation,
        type_only: bool,
    ) {
        match node.kind() {
            "type_identifier"
            | "identifier"
            | "nested_type_identifier"
            | "scoped_type_identifier" => {
                let Some((qualifier, name)) = self.name_parts(node) else {
                    return;
                };
                self.push_type_relation(
                    owner,
                    &name,
                    &qualifier,
                    relation,
                    line_of(node),
                    type_only,
                );
            }
            "predefined_type" | "primitive_type" | "string" | "comment" | "number" => {}
            _ => {
                for child in named_children(node) {
                    self.add_relation_refs(owner, child, relation, type_only);
                }
            }
        }
    }

    /// 一条类型引用:同文件唯一就落 `EXTRACTED` 边,内建名只在本地定义时才算。
    ///
    /// 内建过滤与名字/种类消歧全部由 [`FragmentBuilder`] 决定;这里只把作用域
    /// (测试文件 / 纯类型位置)带进边与未解析引用。
    fn push_type_relation(
        &mut self,
        owner: &NodeId,
        name: &str,
        qualifier: &str,
        relation: Relation,
        line: u32,
        type_only: bool,
    ) {
        let name = name.trim();
        if name.is_empty() || matches!(name, "Self" | "self" | "cls" | "this") {
            return;
        }
        if self.mode.is_builtin(name) && !self.builder.has_local_type(name) {
            return;
        }
        let edge_scope = self.edge_scope(type_only);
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
            .and_then(|name| text_opt(name, self.source))
    }

    /// 路径节点的限定部分与名字(`A.B` → 限定 `A`、名字 `B`)。
    fn name_parts(&self, node: TsNode<'tree>) -> Option<(String, String)> {
        let text = text_opt(node, self.source)?;
        let text = text.trim();
        Some(match text.rsplit_once('.') {
            Some((qualifier, name)) => (qualifier.to_string(), name.to_string()),
            None => (String::new(), text.to_string()),
        })
    }
}

/// JS/TS class → 实例字段摘要(`name: Type`,JS/无注解只写 `name`)。
///
/// 跳过 `static` 字段与函数值字段(它们按方法建节点);不展开构造参数属性。
fn js_class_summary(node: TsNode<'_>, source: &str) -> Option<String> {
    let body = node.child_by_field_name("body")?;
    let mut items = Vec::new();
    for member in named_children(body) {
        if !matches!(
            member.kind(),
            "field_definition" | "public_field_definition"
        ) {
            continue;
        }
        if js_has_anonymous_modifier(member, "static") {
            continue;
        }
        if member.child_by_field_name("value").is_some_and(|value| {
            matches!(
                value.kind(),
                "arrow_function" | "function_expression" | "generator_function"
            )
        }) {
            continue;
        }
        let Some(name_node) = member
            .child_by_field_name("name")
            .or_else(|| member.child_by_field_name("property"))
        else {
            continue;
        };
        let Some(name) = compact_text(&text_of(name_node, source)) else {
            continue;
        };
        let item = match member
            .child_by_field_name("type")
            .and_then(|ty| js_type_text(ty, source))
        {
            Some(ty) => format!("{name}: {ty}"),
            None => name,
        };
        items.push(item);
    }
    join_summary(&items)
}

/// TS 字段的 `type_annotation` 带前导冒号,只取真正的类型子节点文本。
fn js_type_text(node: TsNode<'_>, source: &str) -> Option<String> {
    if node.kind() == "type_annotation" {
        let inner = named_children(node)
            .into_iter()
            .find(|child| child.kind() != "comment")?;
        compact_type_text(&text_of(inner, source))
    } else {
        compact_type_text(&text_of(node, source))
    }
}

fn js_has_anonymous_modifier(node: TsNode<'_>, modifier: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|child| !child.is_named() && child.kind() == modifier)
}

/// TS `enum_body` → 枚举成员名(只看名字,忽略初始化表达式)。
fn js_enum_summary(node: TsNode<'_>, source: &str) -> Option<String> {
    let body = node.child_by_field_name("body")?;
    let mut names = Vec::new();
    for member in named_children(body) {
        match member.kind() {
            "enum_assignment" => {
                if let Some(name) = member
                    .child_by_field_name("name")
                    .and_then(|name| compact_text(&text_of(name, source)))
                {
                    names.push(name);
                }
            }
            "property_identifier"
            | "private_property_identifier"
            | "string"
            | "number"
            | "computed_property_name" => {
                if let Some(name) = compact_text(&text_of(member, source)) {
                    names.push(name);
                }
            }
            _ => {}
        }
    }
    join_summary(&names)
}

/// 对象字面量里的 `method_definition` 不是类成员,不建方法节点。
fn method_definition_outside_class(node: TsNode<'_>) -> bool {
    if node.kind() != "method_definition" && node.kind() != "method_signature" {
        return false;
    }
    let Some(parent) = node.parent() else {
        return true;
    };
    !matches!(
        parent.kind(),
        "class_body" | "interface_body" | "object_type" | "declaration_list"
    )
}

/// 名字是否以大写字母开头(JSX 组件与类型名的惯例)。
fn starts_uppercase(name: &str) -> bool {
    name.bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_uppercase())
}

// ---- 作用域标注:测试文件 / 纯类型导入 -----------------------------------------

/// 路径是否是被测试运行器直接加载的测试文件。
///
/// 与核心 `hide_tests` 的口径一致:`*.test.*`、`*.spec.*` 与 `__tests__/` 三类;
/// `tests/`、`*_test.*` 之类路径约定仍由核心的路径启发式兜底。
fn is_test_file(path: &str) -> bool {
    let path = path.replace('\\', "/");
    let file_name = path.rsplit('/').next().unwrap_or(path.as_str());
    path.split('/').any(|component| component == "__tests__")
        || file_name.contains(".test.")
        || file_name.contains(".spec.")
}

/// `import` / `export` 语句是否整体只涉及类型。
///
/// - `import type { … }` / `export type { … }`:语句级 `type` 关键字;
/// - `import { type Foo }` / `export { type X }`:所有具名说明符都带 `type`,
///   且没有默认导入/命名空间导入这类值位置;
/// - `export * from "…"`:值重导出,不是纯类型。
fn statement_is_type_only(node: TsNode<'_>) -> bool {
    if has_type_keyword(node) {
        return true;
    }
    if let Some(clause) = named_children(node)
        .into_iter()
        .find(|child| child.kind() == "export_clause")
    {
        let specifiers = named_children(clause);
        return !specifiers.is_empty()
            && specifiers
                .iter()
                .all(|specifier| has_type_keyword(*specifier));
    }
    let Some(clause) = named_children(node)
        .into_iter()
        .find(|child| child.kind() == "import_clause")
    else {
        return false;
    };
    let parts = named_children(clause);
    let has_value_part = parts.iter().any(|part| part.kind() != "named_imports");
    let mut specifiers = Vec::new();
    for part in parts {
        if part.kind() == "named_imports" {
            specifiers.extend(named_children(part));
        }
    }
    !has_value_part
        && !specifiers.is_empty()
        && specifiers
            .iter()
            .all(|specifier| has_type_keyword(*specifier))
}

/// 语句/说明符上是否带 `type` 关键字。
///
/// tree-sitter 里 `type` 是匿名 token;`export type * from "…"` 现有 grammar 会把它
/// 包进 `ERROR`,关键字本身仍在里面,不能因此漏标。
fn has_type_keyword(node: TsNode<'_>) -> bool {
    (0..node.child_count()).any(|index| {
        node.child(index).is_some_and(|child| {
            child.kind() == "type" || (child.kind() == "ERROR" && has_type_keyword(child))
        })
    })
}

/// 收集参数、局部变量与字段里的名字与类型标注。
fn collect_locals(node: TsNode<'_>, source: &str, locals: &mut LocalBindings) {
    match node.kind() {
        "required_parameter" | "optional_parameter" | "variable_declarator" => {
            let ty = node
                .child_by_field_name("type")
                .map(|ty| normalize_type(&text_of(ty, source)));
            if let Some(name) = declaration_name(node, source) {
                locals.note(&name, ty);
            }
        }
        "lexical_declaration" => {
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

/// 类型文本归一:`Foo<Bar>[]` → `Foo`(取最后一段、去掉泛型/指针/下标)。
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
