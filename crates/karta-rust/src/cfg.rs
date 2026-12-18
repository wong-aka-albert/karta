//! Rust 的业务 CFG 降级器:AST → 语言无关的 [`CfgOutline`]。
//!
//! 本文件只做 Rust 自己的语法归类,控制流拼装(分支扇出、循环回边、早退终态、
//! 稳定 ID)全部交给 [`karta_analysis::CfgBuilder`]。
//!
//! 覆盖面:
//! - `expr?` 展开为隐式二分支:`Ok/Some` 沿主干,失败侧连出
//!   `EarlyExit(propagate error)`;接收者、实参与 `return Ok(...)` 里的 `?`
//!   一并下钻(`client.connect()?.send(repo.find(id)?)` 会产出两个早退分叉);
//! - `let PAT = expr else { … }` 的 `else` 块连向早退;
//! - `match` 多臂按 `BranchCase` 扇出,错误臂里的 `return`/`?` 照样落早退终态;
//!   没有通配/绑定臂时保留一条隐式 fallthrough:降级器无法证明臂覆盖全集,
//!   宁可保守多留一条可达路径,也不静默删除 `match` 之后的语句;只有一条通配/
//!   绑定臂时直接展开臂体(没有第二条路径,也不许捏造 `BranchFalse` 假出口);
//! - `if`/`if let`/`while`/`while let`/`for`/`loop` 覆盖分支与回边,`while` 的条件与
//!   `for` 的迭代器表达式(`for x in repo.list()?`)同样下钻;
//! - `async { … }`/`async move { … }`/`unsafe`/`const`/`try` 块按块展开,
//!   不退化成单个 `ActionBlock`;
//! - 洋葱中间件的续体点 `next.run(request)` / `next.call(request)` 标记为
//!   [`karta_analysis::CfgOutline::continuation`],供 `split_onion_cfg()` 拆前后阶段;
//! - 注释(`line_comment`/`block_comment`)永不产出 `ActionBlock`,也不挡掉
//!   `else /* … */ { … }` 这类分支;
//! - 纯局部计算折叠为 `ActionBlock`;未支持的宏/语法安全落 `OpaqueStep`。

use std::cell::{Cell, RefCell};

use karta_analysis::{
    BranchSemantic, BusinessCfg, CfgBranch, CfgBuilder, CfgEffect, CfgOutline, FnCfgTarget,
    normalize_predicate, truncate_label,
};
use karta_index::SourceFile;
use karta_model::{EffectKind, Language, Result};
use karta_treesitter::{TsNode, end_line_of, line_of, named_children, text_of};

/// 单步标签的最大长度。
const LABEL_CHARS: usize = 80;

/// 按目标函数降级。
pub(crate) fn lower(file: &SourceFile<'_>, targets: &[FnCfgTarget]) -> Result<Vec<BusinessCfg>> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let tree = karta_treesitter::parse(tree_sitter_rust::LANGUAGE.into(), file.path, file.source)?;
    let mut functions = Vec::new();
    collect_functions(tree.root_node(), file.source, &mut functions);
    Ok(targets
        .iter()
        .map(|target| match pick_function(&functions, target) {
            Some(body) => {
                let lowerer = Lower::new(file.path, file.source, target.focus_line);
                lowerer.function(body, target)
            }
            None => BusinessCfg::opaque(
                target.fn_id.clone(),
                file.path,
                Language::Rust,
                target.start_line,
                "target_not_found",
            ),
        })
        .collect())
}

/// 一个候选函数体及其名字、行范围。
struct Function<'tree> {
    name: String,
    body: TsNode<'tree>,
    start_line: u32,
    end_line: u32,
}

