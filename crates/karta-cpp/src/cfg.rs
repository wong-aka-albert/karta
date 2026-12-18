//! C/C++ 的业务 CFG 降级器:AST → 语言无关的 [`CfgOutline`]。
//!
//! 本文件只做 C/C++ 自己的语法归类,控制流拼装(分支扇出、循环回边、早退终态、
//! 稳定 ID)全部交给 [`karta_analysis::CfgBuilder`]。
//!
//! 覆盖面(保守但绝不空实现):
//! - `if`/`switch`/`for`(区间 `for`)/`while`/`do` 覆盖分支与回边;循环的初始化、
//!   区间迭代源(`for (auto& x : repo.list())`)与 `update` 表达式都不丢弃;
//! - `case` 穿透按真实语义合并:只有标签的 `case 1:` 并进下一组的标签,末尾没有
//!   `break`/`return`/`throw`/`goto` 的分支把后续分支体并进来;没有 `default` 时保留
//!   "没有 case 命中"的隐式后续路径,不把 `switch` 之后的代码当不可达删掉;
//! - `default` 只按 AST 形状识别(`case_statement` 无 `value` 字段):`case default_mode:`
//!   是普通 case,不是 `default`;只有 `default` 一路时 `switch` 必然命中,直接展开分支体,
//!   不产出分支头(否则核心会为"零分支"补一条假的 `BranchFalse` 后续路径);
//! - `try`/`catch` 的异常边;函数级 `try`(`T f() try { … } catch (…) { … }`)的
//!   `catch` 不再被当成普通语句丢掉;
//! - `next(chain)` / `next->handle(req)` 标成
//!   [`karta_analysis::CfgNodeKind::Continuation`](洋葱续体);C++ 没有统一的中间件语法,
//!   因此只认字面量 `next` 变量,`std::next(...)`、`iter.next()` 一律不猜;
//! - 目标函数按 `name` + 行区间(`start_line`/`end_line`)选取:局部类方法、函数内
//!   定义的内联回调不会被"包含回退"错选,名字不符时宁可显式降级;
//! - `return`/`throw` 落早退终态;`field_expression`/`pointer_expression`/
//!   `subscript_expression`/`co_await_expression` 下钻到内部调用;
//! - 注释是具名 `extra` 节点:既不折叠成 `ActionBlock`,也不打断 `else`/`switch`/语句;
//! - 模板、宏、lambda、`goto` 等未覆盖语法安全落 `OpaqueStep`(不崩溃、不静默跳过)。

use karta_analysis::{
    BranchSemantic, BusinessCfg, CfgBranch, CfgBuilder, CfgEffect, CfgOutline, CfgTry, FnCfgTarget,
    normalize_predicate, truncate_label,
};
use karta_index::SourceFile;
use karta_model::{EffectKind, Language, Result};
use karta_treesitter::{TsNode, end_line_of, line_of, named_children, text_of};

/// 单步标签的最大长度。
const LABEL_CHARS: usize = 80;
/// `default:` 分支的标签(`case <expr>:` 用表达式原文)。
const DEFAULT_LABEL: &str = "default";
/// `switch` 穿透合并的最大连续层数(防御深链线性膨胀,超出后退化为不合并)。
const FALLTHROUGH_LIMIT: usize = 8;

/// 按目标函数降级。
pub(crate) fn lower(file: &SourceFile<'_>, targets: &[FnCfgTarget]) -> Result<Vec<BusinessCfg>> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let tree = karta_treesitter::parse(tree_sitter_cpp::LANGUAGE.into(), file.path, file.source)?;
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
                Language::Cpp,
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

/// 收集文件内全部函数定义(含 `void Foo::bar() {}` 与局部类的方法)。
fn collect_functions<'tree>(node: TsNode<'tree>, source: &str, out: &mut Vec<Function<'tree>>) {
    if node.kind() == "function_definition"
        && let Some(body) = node.child_by_field_name("body")
    {
        out.push(Function {
            body,
            name: function_name(node, source).unwrap_or_default(),
            start_line: line_of(node),
            end_line: end_line_of(node),
        });
    }
    for child in named_children(node) {
        collect_functions(child, source, out);
    }
}

