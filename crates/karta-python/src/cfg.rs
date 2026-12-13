//! Python 的业务 CFG 降级器:AST → 语言无关的 [`CfgOutline`]。
//!
//! 本文件只做 Python 自己的语法归类,控制流拼装(分支扇出、循环回边、早退终态、
//! 稳定 ID)全部交给 [`karta_core::CfgBuilder`]。
//!
//! 覆盖面:
//! - `try`/`except`/`else`/`finally`:节点不分裂,`try` 体内的 `raise` 与调用点
//!   连 `Exception` 边到匹配的 `except` 分派头;`finally` 体只降级一次(核心按
//!   路径复制节点以保留各自的终态);
//!   `else` 只在 `try` 正常完成时执行:没有 `finally` 时挂在 `try` 区域之后
//!   (其异常不再回流到 `except`),有 `finally` 时并回 `try` 体末尾以保证
//!   `try → else → finally` 的先后;
//! - `if`/`elif`/`else`:`alternative` 字段上挂着**多个**兄弟节点(第 2 个起的
//!   `elif` 与末尾 `else`),逐层嵌套成"上一路为假才求值下一路"的链;
//! - `for`/`while`(含 `else`)的迭代对象/条件在循环头之前求值;
//!   `match`/`case` 覆盖分支,非穷尽 `match` 保留"没有 case 命中"的隐式路径,
//!   单个穷尽分支不发 `Branch`(避免核心补出假的 `BranchFalse -> NormalExit`);
//! - `with` 的 `with_item`/`as_pattern` 下钻到真实调用(`db.begin()` 不丢);
//! - `raise`/`return` 落早退终态;`call_next()` 与 `yield`/`yield from` 标
//!   `Continuation`(洋葱中间件与生成器型依赖的分界点),`yield` 先下钻被求值
//!   表达式,`db.begin()` 这类挂起前副作用不丢;
//! - `attribute`/`subscript`/`unary_operator`/`as_pattern`/`pair` 等下钻
//!   (字典项按 key → value 求值顺序),注释既不生成 `ActionBlock` 也不影响分支;
//! - 嵌套 `def` 有自己的符号与 CFG,只落 `OpaqueStep`;`lambda` 同理。

use karta_core::{
    BranchSemantic, BusinessCfg, CfgBranch, CfgBuilder, CfgEffect, CfgOutline, CfgTry, EffectKind,
    FnCfgTarget, Language, Result, SourceFile, normalize_predicate, truncate_label,
};
use karta_treesitter::{TsNode, end_line_of, line_of, named_children, text_of};

/// 单步标签的最大长度。
const LABEL_CHARS: usize = 80;

/// 按目标函数降级。
pub(crate) fn lower(file: &SourceFile<'_>, targets: &[FnCfgTarget]) -> Result<Vec<BusinessCfg>> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let tree =
        karta_treesitter::parse(tree_sitter_python::LANGUAGE.into(), file.path, file.source)?;
    let mut functions = Vec::new();
    collect_functions(tree.root_node(), file.source, &mut functions);
    Ok(targets
        .iter()
        .map(|target| match pick_function(&functions, target) {
            Some(body) => Lower {
                file: file.path,
                source: file.source,
            }
            .function(body, target),
            None => BusinessCfg::opaque(
                target.fn_id.clone(),
                file.path,
                Language::Python,
                target.start_line,
                "target_not_found",
            ),
        })
        .collect())
}

/// 一个候选函数体及其行范围。
struct Function<'tree> {
    body: TsNode<'tree>,
    name: Option<String>,
    start_line: u32,
    end_line: u32,
}

/// 收集文件内全部 `def`(含嵌套)。
fn collect_functions<'tree>(node: TsNode<'tree>, source: &str, out: &mut Vec<Function<'tree>>) {
    if node.kind() == "function_definition"
        && let Some(body) = node.child_by_field_name("body")
    {
        out.push(Function {
            body,
            name: node
                .child_by_field_name("name")
                .map(|name| text_of(name, source)),
            start_line: line_of(node),
            end_line: end_line_of(node),
        });
    }
    for child in named_children(node) {
        collect_functions(child, source, out);
    }
}

/// 选中最贴合目标的函数。
///
/// 判定顺序(先按短名收敛,再按行范围定夺,最后取跨度最小的包含者):
/// 1. 短名吻合且**起止行都**吻合 —— 同名嵌套 `def` 与本函数结束行相同时,
///    必须靠起始行把它排除,否则内层会凭更小跨度抢走外层目标;
/// 2. 短名吻合且包含目标起点;
/// 3. 起始行吻合且完整覆盖目标行区间(同行内联回调的跨度更小,但覆盖不了目标行尾);
/// 4. 结束行吻合且包含目标起点;
///
/// 目标带非空短名却没有任何同名候选时直接返回 `None`,不按行号回退到同区间里的
/// 异名外层函数;没有任何一条成立时同样返回 `None`(调用方落 `OpaqueStep`),
/// 绝不把外层函数的 CFG 静默当成目标函数的 CFG。
fn pick_function<'tree>(
    functions: &[Function<'tree>],
    target: &FnCfgTarget,
) -> Option<TsNode<'tree>> {
    let named: Vec<&Function<'tree>> = functions
        .iter()
        .filter(|function| name_matches(function.name.as_deref(), &target.name))
        .collect();
    let pool: Vec<&Function<'tree>> = if named.is_empty() {
        if !target.name.trim().is_empty() {
            return None;
        }
        functions.iter().collect()
    } else {
        named
    };
    let mut best: Option<(u8, u32, TsNode<'tree>)> = None;
    for function in pool {
        let start_match = function.start_line == target.start_line;
        let end_match = function.end_line == target.end_line;
        let contains_start =
            function.start_line <= target.start_line && target.start_line <= function.end_line;
        let covers = contains_start && target.end_line <= function.end_line;
        let named_match = name_matches(function.name.as_deref(), &target.name);
        let tier = if named_match && start_match && end_match {
            4
        } else if named_match && (start_match || contains_start) {
            3
        } else if start_match && covers {
            2
        } else if end_match && contains_start {
            1
        } else {
            continue;
        };
        let span = function.end_line.saturating_sub(function.start_line);
        let better = match best {
            None => true,
            Some((best_tier, best_span, _)) => {
                tier > best_tier || (tier == best_tier && span < best_span)
            }
        };
        if better {
            best = Some((tier, span, function.body));
        }
    }
    best.map(|(_, _, body)| body)
}