/// 收集文件内全部 `fn`(含嵌套项与 `impl` 方法)。
fn collect_functions<'tree>(node: TsNode<'tree>, source: &str, out: &mut Vec<Function<'tree>>) {
    if node.kind() == "function_item"
        && let Some(body) = node.child_by_field_name("body")
    {
        let name = node
            .child_by_field_name("name")
            .map(|name| text_of(name, source))
            .unwrap_or_default();
        out.push(Function {
            name,
            body,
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
/// 参与资格先看名字:目标名非空时只有同名候选能参与(限定名 `Handler::Create`
/// 按尾段比较),目标名为空时才退回纯行区间匹配。名字对不上的候选一律不参与——
/// 目标落在外层函数体内部而本身未被收录时(闭包/未支持条目)宁可返回 `None` 走
/// `target_not_found` 安全降级,也绝不把起止行恰好重合的异名外层函数当成目标。
///
/// 资格内的排序(逐级比较,末级用收集顺序兜底,结果确定):
/// 1. 匹配等级:名字 + 起始行 + 结束行全等 → 名字 + 起始行 → 名字对得上且行区间
///    包含目标起始行(`walk` 记的是声明行、`cfg` 记的是签名行的场景);
/// 2. 结束行距离 `|候选结束行 - 目标结束行|`:同名同起点(局部 `fn`、闭包)靠它选中
///    真正的目标,而不是跨度更小的嵌套函数;
/// 3. 行跨度、收集顺序。
fn pick_function<'tree>(
    functions: &[Function<'tree>],
    target: &FnCfgTarget,
) -> Option<TsNode<'tree>> {
    let check_name = !target.name.trim().is_empty();
    let mut best: Option<(u8, u32, u32, TsNode<'tree>)> = None;
    for function in functions {
        let exact_start = function.start_line == target.start_line;
        let contains =
            function.start_line <= target.start_line && target.start_line <= function.end_line;
        let rank = if check_name {
            match (name_matches(&target.name, &function.name), exact_start) {
                (true, true) if function.end_line == target.end_line => 0,
                (true, true) => 1,
                (true, false) if contains => 2,
                _ => continue,
            }
        } else if exact_start {
            0
        } else if contains {
            1
        } else {
            continue;
        };
        let end_distance = function.end_line.abs_diff(target.end_line);
        let span = function.end_line.saturating_sub(function.start_line);
        let better = match best {
            None => true,
            Some((best_rank, best_end, best_span, _)) => {
                (rank, end_distance, span) < (best_rank, best_end, best_span)
            }
        };
        if better {
            best = Some((rank, end_distance, span, function.body));
        }
    }
    best.map(|(_, _, _, body)| body)
}

/// 目标名与候选名是否指同一个函数。
///
/// `FnCfgTarget::name` 是图里符号节点的标签(短名),但也容忍带限定前缀的写法
/// (`Handler::Create` / `pkg.Create`);两者都为空时不算匹配。
fn name_matches(target_name: &str, function_name: &str) -> bool {
    let target_name = target_name.trim();
    let function_name = function_name.trim();
    if function_name.is_empty() {
        return false;
    }
    if target_name.is_empty() {
        return false;
    }
    if target_name == function_name {
        return true;
    }
    target_name
        .rsplit([':', '.', '#'])
        .next()
        .is_some_and(|tail| tail == function_name)
}

/// 语法归类器。
struct Lower<'a> {
    file: &'a str,
    source: &'a str,
    /// 可选聚焦分支行号；命中首个分发 `match` 后立即置 `None`，避免误剪子 `match`。
    focus_line: Cell<Option<u32>>,
    /// 聚焦剪枝期间被跳过的其它 `match_arm` 行区间。
    pruned_arms: RefCell<Vec<(u32, u32)>>,
    /// 被选中保留的那条 `match_arm` 行区间，用来在同行起止处保护该臂不被误删。
    kept_arm: Cell<Option<(u32, u32)>>,
}

impl<'a> Lower<'a> {
    fn new(file: &'a str, source: &'a str, focus_line: Option<u32>) -> Self {
        Self {
            file,
            source,
            focus_line: Cell::new(focus_line),
            pruned_arms: RefCell::new(Vec::new()),
            kept_arm: Cell::new(None),
        }
    }

    /// 把一个函数体降级成完整 CFG（或仅含命中路由臂的聚焦 CFG）。
    fn function(&self, body: TsNode<'_>, target: &FnCfgTarget) -> BusinessCfg {
        let outline = self.block(body);
        let mut cfg = CfgBuilder::new(
            target.fn_id.clone(),
            self.file,
            Language::Rust,
            (target.start_line, target.end_line),
        )
        .build(&outline);
        let pruned = self.pruned_arms.borrow();
        if !pruned.is_empty() {
            cfg.focused_spans = complement_spans(
                target.start_line,
                target.end_line,
                &pruned,
                self.kept_arm.get(),
            );
        }
        cfg
    }

    // ---- 语句 -------------------------------------------------------------

    fn block(&self, node: TsNode<'_>) -> CfgOutline {
        CfgOutline::seq(
            named_children(node)
                .into_iter()
                .filter(|child| !is_comment(*child))
                .map(|child| self.statement(child))
                .collect(),
        )
    }

    fn statement(&self, node: TsNode<'_>) -> CfgOutline {
        match node.kind() {
            // `async { … }` 在 tree-sitter-rust 里的节点名就是 `async_block`
            // (`async move { … }` 同);旧名 `async_block_expression` 不存在,
            // 会让整块退化成单个 `ActionBlock`。
            "block" | "unsafe_block" | "async_block" | "gen_block" | "try_block"
            | "const_block" => self.block(node),
            "let_declaration" => self.let_declaration(node),
            "expression_statement" => self.expression_statement(node),
            "return_expression" => self.return_expression(node),
            "macro_invocation" => self.macro_invocation(node),
            "if_expression" => self.if_expression(node),
            "match_expression" => self.match_expression(node),
            "while_expression" | "loop_expression" | "for_expression" => self.loop_expression(node),
            // 嵌套条目不是当前函数的控制流。
            "function_item"
            | "struct_item"
            | "enum_item"
            | "impl_item"
            | "trait_item"
            | "use_declaration"
            | "type_item"
            | "const_item"
            | "static_item"
            | "mod_item"
            | "attribute_item"
            | "inner_attribute_item"
            | "empty_statement" => CfgOutline::seq(Vec::new()),
            // 注释既不是步骤,也不能顶掉 `else`/`match` 的分支。
            _ if is_comment(node) => CfgOutline::seq(Vec::new()),
            _ => self.expression_or_action(node),
        }
    }

    fn let_declaration(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        if let Some(value) = node.child_by_field_name("value") {
            items.push(self.expression(value));
        }
        if let Some(alternative) = node.child_by_field_name("alternative") {
            let pattern = node
                .child_by_field_name("pattern")
                .map(|pattern| self.text(pattern))
                .unwrap_or_default();
            items.push(CfgOutline::branch(
                BranchSemantic::ErrorCheck,
                line_of(node),
                format!("let {pattern} else"),
                self.statement(alternative),
            ));
            return CfgOutline::seq(items);
        }
        if items.iter().all(CfgOutline::is_empty) {
            return CfgOutline::action(line_of(node), self.text(node));
        }
        CfgOutline::seq(items)
    }

    fn expression_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let outline = CfgOutline::seq(
            named_children(node)
                .into_iter()
                .map(|child| self.expression(child))
                .collect(),
        );
        if outline.is_empty() {
            CfgOutline::action(line_of(node), self.text(node))
        } else {
            outline
        }
    }

    fn return_expression(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items: Vec<CfgOutline> = named_children(node)
            .into_iter()
            .filter(|child| !is_comment(*child))
            .map(|child| self.expression(child))
            .collect();
        let text = self.text(node);
        items.push(CfgOutline::early_exit(
            line_of(node),
            text.clone(),
            text.contains("Err(") || text.contains("Err (") || text.contains("None"),
        ));
        CfgOutline::seq(items)
    }

    // ---- 分支/循环 ---------------------------------------------------------

    fn if_expression(&self, node: TsNode<'_>) -> CfgOutline {
        let condition = node.child_by_field_name("condition");
        let condition_text = condition.map(|value| self.text(value)).unwrap_or_default();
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
        if let Some(alternative) = node.child_by_field_name("alternative") {
            branch = branch.with_alternative("", self.else_clause(alternative));
        }
        let mut items = Vec::new();
        if let Some(condition) = condition {
            items.push(self.expression(condition));
        }
        items.push(CfgOutline::Branch(Box::new(branch)));
        CfgOutline::seq(items)
    }

    fn else_clause(&self, node: TsNode<'_>) -> CfgOutline {
        match branch_child(node) {
            Some(child) if child.kind() == "if_expression" => self.if_expression(child),
            Some(child) => self.statement(child),
            None => empty_outline(),
        }
    }

    fn match_expression(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        if let Some(value) = node.child_by_field_name("value") {
            items.push(self.expression(value));
        }
        let arms = node
            .child_by_field_name("body")
            .map(named_children)
            .unwrap_or_default();
        let match_arms: Vec<TsNode<'_>> = arms
            .into_iter()
            .filter(|arm| arm.kind() == "match_arm")
            .collect();
        if let Some(focus) = self.focus_line.get()
            && match_arms.len() >= 2
            && let Some(matched_arm) = unique_focused_arm(&match_arms, focus)
        {
            // 消费掉聚焦行号：命中分发路由后立刻恢复完整降级，确保该臂内部的
            // 子 `match` 全部保留（例如结果解包 / 错误分类）。
            self.focus_line.set(None);
            self.kept_arm
                .set(Some((line_of(matched_arm), end_line_of(matched_arm))));
            {
                let mut pruned = self.pruned_arms.borrow_mut();
                for arm in &match_arms {
                    if arm.id() != matched_arm.id() {
                        pruned.push((line_of(*arm), end_line_of(*arm)));
                    }
                }
            }
            let pattern = matched_arm
                .child_by_field_name("pattern")
                .map(|pattern| self.text(pattern))
                .unwrap_or_default();
            if !pattern.is_empty() {
                items.push(CfgOutline::action(
                    line_of(matched_arm),
                    format!("match {}", truncate_label(&pattern, LABEL_CHARS)),
                ));
            }
            if let Some(arm_value) = matched_arm.child_by_field_name("value") {
                items.push(self.statement(arm_value));
            }
            return CfgOutline::seq(items);
        }
        let mut lowered: Vec<(String, CfgOutline)> = Vec::new();
        let mut covers_all = false;
        for arm in match_arms {
            let pattern_node = arm.child_by_field_name("pattern");
            let pattern = pattern_node
                .map(|pattern| self.text(pattern))
                .unwrap_or_default();
            let body = arm
                .child_by_field_name("value")
                .map(|value| self.statement(value))
                .unwrap_or_else(empty_outline);
            covers_all =
                covers_all || pattern_node.is_some_and(|node| self.covers_all_values(node));
            lowered.push((pattern, body));
        }
        if let Some((first_pattern, first_body)) = lowered.first().cloned() {
            if lowered.len() == 1 && covers_all {
                // 只有一条通配/绑定臂:`match` 必然命中它,没有第二条路径可言。
                // 这里把臂体直接接到主干——若仍产出 `CfgBranch`,`emit_branch` 会给
                // "零 alternatives" 补一条 `BranchFalse` 再落到 `NormalExit`,把一条
                // 永远走不到的分支画成正常出口(假失败路径)。
                items.push(first_body);
                return CfgOutline::seq(items);
            }
            let semantic = if lowered.iter().any(|(pattern, _)| is_error_pattern(pattern)) {
                BranchSemantic::ErrorCheck
            } else if lowered.iter().any(|(pattern, _)| is_none_pattern(pattern)) {
                BranchSemantic::NullCheck
            } else {
                BranchSemantic::BizRule
            };
            let mut branch = CfgBranch::new(
                semantic,
                line_of(node),
                format!("match ({first_pattern})"),
                first_body,
            );
            for (pattern, body) in lowered.iter().skip(1) {
                branch = branch.with_alternative(pattern.clone(), body.clone());
            }
            if !covers_all {
                // 没有通配/绑定臂:降级器无法证明这些臂覆盖全集(Rust 编译器能),
                // 因此保留一条隐式 fallthrough——宁可多留一条可达路径,也不静默
                // 删除 `match` 之后的语句。
                branch = branch.with_alternative("", empty_outline());
            }
            items.push(CfgOutline::Branch(Box::new(branch)));
        }
        CfgOutline::seq(items)
    }

    fn loop_expression(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        // `while`/`while let` 的条件、`for` 的迭代器表达式都先于循环体执行,
        // 其中的调用、副作用与 `?`(`for x in repo.list()?`)必须下钻。
        if let Some(condition) = node.child_by_field_name("condition") {
            items.push(self.expression(condition));
        }
        if let Some(value) = node.child_by_field_name("value") {
            items.push(self.expression(value));
        }
        let body = node.child_by_field_name("body");
        items.push(CfgOutline::loop_region(
            line_of(node),
            header_before(node, body, self.source),
            body.map(|body| self.statement(body))
                .unwrap_or_else(empty_outline),
        ));
        CfgOutline::seq(items)
    }

    // ---- 表达式 -----------------------------------------------------------

    /// 只保留"有控制流或调用"的部分;纯计算返回空顺序块,由语句级折叠成 `ActionBlock`。
    fn expression(&self, node: TsNode<'_>) -> CfgOutline {
        match node.kind() {
            "call_expression" => self.call(node),
            "try_expression" => self.try_expression(node),
            "if_expression" => self.if_expression(node),
            "match_expression" => self.match_expression(node),
            "while_expression" | "loop_expression" | "for_expression" => self.loop_expression(node),
            "macro_invocation" => self.macro_invocation(node),
            "return_expression" => self.return_expression(node),
            "block" | "unsafe_block" | "async_block" | "gen_block" | "try_block"
            | "const_block" => self.block(node),
            // 闭包体不是当前函数的控制流(`?`/`return` 从闭包自身返回),
            // 只保留闭包外的调用点,不伪造早退。
            "closure_expression" => empty_outline(),
            "let_condition"
            | "let_chain"
            | "await_expression"
            | "parenthesized_expression"
            | "unary_expression"
            | "reference_expression"
            | "cast_expression"
            | "type_cast_expression"
            | "binary_expression"
            | "assignment_expression"
            | "compound_assignment_expr"
            | "range_expression"
            | "index_expression"
            | "field_expression"
            | "tuple_expression"
            | "array_expression"
            | "arguments"
            | "struct_expression"
            | "field_initializer"
            | "field_initializer_list"
            | "shorthand_field_initializer"
            | "yield_expression"
            | "generic_function" => self.children(node),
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

    /// `expr?`:成功沿主干,失败侧早退。
    fn try_expression(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items: Vec<CfgOutline> = named_children(node)
            .into_iter()
            .filter(|child| !is_comment(*child))
            .map(|child| self.expression(child))
            .collect();
        items.push(CfgOutline::branch(
            BranchSemantic::ErrorCheck,
            line_of(node),
            format!("{}?", self.text(node).trim_end_matches('?')),
            CfgOutline::early_exit(line_of(node), format!("? {}", self.text(node)), true),
        ));
        CfgOutline::seq(items)
    }

    fn call(&self, node: TsNode<'_>) -> CfgOutline {
        let function = node.child_by_field_name("function");
        let callee = function.map(|function| self.callee_name(function));
        let mut items = Vec::new();
        // 接收者(如 `client.connect()?.send(req)` 的 `client.connect()?`)与实参
        // (如 `write(repo.find(id)?)`)在调用本身之前求值,其中的调用、副作用与
        // `?` 早退分支必须先下钻,否则会整段丢失。
        if let Some(function) = function {
            items.push(self.callee_outline(function));
        }
        if let Some(arguments) = node.child_by_field_name("arguments") {
            items.push(self.expression(arguments));
        }
        let text = self.text(node);
        let label = truncate_label(&text, LABEL_CHARS);
        let step = match callee.as_deref().and_then(effect_of) {
            Some(kind) => CfgOutline::effect(line_of(node), label, CfgEffect::new(kind, "")),
            None if is_continuation(function, callee.as_deref(), self.source) => {
                CfgOutline::continuation(line_of(node), label)
            }
            None => CfgOutline::call(line_of(node), text, callee),
        };
        items.push(step);
        CfgOutline::seq(items)
    }

    /// 被调表达式里的嵌套调用/`?`:字段调用的接收者、泛型限定与括号包裹的调用。
    fn callee_outline(&self, node: TsNode<'_>) -> CfgOutline {
        match node.kind() {
            "field_expression" => node
                .child_by_field_name("value")
                .map(|value| self.expression(value))
                .unwrap_or_else(empty_outline),
            "generic_function" => node
                .child_by_field_name("function")
                .map(|function| self.callee_outline(function))
                .unwrap_or_else(empty_outline),
            "try_expression"
            | "call_expression"
            | "await_expression"
            | "parenthesized_expression" => self.expression(node),
            _ => empty_outline(),
        }
    }

    fn macro_invocation(&self, node: TsNode<'_>) -> CfgOutline {
        let name = node
            .child_by_field_name("macro")
            .map(|name| self.text(name))
            .unwrap_or_default();
        let label = truncate_label(&self.text(node), LABEL_CHARS);
        match name.as_str() {
            "panic" | "unreachable" | "todo" | "unimplemented" | "abort" => {
                CfgOutline::early_exit(line_of(node), label, true)
            }
            "assert" | "assert_eq" | "assert_ne" | "debug_assert" | "debug_assert_eq"
            | "debug_assert_ne" => CfgOutline::branch(
                BranchSemantic::Guard,
                line_of(node),
                label.clone(),
                CfgOutline::early_exit(line_of(node), label, true),
            ),
            "format" | "format_args" | "print" | "println" | "eprint" | "eprintln" | "write"
            | "writeln" | "vec" | "dbg" => CfgOutline::call(line_of(node), label, Some(name)),
            _ => CfgOutline::opaque(line_of(node), label, "macro_not_expanded"),
        }
    }

    // ---- 小工具 -----------------------------------------------------------

    fn children(&self, node: TsNode<'_>) -> CfgOutline {
        CfgOutline::seq(
            named_children(node)
                .into_iter()
                .map(|child| self.expression(child))
                .collect(),
        )
    }

    fn callee_name(&self, node: TsNode<'_>) -> String {
        match node.kind() {
            "field_expression" => node
                .child_by_field_name("field")
                .map(|field| self.text(field))
                .unwrap_or_else(|| self.text(node)),
            "scoped_identifier" => node
                .child_by_field_name("name")
                .map(|name| self.text(name))
                .unwrap_or_else(|| self.text(node)),
            _ => self.text(node),
        }
    }

    /// `match` 的这一臂是否覆盖全部取值(通配 `_` / `..` 或纯绑定标识符)。
    fn covers_all_values(&self, pattern: TsNode<'_>) -> bool {
        // 带守卫的臂(`Some(x) if x > 0`)只覆盖一部分。
        if pattern.child_by_field_name("condition").is_some() {
            return false;
        }
        pattern_text_covers_all(&self.text(pattern))
    }

    fn text(&self, node: TsNode<'_>) -> String {
        text_of(node, self.source)
    }
}

/// 空顺序块。
fn empty_outline() -> CfgOutline {
    CfgOutline::seq(Vec::new())
}

/// 注释节点种类(Rust 语法里注释是具名节点,`#[doc]` 之外的文档注释同属注释)。
fn is_comment(node: TsNode<'_>) -> bool {
    matches!(node.kind(), "line_comment" | "block_comment")
}

/// 仅当聚焦行号恰好落入唯一一条 `match_arm` 的模式头部时返回该臂（多义则放弃聚焦）。
fn unique_focused_arm<'tree>(arms: &[TsNode<'tree>], focus_line: u32) -> Option<TsNode<'tree>> {
    let mut matched = None;
    for arm in arms {
        let start = line_of(*arm);
        let pattern_end = arm
            .child_by_field_name("pattern")
            .map(end_line_of)
            .unwrap_or(start);
        if start <= focus_line && focus_line <= pattern_end {
            if matched.is_some() {
                return None;
            }
            matched = Some(*arm);
        }
    }
    matched
}

