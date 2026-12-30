//! JavaScript / TypeScript 的业务 CFG 降级器:AST → 语言无关的 [`CfgOutline`]。
//!
//! 本文件只做 JS/TS 自己的语法归类,控制流拼装(分支扇出、循环回边、早退终态、
//! 稳定 ID)全部交给 [`karta_analysis::CfgBuilder`]。JS 与 TS 共用同一套语句映射,
//! 具体 grammar 与 `.tsx` 选择由调用方传入的语言决定。
//!
//! 覆盖面:
//! - `try`/`catch`/`finally`:节点不分裂,`try` 体内的 `throw` 与调用点连
//!   `Exception` 边到匹配的 `catch` 分派头;`finally` 体只降级一次(核心按路径
//!   复制节点以保留各自的终态);
//! - `if`/`else if`/`else`:`else_clause` 的体(可能又是一条 `if`)逐层嵌套成
//!   "上一路为假才求值下一路"的链;
//! - `switch`:空 `case` 按"只有标签"合并到下一路;非空 `case` 末尾没有显式终止
//!   (`break`/`return`/`throw`/`continue`)时按真实穿透并进下一路,`break` 只是
//!   显式终止而**不是**穿透(不伪造"落到 `switch` 之后"的成功路径);`switch` 内
//!   注释不生成 `ActionBlock`;非穷尽 `switch` 保留"没有 case 命中"的隐式路径,
//!   否则 `switch` 之后的代码会被当成不可达删除;只有 `default` 一路时不造分叉
//!   (避免核心补出一条假的 `BranchFalse` 正常出口);
//! - `for`/`for…of`/`while`/`do`:initializer/condition/right 在循环头之前求值,
//!   increment 挂在循环体尾部(每次迭代都执行);
//! - `throw`/`return` 落早退终态;`await`、箭头函数等按调用点保留;
//!   `next.run(...)`/`NextResponse.next()`/裸 `next()` 标 `Continuation`
//!   (Next.js 中间件与 Express/Koa 的洋葱分界);
//! - 表达式体箭头函数(`(req) => repo.find(req.id)`)保留最外层调用/事务原语,
//!   不退回 `ActionBlock`;
//! - `member_expression`/`pair`/`template_substitution`/`yield_expression` 等下钻,
//!   注释既不生成 `ActionBlock` 也不影响分支;
//! - 嵌套函数/标签跳转、生成器等未覆盖语法安全落 `OpaqueStep`。

use karta_analysis::{
    BranchSemantic, BusinessCfg, CfgBranch, CfgBuilder, CfgEffect, CfgOutline, CfgTry, FnCfgTarget,
    normalize_predicate, truncate_label,
};
use karta_index::SourceFile;
use karta_model::{EffectKind, Language, Result};
use karta_treesitter::{TsNode, end_line_of, line_of, named_children, text_of, text_opt};

/// 单步标签的最大长度。
const LABEL_CHARS: usize = 80;
/// `switch` 穿透合并的最大连续层数(防御深链线性膨胀,超出后退化为不合并)。
const FALLTHROUGH_LIMIT: usize = 8;