/// 候选函数短名是否就是目标短名(`target.name` 带 `::` 限定名时只看末段)。
fn name_matches(candidate: Option<&str>, target: &str) -> bool {
    let Some(candidate) = candidate else {
        return false;
    };
    if candidate.is_empty() || target.is_empty() {
        return false;
    }
    let short = target.rsplit("::").next().unwrap_or(target);
    candidate == target || candidate == short
}

/// 语法归类器。
struct Lower<'a> {
    file: &'a str,
    source: &'a str,
}

impl Lower<'_> {
    /// 把一个函数体降级成完整 CFG。
    fn function(&self, body: TsNode<'_>, target: &FnCfgTarget) -> BusinessCfg {
        let outline = self.block(body);
        CfgBuilder::new(
            target.fn_id.clone(),
            self.file,
            Language::Python,
            (target.start_line, target.end_line),
        )
        .build(&outline)
    }

    // ---- 语句 -------------------------------------------------------------

    fn block(&self, node: TsNode<'_>) -> CfgOutline {
        CfgOutline::seq(
            named_children(node)
                .into_iter()
                .map(|child| self.statement(child))
                .collect(),
        )
    }

    fn statement(&self, node: TsNode<'_>) -> CfgOutline {
        match node.kind() {
            "block" | "module" => self.block(node),
            "if_statement" | "elif_clause" => self.if_statement(node),
            "for_statement" | "while_statement" => self.loop_statement(node),
            "try_statement" => self.try_statement(node),
            "match_statement" => self.match_statement(node),
            "with_statement" => self.with_statement(node),
            "assert_statement" => self.assert_statement(node),
            "return_statement" => self.return_statement(node),
            "raise_statement" => self.raise_statement(node),
            "expression_statement" | "assignment" | "augmented_assignment" => {
                self.expression_or_action(node)
            }
            // `else_clause` 自身没有控制流,体才是语句序列(`if`/`for`/`while`/`try` 共用);
            // 漏掉它会让 `else:` 里的调用、`return`/`raise` 全部退化成 `ActionBlock`。
            "else_clause" => self.else_region(node),
            // 注释既不参与控制流,也不该伪造业务操作块。
            "comment" => empty_outline(),
            "pass_statement" | "break_statement" | "continue_statement" | "global_statement"
            | "nonlocal_statement" | "delete_statement" => empty_outline(),
            // 嵌套 `def` 有自己的符号与 CFG,这里只留显式降级占位。
            "function_definition" => CfgOutline::opaque(
                line_of(node),
                header_text(&self.text(node)),
                "nested_function",
            ),
            "decorated_definition" => {
                let nested_fn = named_children(node)
                    .into_iter()
                    .any(|child| child.kind() == "function_definition");
                if nested_fn {
                    CfgOutline::opaque(
                        line_of(node),
                        header_text(&self.text(node)),
                        "nested_function",
                    )
                } else {
                    empty_outline()
                }
            }
            "class_definition" => empty_outline(),
            "lambda" => CfgOutline::opaque(line_of(node), header_text(&self.text(node)), "lambda"),
            _ => self.expression_or_action(node),
        }
    }

    /// `if`/`elif` 链:上一路为假才求值下一路,因此逐层嵌套成分支。
    ///
    /// `if_statement.fields.alternative` 是 `multiple: true` 的兄弟节点列表
    /// (第 2 个起的 `elif_clause` 与末尾 `else_clause`):只取单个必然丢分支。
    fn if_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        let condition = node.child_by_field_name("condition");
        let condition_text = condition.map(|value| self.text(value)).unwrap_or_default();
        if let Some(condition) = condition {
            items.push(self.expression(condition));
        }
        let consequence = node
            .child_by_field_name("consequence")
            .map(|body| self.statement(body))
            .unwrap_or_else(empty_outline);
        let mut branch = CfgBranch::new(
            classify(&condition_text),
            line_of(node),
            normalize_predicate(&condition_text),
            consequence,
        );
        let alternatives = children_by_field_name(node, "alternative");
        if !alternatives.is_empty() {
            branch = branch.with_alternative("", self.alternatives_region(&alternatives));
        }
        items.push(CfgOutline::Branch(Box::new(branch)));
        CfgOutline::seq(items)
    }

    /// `elif`/`else` 兄弟序列 → "上一路为假再判"的嵌套区域。
    fn alternatives_region(&self, alternatives: &[TsNode<'_>]) -> CfgOutline {
        let Some((first, rest)) = alternatives.split_first() else {
            return empty_outline();
        };
        if first.kind() == "else_clause" {
            return self.else_region(*first);
        }
        let Some(condition) = first.child_by_field_name("condition") else {
            return self.statement(*first);
        };
        let condition_text = self.text(condition);
        let consequence = first
            .child_by_field_name("consequence")
            .map(|body| self.statement(body))
            .unwrap_or_else(empty_outline);
        let mut branch = CfgBranch::new(
            classify(&condition_text),
            line_of(*first),
            normalize_predicate(&condition_text),
            consequence,
        );
        if !rest.is_empty() {
            branch = branch.with_alternative("", self.alternatives_region(rest));
        }
        CfgOutline::seq(vec![
            self.expression(condition),
            CfgOutline::Branch(Box::new(branch)),
        ])
    }

    /// `else:` 的体。
    fn else_region(&self, node: TsNode<'_>) -> CfgOutline {
        node.child_by_field_name("body")
            .map(|body| self.statement(body))
            .unwrap_or_else(empty_outline)
    }

    fn loop_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        // `while` 的条件与 `for` 的迭代对象都在循环头之前求值,调用/副作用不能丢。
        if let Some(condition) = node.child_by_field_name("condition") {
            items.push(self.expression(condition));
        }
        if let Some(iterable) = node.child_by_field_name("right") {
            items.push(self.expression(iterable));
        }
        let body = node
            .child_by_field_name("body")
            .map(|body| self.statement(body))
            .unwrap_or_else(empty_outline);
        items.push(CfgOutline::loop_region(
            line_of(node),
            header_text(&self.text(node)),
            body,
        ));
        // `for … else` / `while … else` 在循环正常结束后执行。
        if let Some(alternative) = node.child_by_field_name("alternative") {
            items.push(self.statement(alternative));
        }
        CfgOutline::seq(items)
    }

    /// `try`/`except`/`else`/`finally`:体与 `finally` 都只有一份。
    ///
    /// `else` 只在 `try` 正常完成时执行:
    /// - 没有 `finally`:`else` 体挂在 `try` 区域之后,它自己的异常不再回流到 `except`
    ///   (`try` 所有路径都终止时 `Seq` 会把不可达的 `else` 丢掉);已知近似:正常结束的
    ///   `except` 分支也会流入 `else`(核心只提供一个连续端口),`except` 以
    ///   `return`/`raise` 收尾时不存在该路径;
    /// - 有 `finally`:`else` 体并回 `try` 体末尾,保证 `try → else → finally` 的先后
    ///   (`else` 自身的异常保守地视为可被 `except` 捕获)。
    fn try_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let body = node
            .child_by_field_name("body")
            .map(|body| self.block(body))
            .unwrap_or_else(empty_outline);
        let mut else_body: Option<CfgOutline> = None;
        let mut finally_body: Option<CfgOutline> = None;
        let mut catches: Vec<(u32, String, CfgOutline)> = Vec::new();
        for child in named_children(node) {
            match child.kind() {
                "except_clause" => {
                    let label = child
                        .child_by_field_name("value")
                        .map(|value| self.text(value))
                        .unwrap_or_else(|| "except".to_string());
                    let catch_body = suite_block(child)
                        .map(|block| self.block(block))
                        .unwrap_or_else(empty_outline);
                    catches.push((line_of(child), label, catch_body));
                }
                "else_clause" => {
                    else_body = child
                        .child_by_field_name("body")
                        .map(|suite| self.statement(suite));
                }
                "finally_clause" => {
                    finally_body = suite_block(child).map(|suite| self.block(suite));
                }
                _ => {}
            }
        }
        let mut try_region = CfgTry::new(line_of(node), "", body);
        for (line, label, catch_body) in catches {
            try_region = try_region.with_catch(line, label, catch_body);
        }
        match (else_body, finally_body) {
            (Some(else_body), Some(finally_body)) => {
                try_region.body = CfgOutline::seq(vec![try_region.body, else_body]);
                CfgOutline::try_region(try_region.with_finally(finally_body))
            }
            (Some(else_body), None) => {
                CfgOutline::seq(vec![CfgOutline::try_region(try_region), else_body])
            }
            (None, Some(finally_body)) => {
                CfgOutline::try_region(try_region.with_finally(finally_body))
            }
            (None, None) => CfgOutline::try_region(try_region),
        }
    }

    fn match_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        if let Some(subject) = node.child_by_field_name("subject") {
            items.push(self.expression(subject));
        }
        let cases: Vec<TsNode<'_>> = node
            .child_by_field_name("body")
            .map(|body| {
                named_children(body)
                    .into_iter()
                    .filter(|child| child.kind() == "case_clause")
                    .collect()
            })
            .unwrap_or_default();
        let mut lowered: Vec<(String, CfgOutline)> = Vec::new();
        let mut exhaustive = false;
        for case in cases {
            let label = named_children(case)
                .into_iter()
                .filter(|child| child.kind() == "case_pattern")
                .map(|pattern| self.text(pattern))
                .collect::<Vec<_>>()
                .join(" | ");
            let guarded = case.child_by_field_name("guard").is_some();
            exhaustive |= !guarded && irrefutable_pattern(&label);
            let body = case
                .child_by_field_name("consequence")
                .map(|body| self.block(body))
                .unwrap_or_else(empty_outline);
            // 守卫(`case x if cond:`)只在这一路求值。
            let body = match case.child_by_field_name("guard") {
                Some(guard) => CfgOutline::seq(vec![self.expression(guard), body]),
                None => body,
            };
            lowered.push((label, body));
        }
        if lowered.len() == 1 && exhaustive {
            // 单个穷尽分支(如只有 `case _:`)必然命中,没有分叉可言;若仍发
            // `Branch`,核心会为零分支补一条假的 `BranchFalse -> NormalExit`。
            if let Some((_, body)) = lowered.pop() {
                items.push(body);
            }
            return CfgOutline::seq(items);
        }
        if let Some((first_label, first_body)) = lowered.first().cloned() {
            let mut branch = CfgBranch::new(
                classify(&first_label),
                line_of(node),
                format!("match ({first_label})"),
                first_body,
            );
            for (label, body) in lowered.iter().skip(1) {
                branch = branch.with_alternative(label.clone(), body.clone());
            }
            if !exhaustive {
                // 非穷尽 `match`:保留"没有 case 命中"的隐式路径,否则 `match` 之后的
                // 代码会被当成不可达删除。
                branch = branch.with_alternative("", empty_outline());
            }
            items.push(CfgOutline::Branch(Box::new(branch)));
        }
        CfgOutline::seq(items)
    }

    fn with_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let body = node.child_by_field_name("body").map(|body| body.id());
        let mut items = Vec::new();
        for child in named_children(node) {
            if Some(child.id()) == body {
                items.push(self.statement(child));
                continue;
            }
            if child.kind() == "comment" {
                continue;
            }
            // `with_clause` → `with_item`(`value` 可能包成 `as_pattern`):
            // `db.begin()` / `open(...)` 是真实副作用,不能整体折叠成一个操作块。
            items.push(self.expression_or_action(child));
        }
        if items.is_empty() {
            return empty_outline();
        }
        CfgOutline::seq(items)
    }

    fn assert_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let text = self.text(node);
        CfgOutline::branch(
            BranchSemantic::Guard,
            line_of(node),
            text.clone(),
            CfgOutline::early_exit(line_of(node), text, true),
        )
    }

    fn return_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items: Vec<CfgOutline> = named_children(node)
            .into_iter()
            .map(|child| self.expression(child))
            .collect();
        let text = self.text(node);
        items.push(CfgOutline::early_exit(
            line_of(node),
            text.clone(),
            propagates_error(&text),
        ));
        CfgOutline::seq(items)
    }

    fn raise_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items: Vec<CfgOutline> = named_children(node)
            .into_iter()
            .map(|child| self.expression(child))
            .collect();
        items.push(CfgOutline::early_exit(line_of(node), self.text(node), true));
        CfgOutline::seq(items)
    }

    // ---- 表达式 -----------------------------------------------------------

    fn expression(&self, node: TsNode<'_>) -> CfgOutline {
        match node.kind() {
            "call" => self.call(node),
            // `yield` 是生成器型依赖(FastAPI `Depends`)与流式响应的续体点。
            // `yield expr`/`yield from expr` 先求值被 yield 的表达式(`db.begin()`
            // 这类副作用在挂起之前已经发生),续体节点只标记分界点。
            "yield" => {
                let mut items: Vec<CfgOutline> = named_children(node)
                    .into_iter()
                    .map(|child| self.expression(child))
                    .collect();
                items.push(CfgOutline::continuation(
                    line_of(node),
                    truncate_label(&self.text(node), LABEL_CHARS),
                ));
                CfgOutline::seq(items)
            }
            // 字典项:`{key: value}`,key 先于 value 求值。
            "pair" => {
                let mut items: Vec<CfgOutline> = Vec::with_capacity(2);
                if let Some(key) = node.child_by_field_name("key") {
                    items.push(self.expression(key));
                }
                if let Some(value) = node.child_by_field_name("value") {
                    items.push(self.expression(value));
                }
                if items.is_empty() {
                    self.children(node)
                } else {
                    CfgOutline::seq(items)
                }
            }
            "lambda" => CfgOutline::opaque(line_of(node), header_text(&self.text(node)), "lambda"),
            // 包装/容器节点:只有下钻才能拿到内部调用(`a().b`、`cache[key()]`、`-f(x)`)。
            "argument_list"
            | "list"
            | "set"
            | "dictionary"
            | "tuple"
            | "parenthesized_expression"
            | "comparison_operator"
            | "boolean_operator"
            | "binary_operator"
            | "not_operator"
            | "conditional_expression"
            | "named_expression"
            | "await"
            | "attribute"
            | "subscript"
            | "unary_operator"
            | "as_pattern"
            | "with_clause"
            | "with_item"
            | "if_clause"
            | "expression_statement"
            | "assignment"
            | "augmented_assignment" => self.children(node),
            _ => empty_outline(),
        }
    }

    fn expression_or_action(&self, node: TsNode<'_>) -> CfgOutline {
        let outline = self.expression(node);
        if outline.is_empty() {
            CfgOutline::action(line_of(node), self.text(node))
        } else {
            outline
        }
    }

    fn children(&self, node: TsNode<'_>) -> CfgOutline {
        CfgOutline::seq(
            named_children(node)
                .into_iter()
                .map(|child| self.expression(child))
                .collect(),
        )
    }

    fn call(&self, node: TsNode<'_>) -> CfgOutline {
        let callee = node
            .child_by_field_name("function")
            .map(|function| self.callee_name(function));
        let text = self.text(node);
        if is_continuation_callee(callee.as_deref()) {
            return CfgOutline::continuation(line_of(node), truncate_label(&text, LABEL_CHARS));
        }
        match callee.as_deref().and_then(effect_of) {
            Some(kind) => CfgOutline::effect(
                line_of(node),
                truncate_label(&text, LABEL_CHARS),
                CfgEffect::new(kind, ""),
            ),
            None => CfgOutline::call(line_of(node), text, callee),
        }
    }

    fn callee_name(&self, node: TsNode<'_>) -> String {
        match node.kind() {
            "attribute" => node
                .child_by_field_name("attribute")
                .map(|attribute| self.text(attribute))
                .unwrap_or_else(|| self.text(node)),
            _ => self.text(node),
        }
    }

    fn text(&self, node: TsNode<'_>) -> String {
        text_of(node, self.source)
    }
}