/// 从 `[start, end]` 中剔除被跳过的 `pruned` 区间，同时保护 `kept` 区间不被相邻行误削。
fn complement_spans(
    start: u32,
    end: u32,
    pruned: &[(u32, u32)],
    kept: Option<(u32, u32)>,
) -> Vec<(u32, u32)> {
    if start > end {
        return Vec::new();
    }
    let mut removed: Vec<(u32, u32)> = Vec::new();
    for &(raw_start, raw_end) in pruned {
        if raw_start > raw_end || raw_end < start || raw_start > end {
            continue;
        }
        let ps = raw_start.max(start);
        let pe = raw_end.min(end);
        match kept {
            Some((ks, ke)) if pe >= ks && ps <= ke => {
                if ps < ks {
                    removed.push((ps, ks - 1));
                }
                if pe > ke {
                    removed.push((ke + 1, pe));
                }
            }
            _ => removed.push((ps, pe)),
        }
    }
    removed.sort();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (rs, re) in removed {
        if let Some(last) = merged.last_mut()
            && rs <= last.1.saturating_add(1)
        {
            last.1 = last.1.max(re);
        } else {
            merged.push((rs, re));
        }
    }
    let mut spans = Vec::new();
    let mut cursor = start;
    for (rs, re) in merged {
        if rs > cursor {
            spans.push((cursor, rs - 1));
        }
        let Some(next) = re.checked_add(1) else {
            return spans;
        };
        cursor = cursor.max(next);
    }
    if cursor <= end {
        spans.push((cursor, end));
    }
    spans
}

