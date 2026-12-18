//! Java 的业务 CFG 降级器:AST → 语言无关的 [`CfgOutline`]。
//!
//! 本文件只做 Java 自己的语法归类,控制流拼装(分支扇出、循环回边、早退终态、
//! 稳定 ID)全部交给 [`karta_analysis::CfgBuilder`]。
//!
//! 覆盖面:
//! - `try`/`try-with-resources` + 多路 `catch` + `finally`:严格节点不分裂,
//!   `try` 体内的显式 `throw` 与调用点连 `Exception` 边到匹配的 `catch` 分派头,
//!   资源打开(`try (var in = open())`)发生在 `try` 内,因此也在 `CfgTry` 内;
//!   `finally` 只有一份,挂在正常出口与异常分支出口汇合之后;
//! - `if`/`switch`/`for`/增强 `for`/`while`/`do` 覆盖分支与回边;循环的初始化、
//!   迭代源(`for (var item : repo.list())`)与 `update` 表达式都不丢弃;
//! - 经典冒号 `switch` 的穿透按真实语义合并(只有标签的 `case` 穿透到下一组,末尾
//!   没有终止语句的分支把后续分支体并进来),没有 `default` 时保留"没有 case 命中"
//!   的隐式后续路径,不把 `switch` 之后的保存与 `return` 当不可达删掉;
//! - `chain.doFilter(request, response)` 标成 [`karta_analysis::CfgNodeKind::Continuation`]:
//!   Servlet `Filter` 的洋葱续体锚点(`split_onion_cfg` 的生产输入);
//! - 目标函数按 `name` + 行区间(`start_line`/`end_line`)选取:内联回调、局部类
//!   方法、紧凑构造器都不会被"包含回退"错选,名字不符时宁可显式降级;
//! - `throw`/`return` 落早退终态;`super(...)`/`this(...)`/`yield expr` 保留调用点;
//! - 注释是具名 extra 节点:既不折叠成 `ActionBlock`,也不打断 `else`/`switch`/语句;
//! - `lambda` 等未覆盖语法安全落 `OpaqueStep`。

use karta_analysis::{
    BranchSemantic, BusinessCfg, CfgBranch, CfgBuilder, CfgEffect, CfgOutline, CfgTry, FnCfgTarget,
    normalize_predicate, truncate_label,
};
use karta_index::SourceFile;
use karta_model::{EffectKind, Language, Result};
use karta_treesitter::{TsNode, end_line_of, line_of, named_children, text_of};

/// 单步标签的最大长度。
const LABEL_CHARS: usize = 80;
/// `switch` 穿透合并的最大连续层数(防御深链线性膨胀,超出后退化为不合并)。
const FALLTHROUGH_LIMIT: usize = 8;

/// 按目标函数降级。
pub(crate) fn lower(file: &SourceFile<'_>, targets: &[FnCfgTarget]) -> Result<Vec<BusinessCfg>> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let tree = karta_treesitter::parse(tree_sitter_java::LANGUAGE.into(), file.path, file.source)?;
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
                Language::Java,
                target.start_line,
                "target_not_found",
            ),
        })
        .collect())
}

/// 一个候选函数体及其名字与行范围。
struct Function<'tree> {
    body: TsNode<'tree>,
    name: String,
    start_line: u32,
    end_line: u32,
}

/// 收集文件内全部方法、构造器与紧凑构造器(`record Point { Point { … } }`)。
fn collect_functions<'tree>(node: TsNode<'tree>, source: &str, out: &mut Vec<Function<'tree>>) {
    if matches!(
        node.kind(),
        "method_declaration" | "constructor_declaration" | "compact_constructor_declaration"
    ) && let Some(body) = node.child_by_field_name("body")
    {
        out.push(Function {
            body,
            name: node
                .child_by_field_name("name")
                .map(|name| text_of(name, source))
                .unwrap_or_default(),
            start_line: line_of(node),
            end_line: end_line_of(node),
        });
    }
    for child in named_children(node) {
        collect_functions(child, source, out);
    }
}

/// 选中最贴合目标函数的候选(`name` 优先,再用 `start_line`/`end_line` 收口)。
///
/// 排序口径(逐级比较,末级用收集顺序兜底,结果确定):
/// 1. 匹配等级:名字命中且起始行相等 → 名字命中且行区间覆盖目标起点 →
///    名字唯一但行区间不覆盖(记行口径偏差,如注解/宏);
/// 2. 结束行距离 `|候选结束行 - 目标结束行|`:同名同起点(内联回调、局部类方法)
///    靠它选中真正的目标,而不是跨度更小的内联回调;
/// 3. 行跨度、收集顺序。
///
/// 名字对不上的候选一律不取(目标没有名字时才退回纯行区间匹配):宁可生成
/// `target_not_found` 的显式降级,也不静默返回外层函数的 CFG。
fn pick_function<'tree>(
    functions: &[Function<'tree>],
    target: &FnCfgTarget,
) -> Option<TsNode<'tree>> {
    let check_name = !target.name.trim().is_empty();
    let name_only_count = functions
        .iter()
        .filter(|function| same_name(&function.name, &target.name))
        .count();
    let mut ranked: Vec<(u8, u32, u32, usize)> = Vec::new();
    for (index, function) in functions.iter().enumerate() {
        let exact = function.start_line == target.start_line;
        let contains =
            function.start_line <= target.start_line && target.start_line <= function.end_line;
        let rank = if check_name {
            match (
                same_name(&function.name, &target.name),
                exact,
                contains,
                name_only_count,
            ) {
                (true, true, _, _) => 0,
                (true, false, true, _) => 1,
                (true, false, false, 1) => 2,
                _ => continue,
            }
        } else if exact {
            0
        } else if contains {
            1
        } else {
            continue;
        };
        let end_distance = if target.end_line == 0 {
            0
        } else {
            function.end_line.abs_diff(target.end_line)
        };
        let span = function.end_line.saturating_sub(function.start_line);
        ranked.push((rank, end_distance, span, index));
    }
    ranked.sort_unstable();
    ranked
        .first()
        .and_then(|(_, _, _, index)| functions.get(*index))
        .map(|function| function.body)
}