/// 同一字段名可以挂多个兄弟节点(`if` 的多个 `elif`/`else`)。
fn children_by_field_name<'tree>(node: TsNode<'tree>, field: &str) -> Vec<TsNode<'tree>> {
    let mut cursor = node.walk();
    node.children_by_field_name(field, &mut cursor).collect()
}

/// 无守卫的通配/捕获模式(`_`、裸名字)覆盖全部取值:`match` 因此是穷尽的。
fn irrefutable_pattern(label: &str) -> bool {
    let text = label.trim();
    let Some(first) = text.chars().next() else {
        return false;
    };
    if !(first.is_alphabetic() || first == '_') {
        return false;
    }
    if !text.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
        return false;
    }
    !matches!(
        text.to_ascii_lowercase().as_str(),
        "true" | "false" | "none"
    )
}

/// ASGI 中间件的 `await call_next(request)`:洋葱模型的分界点。
fn is_continuation_callee(callee: Option<&str>) -> bool {
    callee.is_some_and(|callee| callee.eq_ignore_ascii_case("call_next"))
}

/// 空顺序块。
fn empty_outline() -> CfgOutline {
    CfgOutline::seq(Vec::new())
}

/// `except_clause`/`finally_clause` 的体:无名 `block` 子节点。
fn suite_block<'tree>(node: TsNode<'tree>) -> Option<TsNode<'tree>> {
    named_children(node)
        .into_iter()
        .find(|child| child.kind() == "block")
}