/// 取第一个非注释的具名子节点(`else /* … */ { … }` 的注释不能挡掉分支体)。
fn branch_child(node: TsNode<'_>) -> Option<TsNode<'_>> {
    named_children(node)
        .into_iter()
        .find(|child| !is_comment(*child))
}

/// 取 `body` 之前、且不含注释的头部文本(`for`/`while` 的可读标题)。
fn header_before(node: TsNode<'_>, body: Option<TsNode<'_>>, source: &str) -> String {
    let start = node.start_byte();
    let end = body
        .map(|body| body.start_byte())
        .unwrap_or_else(|| node.end_byte());
    let header = source.get(start..end).unwrap_or_default();
    strip_comments(header)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 去掉 `/* … */` 与 `// …` 片段(只服务于可读标签,不改语义)。
fn strip_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut index = 0;
    while index < bytes.len() {
        if bytes.get(index) == Some(&b'/') && bytes.get(index + 1) == Some(&b'*') {
            out.push_str(text.get(cursor..index).unwrap_or_default());
            out.push(' ');
            let end = text
                .get(index + 2..)
                .and_then(|rest| rest.find("*/"))
                .map(|offset| index + 2 + offset + 2)
                .unwrap_or(bytes.len());
            cursor = end.min(bytes.len());
            index = cursor;
            continue;
        }
        if bytes.get(index) == Some(&b'/') && bytes.get(index + 1) == Some(&b'/') {
            out.push_str(text.get(cursor..index).unwrap_or_default());
            out.push(' ');
            let end = text
                .get(index..)
                .and_then(|rest| rest.find('\n'))
                .map(|offset| index + offset)
                .unwrap_or(bytes.len());
            cursor = end;
            index = end;
            continue;
        }
        index += 1;
    }
    out.push_str(text.get(cursor..).unwrap_or_default());
    out
}

/// 模式文本是否覆盖全部取值。
fn pattern_text_covers_all(pattern: &str) -> bool {
    let pattern = pattern.trim();
    if pattern == "_" || pattern == ".." {
        return true;
    }
    // `other`/`_other` 这类纯绑定模式覆盖全部取值;`Some(_)`/`Err(_)` 只覆盖一个变体。
    !pattern.is_empty()
        && pattern
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        && pattern
            .chars()
            .next()
            .is_some_and(|ch| ch == '_' || ch.is_ascii_lowercase())
}

/// 洋葱中间件续体:`next.run(request)` / `next.call(request)`。
fn is_continuation(function: Option<TsNode<'_>>, callee: Option<&str>, source: &str) -> bool {
    let (Some(function), Some(callee)) = (function, callee) else {
        return false;
    };
    if !matches!(callee, "run" | "call") || function.kind() != "field_expression" {
        return false;
    }
    function
        .child_by_field_name("value")
        .map(|receiver| text_of(receiver, source))
        .is_some_and(|receiver| receiver_tail(&receiver) == "next")
}

/// 取表达式文本的尾段(`self.next` → `next`)。
fn receiver_tail(text: &str) -> &str {
    text.rsplit(['.', ':', ' ', '*', '&'])
        .next()
        .unwrap_or(text)
        .trim()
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
    } else if ["is_none", "is_some", "== none", "!= none", "is_empty"]
        .iter()
        .any(|keyword| lower.contains(keyword))
    {
        BranchSemantic::NullCheck
    } else if ["err", "error", "fail"]
        .iter()
        .any(|keyword| lower.contains(keyword))
    {
        BranchSemantic::ErrorCheck
    } else if ["limit", "valid", "empty", "min", "max"]
        .iter()
        .any(|keyword| lower.contains(keyword))
    {
        BranchSemantic::Guard
    } else {
        BranchSemantic::BizRule
    }
}