/// 候选名是否与目标名一致(容许目标名带限定前缀,如 `Handler::create`)。
fn same_name(candidate: &str, target: &str) -> bool {
    let target = target.trim();
    if candidate.is_empty() || target.is_empty() {
        return false;
    }
    if candidate == target {
        return true;
    }
    let short = target.rsplit("::").next().unwrap_or(target);
    short.rsplit('.').next().unwrap_or(short) == candidate
}

/// `switch` 的一组分支(`case a, b:` / `case 1: case 2:` 合并后的标签与语句)。
struct SwitchArm<'tree> {
    labels: Vec<String>,
    statements: Vec<TsNode<'tree>>,
    /// `case x -> …`:Java 14 规则形式,天然不穿透。
    arrow: bool,
}

impl SwitchArm<'_> {
    /// 分支体末尾没有显式终止(`break`/`return`/`throw`/`yield`/`continue`)时穿透到下一组。
    fn falls_through(&self) -> bool {
        !self.arrow && self.statements.last().is_none_or(|last| !terminates(*last))
    }
}

/// 语法归类器。
struct Lower<'a> {
    file: &'a str,
    source: &'a str,
}

impl Lower<'_> {
    /// 把一个方法体降级成完整 CFG。
    fn function(&self, body: TsNode<'_>, target: &FnCfgTarget) -> BusinessCfg {
        let outline = self.statement(body);
        CfgBuilder::new(
            target.fn_id.clone(),
            self.file,
            Language::Java,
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
            // 注释是具名 extra 节点:跳过,而不是折叠成 `ActionBlock`。
            kind if is_comment(kind) => empty_outline(),
            "block" | "constructor_body" => self.block(node),
            "if_statement" => self.if_statement(node),
            "for_statement" | "enhanced_for_statement" | "while_statement" | "do_statement" => {
                self.loop_statement(node)
            }
            "try_statement" | "try_with_resources_statement" => self.try_statement(node),
            "switch_expression" => self.switch_expression(node),
            "return_statement" => self.return_statement(node),
            "throw_statement" => self.throw_statement(node),
            // `yield repo.save(item);`:switch 表达式的产出值里也可能有调用与副作用。
            "yield_statement" => self.children(node),
            // `super(...)`/`this(...)`:构造器委托调用,必须保留成调用点。
            "explicit_constructor_invocation" => self.call(node),
            "synchronized_statement" => self.synchronized_statement(node),
            "assert_statement" => self.assert_statement(node),
            "expression_statement" | "local_variable_declaration" => {
                self.expression_or_action(node)
            }
            "break_statement" | "continue_statement" | "empty_statement" => empty_outline(),
            "labeled_statement" => self
                .first_statement(node)
                .map(|child| self.statement(child))
                .unwrap_or_else(empty_outline),
            "lambda_expression" => {
                CfgOutline::opaque(line_of(node), header_text(&self.text(node)), "lambda")
            }
            "class_declaration" | "interface_declaration" | "enum_declaration" => empty_outline(),
            _ => self.expression_or_action(node),
        }
    }

    /// 取子节点里第一个真正的语句(跳过标签标识符与注释)。
    fn first_statement<'tree>(&self, node: TsNode<'tree>) -> Option<TsNode<'tree>> {
        named_children(node)
            .into_iter()
            .find(|child| child.kind() != "identifier" && !is_comment(child.kind()))
    }

    fn if_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        let condition = node.child_by_field_name("condition");
        let condition_text = condition
            .map(|value| predicate_text(&self.text(value)))
            .unwrap_or_default();
        let consequence = node
            .child_by_field_name("consequence")
            .map(|body| self.statement(body))
            .unwrap_or_else(empty_outline);
        let mut branch = CfgBranch::new(
            classify(&condition_text),
            line_of(node),
            condition_text,
            consequence,
        );
        // `alternative` 字段直接指向语句,`else /* 注释 */ { … }` 里的注释不在字段上。
        if let Some(alternative) = node.child_by_field_name("alternative") {
            branch = branch.with_alternative("", self.statement(alternative));
        }
        if let Some(condition) = condition {
            items.push(self.expression(condition));
        }
        items.push(CfgOutline::Branch(Box::new(branch)));
        CfgOutline::seq(items)
    }

    /// 循环:初始化/迭代源/条件在循环头之前求值,`update` 属于单次迭代的尾部。
    fn loop_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        if let Some(init) = node.child_by_field_name("init") {
            items.push(self.statement(init));
        }
        // `for (var item : repo.list())`:迭代源表达式(调用/副作用)不能丢。
        if let Some(value) = node.child_by_field_name("value") {
            items.push(self.expression(value));
        }
        let do_while = node.kind() == "do_statement";
        let condition = node.child_by_field_name("condition");
        if !do_while && let Some(condition) = condition {
            items.push(self.expression(condition));
        }
        let mut body_items = Vec::new();
        if let Some(body) = node.child_by_field_name("body") {
            body_items.push(self.statement(body));
        }
        if do_while {
            // `do { … } while (cond);`:条件在迭代末尾求值。
            if let Some(condition) = condition {
                body_items.push(self.expression(condition));
            }
        } else {
            // `for (…; …; i++, next())`:update 可以有多条(重复字段),全部落到迭代尾部。
            for update in field_children(node, "update") {
                body_items.push(self.expression(update));
            }
        }
        items.push(CfgOutline::loop_region(
            line_of(node),
            header_text(&self.text(node)),
            CfgOutline::seq(body_items),
        ));
        CfgOutline::seq(items)
    }

    /// `try`/`catch`/`finally`:体、资源打开与 `finally` 都只有一份。
    fn try_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut body_items = Vec::new();
        // try-with-resources 的资源打开发生在 `try` 内:放进 `CfgTry` 才会被保守标
        // `may_throw` 并连到匹配的 `catch`。
        if let Some(resources) = node.child_by_field_name("resources") {
            body_items.push(self.expression(resources));
        }
        if let Some(body) = node.child_by_field_name("body") {
            body_items.push(self.block(body));
        }
        let mut try_region = CfgTry::new(line_of(node), "", CfgOutline::seq(body_items));
        for child in named_children(node) {
            match child.kind() {
                "catch_clause" => {
                    let label = named_children(child)
                        .into_iter()
                        .find(|inner| inner.kind() == "catch_formal_parameter")
                        .map(|parameter| format!("catch {}", self.text(parameter)))
                        .unwrap_or_else(|| "catch".to_string());
                    let catch_body = child
                        .child_by_field_name("body")
                        .map(|body| self.block(body))
                        .unwrap_or_else(empty_outline);
                    try_region = try_region.with_catch(line_of(child), label, catch_body);
                }
                "finally_clause" => {
                    let finally_body = named_children(child)
                        .into_iter()
                        .find(|inner| inner.kind() == "block")
                        .map(|block| self.block(block))
                        .unwrap_or_else(empty_outline);
                    try_region = try_region.with_finally(finally_body);
                }
                _ => {}
            }
        }
        CfgOutline::try_region(try_region)
    }

    fn switch_expression(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        if let Some(condition) = node.child_by_field_name("condition") {
            items.push(self.expression(condition));
        }
        let groups: Vec<TsNode<'_>> = node
            .child_by_field_name("body")
            .map(|body| {
                named_children(body)
                    .into_iter()
                    .filter(|child| {
                        matches!(child.kind(), "switch_block_statement_group" | "switch_rule")
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut arms: Vec<SwitchArm<'_>> = Vec::new();
        let mut pending: Vec<String> = Vec::new();
        let mut has_default = false;
        for group in groups {
            let mut labels = Vec::new();
            let mut statements = Vec::new();
            for child in named_children(group) {
                match child.kind() {
                    "switch_label" => {
                        let label = self.text(child);
                        has_default |= is_default_label(&label);
                        labels.push(label);
                    }
                    kind if is_comment(kind) => {}
                    _ => statements.push(child),
                }
            }
            if statements.is_empty() && group.kind() == "switch_block_statement_group" {
                // 只有标签的 `case 1:` 穿透到下一组,标签合并成一路;绝不能当成
                // "直接落到 switch 之后"的分支,那会捏造一条假成功路径。
                pending.extend(labels);
                continue;
            }
            let mut merged = std::mem::take(&mut pending);
            merged.extend(labels);
            arms.push(SwitchArm {
                labels: merged,
                statements,
                arrow: group.kind() == "switch_rule",
            });
        }
        if !pending.is_empty() {
            // 末尾只剩标签(`case 9:` 后面没有语句):等价空分支,落到 `switch` 之后。
            arms.push(SwitchArm {
                labels: pending,
                statements: Vec::new(),
                arrow: false,
            });
        }
        let mut alternatives = self.switch_arms(&arms);
        if alternatives.len() == 1 && has_default {
            // 只有 `default` 一路:`switch` 必然命中,没有分叉可言(也避免核心为
            // "零分支"补一条假的 `BranchFalse` 后续路径)。
            if let Some((_, body)) = alternatives.pop() {
                items.push(body);
            }
            return CfgOutline::seq(items);
        }
        if !has_default {
            // 非穷尽 `switch`:显式 case 全终止时也必须留一条"没有 case 命中"的
            // 隐式后续路径,否则 `switch` 之后的保存与 `return 200` 会被当作不可达删掉。
            alternatives.push(("(no match)".to_string(), empty_outline()));
        }
        if let Some((first_label, first_body)) = alternatives.first().cloned() {
            let mut branch = CfgBranch::new(
                classify(&first_label),
                line_of(node),
                format!("switch ({first_label})"),
                first_body,
            );
            for (label, body) in alternatives.iter().skip(1) {
                branch = branch.with_alternative(label.clone(), body.clone());
            }
            items.push(CfgOutline::Branch(Box::new(branch)));
        }
        CfgOutline::seq(items)
    }

    /// 按真实穿透语义拼好 `switch` 分支体:从后往前,把被穿透进来的后续体并进当前分支。
    ///
    /// 穿透会让后续分支体被复制一份(每层受 [`FALLTHROUGH_LIMIT`] 约束):宁可多出
    /// 一份真实可达的节点,也不把"落到下一组"错画成"落到 `switch` 之后"的假成功路径。
    fn switch_arms(&self, arms: &[SwitchArm<'_>]) -> Vec<(String, CfgOutline)> {
        let mut reversed: Vec<(String, CfgOutline)> = Vec::with_capacity(arms.len());
        let mut suffix: Vec<CfgOutline> = Vec::new();
        let mut depth = 0usize;
        for arm in arms.iter().rev() {
            let mut steps: Vec<CfgOutline> = arm
                .statements
                .iter()
                .map(|child| self.statement(*child))
                .collect();
            if arm.falls_through() && depth < FALLTHROUGH_LIMIT {
                steps.extend(suffix.iter().cloned());
                depth += 1;
            } else {
                depth = 0;
            }
            suffix = steps.clone();
            reversed.push((arm.labels.join(" / "), CfgOutline::seq(steps)));
        }
        reversed.reverse();
        reversed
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

    fn throw_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        for child in named_children(node) {
            items.push(self.expression(child));
        }
        items.push(CfgOutline::early_exit(line_of(node), self.text(node), true));
        CfgOutline::seq(items)
    }

    fn synchronized_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = vec![CfgOutline::action(
            line_of(node),
            format!("synchronized {}", header_text(&self.text(node))),
        )];
        if let Some(body) = node.child_by_field_name("body") {
            items.push(self.statement(body));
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

    // ---- 表达式 -----------------------------------------------------------

    fn expression(&self, node: TsNode<'_>) -> CfgOutline {
        match node.kind() {
            "method_invocation"
            | "object_creation_expression"
            | "explicit_constructor_invocation" => self.call(node),
            "switch_expression" => self.switch_expression(node),
            "parenthesized_expression"
            | "binary_expression"
            | "unary_expression"
            | "ternary_expression"
            | "cast_expression"
            | "instanceof_expression"
            | "assignment_expression"
            | "update_expression"
            | "array_creation_expression"
            | "argument_list"
            | "resource_specification"
            | "resource"
            | "array_initializer"
            | "variable_declarator"
            | "field_access"
            | "array_access" => self.children(node),
            "lambda_expression" => {
                CfgOutline::opaque(line_of(node), header_text(&self.text(node)), "lambda")
            }
            _ => empty_outline(),
        }
    }

    fn expression_or_action(&self, node: TsNode<'_>) -> CfgOutline {
        let outline = self.children(node);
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
            .child_by_field_name("name")
            .or_else(|| node.child_by_field_name("constructor"))
            .map(|name| self.text(name))
            .or_else(|| node.child_by_field_name("type").map(|kind| self.text(kind)));
        let text = self.text(node);
        if is_continuation(node, callee.as_deref()) {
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

    fn text(&self, node: TsNode<'_>) -> String {
        text_of(node, self.source)
    }
}

/// 空顺序块。
fn empty_outline() -> CfgOutline {
    CfgOutline::seq(Vec::new())
}

/// 取节点文本里第一个 `{` 之前的头部。
fn header_text(text: &str) -> String {
    match text.find('{') {
        Some(index) => text.get(..index).unwrap_or(text).trim().to_string(),
        None => text.trim().to_string(),
    }
}

/// 去掉条件外层的包夹括号。
fn predicate_text(text: &str) -> String {
    normalize_predicate(text)
}

/// `return …`/`throw …` 携带错误的文本线索。
fn propagates_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("throw") || lower.contains("error") || lower.contains("exception")
}

/// 注释节点种类(tree-sitter 把注释放进具名 `extra` 节点)。
fn is_comment(kind: &str) -> bool {
    matches!(kind, "comment" | "line_comment" | "block_comment")
}

/// `switch` 的 `default` 标签(Java 的 `default` 是匿名 token,标签节点没有具名子节点)。
fn is_default_label(label: &str) -> bool {
    label.trim_start().starts_with("default")
}

/// 语句是否必然离开当前 `switch` 分支(用于识别真实穿透)。
fn terminates(node: TsNode<'_>) -> bool {
    match node.kind() {
        "break_statement" | "return_statement" | "throw_statement" | "yield_statement"
        | "continue_statement" => true,
        "block" => named_children(node)
            .into_iter()
            .rev()
            .find(|child| !is_comment(child.kind()))
            .is_some_and(terminates),
        _ => false,
    }
}

/// 某字段上的全部子节点(字段可重复,如 `for (…; …; i++, j++)`)。
fn field_children<'tree>(node: TsNode<'tree>, field: &str) -> Vec<TsNode<'tree>> {
    let mut out = Vec::new();
    for index in 0..node.child_count() {
        if node.field_name_for_child(index) == Some(field)
            && let Some(child) = node.child(index)
        {
            out.push(child);
        }
    }
    out
}

/// 中间件续体:`chain.doFilter(request, response)`(Servlet `Filter` 的洋葱下一环)。
///
/// 只认 `method_invocation` 上的 `doFilter`:这是 Servlet 规范固定的方法名,
/// 不会与业务方法撞名,也不需要猜接收者叫什么。
fn is_continuation(node: TsNode<'_>, callee: Option<&str>) -> bool {
    node.kind() == "method_invocation" && callee == Some("doFilter")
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
    } else if ["== null", "!= null", "isempty", "isempty()"]
        .iter()
        .any(|keyword| lower.contains(keyword))
    {
        BranchSemantic::NullCheck
    } else if ["error", "exception", "fail"]
        .iter()
        .any(|keyword| lower.contains(keyword))
    {
        BranchSemantic::ErrorCheck
    } else if ["limit", "valid", "blank", "empty"]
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
        "begin" | "begintransaction" => Some(EffectKind::TxBegin),
        "savepoint" => Some(EffectKind::TxSavepoint),
        "publish" | "emit" => Some(EffectKind::EventEmit),
        _ => None,
    }
}

/// 单测:验证 `try/catch/finally` 单副本、早退终态、续体、`switch` 穿透与安全降级。
#[cfg(test)]
mod tests {
    use super::*;
    use karta_analysis::{CfgEdgeKind, CfgNodeKind, split_onion_cfg};

    fn lower_source(source: &str, target: FnCfgTarget) -> BusinessCfg {
        let file = SourceFile {
            path: "src/Handler.java",
            source,
            language: Language::Java,
        };
        let mut cfgs = lower(&file, std::slice::from_ref(&target)).expect("降级失败");
        assert_eq!(cfgs.len(), 1);
        cfgs.remove(0)
    }

    fn labels(cfg: &BusinessCfg) -> Vec<String> {
        cfg.nodes.iter().map(|node| node.label.clone()).collect()
    }

    fn has_label(cfg: &BusinessCfg, prefix: &str) -> bool {
        cfg.nodes.iter().any(|node| node.label.starts_with(prefix))
    }

    /// 取标签以 `prefix` 开头的唯一节点 ID(重复即失败,防止穿透复制掩盖问题)。
    fn node_id(cfg: &BusinessCfg, prefix: &str) -> String {
        let hits: Vec<&karta_analysis::CfgNode> = cfg
            .nodes
            .iter()
            .filter(|node| node.label.starts_with(prefix))
            .collect();
        assert_eq!(
            hits.len(),
            1,
            "标签 {prefix} 的节点应唯一:{:?}",
            labels(cfg)
        );
        hits[0].id.clone()
    }

    #[test]
    fn try_catch_finally_keeps_single_copy_and_exception_edges() {
        let source = r#"
class Handler {
    Response create(Request req) {
        try {
            User user = repo.find(req.id());
            if (user == null) { return Response.notFound(); }
            audit.log("ok");
            return Response.ok(user);
        } catch (Exception cause) {
            return Response.error();
        } finally {
            metrics.inc();
        }
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Handler.java::Handler::create", "create", 3, 14),
        );
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        // try 体只出现一次(无指数膨胀)。
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.label.starts_with("audit.log("))
                .count(),
            1
        );
        // 核心按"每条离开 try 的路径各走一遍 finally"复制(线性),不能指数膨胀。
        let finally_copies: Vec<&karta_analysis::CfgNode> = cfg
            .nodes
            .iter()
            .filter(|node| node.label.starts_with("metrics.inc("))
            .collect();
        assert!(
            !finally_copies.is_empty(),
            "finally 丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            finally_copies.len() <= 4,
            "finally 只能按离开 try 的路径线性复制:{:?}",
            labels(&cfg)
        );
        for copy in &finally_copies {
            assert!(
                cfg.incoming(&copy.id).count() >= 1,
                "finally 副本必须接在真实路径上"
            );
        }
        let call = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("repo.find("))
            .expect("缺少 try 体内调用");
        assert!(call.may_throw);
        let catch_head = cfg
            .nodes
            .iter()
            .find(|node| node.label == "catch Exception cause")
            .unwrap_or_else(|| panic!("缺少 catch 分派头:{:?}", labels(&cfg)));
        assert_eq!(catch_head.branch_semantic, Some(BranchSemantic::ErrorCheck));
        assert!(
            cfg.outgoing(&call.id)
                .any(|edge| edge.dst == catch_head.id && edge.kind == CfgEdgeKind::Exception)
        );
        // `finally` 必须被每条离开 try 的路径接上(正常流 / 早退 / 转发的异常)。
        let finally_incoming: usize = finally_copies
            .iter()
            .map(|copy| cfg.incoming(&copy.id).count())
            .sum();
        assert!(
            finally_incoming >= 2,
            "finally 要接收正常出口与异常分支出口"
        );
    }

    #[test]
    fn null_branch_loops_and_throw_become_early_exits() {
        let source = r#"
class Handler {
    void run(java.util.List<String> items) {
        for (String item : items) {
            handle(item);
        }
        if (user == null) {
            throw new IllegalStateException();
        }
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Handler.java::Handler::run", "run", 3, 9),
        );
        let head = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::BranchHead)
            .expect("缺少分支头");
        assert_eq!(head.branch_semantic, Some(BranchSemantic::NullCheck));
        assert!(
            cfg.edges
                .iter()
                .any(|edge| edge.kind == CfgEdgeKind::LoopBack && edge.is_back_edge)
        );
        let early = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::EarlyExit)
            .expect("缺少 throw 早退");
        assert!(early.propagates_error);
        assert!(early.label.contains("throw"));
    }

    #[test]
    fn switch_and_lambdas_are_handled_without_panicking() {
        let source = r#"
class Handler {
    int run(int value) {
        switch (value) {
            case 1: return work();
            default: return other();
        }
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Handler.java::Handler::run", "run", 3, 8),
        );
        assert_eq!(
            cfg.edges
                .iter()
                .filter(|edge| edge.kind == CfgEdgeKind::BranchCase)
                .count(),
            2
        );
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.kind == CfgNodeKind::EarlyExit)
                .count(),
            2
        );
    }

    /// `P1-CFG-1`:`chain.doFilter` 必须落成 `Continuation`,洋葱拆分的生产输入由此产生。
    #[test]
    fn do_filter_becomes_continuation_and_splits_onion() {
        let source = r#"
class AuthFilter {
    void doFilter(ServletRequest req, ServletResponse res, FilterChain chain) {
        if (!authorized(req)) {
            return;
        }
        chain.doFilter(req, res);
        audit.log("after");
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Handler.java::AuthFilter::doFilter", "doFilter", 3, 9),
        );
        let continuation = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::Continuation)
            .unwrap_or_else(|| panic!("缺少续体节点:{:?}", labels(&cfg)));
        assert!(continuation.label.starts_with("chain.doFilter("));
        assert_eq!(cfg.continuation_ids, vec![continuation.id.clone()]);
        let split = split_onion_cfg(&cfg);
        assert!(split.has_post_phase, "续体之后必须有 PostPhase");
        assert!(
            split
                .post
                .nodes
                .iter()
                .any(|node| node.label.starts_with("audit.log(")),
            "续体之后的审计日志属于 PostPhase"
        );
        assert!(
            split
                .pre
                .nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::EarlyExit),
            "续体之前的鉴权早退留在 PrePhase"
        );
    }

    /// `P1-CFG-2`:同起始行的局部类方法不能顶替外层目标(内联回调错选)。
    #[test]
    fn pick_function_skips_same_line_local_class_method() {
        let source = r#"
class Handler {
    void handle(int value) { class Local { void inner() { innerCall(); } }
        work();
    }
}
"#;
        // 两个候选都要被收集:否则这条回归测试会静默失效。
        let tree = karta_treesitter::parse(tree_sitter_java::LANGUAGE.into(), "H.java", source)
            .expect("解析失败");
        let mut functions = Vec::new();
        collect_functions(tree.root_node(), source, &mut functions);
        let names: Vec<&str> = functions
            .iter()
            .map(|function| function.name.as_str())
            .collect();
        assert_eq!(names, vec!["handle", "inner"], "局部类方法必须也是候选");
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Handler.java::Handler::handle", "handle", 3, 5),
        );
        assert!(!cfg.has_opaque, "外层方法必须被找到:{:?}", labels(&cfg));
        assert!(has_label(&cfg, "work("), "外层语句丢失:{:?}", labels(&cfg));
        assert!(
            !has_label(&cfg, "innerCall("),
            "不能选成局部类里的方法:{:?}",
            labels(&cfg)
        );
    }

    /// `P1-CFG-2`:同名同起点时用 `end_line` 收口,而不是选跨度更小的候选。
    #[test]
    fn pick_function_prefers_end_line_over_smaller_span() {
        let source = r#"
class Handler {
    void handle() {
        outer();
    }
    void other() {
        inner();
    }
}
"#;
        let tree = karta_treesitter::parse(tree_sitter_java::LANGUAGE.into(), "H.java", source)
            .expect("解析失败");
        let mut functions = Vec::new();
        collect_functions(tree.root_node(), source, &mut functions);
        let outer = functions
            .iter()
            .find(|function| function.name == "handle")
            .expect("缺少 handle");
        let inner = functions
            .iter()
            .find(|function| function.name == "other")
            .expect("缺少 other");
        let candidates = vec![
            Function {
                name: "handle".to_string(),
                body: outer.body,
                start_line: 3,
                end_line: 8,
            },
            Function {
                name: "handle".to_string(),
                body: inner.body,
                start_line: 3,
                end_line: 4,
            },
        ];
        let target = FnCfgTarget::new("src/Handler.java::Handler::handle", "handle", 3, 8);
        let picked = pick_function(&candidates, &target).expect("必须选中一个候选");
        assert_eq!(picked.id(), outer.body.id(), "结束行更贴近的候选才是目标");
        let target = FnCfgTarget::new("src/Handler.java::Handler::handle", "handle", 3, 4);
        let picked = pick_function(&candidates, &target).expect("必须选中一个候选");
        assert_eq!(picked.id(), inner.body.id(), "目标结束行收紧后应选内层候选");
    }

    /// `P1-CFG-2`:目标未收录时不得静默返回外层函数(要显式 `target_not_found`)。
    #[test]
    fn pick_function_never_falls_back_to_outer_function_of_other_name() {
        let source = r#"
class Handler {
    void outer() {
        work();
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Handler.java::Handler::local", "local", 4, 4),
        );
        assert!(cfg.has_opaque, "必须显式降级:{:?}", labels(&cfg));
        assert_eq!(
            cfg.nodes
                .iter()
                .filter_map(|node| node.opaque_reason.clone())
                .collect::<Vec<_>>(),
            vec!["target_not_found".to_string()],
            "不能把外层函数的 CFG 当目标:{:?}",
            labels(&cfg)
        );
    }

    /// `P1-CFG-3`:非穷尽 `switch` 保留隐式后续路径,`switch` 之后的语句不能消失。
    #[test]
    fn non_exhaustive_switch_keeps_the_following_path() {
        let source = r#"
class Handler {
    Response run(int value) {
        switch (value) {
            case 1: return err();
            case 2: case 3: return other();
        }
        save();
        return ok();
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Handler.java::Handler::run", "run", 3, 10),
        );
        assert!(
            has_label(&cfg, "save("),
            "switch 之后的保存丢了:{:?}",
            labels(&cfg)
        );
        assert!(cfg.normal_exit.is_none(), "两条分支都早退时不应有正常出口");
        let head = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::BranchHead)
            .expect("缺少 switch 分支头");
        let save = node_id(&cfg, "save(");
        assert!(
            cfg.outgoing(&head.id)
                .any(|edge| edge.dst == save && edge.kind == CfgEdgeKind::BranchCase),
            "没有 case 命中时必须留一条隐式后续路径"
        );
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.kind == CfgNodeKind::EarlyExit)
                .count(),
            3,
            "两条 case 早退 + 隐式后续里的 return ok() 都应保留:{:?}",
            labels(&cfg)
        );
    }

    /// `P1-CFG-3`:冒号形式的穿透按真实语义合并,不落到 `switch` 之后捏造假成功。
    #[test]
    fn colon_switch_fallthrough_merges_instead_of_leaking() {
        let source = r#"
class Handler {
    Response run(int value) {
        switch (value) {
            case 1: log();
            case 2: return ok();
            default: return err();
        }
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Handler.java::Handler::run", "run", 3, 9),
        );
        let control = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::BranchHead)
            .expect("缺少 switch 分支头");
        let case_edges: Vec<&karta_analysis::CfgEdge> = cfg
            .outgoing(&control.id)
            .filter(|edge| edge.kind == CfgEdgeKind::BranchCase)
            .collect();
        assert_eq!(
            case_edges.len(),
            3,
            "case 1 / case 2 / default 应各一路:{case_edges:?}"
        );
        let log_id = node_id(&cfg, "log(");
        let tails: Vec<&karta_analysis::CfgEdge> = cfg.outgoing(&log_id).collect();
        assert_eq!(
            tails.len(),
            1,
            "case 1 只能穿透进 case 2 的分支体:{tails:?}"
        );
        // 穿透路径必须是 case 2 的 `return ok()`(先走值表达式,再落早退终态)。
        let mut current = tails[0].dst.clone();
        let mut terminal = None;
        for _ in 0..4 {
            let Some(node) = cfg.node(&current) else {
                break;
            };
            if node.kind == CfgNodeKind::EarlyExit {
                terminal = Some(node.label.clone());
                break;
            }
            let next = cfg.outgoing(&current).next().map(|edge| edge.dst.clone());
            match next {
                Some(id) => current = id,
                None => break,
            }
        }
        let label =
            terminal.unwrap_or_else(|| panic!("case 1 的穿透路径没有落到终态:{:?}", labels(&cfg)));
        assert!(
            label.contains("ok"),
            "穿透目标是 case 2 的 return ok(),实际是 {label}"
        );
    }

    /// `P1-CFG-4`:循环的初始化、迭代源与 `update` 里的调用都不丢弃。
    #[test]
    fn loop_init_iterator_and_update_are_lowered() {
        let source = r#"
class Handler {
    void run(java.util.List<Item> items) {
        for (int i = 0; i < limit; i = next()) {
            work(i);
        }
        for (Item item : repo.list()) {
            handle(item);
        }
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Handler.java::Handler::run", "run", 3, 10),
        );
        let update = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("next("))
            .unwrap_or_else(|| panic!("update 里的调用丢了:{:?}", labels(&cfg)));
        let header = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::LoopHeader)
            .unwrap_or_else(|| panic!("缺少循环头:{:?}", labels(&cfg)));
        assert!(
            cfg.outgoing(&update.id)
                .any(|edge| edge.dst == header.id && edge.kind == CfgEdgeKind::LoopBack),
            "update 属于单次迭代的尾部(要回连循环头)"
        );
        let iterator = node_id(&cfg, "repo.list(");
        let second_header = cfg
            .nodes
            .iter()
            .filter(|node| node.kind == CfgNodeKind::LoopHeader)
            .nth(1)
            .unwrap_or_else(|| panic!("缺少第二个循环头:{:?}", labels(&cfg)));
        assert!(
            cfg.outgoing(&iterator)
                .any(|edge| edge.dst == second_header.id),
            "迭代源要在循环头之前求值"
        );
    }

    /// `P1-CFG-5`:注释既不生成 `ActionBlock`,也不打断 `else`/语句。
    #[test]
    fn comments_do_not_break_branches_or_create_action_blocks() {
        let source = r#"
class Handler {
    void run(boolean ok) {
        if (ok) {
        } else
        /* note */ {
            work();
        }
        // body comment
        save();
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Handler.java::Handler::run", "run", 3, 11),
        );
        assert!(
            has_label(&cfg, "work("),
            "else 分支体丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            has_label(&cfg, "save("),
            "注释之后的语句丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            !cfg.nodes
                .iter()
                .any(|node| node.label.contains("note") || node.label.contains("body comment")),
            "注释不能变成操作块:{:?}",
            labels(&cfg)
        );
    }

    /// `P1-CFG-6`:`try-with-resources` 的资源打开落在 `CfgTry` 内。
    #[test]
    fn try_with_resources_is_inside_the_try_region() {
        let source = r#"
class Handler {
    void run() throws Exception {
        try (InputStream in = open()) {
            work();
        } catch (java.io.IOException cause) {
            log(cause);
        }
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Handler.java::Handler::run", "run", 3, 10),
        );
        let resource = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("open("))
            .unwrap_or_else(|| panic!("资源打开丢了:{:?}", labels(&cfg)));
        assert!(resource.may_throw, "try 内的资源打开可能抛出");
        let catch_head = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("catch java.io.IOException"))
            .unwrap_or_else(|| panic!("缺少 catch 分派头:{:?}", labels(&cfg)));
        assert!(
            cfg.outgoing(&resource.id)
                .any(|edge| edge.dst == catch_head.id && edge.kind == CfgEdgeKind::Exception),
            "资源打开要连异常边到 catch"
        );
    }

    /// `P1-CFG-6`:紧凑构造器(`record Point { Point { … } }`)必须能被降级。
    #[test]
    fn compact_constructor_is_lowered() {
        let source = r#"
record Point(int x) {
    Point {
        if (x < 0) { throw new IllegalArgumentException(); }
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Point.java::Point::Point", "Point", 3, 5),
        );
        assert!(
            !cfg.has_opaque,
            "紧凑构造器不能被当成未收录目标:{:?}",
            labels(&cfg)
        );
        let early = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::EarlyExit)
            .unwrap_or_else(|| panic!("缺少 throw 早退:{:?}", labels(&cfg)));
        assert!(early.propagates_error);
        assert!(early.label.contains("IllegalArgumentException"));
    }

    /// `P1-CFG-6`:`super(...)`/`this(...)` 保留成调用点。
    #[test]
    fn explicit_constructor_invocations_stay_call_sites() {
        let source = r#"
class Handler extends Base {
    Handler(int value) {
        super(value);
        init();
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Handler.java::Handler::Handler", "Handler", 3, 7),
        );
        let parent = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("super("))
            .unwrap_or_else(|| panic!("super(...) 丢了:{:?}", labels(&cfg)));
        assert_eq!(parent.kind, CfgNodeKind::CallSite);
        assert_eq!(parent.callee.as_deref(), Some("super"));
        assert!(has_label(&cfg, "init("));
    }

    /// `P1-CFG-6`:`yield expr` 的值表达式要下钻。
    #[test]
    fn yield_statement_drills_its_value() {
        let source = r#"
class Handler {
    int run(int value) {
        int out = switch (value) {
            case 1 -> 0;
            default -> { yield compute(); }
        };
        return out;
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Handler.java::Handler::run", "run", 3, 10),
        );
        assert!(
            has_label(&cfg, "compute("),
            "yield 里的调用丢了:{:?}",
            labels(&cfg)
        );
    }

    /// `P1-CFG-6`:`field_access`/`array_access` 要下钻到内部调用。
    #[test]
    fn field_and_array_access_drill_their_operands() {
        let source = r#"
class Handler {
    void run() {
        int first = factory.get().field;
        int second = items[load()];
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/Handler.java::Handler::run", "run", 3, 7),
        );
        assert!(has_label(&cfg, "factory.get("), "{:?}", labels(&cfg));
        assert!(has_label(&cfg, "load("), "{:?}", labels(&cfg));
    }

    /// 同一份源码两次降级必须逐字段相同(确定排序,不依赖哈希顺序)。
    #[test]
    fn lowering_is_deterministic() {
        let source = r#"
class Handler {
    Response run(int value, java.util.List<Item> items) {
        for (Item item : repo.list()) {
            switch (value) {
                case 1: log();
                case 2: return ok(item);
                default: break;
            }
        }
        try {
            save();
        } catch (Exception cause) {
            return err();
        }
        return done();
    }
}
"#;
        let target = FnCfgTarget::new("src/Handler.java::Handler::run", "run", 3, 16);
        let first = lower_source(source, target.clone());
        let second = lower_source(source, target);
        assert_eq!(first, second);
    }
}