/// 按目标函数降级。
pub(crate) fn lower(
    file: &SourceFile<'_>,
    targets: &[FnCfgTarget],
    language: Language,
) -> Result<Vec<BusinessCfg>> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let grammar = match language {
        Language::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
        _ if file.path.ends_with(".tsx") => tree_sitter_typescript::LANGUAGE_TSX.into(),
        _ => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
    };
    let tree = karta_treesitter::parse(grammar, file.path, file.source)?;
    let mut functions = Vec::new();
    collect_functions(tree.root_node(), file.source, &mut functions);
    Ok(targets
        .iter()
        .map(|target| match pick_function(&functions, target) {
            Some(body) => Lower {
                file: file.path,
                source: file.source,
                language,
            }
            .function(body, target),
            None => BusinessCfg::opaque(
                target.fn_id.clone(),
                file.path,
                language,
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

/// 收集文件内全部函数/方法/箭头函数。
fn collect_functions<'tree>(node: TsNode<'tree>, source: &str, out: &mut Vec<Function<'tree>>) {
    if matches!(
        node.kind(),
        "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "generator_function"
            | "arrow_function"
            | "method_definition"
    ) && let Some(body) = node.child_by_field_name("body")
    {
        out.push(Function {
            body,
            name: function_name(node, source),
            start_line: line_of(node),
            end_line: end_line_of(node),
        });
    }
    for child in named_children(node) {
        collect_functions(child, source, out);
    }
}

/// 函数节点的短名。
///
/// 声明/方法取 `name` 字段;箭头函数与函数表达式没有 `name`,取**直接绑定**它的
/// 声明目标(`const f = () => {}`、`{ key: () => {} }`、`x = function () {}`)。
/// 只认直接绑定:`(cb = () => 1) => {}` 这类默认参数里的回调没有名字。
fn function_name(node: TsNode<'_>, source: &str) -> Option<String> {
    if let Some(name) = node
        .child_by_field_name("name")
        .and_then(|name| text_opt(name, source))
    {
        return Some(name);
    }
    let parent = node.parent()?;
    let bound_value = |field: &str| {
        parent
            .child_by_field_name(field)
            .is_some_and(|value| value.id() == node.id())
    };
    match parent.kind() {
        "variable_declarator" | "field_definition" | "public_field_definition"
            if bound_value("value") =>
        {
            parent
                .child_by_field_name("name")
                .and_then(|name| text_opt(name, source))
        }
        "assignment_expression" if bound_value("right") => parent
            .child_by_field_name("left")
            .and_then(|left| text_opt(left, source))
            .map(|text| short_name(&text)),
        "pair" if bound_value("value") => parent
            .child_by_field_name("key")
            .and_then(|key| text_opt(key, source)),
        // 透明包装:继续往上找绑定目标。
        "parenthesized_expression"
        | "as_expression"
        | "satisfies_expression"
        | "non_null_expression"
        | "type_assertion" => function_name(parent, source),
        _ => None,
    }
}

/// `module.exports.handler` → `handler`。
fn short_name(text: &str) -> String {
    text.rsplit('.').next().unwrap_or(text).trim().to_string()
}

/// 选中最贴合目标的函数。
///
/// 先按短名收敛:目标带非空短名时**只**在同名候选里挑,绝不按行区间回退到异名
/// 函数(宁可显式 `target_not_found`,也不把外层函数的 CFG 静默当成目标);
/// 目标没有短名时才退回纯行区间匹配。同名候选按下列层次定夺(序号越小越贴合,
/// 同层再按起点距离、终点距离、收集顺序收口):
///
/// 1. 短名吻合 + 结束行吻合 + 起点吻合或覆盖起点 —— 完全对上的目标;
/// 2. 短名吻合 + 结束行吻合 —— `const f =` 换行后箭头所在行与声明行不同,
///    结束行仍然一致,按名字 + 结束行就能命中;
/// 3. 短名吻合 + 起点吻合或覆盖起点;
/// 4. 起点吻合且**完整覆盖**目标行区间 —— 同行内联回调(`(cb = () => 1) => {}`)
///    跨度更小,但覆盖不了目标行尾,不会抢走外层目标;
/// 5. 结束行吻合且覆盖目标起点;
///
/// 起点距离优先于跨度:同结束行的嵌套函数起点更靠后,因此不会靠更小的 span
/// 顶替外层目标。
fn pick_function<'tree>(
    functions: &[Function<'tree>],
    target: &FnCfgTarget,
) -> Option<TsNode<'tree>> {
    let check_name = !target.name.trim().is_empty();
    // (贴合层次, 起点距离, 终点距离, 候选序号):字典序最小者最贴合。
    let mut ranked: Vec<(u8, u32, u32, usize)> = Vec::new();
    for (index, function) in functions.iter().enumerate() {
        let named_match = name_matches(function.name.as_deref(), &target.name);
        if check_name && !named_match {
            continue;
        }
        let start_match = function.start_line == target.start_line;
        let end_match = function.end_line == target.end_line;
        let contains_start =
            function.start_line <= target.start_line && target.start_line <= function.end_line;
        let covers = contains_start && target.end_line <= function.end_line;
        let rank = if named_match && end_match && (start_match || contains_start) {
            0
        } else if named_match && end_match {
            1
        } else if named_match && (start_match || contains_start) {
            2
        } else if start_match && covers {
            3
        } else if end_match && contains_start {
            4
        } else {
            continue;
        };
        ranked.push((
            rank,
            function.start_line.abs_diff(target.start_line),
            function.end_line.abs_diff(target.end_line),
            index,
        ));
    }
    ranked.sort_unstable();
    ranked
        .first()
        .and_then(|(_, _, _, index)| functions.get(*index))
        .map(|function| function.body)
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

/// `switch` 的一组分支(`case a:` / `case 1: case 2:` / `default:` 合并后的标签与语句)。
struct SwitchArm<'tree> {
    labels: Vec<String>,
    statements: Vec<TsNode<'tree>>,
}

impl SwitchArm<'_> {
    /// 分支体末尾没有显式终止(`break`/`return`/`throw`/`continue`)时穿透到下一组。
    ///
    /// 只有标签的 `case` 由 [`Lower::switch_statement`] 直接并进下一组标签,不会
    /// 走到这里;末尾只剩标签的空分支等价于落到 `switch` 之后。
    fn falls_through(&self) -> bool {
        self.statements.last().is_none_or(|last| !terminates(*last))
    }
}

/// 语法归类器。
struct Lower<'a> {
    file: &'a str,
    source: &'a str,
    language: Language,
}