/// `match` 的错误臂模式。
fn is_error_pattern(pattern: &str) -> bool {
    pattern.contains("Err") || pattern.contains("Error") || pattern.contains("error")
}

/// `match` 的空值臂模式。
fn is_none_pattern(pattern: &str) -> bool {
    pattern.contains("None") || pattern.contains("Some(")
}

/// 事务/事件原语的启发式识别(资源名留空,由 ICFG 结合实参补齐)。
fn effect_of(callee: &str) -> Option<EffectKind> {
    let lower = callee.to_ascii_lowercase();
    match lower.as_str() {
        "commit" => Some(EffectKind::TxCommit),
        "rollback" => Some(EffectKind::TxRollback),
        "begin" => Some(EffectKind::TxBegin),
        "savepoint" => Some(EffectKind::TxSavepoint),
        "publish" | "emit" => Some(EffectKind::EventEmit),
        _ => None,
    }
}

/// 单测:验证 `?`、`let ... else`、`match` 错误臂与未支持宏的降级口径。
#[cfg(test)]
mod tests {
    use super::*;
    use karta_analysis::{CfgEdgeKind, CfgNode, CfgNodeKind, split_onion_cfg};
    use karta_model::EffectKind;

    fn lower_source(source: &str, target: FnCfgTarget) -> BusinessCfg {
        let file = SourceFile {
            path: "src/handler.rs",
            source,
            language: Language::Rust,
        };
        let mut cfgs = lower(&file, std::slice::from_ref(&target)).expect("降级失败");
        assert_eq!(cfgs.len(), 1);
        cfgs.remove(0)
    }

    fn lower_named(source: &str, name: &str, start_line: u32, end_line: u32) -> BusinessCfg {
        lower_source(
            source,
            FnCfgTarget::new(
                format!("src/handler.rs::{name}"),
                name,
                start_line,
                end_line,
            ),
        )
    }

    fn lower_all(source: &str, targets: &[FnCfgTarget]) -> Vec<BusinessCfg> {
        let file = SourceFile {
            path: "src/handler.rs",
            source,
            language: Language::Rust,
        };
        lower(&file, targets).expect("降级失败")
    }

    fn labels(cfg: &BusinessCfg) -> Vec<String> {
        cfg.nodes.iter().map(|node| node.label.clone()).collect()
    }