/// 取节点文本里第一个 `:` 或换行前的头部。
fn header_text(text: &str) -> String {
    let head = text.split('\n').next().unwrap_or(text);
    truncate_label(head.trim().trim_end_matches(':'), LABEL_CHARS)
}

/// `return …`/`raise …` 携带错误的文本线索。
fn propagates_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("raise") || lower.contains("error") || lower.contains("exception")
}

/// 条件谓词 → 业务语义。
fn classify(text: &str) -> BranchSemantic {
    let lower = text.to_ascii_lowercase();
    if ["token", "auth", "permission", "role", "session", "login"]
        .iter()
        .any(|keyword| lower.contains(keyword))
    {
        BranchSemantic::AuthCheck
    } else if lower.contains("cache") {
        BranchSemantic::CacheCheck
    } else if ["is none", "is not none", "== none", "!= none"]
        .iter()
        .any(|keyword| lower.contains(keyword))
    {
        BranchSemantic::NullCheck
    } else if ["error", "exception", "fail"]
        .iter()
        .any(|keyword| lower.contains(keyword))
    {
        BranchSemantic::ErrorCheck
    } else if ["limit", "valid", "empty", "len("]
        .iter()
        .any(|keyword| lower.contains(keyword))
    {
        BranchSemantic::Guard
    } else {
        BranchSemantic::BizRule
    }
}