impl Lower<'_> {
    /// 把一个函数体降级成完整 CFG。
    fn function(&self, body: TsNode<'_>, target: &FnCfgTarget) -> BusinessCfg {
        let outline = if body.kind() == "statement_block" {
            self.block(body)
        } else {
            // 箭头函数简写(`x => x + 1`)同样按语句处理。
            self.expression_or_action(body)
        };
        CfgBuilder::new(
            target.fn_id.clone(),
            self.file,
            self.language,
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
            "statement_block" => self.block(node),
            "if_statement" => self.if_statement(node),
            // `else`/`else if`:`else_clause` 自身没有字段名,体才是语句
            // (漏掉它会让整个 `else` 分支退化成 `ActionBlock`)。
            "else_clause" => self.else_region(node),
            // 注释既不参与控制流,也不该伪造业务操作块(`switch` 里的注释同理)。
            "comment" => empty_outline(),
            "for_statement" | "for_in_statement" | "while_statement" | "do_statement" => {
                self.loop_statement(node)
            }
            "try_statement" => self.try_statement(node),
            "switch_statement" => self.switch_statement(node),
            "return_statement" => self.return_statement(node),
            "throw_statement" => self.throw_statement(node),
            "expression_statement" | "lexical_declaration" | "variable_declaration" => {
                self.expression_or_action(node)
            }
            "break_statement" | "continue_statement" | "empty_statement" | "debugger_statement" => {
                empty_outline()
            }
            // 标签只是跳转锚点,真正的语句是唯一的另一条具名子节点;注释是
            // 具名 extra 节点,不滤掉会把整条标签语句降级成空纲要。
            "labeled_statement" => named_children(node)
                .into_iter()
                .find(|child| child.kind() != "statement_identifier" && !is_comment(child.kind()))
                .map(|child| self.statement(child))
                .unwrap_or_else(empty_outline),
            "class_declaration"
            | "function_declaration"
            | "generator_function_declaration"
            | "import_statement"
            | "export_statement"
            | "type_alias_declaration"
            | "interface_declaration"
            | "enum_declaration" => empty_outline(),
            _ => self.expression_or_action(node),
        }
    }

    fn if_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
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
            // `else if` 的体又是一条 `if_statement`,递归后嵌套成"上一路为假再判"。
            branch = branch.with_alternative("", self.statement(alternative));
        }
        if let Some(condition) = condition {
            items.push(self.expression(condition));
        }
        items.push(CfgOutline::Branch(Box::new(branch)));
        CfgOutline::seq(items)
    }

    /// `else` 的体:`else_clause` 没有字段名,唯一具名子节点就是那条语句。
    ///
    /// 注释是具名 extra 节点,必须先滤掉:`else /* comment */ { … }` 里第一个
    /// 具名子节点是注释,取它会丢掉整个 `else` 分支。
    fn else_region(&self, node: TsNode<'_>) -> CfgOutline {
        named_children(node)
            .into_iter()
            .find(|child| !is_comment(child.kind()))
            .map(|child| self.statement(child))
            .unwrap_or_else(empty_outline)
    }

    fn loop_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        // initializer(`for (let i = start(); …)`)、condition、`for…of/in` 的 right
        // 都在循环头之前求值,调用/副作用不能丢。
        for field in ["initializer", "condition", "right"] {
            if let Some(value) = node.child_by_field_name(field) {
                items.push(self.expression(value));
            }
        }
        let mut body = node
            .child_by_field_name("body")
            .map(|body| self.statement(body))
            .unwrap_or_else(empty_outline);
        // increment 在每次循环体之后执行,挂在体的尾部(体已终止时自然不可达)。
        if let Some(increment) = node.child_by_field_name("increment") {
            body = CfgOutline::seq(vec![body, self.expression(increment)]);
        }
        items.push(CfgOutline::loop_region(
            line_of(node),
            header_text(&self.text(node)),
            body,
        ));
        CfgOutline::seq(items)
    }

    /// `try`/`catch`/`finally`:体与 `finally` 都只有一份。
    fn try_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let body = node
            .child_by_field_name("body")
            .map(|body| self.block(body))
            .unwrap_or_else(empty_outline);
        let mut try_region = CfgTry::new(line_of(node), "", body);
        for child in named_children(node) {
            match child.kind() {
                "catch_clause" => {
                    try_region = self.with_catch(try_region, child);
                }
                "finally_clause" => {
                    let finally_body = child
                        .child_by_field_name("body")
                        .map(|body| self.block(body))
                        .unwrap_or_else(empty_outline);
                    try_region = try_region.with_finally(finally_body);
                }
                _ => {}
            }
        }
        CfgOutline::try_region(try_region)
    }

    fn with_catch(&self, try_region: CfgTry, node: TsNode<'_>) -> CfgTry {
        let label = node
            .child_by_field_name("parameter")
            .map(|parameter| self.text(parameter))
            .unwrap_or_else(|| "catch".to_string());
        let body = node
            .child_by_field_name("body")
            .map(|body| self.block(body))
            .unwrap_or_else(empty_outline);
        try_region.with_catch(line_of(node), label, body)
    }

    /// `switch`:`case` 一个不漏,按真实穿透语义合并,非穷尽时留隐式路径。
    ///
    /// 1. `switch_body` 里的注释不是 `case`,不能当成空 `default` 捏造假直通路径;
    /// 2. 空 `case`(`case 1:` 只有标签)按"只有标签"合并到下一路,绝不直接落到
    ///    `switch` 之后(那会捏造一个"成功"路径);
    /// 3. 非空 `case` 末尾没有显式终止时**真实穿透**到下一路的体;`break` 是显式
    ///    终止(离开 `switch`)而不是穿透,不能与下一路合并——否则
    ///    `case 1: break; case 2: return err();` 会让 `switch` 之后的代码凭空消失;
    /// 4. 只有 `default` 一路时 `switch` 必然命中,不造分叉(否则核心会为"零分支"
    ///    补一条假的 `BranchFalse` 正常出口);
    /// 5. 没有 `default` 时追加一路空体分支,保留"没有 case 命中"的隐式路径。
    fn switch_statement(&self, node: TsNode<'_>) -> CfgOutline {
        let mut items = Vec::new();
        if let Some(value) = node.child_by_field_name("value") {
            items.push(self.expression(value));
        }
        let cases = node
            .child_by_field_name("body")
            .map(named_children)
            .unwrap_or_default();
        let mut arms: Vec<SwitchArm<'_>> = Vec::new();
        let mut pending: Vec<String> = Vec::new();
        let mut has_default = false;
        for case in cases {
            let (label, skip) = match case.kind() {
                "switch_case" => {
                    let value = case.child_by_field_name("value");
                    (
                        value
                            .map(|value| self.text(value))
                            .unwrap_or_else(|| "case".to_string()),
                        value.map(|value| value.id()),
                    )
                }
                "switch_default" => {
                    has_default = true;
                    ("default".to_string(), None)
                }
                // 注释等非 `case` 子节点不参与分支。
                _ => continue,
            };
            // 先看**去注释、去 `case` 值**的真实 AST 语句:注释不算语句,`break`
            // 是显式终止。降级结果里的空纲要分不开这两者,所以不能用它判空。
            let statements: Vec<TsNode<'_>> = named_children(case)
                .into_iter()
                .filter(|child| Some(child.id()) != skip && !is_comment(child.kind()))
                .collect();
            if statements.is_empty() {
                pending.push(label);
                continue;
            }
            let mut merged = std::mem::take(&mut pending);
            merged.push(label);
            arms.push(SwitchArm {
                labels: merged,
                statements,
            });
        }
        if !pending.is_empty() {
            // 末尾的空 `case` 组:体为空,等价于落到 `switch` 之后。
            arms.push(SwitchArm {
                labels: pending,
                statements: Vec::new(),
            });
        }
        if arms.is_empty() {
            // 一个 `case` 都没有(空 `switch` 或只有注释):没有分叉可言。
            return CfgOutline::seq(items);
        }
        let mut alternatives = self.switch_arms(&arms);
        if alternatives.len() == 1 && has_default {
            // 只有 `default` 一路:`switch` 必然命中,直接降级成体,不造分叉。
            if let Some((_, body)) = alternatives.pop() {
                items.push(body);
            }
            return CfgOutline::seq(items);
        }
        if !has_default {
            // 非穷尽 `switch`:保留"没有 case 命中"的隐式路径,否则 `switch`
            // 之后的代码会被当成不可达删除。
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
            reversed.push((arm.labels.join(" | "), CfgOutline::seq(steps)));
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
            "arrow_function" | "function_expression" | "generator_function" => CfgOutline::opaque(
                line_of(node),
                header_text(&self.text(node)),
                "nested_function",
            ),
            // 包装/容器节点:只有下钻才能拿到内部调用(表达式体箭头、`load().items`、
            // `{ value: save(x) }`、`` `${name(x)}` ``、`yield repo.list()`)。
            "await_expression"
            | "parenthesized_expression"
            | "binary_expression"
            | "unary_expression"
            | "assignment_expression"
            | "augmented_assignment_expression"
            | "ternary_expression"
            | "arguments"
            | "array"
            | "object"
            | "pair"
            | "template_string"
            | "template_substitution"
            | "sequence_expression"
            | "subscript_expression"
            | "spread_element"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression"
            | "type_assertion"
            | "optional_chain"
            | "member_expression"
            | "yield_expression"
            | "expression_statement"
            | "lexical_declaration"
            | "variable_declaration"
            | "variable_declarator" => self.children(node),
            _ => empty_outline(),
        }
    }

    fn expression_or_action(&self, node: TsNode<'_>) -> CfgOutline {
        // 先按表达式归类:表达式体箭头(`(req) => repo.find(req.id)`)的最外层
        // 调用/事务原语必须落 `CallSite`/`EffectPrim`,不能退回 `ActionBlock`。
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
        let function = node.child_by_field_name("function");
        let callee = function
            .map(|function| self.callee_name(function))
            .or_else(|| {
                node.child_by_field_name("constructor")
                    .map(|constructor| self.text(constructor))
            });
        let text = self.text(node);
        if self.is_continuation_call(function) {
            return CfgOutline::continuation(line_of(node), truncate_label(&text, LABEL_CHARS));
        }
        match callee.as_deref().and_then(effect_of) {
            Some(kind) => CfgOutline::effect(
                line_of(node),
                truncate_label(&text, LABEL_CHARS),
                CfgEffect::new(kind, ""),
            ),
            // 本地集合迭代辅助(`reduce`/`entries`/`keys`/`values`)是纯数据整理，
            // 不承载业务步骤；降级为可被展示层压缩吸收的普通步骤，而不是调用卡。
            None if callee.as_deref().is_some_and(|name| {
                matches!(
                    name.to_ascii_lowercase().as_str(),
                    "reduce" | "entries" | "keys" | "values"
                )
            }) =>
            {
                CfgOutline::action(line_of(node), text)
            }
            None => CfgOutline::call(line_of(node), text, callee),
        }
    }

    /// 洋葱模型续体点:Next.js 的 `next.run(req)` / `NextResponse.next()`,
    /// Express/Koa 把续体当参数传进来的裸 `next()`。
    ///
    /// 只认这三种明确写法:`cursor.next()`、`iter.next()`、`response.next()` 这类
    /// 成员名恰好叫 `next` 的方法不是续体(没有语法线索时不猜)。
    fn is_continuation_call(&self, function: Option<TsNode<'_>>) -> bool {
        let Some(function) = function else {
            return false;
        };
        match function.kind() {
            // Express/Koa:`next` 是续体参数本身,调用点是裸标识符。
            "identifier" => self.text(function) == "next",
            "member_expression" => {
                let receiver = function
                    .child_by_field_name("object")
                    .map(|object| self.text(object))
                    .unwrap_or_default();
                let property = function
                    .child_by_field_name("property")
                    .map(|property| self.text(property))
                    .unwrap_or_default();
                (receiver == "next" && property == "run")
                    || (receiver == "NextResponse" && property == "next")
            }
            _ => false,
        }
    }

    fn callee_name(&self, node: TsNode<'_>) -> String {
        match node.kind() {
            "member_expression" => node
                .child_by_field_name("property")
                .map(|property| self.text(property))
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

/// 注释节点种类(tree-sitter 把注释放进具名 `extra` 节点)。
fn is_comment(kind: &str) -> bool {
    matches!(kind, "comment" | "line_comment" | "block_comment")
}

/// 语句是否必然离开当前 `switch` 分支(用于识别真实穿透)。
///
/// `break` 在这里是显式终止:它离开 `switch` 落到之后,而不是穿透到下一路。
fn terminates(node: TsNode<'_>) -> bool {
    match node.kind() {
        "break_statement" | "return_statement" | "throw_statement" | "continue_statement" => true,
        "statement_block" => named_children(node)
            .into_iter()
            .rev()
            .find(|child| !is_comment(child.kind()))
            .is_some_and(terminates),
        _ => false,
    }
}

/// 取节点文本里第一个 `{` 之前的头部。
fn header_text(text: &str) -> String {
    match text.find('{') {
        Some(index) => text.get(..index).unwrap_or(text).trim().to_string(),
        None => text.trim().to_string(),
    }
}

/// `return …`/`throw …` 携带错误的文本线索。
fn propagates_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("throw") || lower.contains("error") || lower.contains("exception")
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
    } else if [
        "== null",
        "!= null",
        "undefined",
        "length === 0",
        "!user",
        "!value",
    ]
    .iter()
    .any(|keyword| lower.contains(keyword))
    {
        BranchSemantic::NullCheck
    } else if ["error", "exception", "fail"]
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

/// 事务/事件原语的启发式识别(资源名留空,由 ICFG 结合实参补齐)。
fn effect_of(callee: &str) -> Option<EffectKind> {
    match callee.to_ascii_lowercase().as_str() {
        "commit" => Some(EffectKind::TxCommit),
        "rollback" => Some(EffectKind::TxRollback),
        "begin" | "begintransaction" => Some(EffectKind::TxBegin),
        "savepoint" => Some(EffectKind::TxSavepoint),
        // 事件发布由索引期状态扫描统一产出（带 broker 与 topic 规范化）；
        // 这里不再生成资源名为空的 EventEmit，避免与权威事实重复或留下空主题。
        _ => None,
    }
}

/// 单测:验证 JS/TS 的 `try/catch/finally` 单副本、分支回边与安全降级。
#[cfg(test)]
mod tests {
    use super::*;
    use karta_analysis::{CfgEdgeKind, CfgNodeKind};

    fn lower_source(source: &str, target: FnCfgTarget, language: Language) -> BusinessCfg {
        let file = SourceFile {
            path: "src/handler.ts",
            source,
            language,
        };
        let mut cfgs = lower(&file, std::slice::from_ref(&target), language).expect("降级失败");
        assert_eq!(cfgs.len(), 1);
        cfgs.remove(0)
    }

    fn labels(cfg: &BusinessCfg) -> Vec<String> {
        cfg.nodes.iter().map(|node| node.label.clone()).collect()
    }

    fn lower_targets(
        source: &str,
        targets: &[FnCfgTarget],
        language: Language,
    ) -> Vec<BusinessCfg> {
        let file = SourceFile {
            path: "src/handler.ts",
            source,
            language,
        };
        lower(&file, targets, language).expect("降级失败")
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

    fn count_kind(cfg: &BusinessCfg, kind: CfgNodeKind) -> usize {
        cfg.nodes.iter().filter(|node| node.kind == kind).count()
    }

    fn node_id(cfg: &BusinessCfg, needle: &str) -> String {
        cfg.nodes
            .iter()
            .find(|node| node.label.contains(needle))
            .map(|node| node.id.clone())
            .unwrap_or_else(|| panic!("缺少节点 {needle}:{:?}", labels(cfg)))
    }

    fn switch_head(cfg: &BusinessCfg) -> karta_analysis::CfgNode {
        cfg.nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::BranchHead)
            .cloned()
            .expect("缺少 switch 分支头")
    }

    #[test]
    fn else_if_chain_keeps_every_branch() {
        let source = r#"
function run(value: number): number {
  if (value === null) { return nullBranch(); }
  else if (value < 0) { return negative(); }
  else if (value === 0) { return zero(); }
  else { return positive(); }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::run", "run", 2, 7),
            Language::TypeScript,
        );
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        assert!(
            action_blocks(&cfg).is_empty(),
            "`else if`/`else` 不该退化成操作块:{:?}",
            labels(&cfg)
        );
        assert_eq!(count_kind(&cfg, CfgNodeKind::BranchHead), 3);
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchTrue), 3);
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchFalse), 3);
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchCase), 0);
        for call in ["nullBranch()", "negative()", "zero()", "positive()"] {
            assert!(has_label(&cfg, call), "缺少 {call}:{:?}", labels(&cfg));
        }
        assert_eq!(count_kind(&cfg, CfgNodeKind::EarlyExit), 4);
    }

    #[test]
    fn expression_body_arrow_keeps_outer_call_and_transaction() {
        let source = r#"
const find = (req: Request) => repo.find(req.id);
const commit = (tx) => tx.commit();
"#;
        let cfgs = lower_targets(
            source,
            &[
                FnCfgTarget::new("src/handler.ts::find", "find", 2, 2),
                FnCfgTarget::new("src/handler.ts::commit", "commit", 3, 3),
            ],
            Language::TypeScript,
        );
        assert_eq!(cfgs.len(), 2);
        let find = &cfgs[0];
        let call = find
            .nodes
            .iter()
            .find(|node| node.label.contains("repo.find("))
            .expect("表达式体箭头丢了最外层调用");
        assert_eq!(call.kind, CfgNodeKind::CallSite);
        assert_eq!(call.callee.as_deref(), Some("find"));
        assert!(
            action_blocks(find).is_empty(),
            "表达式体箭头不该退化成操作块:{:?}",
            labels(find)
        );
        let commit = &cfgs[1];
        let effect = commit
            .nodes
            .iter()
            .find(|node| node.label.contains("tx.commit("))
            .expect("表达式体箭头丢了事务提交");
        assert_eq!(effect.kind, CfgNodeKind::EffectPrim);
        assert!(
            effect
                .effects
                .iter()
                .any(|effect| effect.kind == EffectKind::TxCommit)
        );
    }

    #[test]
    fn multiline_arrow_settles_by_name_and_end_line() {
        let source = "const handler =\n  async (req: Request): Promise<Response> => {\n    const user = await repo.find(req.id);\n    return ok(user);\n  };\n";
        // `walk.rs` 记声明行(1),`cfg.rs` 记箭头行(2):结束行与短名一致。
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::handler", "handler", 1, 5),
            Language::TypeScript,
        );
        assert!(
            !cfg.has_opaque,
            "多行箭头声明行偏差导致目标丢失:{:?}",
            labels(&cfg)
        );
        assert!(has_label(&cfg, "repo.find(req.id)"), "{:?}", labels(&cfg));
        assert!(has_label(&cfg, "ok(user)"), "{:?}", labels(&cfg));
    }

    #[test]
    fn inline_nested_callback_does_not_steal_the_target() {
        let source = r#"
const handler = (cb = () => 1) => {
  if (!cb) { return null; }
  return cb();
};
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::handler", "handler", 2, 5),
            Language::TypeScript,
        );
        assert_eq!(
            count_kind(&cfg, CfgNodeKind::BranchHead),
            1,
            "同行内联回调抢走了外层目标:{:?}",
            labels(&cfg)
        );
        assert_eq!(count_kind(&cfg, CfgNodeKind::EarlyExit), 2);
        assert!(has_label(&cfg, "cb()"), "{:?}", labels(&cfg));
    }

    #[test]
    fn member_pair_template_and_yield_drill_into_calls() {
        let source = r#"
function collect(obj) {
  const first = load().items;
  const second = { value: save(obj) };
  const third = `name:${format(obj)}`;
  return first;
}

function* stream(repo) {
  yield repo.list();
}
"#;
        let cfgs = lower_targets(
            source,
            &[
                FnCfgTarget::new("src/handler.ts::collect", "collect", 2, 7),
                FnCfgTarget::new("src/handler.ts::stream", "stream", 9, 11),
            ],
            Language::JavaScript,
        );
        let collect = &cfgs[0];
        assert!(!collect.has_opaque, "{:?}", labels(collect));
        assert!(
            has_label(collect, "load()"),
            "member_expression 里的调用不该丢:{:?}",
            labels(collect)
        );
        assert!(
            has_label(collect, "save(obj)"),
            "pair 里的调用不该丢:{:?}",
            labels(collect)
        );
        assert!(
            has_label(collect, "format(obj)"),
            "template_substitution 里的调用不该丢:{:?}",
            labels(collect)
        );
        let stream = &cfgs[1];
        assert!(!stream.has_opaque, "{:?}", labels(stream));
        assert!(
            has_label(stream, "repo.list()"),
            "yield_expression 里的调用不该丢:{:?}",
            labels(stream)
        );
    }

    #[test]
    fn switch_comments_and_empty_cases_do_not_fake_a_success_path() {
        let source = r#"
function run(code) {
  switch (code) {
    // 1xx/2xx 都算成功
    case 100:
    case 200:
      return ok();
    default:
      return fail();
  }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::run", "run", 2, 11),
            Language::JavaScript,
        );
        assert!(
            !labels(&cfg).iter().any(|label| label.contains("1xx")),
            "switch 里的注释被当成分支/操作块:{:?}",
            labels(&cfg)
        );
        assert!(
            action_blocks(&cfg).is_empty(),
            "注释不该伪造操作块:{:?}",
            labels(&cfg)
        );
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.label.starts_with("ok()"))
                .count(),
            1,
            "空 case 穿透后成功分支必须单副本:{:?}",
            labels(&cfg)
        );
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchCase), 2);
        assert_eq!(count_kind(&cfg, CfgNodeKind::EarlyExit), 2);
        assert!(
            cfg.normal_exit.is_none(),
            "空 case 落到了 switch 之后,捏造假成功路径:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn non_exhaustive_switch_keeps_following_code() {
        let source = r#"
function run(code: number) {
  switch (code) {
    case 400: return badRequest();
    case 500: return serverError();
  }
  audit.log(code);
  return ok();
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::run", "run", 2, 9),
            Language::TypeScript,
        );
        assert!(
            has_label(&cfg, "audit.log(code)"),
            "非穷尽 switch 之后的代码被当成不可达:{:?}",
            labels(&cfg)
        );
        assert!(has_label(&cfg, "ok()"), "{:?}", labels(&cfg));
        assert_eq!(count_kind(&cfg, CfgNodeKind::EarlyExit), 3);
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchCase), 3);
    }

    #[test]
    fn loop_initializer_increment_and_iterable_are_drilled() {
        let source = r#"
function run(items) {
  for (let i = start(); i < limit(); i = advance()) {
    step(i);
  }
  for (const item of load(items)) {
    use(item);
  }
  return done();
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::run", "run", 2, 10),
            Language::JavaScript,
        );
        assert!(!cfg.has_opaque, "{:?}", labels(&cfg));
        for call in [
            "start()",
            "limit()",
            "advance()",
            "step(i)",
            "load(items)",
            "use(item)",
        ] {
            assert!(has_label(&cfg, call), "缺少 {call}:{:?}", labels(&cfg));
        }
        assert_eq!(count_edges(&cfg, CfgEdgeKind::LoopBack), 2);
    }

    #[test]
    fn next_run_is_a_continuation() {
        let source = r#"
export async function middleware(req: Request) {
  const response = await next.run(req);
  response.headers.set('x-trace', '1');
  return response;
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::middleware", "middleware", 2, 6),
            Language::TypeScript,
        );
        assert_eq!(cfg.continuation_ids.len(), 1, "{:?}", labels(&cfg));
        let continuation = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::Continuation)
            .expect("next.run 必须标续体");
        assert_eq!(continuation.label, "next.run(req)");
        assert!(karta_analysis::split_onion_cfg(&cfg).has_post_phase);
    }

    #[test]
    fn target_inside_a_function_without_its_own_entry_stays_opaque() {
        let source = r#"
function outer(items) {
  const first = items[0];
  const second = transform(first);
  return second;
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::outer.missing", "missing", 4, 4),
            Language::JavaScript,
        );
        let opaque = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::OpaqueStep)
            .expect("找不到目标时必须显式降级");
        assert_eq!(opaque.opaque_reason.as_deref(), Some("target_not_found"));
    }

    #[test]
    fn try_catch_finally_keeps_single_copy_for_typescript() {
        let source = r#"
class Handler {
  async create(req: Request): Promise<Response> {
    try {
      const user = await repo.find(req.id);
      if (!user) { throw new NotFound(); }
      audit.log("ok");
      return ok(user);
    } catch (cause) {
      return failed(cause);
    } finally {
      metrics.inc();
    }
  }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::Handler::create", "create", 3, 14),
            Language::TypeScript,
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
        let finally_nodes: Vec<&karta_analysis::CfgNode> = cfg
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
        assert!(
            finally_nodes
                .iter()
                .all(|node| cfg.incoming(&node.id).count() >= 1),
            "finally 必须挂在汇合之后:{:?}",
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
            .find(|node| node.label == "cause")
            .expect("缺少 catch 分派头");
        assert!(
            cfg.outgoing(&call.id)
                .any(|edge| edge.dst == catch_head.id && edge.kind == CfgEdgeKind::Exception)
        );
        assert!(
            count_kind(&cfg, CfgNodeKind::EarlyExit) >= 3,
            "throw + try 内 return + catch 内 return:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn loops_switches_and_arrow_functions_are_structured() {
        let source = r#"
function run(items) {
  for (const item of items) {
    save(item);
  }
  switch (items.length) {
    case 1: return one();
    default: return many();
  }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::run", "run", 2, 10),
            Language::JavaScript,
        );
        assert!(
            cfg.edges
                .iter()
                .any(|edge| edge.kind == CfgEdgeKind::LoopBack && edge.is_back_edge)
        );
        assert_eq!(
            cfg.edges
                .iter()
                .filter(|edge| edge.kind == CfgEdgeKind::BranchCase)
                .count(),
            2
        );
        assert_eq!(cfg.language, Language::JavaScript);
    }

    #[test]
    fn arrow_function_target_is_supported_and_nested_functions_stay_opaque() {
        let source = r#"
const handler = async (req) => {
  const inner = () => save(req);
  if (!req) { return null; }
  return inner();
};
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::handler", "handler", 2, 6),
            Language::TypeScript,
        );
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::OpaqueStep)
        );
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::BranchHead)
        );
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.kind == CfgNodeKind::EarlyExit)
                .count(),
            2
        );
    }

    /// `R2-H6`:`break` 是显式终止而不是穿透,`case 1: break;` 之后的代码仍然可达。
    #[test]
    fn break_after_a_case_is_a_terminator_not_a_fallthrough() {
        let source = r#"
function run(code) {
  switch (code) {
    case 1:
      break;
    case 2:
      return err();
    default:
      return fail();
  }
  audit.log(code);
  return ok();
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::run", "run", 2, 13),
            Language::JavaScript,
        );
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        assert!(
            has_label(&cfg, "audit.log(code)"),
            "`case 1: break;` 的出口被当成穿透,`switch` 之后的代码消失:{:?}",
            labels(&cfg)
        );
        assert!(has_label(&cfg, "ok()"), "{:?}", labels(&cfg));
        let head = switch_head(&cfg);
        let audit = node_id(&cfg, "audit.log(code)");
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchCase), 3);
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchFalse), 0);
        assert!(
            cfg.outgoing(&head.id)
                .any(|edge| edge.dst == audit && edge.kind == CfgEdgeKind::BranchCase),
            "`break` 分支必须直接落到 `switch` 之后:{:?}",
            labels(&cfg)
        );
        for call in ["err()", "fail()"] {
            let id = node_id(&cfg, call);
            assert_eq!(
                cfg.incoming(&id).count(),
                1,
                "`case 1` 不该穿透进 {call}:{:?}",
                labels(&cfg)
            );
        }
        // 三条早退:`return err()` / `return fail()` / `switch` 之后的 `return ok()`。
        assert_eq!(count_kind(&cfg, CfgNodeKind::EarlyExit), 3);
    }

    /// `R2-M5`/`R2-H6`:非空 `case` 末尾没有显式终止时,按真实穿透并进下一路的体。
    #[test]
    fn non_terminated_case_falls_through_into_the_next_body() {
        let source = r#"
function run(code) {
  switch (code) {
    case 1:
      log(code);
    case 2:
      return ok();
    default:
      return fail();
  }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::run", "run", 2, 11),
            Language::JavaScript,
        );
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchCase), 3);
        let head = switch_head(&cfg);
        let log = node_id(&cfg, "log(code)");
        assert!(
            cfg.outgoing(&head.id)
                .any(|edge| edge.dst == log && edge.kind == CfgEdgeKind::BranchCase),
            "`case 1` 必须是一路独立分支:{:?}",
            labels(&cfg)
        );
        let tails: Vec<&karta_analysis::CfgEdge> = cfg.outgoing(&log).collect();
        assert_eq!(
            tails.len(),
            1,
            "`case 1` 只能穿透进 `case 2` 的体(不能同时落到 `switch` 之后):{tails:?}"
        );
        assert_eq!(
            tails[0].dst,
            node_id(&cfg, "ok()"),
            "穿透目标是 `case 2` 的 `return ok()`:{:?}",
            labels(&cfg)
        );
        // 穿透按真实语义复制后续分支体:一份来自 `case 1` 的穿透,一份是
        // `case 2` 自己的路径;`default` 是第三条早退。
        assert_eq!(count_kind(&cfg, CfgNodeKind::EarlyExit), 3);
    }

    /// `R2-M5`:只有 `default` 一路时 `switch` 必然命中,不能捏造 `BranchFalse` 正常出口。
    #[test]
    fn single_exhaustive_switch_arm_does_not_fake_a_normal_exit() {
        let source = r#"
function run(code) {
  switch (code) {
    default:
      return fail();
  }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::run", "run", 2, 7),
            Language::JavaScript,
        );
        assert_eq!(
            count_kind(&cfg, CfgNodeKind::BranchHead),
            0,
            "单个穷尽分支不该造分叉:{:?}",
            labels(&cfg)
        );
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchFalse), 0);
        assert!(has_label(&cfg, "fail()"), "{:?}", labels(&cfg));
        assert!(
            cfg.normal_exit.is_none(),
            "捏造了 `BranchFalse` → 正常出口:{:?}",
            labels(&cfg)
        );
        assert_eq!(count_kind(&cfg, CfgNodeKind::EarlyExit), 1);
    }

    /// `R2-M5`:没有 `default` 时,唯一的 `case` 也必须保留"没有命中"的隐式路径。
    #[test]
    fn single_non_exhaustive_switch_arm_keeps_the_implicit_path() {
        let source = r#"
function run(code) {
  switch (code) {
    case 1:
      return ok();
  }
  return fail();
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::run", "run", 2, 8),
            Language::JavaScript,
        );
        assert!(
            has_label(&cfg, "fail()"),
            "非穷尽 `switch` 之后的代码被当成不可达:{:?}",
            labels(&cfg)
        );
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchCase), 2);
        assert_eq!(count_edges(&cfg, CfgEdgeKind::BranchFalse), 0);
        assert!(cfg.normal_exit.is_none(), "{:?}", labels(&cfg));
    }

    /// `R2-H6`:`else /* comment */ { … }` 的注释不能吞掉整个 `else` 分支。
    #[test]
    fn else_clause_with_a_comment_keeps_the_branch() {
        let source = r#"
function run(ok) {
  if (ok) {
    work();
  } else
  /* note */ {
    save();
  }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::run", "run", 2, 10),
            Language::JavaScript,
        );
        assert!(has_label(&cfg, "work()"), "{:?}", labels(&cfg));
        assert!(
            has_label(&cfg, "save()"),
            "`else` 分支被注释吞掉了:{:?}",
            labels(&cfg)
        );
        assert!(
            action_blocks(&cfg).is_empty(),
            "注释不该伪造操作块:{:?}",
            labels(&cfg)
        );
        assert!(
            !labels(&cfg).iter().any(|label| label.contains("note")),
            "{:?}",
            labels(&cfg)
        );
        let save = node_id(&cfg, "save()");
        assert!(
            cfg.incoming(&save)
                .any(|edge| edge.kind == CfgEdgeKind::BranchFalse),
            "`else` 分支必须挂在假路径上:{:?}",
            labels(&cfg)
        );
    }

    /// `R2-H6`:标签语句里的注释同样不能把真语句顶掉。
    #[test]
    fn labeled_statement_with_a_comment_keeps_its_body() {
        let source = r#"
function run(items) {
  retry: /* note */ for (const item of items) {
    save(item);
  }
  return ok();
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::run", "run", 2, 7),
            Language::JavaScript,
        );
        assert_eq!(
            count_kind(&cfg, CfgNodeKind::LoopHeader),
            1,
            "标签语句的循环体丢了:{:?}",
            labels(&cfg)
        );
        assert!(has_label(&cfg, "save(item)"), "{:?}", labels(&cfg));
        assert!(has_label(&cfg, "ok()"), "{:?}", labels(&cfg));
        assert!(action_blocks(&cfg).is_empty(), "{:?}", labels(&cfg));
        assert!(
            !labels(&cfg).iter().any(|label| label.contains("note")),
            "{:?}",
            labels(&cfg)
        );
    }

    /// `R2-M4①`:Express/Koa 把续体当参数传进来,裸 `next()` 也是续体点。
    #[test]
    fn koa_style_bare_next_is_a_continuation() {
        let source = r#"
export async function middleware(ctx, next) {
  audit.start();
  await next();
  audit.end();
  return ctx.body;
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::middleware", "middleware", 2, 7),
            Language::TypeScript,
        );
        assert_eq!(cfg.continuation_ids.len(), 1, "{:?}", labels(&cfg));
        let continuation = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::Continuation)
            .expect("裸 next() 必须标续体");
        assert_eq!(continuation.label, "next()");
        assert!(karta_analysis::split_onion_cfg(&cfg).has_post_phase);
    }

    /// `R2-M4①`:`NextResponse.next()` 是 Next.js 中间件的续体点。
    #[test]
    fn next_response_next_is_a_continuation() {
        let source = r#"
export function middleware(req: Request) {
  const response = NextResponse.next();
  response.headers.set('x-trace', '1');
  return response;
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::middleware", "middleware", 2, 5),
            Language::TypeScript,
        );
        assert_eq!(cfg.continuation_ids.len(), 1, "{:?}", labels(&cfg));
        let continuation = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::Continuation)
            .expect("NextResponse.next() 必须标续体");
        assert_eq!(continuation.label, "NextResponse.next()");
    }

    /// `R2-M4①`:成员名恰好叫 `next` 的任意方法不是续体(不泛化)。
    #[test]
    fn arbitrary_next_methods_are_not_continuations() {
        let source = r#"
function walk(cursor, responses) {
  cursor.next();
  responses.next();
  nextStep();
  return cursor.value;
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::walk", "walk", 2, 7),
            Language::JavaScript,
        );
        assert!(
            cfg.continuation_ids.is_empty(),
            "`cursor.next()`/`responses.next()`/`nextStep()` 都不该标续体:{:?}",
            labels(&cfg)
        );
        for call in ["cursor.next()", "responses.next()", "nextStep()"] {
            assert!(has_label(&cfg, call), "缺少 {call}:{:?}", labels(&cfg));
        }
    }

    /// `R2-M6`:同结束行的嵌套同名函数不能靠更小的 `span` 抢外层目标。
    #[test]
    fn same_end_line_nested_function_does_not_steal_the_outer_target() {
        let source = r#"
class Handler {
  async create(req: Request) {
    if (!req) { return null; }
    return repo.find({ create: () => save(req) }); }
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::Handler::create", "create", 3, 5),
            Language::TypeScript,
        );
        assert!(
            count_kind(&cfg, CfgNodeKind::BranchHead) == 1,
            "选成了内联的同名回调,外层方法丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            has_label(&cfg, "repo.find("),
            "外层语句丢失:{:?}",
            labels(&cfg)
        );
        assert_eq!(count_kind(&cfg, CfgNodeKind::EarlyExit), 2);
    }

    /// `R2-M6`:目标短名对不上时不得按行区间回退到异名函数。
    #[test]
    fn non_empty_target_name_never_falls_back_to_another_name() {
        let source = r#"
function outer(items) {
  const first = items[0];
  return transform(first);
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::outer.missing", "missing", 2, 5),
            Language::JavaScript,
        );
        assert!(cfg.has_opaque, "必须显式降级:{:?}", labels(&cfg));
        assert_eq!(
            cfg.nodes
                .iter()
                .filter_map(|node| node.opaque_reason.clone())
                .collect::<Vec<_>>(),
            vec!["target_not_found".to_string()],
            "不能把异名外层函数当成目标:{:?}",
            labels(&cfg)
        );
        assert!(
            !has_label(&cfg, "transform("),
            "异名函数的语句漏进了目标:{:?}",
            labels(&cfg)
        );
    }

    /// `R2-M6`:目标没有短名时才退回纯行区间匹配。
    #[test]
    fn empty_target_name_still_matches_by_line_range() {
        let source = r#"
function handler(req) {
  if (!req) { return null; }
  return ok();
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("src/handler.ts::anonymous", "", 2, 5),
            Language::TypeScript,
        );
        assert!(
            !cfg.has_opaque,
            "无名字目标必须按行区间命中:{:?}",
            labels(&cfg)
        );
        assert_eq!(count_kind(&cfg, CfgNodeKind::BranchHead), 1);
        assert!(has_label(&cfg, "ok()"), "{:?}", labels(&cfg));
    }
}