/// 函数名:C++ 的名字藏在声明符链里(`void Foo::bar() {}` → `bar`)。
fn function_name(node: TsNode<'_>, source: &str) -> Option<String> {
    if let Some(name) = node.child_by_field_name("name") {
        let text = text_of(name, source);
        if !text.is_empty() {
            return Some(text);
        }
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
                    .map(|name| text_of(name, source))
                    .unwrap_or_default();
                return (!name.is_empty()).then_some(name);
            }
            _ => {
                let text = text_of(declarator, source);
                return (!text.is_empty()).then_some(text);
            }
        }
    }
}

/// 选中最贴合目标函数的候选(`name` 优先,再用 `start_line`/`end_line` 收口)。
///
/// 排序口径(逐级比较,末级用收集顺序兜底,结果确定):
/// 1. 匹配等级:名字命中且起始行相等 → 名字命中且行区间覆盖目标起点 →
///    名字唯一但行区间不覆盖(记行口径偏差,如宏展开);
/// 2. 结束行距离 `|候选结束行 - 目标结束行|`:同名同起点(局部类方法、内联回调)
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

/// 候选名是否与目标名一致(容许目标名带限定前缀,如 `Foo::bar`)。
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

/// `switch` 的一组分支(`case 1: case 2:` 合并后的标签与语句)。
struct SwitchArm<'tree> {
    labels: Vec<String>,
    statements: Vec<TsNode<'tree>>,
}

impl SwitchArm<'_> {
    /// 分支体末尾没有显式离开 `switch` 的语句时穿透到下一组。
    fn falls_through(&self) -> bool {
        self.statements
            .last()
            .is_none_or(|last| !leaves_switch(*last))
    }
}

/// 语法归类器。
struct Lower<'a> {
    file: &'a str,
    source: &'a str,
}