/// 事务/事件原语的启发式识别(资源名留空,由 ICFG 结合实参补齐)。
fn effect_of(callee: &str) -> Option<EffectKind> {
    match callee.to_ascii_lowercase().as_str() {
        "commit" => Some(EffectKind::TxCommit),
        "rollback" => Some(EffectKind::TxRollback),
        "begin" | "begin_nested" => Some(EffectKind::TxBegin),
        "savepoint" => Some(EffectKind::TxSavepoint),
        "publish" | "emit" => Some(EffectKind::EventEmit),
        _ => None,
    }
}

/// 单测:验证 `try/except/finally` 单副本、早退与循环回边。
#[cfg(test)]
mod tests {
    use super::*;
    use karta_core::{CfgEdgeKind, CfgNodeKind};

    fn lower_source(source: &str, target: FnCfgTarget) -> BusinessCfg {
        let file = SourceFile {
            path: "service.py",
            source,
            language: Language::Python,
        };
        let mut cfgs = lower(&file, std::slice::from_ref(&target)).expect("降级失败");
        assert_eq!(cfgs.len(), 1);
        cfgs.remove(0)
    }

    fn labels(cfg: &BusinessCfg) -> Vec<String> {
        cfg.nodes.iter().map(|node| node.label.clone()).collect()
    }

    fn has_label(cfg: &BusinessCfg, needle: &str) -> bool {
        cfg.nodes.iter().any(|node| node.label.contains(needle))
    }

    fn action_blocks(cfg: &BusinessCfg) -> Vec<String> {
        cfg.nodes
            .iter()
            .filter(|node| node.kind == CfgNodeKind::ActionBlock)
            .map(|node| node.label.clone())
            .collect()
    }

    fn count_edges(cfg: &BusinessCfg, kind: CfgEdgeKind) -> usize {
        cfg.edges.iter().filter(|edge| edge.kind == kind).count()
    }