    fn find_call<'a>(cfg: &'a BusinessCfg, prefix: &str) -> Option<&'a CfgNode> {
        cfg.nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::CallSite && node.label.starts_with(prefix))
    }

    #[test]
    fn try_operator_let_else_and_match_error_arms_become_early_exits() {
        let source = r#"
fn handler(id: u32) -> Result<u32> {
    let user = repo.find(id)?;
    let Some(token) = req.token else {
        return Err(Error::Unauthorized);
    };
    match cache.get(user) {
        Ok(value) => value,
        Err(cause) => return Err(Error::Cache(cause)),
    }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.rs::handler", "handler", 2, 12),
        );
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        let early: Vec<&CfgNode> = cfg
            .nodes
            .iter()
            .filter(|node| node.kind == CfgNodeKind::EarlyExit)
            .collect();
        assert!(early.len() >= 3, "应至少有三处早退:{:?}", labels(&cfg));
        assert!(early.iter().all(|node| node.propagates_error));
        assert!(
            cfg.nodes
                .iter()
                .filter(|node| node.kind == CfgNodeKind::BranchHead)
                .count()
                >= 3,
            "? / let else / match 都应产出分支头:{:?}",
            labels(&cfg)
        );
        // 函数体以 match 表达式收尾,正常返回出口仍存在。
        assert!(cfg.normal_exit.is_some());
        assert!(cfg.nodes.iter().any(|node| node.label == "repo.find(id)"));
        // 早退是终态:不伪造后续边。
        assert!(
            early
                .iter()
                .all(|node| cfg.outgoing(&node.id).next().is_none())
        );
    }

    #[test]
    fn unsupported_macros_fall_back_to_opaque_and_logging_macros_do_not() {
        let source = r#"
fn handler() {
    println!("handled");
    custom_macro!(x);
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.rs::handler", "handler", 2, 5),
        );
        assert!(cfg.has_opaque);
        let opaque = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::OpaqueStep)
            .expect("缺少占位节点");
        assert_eq!(opaque.opaque_reason.as_deref(), Some("macro_not_expanded"));
        // 打印宏按调用点保留,不制造噪声占位。
        assert!(
            cfg.nodes.iter().any(
                |node| node.kind == CfgNodeKind::CallSite && node.label.starts_with("println!")
            )
        );
    }

    #[test]
    fn loops_keep_back_edges_and_pure_statements_fold_into_action_blocks() {
        let source = r#"
fn handler(items: Vec<u32>) {
    let total = 1 + 2;
    for item in items {
        tx.execute(item)?;
    }
    let _ = total;
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.rs::handler", "handler", 2, 8),
        );
        let loop_header = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::LoopHeader)
            .expect("缺少循环头");
        assert!(loop_header.label.starts_with("for item in items"));
        assert!(
            cfg.edges
                .iter()
                .any(|edge| edge.kind == karta_analysis::CfgEdgeKind::LoopBack && edge.is_back_edge)
        );
        // 纯局部计算折叠成操作块;带调用的语句保留调用点。
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::ActionBlock)
        );
        assert!(cfg.nodes.iter().any(
            |node| node.kind == CfgNodeKind::CallSite && node.label.starts_with("tx.execute(")
        ));
    }

    #[test]
    fn missing_target_degrades_to_opaque_instead_of_error() {
        let file = SourceFile {
            path: "src/handler.rs",
            source: "fn other() {}",
            language: Language::Rust,
        };
        let cfgs = lower(
            &file,
            &[FnCfgTarget::new(
                "src/handler.rs::handler",
                "handler",
                9,
                12,
            )],
        )
        .expect("降级失败");
        assert_eq!(cfgs.len(), 1);
        assert!(cfgs[0].has_opaque);
        // 降级占位仍然带目标行号,供 UI 定位。
        assert_eq!(cfgs[0].source_lines, (9, 9));
        assert_eq!(cfgs[0].nodes[0].line, 9);
    }

    // ---- P0-10 / P1-CFG-1～6 回归 -------------------------------------------

    #[test]
    fn async_blocks_expand_and_keep_inner_calls_and_effects() {
        let source = r#"
fn spawn_work() {
    tokio::spawn(async move {
        let _ = tx.commit().await;
        audit.record("spawned");
    });
}
"#;
        let cfg = lower_named(source, "spawn_work", 2, 7);
        assert!(
            !cfg.has_opaque,
            "`async move {{ … }}` 不该退化成占位:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.nodes.iter().any(|node| {
                node.kind == CfgNodeKind::EffectPrim
                    && node
                        .effects
                        .iter()
                        .any(|effect| effect.kind == EffectKind::TxCommit)
            }),
            "async 块里的副作用必须保留:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "audit.record(").is_some(),
            "async 块里的调用必须保留:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn question_marks_in_receiver_and_arguments_become_early_exits() {
        let source = r#"
fn handler(id: u64) -> Result<Response> {
    let client = pool.get()?;
    let response = client.connect()?.send(repo.find(id)?).await?;
    return Ok(response);
}
"#;
        let cfg = lower_named(source, "handler", 2, 6);
        let early: Vec<&CfgNode> = cfg
            .nodes
            .iter()
            .filter(|node| node.kind == CfgNodeKind::EarlyExit)
            .collect();
        assert!(
            early.len() >= 4,
            "接收者/实参里的 `?` 都要落早退:{:?}",
            labels(&cfg)
        );
        let question_marks: Vec<&&CfgNode> = early
            .iter()
            .filter(|node| node.label.starts_with("? "))
            .collect();
        assert!(
            question_marks.len() >= 3,
            "三个 `?` 各要一条早退:{:?}",
            labels(&cfg)
        );
        assert!(
            question_marks.iter().all(|node| node.propagates_error),
            "`?` 早退必须携带错误传播标记:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "client.connect()").is_some(),
            "接收者里的调用丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "repo.find(id)").is_some(),
            "实参里的调用丢了:{:?}",
            labels(&cfg)
        );
        let error_heads = cfg
            .nodes
            .iter()
            .filter(|node| {
                node.kind == CfgNodeKind::BranchHead
                    && node.branch_semantic == Some(BranchSemantic::ErrorCheck)
            })
            .count();
        assert!(
            error_heads >= 3,
            "每个 `?` 都应有自己的错误分叉:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn question_marks_inside_return_ok_are_lowered() {
        let source = r#"
fn load(id: u64) -> Result<User> {
    return Ok(repo.find(id)?.into_user()?);
}
"#;
        let cfg = lower_named(source, "load", 2, 4);
        let early = cfg
            .nodes
            .iter()
            .filter(|node| node.kind == CfgNodeKind::EarlyExit)
            .count();
        assert!(
            early >= 3,
            "`return Ok(f(a)?.b()?)` 要落两个 `?` 早退 + return 自身:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "repo.find(id)").is_some(),
            "`return Ok(… )` 内的调用丢了:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn pick_function_matches_name_and_line_and_never_falls_back_to_outer() {
        let source = r#"
fn outer() {
    work();
}
impl A {
    fn new() -> Self { a() }
}
impl B {
    fn new() -> Self { b() }
}
"#;
        // 同名 `new` 两个:必须按起始行选中 `impl B` 里的那个。
        let cfg = lower_named(source, "new", 9, 9);
        assert!(
            find_call(&cfg, "b()").is_some(),
            "同名函数选错了目标:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "a()").is_none(),
            "把另一个同名函数的 CFG 返回了:{:?}",
            labels(&cfg)
        );
        // 目标本身未被收录、起始行又落在外层函数体内:安全降级,绝不返回外层 CFG。
        let cfgs = lower_all(
            source,
            &[FnCfgTarget::new("src/handler.rs::closure", "closure", 3, 3)],
        );
        assert_eq!(cfgs.len(), 1);
        assert!(
            cfgs[0].has_opaque,
            "目标未收录时应降级而不是外层函数:{:?}",
            cfgs[0]
                .nodes
                .iter()
                .map(|node| node.label.clone())
                .collect::<Vec<_>>()
        );
        assert!(
            cfgs[0].nodes.iter().any(|node| {
                node.kind == CfgNodeKind::OpaqueStep
                    && node.opaque_reason.as_deref() == Some("target_not_found")
            }),
            "降级原因必须是 target_not_found"
        );
        // 内层函数是独立条目:按名字 + 行号就要选内层,不能落到外层函数体。
        let nested = r#"
fn outer() {
    fn inner() {
        detail();
    }
    inner();
}
"#;
        let cfg = lower_named(nested, "inner", 3, 5);
        assert!(
            find_call(&cfg, "detail()").is_some(),
            "内层函数没被选中:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "inner()").is_none(),
            "选成了外层函数:{:?}",
            labels(&cfg)
        );
    }

    /// `R2-M6`:目标名非空却找不到同名候选时,不能因为起止行重合就回退到异名函数。
    #[test]
    fn pick_function_never_falls_back_to_another_name_by_line() {
        let source = r#"
fn outer() {
    work();
}
"#;
        // 起止行与 `outer` 完全重合,但目标名是 `inner`:必须显式降级。
        let cfgs = lower_all(
            source,
            &[FnCfgTarget::new("src/handler.rs::inner", "inner", 2, 4)],
        );
        assert_eq!(cfgs.len(), 1);
        assert!(
            !cfgs[0]
                .nodes
                .iter()
                .any(|node| node.label.starts_with("work()")),
            "把异名外层函数的 CFG 当成了目标:{:?}",
            cfgs[0]
                .nodes
                .iter()
                .map(|node| node.label.clone())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            cfgs[0]
                .nodes
                .iter()
                .filter_map(|node| node.opaque_reason.clone())
                .collect::<Vec<_>>(),
            vec!["target_not_found".to_string()],
            "必须走 target_not_found 安全降级"
        );
        // 名字唯一且行区间覆盖目标起点时仍能选中(名字驱动,不退化成行驱动)。
        let cfg = lower_named(source, "outer", 2, 4);
        assert!(
            find_call(&cfg, "work()").is_some(),
            "同名候选没被选中:{:?}",
            labels(&cfg)
        );
    }

    /// `R2-M6`:同名同起点的嵌套 `fn` 不能靠更小 span 抢目标,结束行更贴近的才是本体。
    #[test]
    fn pick_function_prefers_the_end_line_over_a_smaller_span() {
        let source = r#"
fn handler() {
    outer();
}
fn other() {
    inner();
}
"#;
        let tree = karta_treesitter::parse(tree_sitter_rust::LANGUAGE.into(), "a.rs", source)
            .expect("解析失败");
        let mut functions = Vec::new();
        collect_functions(tree.root_node(), source, &mut functions);
        let outer = functions
            .iter()
            .find(|function| function.name == "handler")
            .expect("缺少 handler");
        let inner = functions
            .iter()
            .find(|function| function.name == "other")
            .expect("缺少 other");
        // 两个同名同起点候选,一个跨度小(嵌套 `fn`),另一个结束行更贴近目标记录。
        let candidates = vec![
            Function {
                name: "handler".to_string(),
                body: outer.body,
                start_line: 2,
                end_line: 8,
            },
            Function {
                name: "handler".to_string(),
                body: inner.body,
                start_line: 2,
                end_line: 5,
            },
        ];
        let target = FnCfgTarget::new("src/handler.rs::handler", "handler", 2, 7);
        let picked = pick_function(&candidates, &target).expect("必须选中一个候选");
        assert_eq!(
            picked.id(),
            outer.body.id(),
            "结束行更贴近的候选才是目标,不能被更小 span 的嵌套 fn 抢走"
        );
        let target = FnCfgTarget::new("src/handler.rs::handler", "handler", 2, 4);
        let picked = pick_function(&candidates, &target).expect("必须选中一个候选");
        assert_eq!(
            picked.id(),
            inner.body.id(),
            "目标结束行收紧后应选结束行更近的候选"
        );
    }

    #[test]
    fn non_exhaustive_match_keeps_implicit_fallthrough() {
        let source = r#"
fn handle(kind: Kind) -> u32 {
    match kind {
        Kind::Read => { return 1; }
        Kind::Write => { return 2; }
    }
    save();
    200
}
"#;
        let cfg = lower_named(source, "handle", 2, 8);
        assert!(
            find_call(&cfg, "save()").is_some(),
            "非穷尽 match 之后的语句不可丢:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.normal_exit.is_some(),
            "隐式 fallthrough 必须落到正常出口:{:?}",
            labels(&cfg)
        );
        // 有通配臂且全部终止:确实不可达,不再伪造 fallthrough。
        let exhaustive = r#"
fn handle(kind: Kind) -> u32 {
    match kind {
        Kind::Read => return 1,
        _ => return 2,
    }
}
"#;
        let cfg = lower_named(exhaustive, "handle", 2, 7);
        assert!(
            cfg.normal_exit.is_none(),
            "穷尽且全终止时不该出现正常出口:{:?}",
            labels(&cfg)
        );
    }

    /// `R2-M5`:单个穷尽 `match` 臂(`_`/纯绑定)没有第二条路径,不能由
    /// `emit_branch` 捏造一条 `BranchFalse -> NormalExit` 的假失败路径。
    #[test]
    fn single_exhaustive_match_arm_does_not_fabricate_a_false_branch() {
        let source = r#"
fn handle(kind: Kind) -> u32 {
    match kind {
        _ => return reject(kind),
    }
}
"#;
        let cfg = lower_named(source, "handle", 2, 6);
        assert!(
            find_call(&cfg, "reject(kind)").is_some(),
            "臂体里的调用丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            !cfg.edges
                .iter()
                .any(|edge| edge.kind == CfgEdgeKind::BranchFalse),
            "单臂穷尽 match 不该有 BranchFalse 假路径:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.normal_exit.is_none(),
            "臂体早退时不该凭空多出正常出口:{:?}",
            labels(&cfg)
        );
        // 纯绑定臂(`other`)同样覆盖全部取值。
        let binding = r#"
fn handle(kind: Kind) -> u32 {
    match kind {
        other => use_kind(other),
    }
}
"#;
        let cfg = lower_named(binding, "handle", 2, 6);
        assert!(
            !cfg.edges
                .iter()
                .any(|edge| edge.kind == CfgEdgeKind::BranchFalse),
            "绑定臂也是穷尽,不该补假路径:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "use_kind(other)").is_some(),
            "臂体丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.normal_exit.is_some(),
            "臂体正常返回时必须保留正常出口:{:?}",
            labels(&cfg)
        );
    }

    /// `R2-M5`:没有通配/绑定臂时,单臂 `match` 仍按文档保留隐式 fallthrough——
    /// 降级器证明不了 "Kind::Read 覆盖全集",宁可多留一条可达路径。
    #[test]
    fn single_non_exhaustive_match_arm_keeps_the_documented_fallthrough() {
        let source = r#"
fn handle(kind: Kind) -> u32 {
    match kind {
        Kind::Read => return reject(kind),
    }
    save();
    200
}
"#;
        let cfg = lower_named(source, "handle", 2, 8);
        let save = find_call(&cfg, "save()").expect("match 之后的语句被静默删除");
        assert!(
            cfg.incoming(&save.id)
                .any(|edge| edge.kind == CfgEdgeKind::BranchFalse),
            "隐式 fallthrough 必须走 BranchFalse:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.normal_exit.is_some(),
            "隐式 fallthrough 必须落到正常出口:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn loop_iterators_and_conditions_are_lowered() {
        let source = r#"
fn run(items: Vec<u32>) -> Result<u32> {
    for item in repo.list()? {
        tx.execute(item)?;
    }
    while let Some(next) = queue.pop() {
        save(next);
    }
    Ok(0)
}
"#;
        let cfg = lower_named(source, "run", 2, 9);
        assert!(
            find_call(&cfg, "repo.list()").is_some(),
            "`for` 的迭代器表达式丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "queue.pop()").is_some(),
            "`while let` 的条件表达式丢了:{:?}",
            labels(&cfg)
        );
        let headers: Vec<&str> = cfg
            .nodes
            .iter()
            .filter(|node| node.kind == CfgNodeKind::LoopHeader)
            .map(|node| node.label.as_str())
            .collect();
        assert!(
            headers
                .iter()
                .any(|label| label.starts_with("for item in repo.list()?")),
            "循环头不对:{headers:?}"
        );
        assert!(
            headers
                .iter()
                .any(|label| label.starts_with("while let Some(next) = queue.pop()")),
            "循环头不对:{headers:?}"
        );
        assert!(
            cfg.nodes
                .iter()
                .filter(|node| node.kind == CfgNodeKind::EarlyExit)
                .count()
                >= 2,
            "迭代器与体内 `?` 都该有早退:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn comments_never_become_action_blocks_and_never_drop_else_arms() {
        let source = r#"
fn handle(flag: bool) {
    if flag {
        work();
    } else /* 兜底说明 */ {
        other();
    }
    // 只有注释的一行
    finish();
}
"#;
        let cfg = lower_named(source, "handle", 2, 8);
        assert!(
            !cfg.nodes.iter().any(|node| node.label.contains("兜底说明")),
            "注释变成了节点:{:?}",
            labels(&cfg)
        );
        assert!(
            !cfg.nodes.iter().any(|node| node.label.contains("只有注释")),
            "注释变成了 ActionBlock:{:?}",
            labels(&cfg)
        );
        let other = find_call(&cfg, "other()").expect("注释挡掉了 else 分支体");
        assert!(
            cfg.incoming(&other.id)
                .any(|edge| edge.kind == CfgEdgeKind::BranchFalse),
            "else 分支应走 BranchFalse 边:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "finish()").is_some(),
            "注释之后的语句丢了:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn next_run_is_a_continuation_and_splits_onion_phases() {
        let source = r#"
async fn layer(request: Request, next: Next) -> Response {
    let response = next.run(request).await;
    audit.record(response.status());
    response
}
"#;
        let cfg = lower_named(source, "layer", 2, 6);
        assert_eq!(
            cfg.continuation_ids.len(),
            1,
            "`next.run(request)` 必须标成续体:{:?}",
            labels(&cfg)
        );
        let split = split_onion_cfg(&cfg);
        assert!(split.has_post_phase, "续体之后应有后置阶段");
        assert!(
            split
                .post
                .nodes
                .iter()
                .any(|node| node.label.starts_with("audit.record(")),
            "后置阶段的审计节点丢了:{:?}",
            split
                .post
                .nodes
                .iter()
                .map(|node| node.label.clone())
                .collect::<Vec<_>>()
        );
        assert!(
            !split
                .pre
                .nodes
                .iter()
                .any(|node| node.label.starts_with("audit.record(")),
            "续体之后的节点不该留在前置阶段"
        );
    }

    #[test]
    fn focused_match_arm_keeps_preamble_and_nested_match_while_pruning_siblings() {
        let source = r#"
fn dispatch(method: &str, path: &str) -> Result<i32, i32> {
    let query = parse_query(path)?;
    match (method, path) {
        ("GET", "/a") => handle_a(query),
        ("GET", "/b") => {
            match authorize(query) {
                Ok(user) => handle_b(user),
                Err(code) => return Err(code),
            }
        }
        ("POST", "/c") => handle_c(),
        _ => return Err(404),
    }
}
"#;
        let arm_b_line = source
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("(\"GET\", \"/b\")"))
            .map(|(index, _)| index as u32 + 1)
            .expect("定位 /b 路由行");
        let end_line = source.lines().count() as u32;
        let target = FnCfgTarget::new("src/api.rs::dispatch", "dispatch", 2, end_line)
            .with_focus_line(Some(arm_b_line));
        let cfg = lower_source(source, target);
        let text = labels(&cfg);

        assert!(
            find_call(&cfg, "parse_query(path)").is_some(),
            "分发前的前置调用 parse_query 不能被裁剪:{text:?}"
        );
        assert!(
            find_call(&cfg, "authorize(query)").is_some()
                && find_call(&cfg, "handle_b(user)").is_some(),
            "命中臂及其内层子 match 必须完整保留:{text:?}"
        );
        assert!(
            text.iter().any(|label| label == "return Err(code)"),
            "命中臂内层 match 的 Err 分支不能被误剪:{text:?}"
        );
        for sibling in ["handle_a(", "handle_c(", "return Err(404)"] {
            assert!(
                !text.iter().any(|label| label.contains(sibling)),
                "无关兄弟路由臂 `{sibling}` 必须被跳过:{text:?}"
            );
        }
        assert!(
            !cfg.focused_spans.is_empty(),
            "触发聚焦剪枝后必须产出 focused_spans"
        );
        let line_of_substr = |needle: &str| -> u32 {
            source
                .lines()
                .enumerate()
                .find(|(_, line)| line.contains(needle))
                .map(|(index, _)| index as u32 + 1)
                .unwrap_or(0)
        };
        let in_spans = |line: u32| {
            cfg.focused_spans
                .iter()
                .any(|&(start, end)| line >= start && line <= end)
        };
        assert!(in_spans(line_of_substr("parse_query(path)")));
        assert!(in_spans(arm_b_line));
        assert!(in_spans(line_of_substr("handle_b(user)")));
        assert!(!in_spans(line_of_substr("handle_a(query)")));
        assert!(!in_spans(line_of_substr("handle_c()")));
    }
}