impl Lower<'_> {
    /// 把一个函数体降级成完整 CFG。
    ///
    /// `body` 可能是 `compound_statement`,也可能是函数级 `try`(`T f() try { … }`)。
    fn function(&self, body: TsNode<'_>, target: &FnCfgTarget) -> BusinessCfg {
        let outline = self.statement(body);
        CfgBuilder::new(
            target.fn_id.clone(),
            self.file,
            Language::Cpp,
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
            // 注释是具名 `extra` 节点:跳过,而不是折叠成 `ActionBlock`。
            kind if is_comment(kind) => empty_outline(),
            "compound_statement" => self.block(node),
            "if_statement" => self.if_statement(node),
            // `else /* 注释 */ { … }`:`else_clause` 的第一个具名子节点可能是注释。
            "else_clause" => self
                .first_statement(node)
                .map(|child| self.statement(child))
                .unwrap_or_else(empty_outline),
            "for_statement" | "for_range_loop" | "while_statement" | "do_statement" => {
                self.loop_statement(node)
            }
            "try_statement" => self.try_statement(node),
            "switch_statement" => self.switch_statement(node),
            "return_statement" | "co_return_statement" => self.return_statement(node),
            "throw_statement" => self.throw_statement(node),
            "expression_statement" | "declaration" => self.expression_or_action(node),
            "break_statement" | "continue_statement" => empty_outline(),
            "labeled_statement" => self
                .first_statement(node)
                .map(|child| self.statement(child))
                .unwrap_or_else(empty_outline),
            "goto_statement" => CfgOutline::opaque(line_of(node), self.text(node), "goto"),
            "lambda_expression" => {
                CfgOutline::opaque(line_of(node), header_text(&self.text(node)), "lambda")
            }
            "template_declaration" => CfgOutline::opaque(
                line_of(node),
                header_text(&self.text(node)),
                "template_declaration",
            ),
            kind if kind.starts_with("preproc_") => CfgOutline::opaque(
                line_of(node),
                truncate_label(&self.text(node), LABEL_CHARS),
                "preprocessor_directive",
            ),
            _ => self.expression_or_action(node),
        }
    }

    /// 取子节点里第一个真正的语句(跳过语句标签与注释)。
    fn first_statement<'tree>(&self, node: TsNode<'tree>) -> Option<TsNode<'tree>> {
        named_children(node)
            .into_iter()
            .find(|child| child.kind() != "statement_identifier" && !is_comment(child.kind()))
    }

    fn if_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        let condition = node.child_by_field_name("condition");
        let condition_text = condition
            .map(|value| normalize_predicate(&self.text(value)))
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
        if let Some(alternative) = node.child_by_field_name("alternative") {
            branch = branch.with_alternative("", self.statement(alternative));
        }
        if let Some(condition) = condition {
            items.push(self.expression(condition));
        }
        items.push(CfgOutline::Branch(Box::new(branch)));
        CfgOutline::seq(items)
    }

    /// 循环:初始化/区间迭代源/条件在循环头之前求值,`update` 与 `do-while` 的条件
    /// 属于单次迭代的尾部。
    fn loop_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        if let Some(initializer) = node.child_by_field_name("initializer") {
            items.push(self.statement(initializer));
        }
        // `for (auto& item : repo.list())`:区间迭代源表达式不能丢。
        if let Some(right) = node.child_by_field_name("right") {
            items.push(self.expression(right));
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
        } else if let Some(update) = node.child_by_field_name("update") {
            body_items.push(self.expression(update));
        }
        items.push(CfgOutline::loop_region(
            line_of(node),
            header_text(&self.text(node)),
            CfgOutline::seq(body_items),
        ));
        CfgOutline::seq(items)
    }

    /// C++ 没有 `finally`:`try` + 多路 `catch` 的异常边由核心拼装。
    ///
    /// 函数级 `try`(`T f() try { … } catch (…) { … }`)的 `body` 字段同样是
    /// `compound_statement`,因此这条路径对两者都适用。
    fn try_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let body = node
            .child_by_field_name("body")
            .map(|body| self.statement(body))
            .unwrap_or_else(empty_outline);
        let mut try_region = CfgTry::new(line_of(node), "", body);
        for child in named_children(node) {
            if child.kind() != "catch_clause" {
                continue;
            }
            let label = child
                .child_by_field_name("parameters")
                .map(|parameters| self.text(parameters))
                .unwrap_or_else(|| "catch".to_string());
            let catch_body = child
                .child_by_field_name("body")
                .map(|body| self.statement(body))
                .unwrap_or_else(empty_outline);
            try_region = try_region.with_catch(line_of(child), label, catch_body);
        }
        CfgOutline::try_region(try_region)
    }

    fn switch_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        if let Some(condition) = node.child_by_field_name("condition") {
            items.push(self.expression(condition));
        }
        let cases: Vec<TsNode<'_>> = node
            .child_by_field_name("body")
            .map(|body| {
                named_children(body)
                    .into_iter()
                    .filter(|child| child.kind() == "case_statement")
                    .collect()
            })
            .unwrap_or_default();
        let mut arms: Vec<SwitchArm<'_>> = Vec::new();
        let mut pending: Vec<String> = Vec::new();
        let mut has_default = false;
        for case in cases {
            let value = case.child_by_field_name("value");
            let skip = value.map(|value| value.id());
            let label = match value {
                Some(value) => self.text(value),
                None => DEFAULT_LABEL.to_string(),
            };
            // 只按 AST 形状识别 `default`:`case default_mode:` 的 `value` 是标识符,
            // 绝不能用 `starts_with("default")` 之类的前缀判断误判成 `default`。
            has_default |= is_default_case(case);
            let statements: Vec<TsNode<'_>> = named_children(case)
                .into_iter()
                .filter(|child| Some(child.id()) != skip && !is_comment(child.kind()))
                .collect();
            if statements.is_empty() {
                // 只有标签的 `case 1:` 穿透到下一组,标签合并成一路;绝不能当成
                // "直接落到 switch 之后"的分支,那会捏造一条假成功路径。
                pending.extend(std::iter::once(label));
                continue;
            }
            let mut merged = std::mem::take(&mut pending);
            merged.extend(std::iter::once(label));
            arms.push(SwitchArm {
                labels: merged,
                statements,
            });
        }
        if !pending.is_empty() {
            // 末尾只剩标签(`case 9:` 后面没有语句):等价空分支,落到 `switch` 之后。
            arms.push(SwitchArm {
                labels: pending,
                statements: Vec::new(),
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
        items.push(CfgOutline::early_exit(line_of(node), text.clone(), false));
        CfgOutline::seq(items)
    }

    fn throw_statement(&self, node: TsNode<'_>) -> CfgOutline {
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
            "call_expression" | "new_expression" => self.call(node),
            "condition_clause"
            | "parenthesized_expression"
            | "binary_expression"
            | "unary_expression"
            | "assignment_expression"
            | "update_expression"
            | "comma_expression"
            | "argument_list"
            | "initializer_list"
            | "init_declarator"
            | "cast_expression"
            | "conditional_expression"
            | "field_expression"
            | "pointer_expression"
            | "subscript_expression"
            | "subscript_argument_list"
            | "co_await_expression" => self.children(node),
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
        let text = self.text(node);
        if node.kind() == "call_expression" && is_continuation(node, self.source) {
            return CfgOutline::continuation(line_of(node), truncate_label(&text, LABEL_CHARS));
        }
        let callee = node
            .child_by_field_name("function")
            .map(|function| self.callee_name(function))
            .or_else(|| node.child_by_field_name("type").map(|kind| self.text(kind)));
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
            "field_expression" => node
                .child_by_field_name("field")
                .map(|field| self.text(field))
                .unwrap_or_else(|| self.text(node)),
            "qualified_identifier" => node
                .child_by_field_name("name")
                .map(|name| self.text(name))
                .unwrap_or_else(|| self.text(node)),
            _ => self.text(node),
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

/// 注释节点种类(tree-sitter 把注释放进具名 `extra` 节点)。
fn is_comment(kind: &str) -> bool {
    matches!(kind, "comment" | "line_comment" | "block_comment")
}

/// 这个 `case_statement` 是否就是 `default:`。
///
/// tree-sitter-cpp 的 `case_statement` 只有 `case <expr>:` 才带 `value` 字段
/// (`case default_mode:` 的 `value` 是 `identifier`),`default:` 没有任何 `value`。
/// 因此这里只认 AST 形状:标签前缀(`starts_with("default")`)会把
/// `case default_mode:` / `case default_value:` 误判成 `default`,导致穷尽性判断
/// 反向出错(`switch` 之后的路径被当成不可达删掉,或多出一条假分支)。
fn is_default_case(case: TsNode<'_>) -> bool {
    case.child_by_field_name("value").is_none()
}

/// 语句是否必然离开当前 `switch` 分支(用于识别真实穿透)。
fn leaves_switch(node: TsNode<'_>) -> bool {
    match node.kind() {
        "break_statement"
        | "return_statement"
        | "co_return_statement"
        | "throw_statement"
        | "continue_statement"
        | "goto_statement" => true,
        "compound_statement" => named_children(node)
            .into_iter()
            .rev()
            .find(|child| !is_comment(child.kind()))
            .is_some_and(leaves_switch),
        _ => false,
    }
}

/// 中间件续体:C++ 没有统一语法,只认字面量 `next` 变量的两种洋葱写法。
///
/// - `next(chain)`(裸标识符调用,`next` 是续体回调参数);
/// - `next->handle(request)` / `next_.handle(request)`(`next` 是下一个处理器,
///   `handle` 是洋葱框架固定的入口名)。
///
/// `std::next(iter)`(限定名)与 `iter.next()`(成员名 `next`)一律不当续体:
/// 没有明确语法线索时不猜。
fn is_continuation(node: TsNode<'_>, source: &str) -> bool {
    let Some(function) = node.child_by_field_name("function") else {
        return false;
    };
    match function.kind() {
        "identifier" => text_of(function, source) == "next",
        "field_expression" => {
            let field = function
                .child_by_field_name("field")
                .map(|field| text_of(field, source));
            let receiver = function
                .child_by_field_name("argument")
                .map(|receiver| text_of(receiver, source));
            field.as_deref() == Some("handle")
                && matches!(receiver.as_deref(), Some("next" | "next_"))
        }
        _ => false,
    }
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
    } else if ["== nullptr", "!= nullptr", "== null", "nullptr"]
        .iter()
        .any(|keyword| lower.contains(keyword))
    {
        BranchSemantic::NullCheck
    } else if ["error", "exception", "fail"]
        .iter()
        .any(|keyword| lower.contains(keyword))
    {
        BranchSemantic::ErrorCheck
    } else if ["limit", "valid", "empty", "size()"]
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
        "begin" => Some(EffectKind::TxBegin),
        "savepoint" => Some(EffectKind::TxSavepoint),
        "publish" | "emit" => Some(EffectKind::EventEmit),
        _ => None,
    }
}

/// 单测:验证 C/C++ 的通用分支/返回、异常边、续体、`switch` 穿透与安全 opaque。
#[cfg(test)]
mod tests {
    use super::*;
    use karta_analysis::{CfgEdgeKind, CfgNodeKind, split_onion_cfg};

    fn lower_source(source: &str, target: FnCfgTarget) -> BusinessCfg {
        let file = SourceFile {
            path: "src/handler.cpp",
            source,
            language: Language::Cpp,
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
    fn branches_returns_and_try_catch_are_structured() {
        let source = r#"
Response create(Request req) {
  try {
    auto user = repo.find(req.id);
    if (!user) {
      return notFound();
    }
    for (auto& item : items) {
      save(item);
    }
    return ok(user);
  } catch (const NotFound& cause) {
    return notFound();
  }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::create", "create", 2, 14),
        );
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::BranchHead)
        );
        assert!(
            cfg.edges
                .iter()
                .any(|edge| edge.kind == CfgEdgeKind::LoopBack && edge.is_back_edge)
        );
        let call = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("repo.find("))
            .expect("缺少 try 体内调用");
        let catch_head = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("(const NotFound&"))
            .expect("缺少 catch 分派头");
        assert!(
            cfg.outgoing(&call.id)
                .any(|edge| edge.dst == catch_head.id && edge.kind == CfgEdgeKind::Exception)
        );
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.kind == CfgNodeKind::EarlyExit)
                .count(),
            3
        );
    }

    #[test]
    fn unsupported_syntax_degrades_to_opaque_without_panic() {
        let source = r#"
void run() {
  auto handler = [](int value) { return value; };
  #define MAGIC 1
  goto end;
end:
  cleanup();
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::run", "run", 2, 8),
        );
        assert!(cfg.has_opaque);
        let reasons: Vec<String> = cfg
            .nodes
            .iter()
            .filter_map(|node| node.opaque_reason.clone())
            .collect();
        assert!(reasons.iter().any(|reason| reason == "lambda"));
        assert!(reasons.iter().any(|reason| reason == "goto"));
        assert!(
            reasons
                .iter()
                .any(|reason| reason == "preprocessor_directive")
        );
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.label.starts_with("cleanup("))
        );
    }

    #[test]
    fn switch_cases_fan_out() {
        let source = r#"
int run(int value) {
  switch (value) {
    case 1: return work();
    default: return other();
  }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::run", "run", 2, 7),
        );
        assert_eq!(
            cfg.edges
                .iter()
                .filter(|edge| edge.kind == CfgEdgeKind::BranchCase)
                .count(),
            2
        );
    }

    /// `P1-CFG-1`:`next(chain)` 必须落成 `Continuation`,洋葱拆分的生产输入由此产生。
    #[test]
    fn next_call_becomes_continuation_and_splits_onion() {
        let source = r#"
void handle(Request& req, Chain& next_handler) {
  if (!authorized(req)) {
    return;
  }
  next(next_handler);
  audit.log("after");
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::handle", "handle", 2, 8),
        );
        let continuation = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::Continuation)
            .unwrap_or_else(|| panic!("缺少续体节点:{:?}", labels(&cfg)));
        assert!(continuation.label.starts_with("next("));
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

    /// `P1-CFG-1`:`next->handle(...)` 是洋葱续体,`std::next(...)`/`iter.next()` 不是。
    #[test]
    fn continuation_requires_an_explicit_next_operand() {
        let source = r#"
void pipeline(Request& req, Next* next) {
  next->handle(req);
  auto it = std::next(items.begin());
  cursor.next();
  work(it);
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::pipeline", "pipeline", 2, 7),
        );
        let continuations: Vec<&karta_analysis::CfgNode> = cfg
            .nodes
            .iter()
            .filter(|node| node.kind == CfgNodeKind::Continuation)
            .collect();
        assert_eq!(
            continuations.len(),
            1,
            "只有 next->handle(...) 是续体:{:?}",
            labels(&cfg)
        );
        assert!(continuations[0].label.starts_with("next->handle("));
        assert!(has_label(&cfg, "std::next("), "标准库 next 仍是普通调用");
        assert!(has_label(&cfg, "cursor.next("), "成员 next() 仍是普通调用");
    }

    /// `P1-CFG-2`:同起始行的局部类方法不能顶替外层目标(内联回调错选)。
    #[test]
    fn pick_function_skips_same_line_local_class_method() {
        let source = r#"
void run() { struct Local { void run() { inner(); } };
  work();
}
"#;
        // 两个候选都要被收集:否则这条回归测试会静默失效。
        let tree = karta_treesitter::parse(tree_sitter_cpp::LANGUAGE.into(), "a.cpp", source)
            .expect("解析失败");
        let mut functions = Vec::new();
        collect_functions(tree.root_node(), source, &mut functions);
        let names: Vec<&str> = functions
            .iter()
            .map(|function| function.name.as_str())
            .collect();
        assert_eq!(names, vec!["run", "run"], "局部类方法必须也是候选");
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::run", "run", 2, 4),
        );
        assert!(!cfg.has_opaque, "外层函数必须被找到:{:?}", labels(&cfg));
        assert!(has_label(&cfg, "work("), "外层语句丢失:{:?}", labels(&cfg));
        assert!(
            !has_label(&cfg, "inner("),
            "不能选成局部类里的方法:{:?}",
            labels(&cfg)
        );
    }

    /// `P1-CFG-2`:同名同起点时用 `end_line` 收口,而不是选跨度更小的候选。
    #[test]
    fn pick_function_prefers_end_line_over_smaller_span() {
        let source = r#"
void handle() {
  outer();
}
void other() {
  inner();
}
"#;
        let tree = karta_treesitter::parse(tree_sitter_cpp::LANGUAGE.into(), "a.cpp", source)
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
                start_line: 2,
                end_line: 7,
            },
            Function {
                name: "handle".to_string(),
                body: inner.body,
                start_line: 2,
                end_line: 3,
            },
        ];
        let target = FnCfgTarget::new("src/handler.cpp::handle", "handle", 2, 7);
        let picked = pick_function(&candidates, &target).expect("必须选中一个候选");
        assert_eq!(picked.id(), outer.body.id(), "结束行更贴近的候选才是目标");
        let target = FnCfgTarget::new("src/handler.cpp::handle", "handle", 2, 3);
        let picked = pick_function(&candidates, &target).expect("必须选中一个候选");
        assert_eq!(picked.id(), inner.body.id(), "目标结束行收紧后应选内层候选");
    }

    /// `P1-CFG-2`:目标未收录时不得静默返回外层函数(要显式 `target_not_found`)。
    #[test]
    fn pick_function_never_falls_back_to_outer_function_of_other_name() {
        let source = r#"
void outer() {
  work();
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::local", "local", 3, 3),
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
Response run(int value) {
  switch (value) {
    case 1: return err();
    case 2: case 3: return other();
  }
  save();
  return ok();
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::run", "run", 2, 9),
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

    /// `P1-CFG-3`:穿透按真实语义合并,不落到 `switch` 之后捏造假成功。
    #[test]
    fn switch_fallthrough_merges_instead_of_leaking() {
        let source = r#"
Response run(int value) {
  switch (value) {
    case 1: log();
    case 2: return ok();
    default: return err();
  }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::run", "run", 2, 8),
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

    /// `R2-M5`:`case default_mode:` 是普通 case,不是 `default:`。
    ///
    /// 前缀判断(`starts_with("default")`)会把这一路误判成 `default`,于是"只有一路
    /// 且穷尽"的保护被错触发,`switch` 之后的代码被当成不可达删掉。
    #[test]
    fn case_named_default_mode_is_not_treated_as_default() {
        let source = r#"
Response run(int value, int default_mode) {
  switch (value) {
    case default_mode: return tuned();
  }
  save();
  return ok();
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::run", "run", 2, 8),
        );
        assert!(
            has_label(&cfg, "save("),
            "`switch` 之后的路径被当成不可达删掉了(误判成 default):{:?}",
            labels(&cfg)
        );
        let head = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::BranchHead)
            .expect("缺少 switch 分支头");
        assert_eq!(
            cfg.outgoing(&head.id)
                .filter(|edge| edge.kind == CfgEdgeKind::BranchCase)
                .count(),
            2,
            "`case default_mode:` + 隐式 \"(no match)\" 应各一路:{:?}",
            labels(&cfg)
        );
        assert!(has_label(&cfg, "tuned("), "case 体丢了:{:?}", labels(&cfg));
    }

    /// `R2-M5`:`case default_mode:` 与真正的 `default:` 并存时两路都保留,不补假分支。
    #[test]
    fn case_named_default_mode_coexists_with_real_default() {
        let source = r#"
Response run(int value, int default_mode) {
  switch (value) {
    case default_mode: return tuned();
    default: return fallback();
  }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::run", "run", 2, 7),
        );
        let head = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::BranchHead)
            .expect("缺少 switch 分支头");
        assert_eq!(
            cfg.outgoing(&head.id)
                .filter(|edge| edge.kind == CfgEdgeKind::BranchCase)
                .count(),
            2,
            "真 `default` 存在时不该再有 \"(no match)\" 隐式路径:{:?}",
            labels(&cfg)
        );
        assert!(has_label(&cfg, "tuned("), "case 体丢了:{:?}", labels(&cfg));
        assert!(
            has_label(&cfg, "fallback("),
            "default 体丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.normal_exit.is_none(),
            "两路都早退时不该有正常出口:{:?}",
            labels(&cfg)
        );
    }

    /// `R2-M5`:只有 `default` 一路时 `switch` 必然命中,直接展开分支体,不伪造分叉。
    #[test]
    fn switch_with_only_default_has_no_fabricated_false_branch() {
        let source = r#"
Response run(int value) {
  switch (value) {
    default: return work();
  }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::run", "run", 2, 6),
        );
        assert!(
            has_label(&cfg, "work("),
            "default 体丢了:{:?}",
            labels(&cfg)
        );
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.kind == CfgNodeKind::BranchHead)
                .count(),
            0,
            "单一路 default 没有分叉可言:{:?}",
            labels(&cfg)
        );
        assert!(
            !cfg.edges
                .iter()
                .any(|edge| edge.kind == CfgEdgeKind::BranchFalse),
            "不能为单一路 default 捏造 BranchFalse 假路径:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.normal_exit.is_none(),
            "default 体早退时不该凭空多出正常出口:{:?}",
            labels(&cfg)
        );
    }

    /// `R2-M5`:`case 1:` 与 `default:` 合并成单一路仍算穷尽,同样不产出分支头。
    #[test]
    fn merged_single_default_arm_collapses_without_a_branch() {
        let source = r#"
Response run(int value) {
  switch (value) {
    case 1:
    default: return work(value);
  }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::run", "run", 2, 7),
        );
        assert!(
            has_label(&cfg, "work(value)"),
            "合并后的分支体丢了:{:?}",
            labels(&cfg)
        );
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.kind == CfgNodeKind::BranchHead)
                .count(),
            0,
            "`case 1:` + `default` 是穷尽单一路,不该有分支头:{:?}",
            labels(&cfg)
        );
    }

    /// `P1-CFG-4`:循环的初始化、区间迭代源与 `update` 里的调用都不丢弃。
    #[test]
    fn loop_initializer_range_source_and_update_are_lowered() {
        let source = r#"
void run() {
  for (auto& item : repo.list()) {
    save(item);
  }
  for (int i = 0; i < limit; i = next_index()) {
    work(i);
  }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::run", "run", 2, 8),
        );
        let update = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("next_index("))
            .unwrap_or_else(|| panic!("update 里的调用丢了:{:?}", labels(&cfg)));
        let headers: Vec<&karta_analysis::CfgNode> = cfg
            .nodes
            .iter()
            .filter(|node| node.kind == CfgNodeKind::LoopHeader)
            .collect();
        assert_eq!(headers.len(), 2, "两个循环各一个循环头:{:?}", labels(&cfg));
        assert!(
            cfg.outgoing(&update.id)
                .any(|edge| edge.dst == headers[1].id && edge.kind == CfgEdgeKind::LoopBack),
            "update 属于单次迭代的尾部(要回连循环头)"
        );
        let range_source = node_id(&cfg, "repo.list(");
        assert!(
            cfg.outgoing(&range_source)
                .any(|edge| edge.dst == headers[0].id),
            "区间迭代源要在循环头之前求值"
        );
    }

    /// `P1-CFG-5`:注释既不生成 `ActionBlock`,也不打断 `else`/语句。
    #[test]
    fn comments_do_not_break_branches_or_create_action_blocks() {
        let source = r#"
void run(bool ok) {
  if (ok) {
  } else
  /* note */ {
    work();
  }
  // body comment
  save();
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::run", "run", 2, 9),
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
        let work = node_id(&cfg, "work(");
        assert!(
            cfg.incoming(&work)
                .any(|edge| edge.kind == CfgEdgeKind::BranchFalse),
            "work() 必须挂在 else 分支上,而不是降级成孤立操作块"
        );
    }

    /// `P1-CFG-6`:函数级 `try`(`T f() try { … } catch (…) { … }`)不能丢 `catch`。
    #[test]
    fn function_try_block_keeps_catch_handlers() {
        let source = r#"
Response create(Request req) try {
  auto user = repo.find(req.id);
  return ok(user);
} catch (const std::exception& cause) {
  return err(cause);
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::create", "create", 2, 6),
        );
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        let call = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("repo.find("))
            .unwrap_or_else(|| panic!("缺少 try 体内调用:{:?}", labels(&cfg)));
        let catch_head = cfg
            .nodes
            .iter()
            .find(|node| node.label.starts_with("(const std::exception&"))
            .unwrap_or_else(|| panic!("catch 分派头丢了:{:?}", labels(&cfg)));
        assert!(
            cfg.outgoing(&call.id)
                .any(|edge| edge.dst == catch_head.id && edge.kind == CfgEdgeKind::Exception),
            "catch 必须收 try 体内调用的异常边"
        );
        assert!(
            has_label(&cfg, "err(cause)"),
            "catch 体丢了:{:?}",
            labels(&cfg)
        );
    }

    /// `P1-CFG-6`:`field`/`pointer`/`subscript`/`co_await` 要下钻到内部调用。
    #[test]
    fn field_pointer_subscript_and_co_await_drill_operands() {
        let source = r#"
Task run() {
  auto owned = *factory.create();
  auto field = holder.get().name;
  auto item = items[load()];
  co_await fetch();
  co_return done();
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.cpp::run", "run", 2, 8),
        );
        for prefix in ["factory.create(", "holder.get(", "load(", "fetch(", "done("] {
            assert!(has_label(&cfg, prefix), "{prefix} 丢了:{:?}", labels(&cfg));
        }
    }

    /// 同一份源码两次降级必须逐字段相同(确定排序,不依赖哈希顺序)。
    #[test]
    fn lowering_is_deterministic() {
        let source = r#"
int run(int value) {
  for (auto& item : repo.list()) {
    switch (value) {
      case 1: log();
      case 2: return ok(item);
      default: break;
    }
  }
  try {
    save();
  } catch (const std::exception& cause) {
    return -1;
  }
  return 0;
}
"#;
        let target = FnCfgTarget::new("src/handler.cpp::run", "run", 2, 15);
        let first = lower_source(source, target.clone());
        let second = lower_source(source, target);
        assert_eq!(first, second);
    }
}