    #[test]
    fn try_except_finally_keeps_single_copy() {
        let source = r#"
def create(req):
    try:
        user = repo.find(req.id)
        if user is None:
            raise NotFound("missing")
        audit.log("ok")
        return user
    except NotFound as cause:
        return None
    finally:
        metrics.inc()
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("service.py::create", "create", 2, 13),
        );
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.label.starts_with("audit.log("))
                .count(),
            1
        );
        // `finally` 体在源码里只有一份;核心会按"每条早退各自走一遍 `finally`"
        // 复制节点以保留各自的终态语义,因此这里只断言来源唯一(同一行)。
        let finally_nodes: Vec<&karta_core::CfgNode> = cfg
            .nodes
            .iter()
            .filter(|node| node.label.starts_with("metrics.inc("))
            .collect();
        assert!(
            !finally_nodes.is_empty(),
            "finally 调用不能丢:{:?}",
            labels(&cfg)
        );
        assert!(
            finally_nodes.iter().all(|node| node.line == 12),
            "finally 体必须来自同一处源码:{:?}",
            labels(&cfg)
        );
        let call = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("repo.find("))
            .expect("缺少 try 体内调用");
        assert!(call.may_throw);
        let catch_head = cfg
            .nodes
            .iter()
            .find(|node| node.label == "NotFound as cause")
            .expect("缺少 except 分派头");
        assert_eq!(catch_head.branch_semantic, Some(BranchSemantic::ErrorCheck));
        assert!(
            cfg.outgoing(&call.id)
                .any(|edge| edge.dst == catch_head.id && edge.kind == CfgEdgeKind::Exception)
        );
        let early = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::EarlyExit && node.label.contains("raise"))
            .expect("缺少 raise 早退");
        assert!(early.propagates_error);
        // `finally` 必须挂在路径汇合之后:每个副本都至少有一条入边(不能是孤立节点)。
        assert!(
            finally_nodes
                .iter()
                .all(|node| cfg.incoming(&node.id).count() >= 1),
            "finally 必须挂在汇合之后:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn loops_match_and_null_checks_are_structured() {
        let source = r#"
def run(items, value):
    for item in items:
        use(item)
    if value is None:
        return None
    match value:
        case 1:
            handle()
        case _:
            other()
"#;
        let cfg = lower_source(source, FnCfgTarget::new("service.py::run", "run", 2, 12));
        assert!(
            cfg.edges
                .iter()
                .any(|edge| edge.kind == CfgEdgeKind::LoopBack && edge.is_back_edge)
        );
        let heads: Vec<&karta_core::CfgNode> = cfg
            .nodes
            .iter()
            .filter(|node| node.kind == CfgNodeKind::BranchHead)
            .collect();
        assert!(
            heads
                .iter()
                .any(|head| head.branch_semantic == Some(BranchSemantic::NullCheck))
        );
        assert_eq!(
            cfg.edges
                .iter()
                .filter(|edge| edge.kind == CfgEdgeKind::BranchCase)
                .count(),
            2
        );
    }

    #[test]
    fn elif_chain_and_else_keep_every_branch() {
        let source = r#"
def run(value):
    if value is None:
        return null_branch()
    elif value < 0:
        return negative()
    elif value == 0:
        return zero()
    else:
        return positive()
"#;
        let cfg = lower_source(source, FnCfgTarget::new("service.py::run", "run", 2, 10));
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        assert!(
            action_blocks(&cfg).is_empty(),
            "elif/else 不该退化成操作块:{:?}",
            labels(&cfg)
        );
        let heads = cfg
            .nodes
            .iter()
            .filter(|node| node.kind == CfgNodeKind::BranchHead)
            .count();
        assert_eq!(heads, 3, "每个 `if`/`elif` 各一个分支头:{:?}", labels(&cfg));
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchTrue), 3);
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchFalse), 3);
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchCase), 0);
        for call in ["null_branch()", "negative()", "zero()", "positive()"] {
            assert!(
                has_label(&cfg, call),
                "缺少 {call} 分支的调用:{:?}",
                labels(&cfg)
            );
        }
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.kind == CfgNodeKind::EarlyExit)
                .count(),
            4
        );
    }

    #[test]
    fn else_clause_body_is_lowered() {
        let source = r#"
def pick(flag):
    if flag:
        # 命中
        return yes()
    else:
        # 未命中
        return no()
"#;
        let cfg = lower_source(source, FnCfgTarget::new("service.py::pick", "pick", 2, 8));
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        assert!(has_label(&cfg, "yes()"), "{:?}", labels(&cfg));
        assert!(has_label(&cfg, "no()"), "{:?}", labels(&cfg));
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchTrue), 1);
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchFalse), 1);
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.kind == CfgNodeKind::EarlyExit)
                .count(),
            2
        );
    }

    #[test]
    fn loop_iterables_and_else_are_lowered() {
        let source = r#"
def scan(items, cache):
    for item in repo.list(items):
        use(item)
    else:
        audit.empty()
    while pending():
        step()
    else:
        audit.done()
"#;
        let cfg = lower_source(source, FnCfgTarget::new("service.py::scan", "scan", 2, 10));
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        for call in [
            "repo.list(items)",
            "use(item)",
            "audit.empty()",
            "pending()",
            "step()",
            "audit.done()",
        ] {
            assert!(has_label(&cfg, call), "缺少 {call}:{:?}", labels(&cfg));
        }
        assert_eq!(count_edges(&cfg, CfgEdgeKind::LoopBack), 2);
        assert!(
            action_blocks(&cfg).is_empty(),
            "for/while 的 `else` 不该退化成操作块:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn with_items_and_as_pattern_drill_into_calls() {
        let source = r#"
def save(db, path):
    with db.begin() as tx:
        tx.commit()
    with (open(path) as handle, open_table() as other):
        use(handle, other)
"#;
        let cfg = lower_source(source, FnCfgTarget::new("service.py::save", "save", 2, 6));
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        let begin = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("db.begin("))
            .expect("with_item/as_pattern 丢了 db.begin()");
        assert_eq!(begin.kind, CfgNodeKind::EffectPrim);
        assert!(
            begin
                .effects
                .iter()
                .any(|effect| effect.kind == EffectKind::TxBegin)
        );
        let commit = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("tx.commit("))
            .expect("缺少 with 体内的提交");
        assert!(
            commit
                .effects
                .iter()
                .any(|effect| effect.kind == EffectKind::TxCommit)
        );
        assert!(has_label(&cfg, "open(path)"), "{:?}", labels(&cfg));
        assert!(has_label(&cfg, "open_table()"), "{:?}", labels(&cfg));
        assert!(has_label(&cfg, "use(handle, other)"), "{:?}", labels(&cfg));
    }

    #[test]
    fn try_except_else_keeps_else_off_the_except_path() {
        let source = r#"
def save(req):
    try:
        repo.write(req)
    except DbError as cause:
        return 503
    else:
        audit.ok()
    return 200
"#;
        let cfg = lower_source(source, FnCfgTarget::new("service.py::save", "save", 2, 9));
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        let write = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("repo.write("))
            .expect("缺少 try 体内调用");
        let catch_head = cfg
            .nodes
            .iter()
            .find(|node| node.label == "DbError as cause")
            .expect("缺少 except 分派头");
        assert!(
            cfg.outgoing(&write.id)
                .any(|edge| edge.dst == catch_head.id && edge.kind == CfgEdgeKind::Exception)
        );
        let audit = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("audit.ok("))
            .expect("else 体的调用丢了(不该退化成一个操作块)");
        assert_eq!(audit.line, 8, "else 体必须单独降级:{:?}", labels(&cfg));
        assert!(
            !cfg.outgoing(&audit.id)
                .any(|edge| edge.kind == CfgEdgeKind::Exception),
            "`else` 在 `try` 区域之外,它自己的异常不该回流到 except:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.normal_exit.is_none(),
            "`try`/`except`/`else` 都以 return 收尾,不该有正常出口:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn try_except_else_finally_keeps_try_else_finally_order() {
        let source = r#"
def save(req):
    try:
        repo.write(req)
    except DbError:
        audit.fail()
    else:
        audit.ok()
    finally:
        release()
"#;
        let cfg = lower_source(source, FnCfgTarget::new("service.py::save", "save", 2, 10));
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        for call in ["repo.write(req)", "audit.fail()", "audit.ok()", "release()"] {
            assert_eq!(
                cfg.nodes
                    .iter()
                    .filter(|node| node.label.starts_with(call))
                    .count(),
                1,
                "{call} 必须单副本:{:?}",
                labels(&cfg)
            );
        }
        let ok = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("audit.ok("))
            .expect("缺少 else 体");
        let release = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("release("))
            .expect("缺少 finally 体");
        assert!(
            ok.line < release.line,
            "`else` 必须先于 `finally` 执行:{:?}",
            labels(&cfg)
        );
        assert!(cfg.incoming(&release.id).count() >= 2);
    }

    #[test]
    fn nested_def_is_opaque_instead_of_an_action_block() {
        let source = r#"
def outer(items):
    def inner(item):
        return item
    return inner(items[0])
"#;
        let cfg = lower_source(source, FnCfgTarget::new("service.py::outer", "outer", 2, 5));
        let opaque = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::OpaqueStep)
            .expect("嵌套 def 必须留显式降级占位");
        assert_eq!(opaque.opaque_reason.as_deref(), Some("nested_function"));
        assert!(
            !action_blocks(&cfg)
                .iter()
                .any(|label| label.contains("def inner")),
            "嵌套 def 不能折叠成业务操作块:{:?}",
            labels(&cfg)
        );
        assert!(has_label(&cfg, "inner(items[0])"), "{:?}", labels(&cfg));
    }

    #[test]
    fn attribute_subscript_and_unary_drill_into_calls() {
        let source = r#"
def load(cache, index):
    first = cache.lookup(index)
    second = cache[lookup(index)]
    third = -compute(index)
    return first
"#;
        let cfg = lower_source(source, FnCfgTarget::new("service.py::load", "load", 2, 6));
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        assert!(has_label(&cfg, "cache.lookup(index)"), "{:?}", labels(&cfg));
        // 下标/一元运算里的调用要单独成点:`cache[lookup(index)]` 不能只折叠成一个操作块。
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::CallSite && node.label == "lookup(index)"),
            "subscript 里的调用不该丢:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::CallSite && node.label == "compute(index)"),
            "unary_operator 里的调用不该丢:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn call_next_and_yield_are_continuations() {
        let source = r#"
async def middleware(request, call_next):
    response = await call_next(request)
    response.headers["x"] = "1"
    return response
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("service.py::middleware", "middleware", 2, 5),
        );
        assert_eq!(cfg.continuation_ids.len(), 1, "{:?}", labels(&cfg));
        let continuation = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::Continuation)
            .expect("call_next 必须标续体");
        assert_eq!(continuation.label, "call_next(request)");
        let split = karta_core::split_onion_cfg(&cfg);
        assert!(
            split.has_post_phase,
            "续体之后必须还有 PostPhase:{:?}",
            labels(&cfg)
        );

        let generator = r#"
def dependency(db):
    yield db
    audit.close()
"#;
        let cfg = lower_source(
            generator,
            FnCfgTarget::new("service.py::dependency", "dependency", 2, 4),
        );
        let continuation = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::Continuation)
            .expect("yield 必须标续体");
        assert_eq!(continuation.label, "yield db");
        assert!(karta_core::split_onion_cfg(&cfg).has_post_phase);
    }

    #[test]
    fn yield_drills_into_the_yielded_expression_before_the_continuation() {
        let source = r#"
def dependency(db):
    yield db.begin()
    audit.close()
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("service.py::dependency", "dependency", 2, 4),
        );
        let begin = cfg
            .nodes
            .iter()
            .find(|node| node.label == "db.begin()")
            .expect("yield 的被求值表达式丢了 db.begin()");
        assert_eq!(begin.kind, CfgNodeKind::EffectPrim);
        assert!(
            begin
                .effects
                .iter()
                .any(|effect| effect.kind == EffectKind::TxBegin),
            "yield 表达式里的 TxBegin 不能丢:{:?}",
            begin.effects
        );
        let continuation = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::Continuation)
            .expect("yield 必须标续体");
        assert_eq!(continuation.label, "yield db.begin()");
        assert_eq!(cfg.continuation_ids.len(), 1, "{:?}", labels(&cfg));
        // 被 yield 的表达式先求值,续体才是挂起分界点。
        let begin_at = cfg
            .nodes
            .iter()
            .position(|node| node.id == begin.id)
            .expect("db.begin() 节点必须存在");
        let continuation_at = cfg
            .nodes
            .iter()
            .position(|node| node.id == continuation.id)
            .expect("yield 续体节点必须存在");
        assert!(
            begin_at < continuation_at,
            "db.begin() 必须先于 yield 续体:{:?}",
            labels(&cfg)
        );
        assert!(
            karta_core::split_onion_cfg(&cfg).has_post_phase,
            "yield 之后必须还有 PostPhase:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn yield_from_drills_into_the_delegated_iterable() {
        let source = r#"
def stream(items):
    yield from repo.list(items)
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("service.py::stream", "stream", 2, 3),
        );
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::CallSite && node.label == "repo.list(items)"),
            "yield from 的迭代对象丢了内部调用:{:?}",
            labels(&cfg)
        );
        let continuation = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::Continuation)
            .expect("yield from 必须标续体");
        assert_eq!(continuation.label, "yield from repo.list(items)");
    }

    #[test]
    fn dictionary_pairs_drill_into_key_then_value_calls() {
        let source = r#"
def save(repo, id):
    payload = {"user": repo.find(id)}
    return {make_key(id): load(id)}
"#;
        let cfg = lower_source(source, FnCfgTarget::new("service.py::save", "save", 2, 4));
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::CallSite && node.label == "repo.find(id)"),
            "dictionary pair 的 value 调用不该丢:{:?}",
            labels(&cfg)
        );
        let key = cfg
            .nodes
            .iter()
            .position(|node| node.label == "make_key(id)")
            .expect("pair 的 key 调用不该丢");
        let value = cfg
            .nodes
            .iter()
            .position(|node| node.label == "load(id)")
            .expect("pair 的 value 调用不该丢");
        assert!(key < value, "key 必须先于 value 求值:{:?}", labels(&cfg));
    }

    #[test]
    fn extracted_functions_are_lowerable_by_their_symbol_ranges() {
        use karta_core::{Extractor, NodeKind};

        let source = r#"
def audit(fn):
    def wrapped(*args):
        return fn(*args)
    return wrapped

class Repo:
    def find(self, id):
        return self.db.get(id)

    @audit
    def save(self, id):
        return self.find(id)

@audit
def create(repo: Repo, id):
    if id is None:
        raise ValueError("missing")
    return repo.find(id)

async def middleware(request, call_next):
    return await call_next(request)

def outer(items):
    def inner(item):
        return item
    return inner(items[0])
"#;
        let file = SourceFile {
            path: "service.py",
            source,
            language: Language::Python,
        };
        let fragment = crate::PythonExtractor::new()
            .extract(&file)
            .expect("抽取失败");
        let targets: Vec<FnCfgTarget> = fragment
            .nodes
            .iter()
            .filter(|node| matches!(node.kind, NodeKind::Function | NodeKind::Method))
            .map(|node| {
                FnCfgTarget::new(
                    node.id.clone(),
                    node.label.clone(),
                    node.line,
                    node.end_line,
                )
            })
            .collect();
        // 嵌套 `def`(wrapped/inner)没有独立符号节点,提取器只给 6 个可降级目标。
        assert_eq!(targets.len(), 6, "夹具函数数变了:{targets:?}");
        let cfgs = lower(&file, &targets).expect("降级失败");
        for (cfg, target) in cfgs.iter().zip(&targets) {
            assert_eq!(cfg.fn_id, target.fn_id);
            assert!(
                cfg.nodes
                    .iter()
                    .all(|node| node.opaque_reason.as_deref() != Some("target_not_found")),
                "{} 没能按符号行区间选回自己:{:?}",
                target.fn_id,
                labels(cfg)
            );
        }
    }

    #[test]
    fn pick_function_settles_nested_definitions_by_name_and_end_line() {
        let source = r#"
def run():
    def run(item):
        return item
    return run(1)
"#;
        let outer = lower_source(source, FnCfgTarget::new("service.py::run", "run", 2, 5));
        assert!(
            has_label(&outer, "run(1)"),
            "外层目标选错:{:?}",
            labels(&outer)
        );

        let inner = lower_source(
            source,
            FnCfgTarget::new("service.py::run.inner", "run", 3, 4),
        );
        assert!(
            !has_label(&inner, "run(1)"),
            "内层目标不该拿到外层的 CFG:{:?}",
            labels(&inner)
        );
        assert!(
            inner
                .nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::EarlyExit && node.label == "return item"),
            "{:?}",
            labels(&inner)
        );
    }

    #[test]
    fn nested_def_sharing_the_outer_end_line_does_not_steal_the_target() {
        let source = r#"
def run():
    def run():
        return leaked()
"#;
        let outer = lower_source(source, FnCfgTarget::new("service.py::run", "run", 2, 4));
        assert!(
            !has_label(&outer, "leaked()"),
            "同结束行的内层同名 def 抢走了外层目标:{:?}",
            labels(&outer)
        );
        assert!(
            outer.nodes.iter().any(|node| {
                node.kind == CfgNodeKind::OpaqueStep
                    && node.opaque_reason.as_deref() == Some("nested_function")
            }),
            "外层目标应保留嵌套 def 的降级占位:{:?}",
            labels(&outer)
        );

        let inner = lower_source(source, FnCfgTarget::new("service.py::run.run", "run", 3, 4));
        assert!(
            has_label(&inner, "leaked()"),
            "内层目标自己仍要选中:{:?}",
            labels(&inner)
        );
    }

    #[test]
    fn unknown_target_name_never_falls_back_to_a_line_matched_function() {
        let source = r#"
def outer(items):
    first = items[0]
    return transform(first)
"#;
        let cfg = lower_source(
            source,
            // 起止行与 `outer` 完全一致,但短名不同:不能按行号回退到异名函数。
            FnCfgTarget::new("service.py::outer.renamed", "renamed", 2, 4),
        );
        assert!(
            cfg.has_opaque,
            "异名目标不该拿到 outer 的 CFG:{:?}",
            labels(&cfg)
        );
        let opaque = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::OpaqueStep)
            .expect("找不到目标时必须显式降级");
        assert_eq!(opaque.opaque_reason.as_deref(), Some("target_not_found"));
        assert!(
            !has_label(&cfg, "transform(first)"),
            "异名目标不能拿到按行匹配到的外层函数:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn target_inside_a_function_without_its_own_entry_stays_opaque() {
        let source = r#"
def outer(items):
    first = items[0]
    second = transform(first)
    return second
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("service.py::outer.missing", "missing", 3, 3),
        );
        let opaque = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::OpaqueStep)
            .expect("找不到目标时必须显式降级");
        assert_eq!(opaque.opaque_reason.as_deref(), Some("target_not_found"));
    }

    #[test]
    fn comments_never_become_action_blocks() {
        let source = r#"
def run(items):
    # 取数
    first = items.pop()
    # 写回
    return first
"#;
        let cfg = lower_source(source, FnCfgTarget::new("service.py::run", "run", 2, 6));
        assert!(
            !labels(&cfg).iter().any(|label| label.starts_with('#')),
            "注释不该进入 CFG:{:?}",
            labels(&cfg)
        );
        assert!(
            action_blocks(&cfg).is_empty(),
            "注释不该伪造操作块:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn non_exhaustive_match_keeps_the_implicit_path() {
        let source = r#"
def classify(value):
    match value:
        case 1:
            return one()
        case 2:
            return two()
    audit.log(value)
    return fallback()
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("service.py::classify", "classify", 2, 8),
        );
        assert!(
            has_label(&cfg, "audit.log(value)"),
            "非穷尽 match 之后的代码被当成不可达:{:?}",
            labels(&cfg)
        );
        assert!(has_label(&cfg, "fallback()"), "{:?}", labels(&cfg));
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.kind == CfgNodeKind::EarlyExit)
                .count(),
            3
        );

        // 单个非穷尽分支同样保留"没有 case 命中"的隐式路径(不能被
        // `len() == 1 && exhaustive` 的短路连带吞掉)。
        let single = r#"
def classify(value):
    match value:
        case 1:
            return one()
    audit.log(value)
    return fallback()
"#;
        let cfg = lower_source(
            single,
            FnCfgTarget::new("service.py::classify", "classify", 2, 7),
        );
        assert!(
            has_label(&cfg, "audit.log(value)"),
            "单个非穷尽 case 之后的代码被当成不可达:{:?}",
            labels(&cfg)
        );
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchFalse), 1);
    }

    #[test]
    fn exhaustive_match_has_no_normal_exit() {
        let source = r#"
def classify(value):
    match value:
        case 1:
            return one()
        case _:
            return other()
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("service.py::classify", "classify", 2, 6),
        );
        assert!(
            cfg.normal_exit.is_none(),
            "穷尽 match 不该有正常出口:{:?}",
            labels(&cfg)
        );
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchCase), 2);
    }

    #[test]
    fn single_exhaustive_match_case_has_no_fabricated_false_branch() {
        let source = r#"
def classify(value):
    match value:
        case _:
            return other()
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("service.py::classify", "classify", 2, 5),
        );
        assert!(
            cfg.normal_exit.is_none(),
            "单个穷尽 match 分支不该有正常出口:{:?}",
            labels(&cfg)
        );
        assert_eq!(
            count_edges(&cfg, CfgEdgeKind::BranchFalse),
            0,
            "单个穷尽分支不该捏造 BranchFalse:{:?}",
            labels(&cfg)
        );
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.kind == CfgNodeKind::BranchHead)
                .count(),
            0,
            "单个穷尽分支没有分叉可画:{:?}",
            labels(&cfg)
        );
        assert!(has_label(&cfg, "other()"), "{:?}", labels(&cfg));

        // 分支体正常结束:后续语句仍然可达,且不出现假 `BranchFalse -> NormalExit`。
        let fallthrough = r#"
def classify(value):
    match value:
        case _:
            handle(value)
    audit.done()
"#;
        let cfg = lower_source(
            fallthrough,
            FnCfgTarget::new("service.py::classify", "classify", 2, 5),
        );
        assert!(has_label(&cfg, "handle(value)"), "{:?}", labels(&cfg));
        assert!(has_label(&cfg, "audit.done()"), "{:?}", labels(&cfg));
        assert!(
            cfg.normal_exit.is_some(),
            "穷尽 match 正常落空后仍有正常出口:{:?}",
            labels(&cfg)
        );
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchFalse), 0);
    }

    #[test]
    fn lambda_and_with_are_safe() {
        let source = r#"
def run(path):
    with open(path) as handle:
        read(handle)
    handler = lambda value: value
    return handler
"#;
        let cfg = lower_source(source, FnCfgTarget::new("service.py::run", "run", 2, 7));
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::OpaqueStep)
        );
        assert!(cfg.nodes.iter().any(|node| node.label.starts_with("read(")));
    }
}
