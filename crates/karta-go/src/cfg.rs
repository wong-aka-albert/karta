//! Go 的业务 CFG 降级器:AST → 语言无关的 [`CfgOutline`]。
//!
//! 本文件只做 Go 自己的语法归类,控制流拼装(分支扇出、循环回边、早退终态、
//! 稳定 ID)全部交给 [`karta_analysis::CfgBuilder`]。
//!
//! 覆盖面:
//! - `v, err := call(); if err != nil { return …, err }` 折叠为紧凑的
//!   "调用点 + 失败早退分叉",不会铺满碎菱形;`if` 的初始化语句与条件里的调用
//!   (`if isAuthorized(c) {`)同样下钻;
//! - `defer` 按**词法作用域**登记(进入分支/循环体压栈、离开时出栈):每个
//!   `return` 出口之前按 LIFO 逆序挂接当时仍在作用域内的清理节点
//!   (如 `defer tx.Rollback()`、`defer mu.Unlock()`),函数末尾的隐式出口补挂
//!   函数体顶层作用域的清理;分支里登记、却没有在分支内 return 的 `defer`
//!   不会误挂到后面的 `return` 上(保守地不伪造清理);
//! - `defer func(){ … }()` 按闭包体的真实步骤展开,不再把整段闭包文本当标签;
//!   闭包自己的 `return` 只从闭包返回(返回值里的调用照常保留),**不**落成外层
//!   `EarlyExit`,否则会截断闭包之后的 LIFO 清理与外层 `return`;
//! - `switch`/`select` 按 `BranchCase` 扇出,分支标签取自 `case` 的
//!   `value`/`type`/`communication` 字段(不再用 `'{'` 切文本把 case 体吞进标签);
//!   没有 `default` 的非穷尽 `switch` 保留一条隐式 fallthrough,后续语句照样可达;
//!   只有一路且带 `default` 的穷尽 `switch`/`select` 必然命中,直接顺序展开,
//!   不捏造 `BranchFalse -> NormalExit`;
//! - `for` 的初始化/条件/update 与 `range` 的迭代器表达式
//!   (`for _, x := range repo.List()`)全部下钻;`for` 仍为单入口单出口 hammock;
//! - `var`/`const` 声明下钻到 `var_spec`/`const_spec` 的取值表达式;
//! - `panic(…)` 落 `EarlyExit(propagates_error: true)`;
//! - gin 的续体点 `c.Next()` 与 net/http 中间件链的 `next.ServeHTTP(…)` 标记为
//!   [`karta_analysis::CfgOutline::continuation`],供 `split_onion_cfg()` 拆出前置鉴权
//!   与后置审计;任意 `.Next()`(`rows.Next()`/`scanner.Next()`)不是续体;
//! - 注释(`comment`)永不产出 `ActionBlock`,也不挡掉 `case`/`defer`/`else` 分支;
//! - `go` 起协程按调用点保留;`goto`、函数字面量等安全落 `OpaqueStep`。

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
    let tree = karta_treesitter::parse(tree_sitter_go::LANGUAGE.into(), file.path, file.source)?;
    let mut functions = Vec::new();
    collect_functions(tree.root_node(), file.source, &mut functions);
    Ok(targets
        .iter()
        .map(|target| match pick_function(&functions, target) {
            Some(body) => Lower::new(file.path, file.source).function(body, target),
            None => BusinessCfg::opaque(
                target.fn_id.clone(),
                file.path,
                Language::Go,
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

/// 收集文件内全部函数与方法。
fn collect_functions<'tree>(node: TsNode<'tree>, source: &str, out: &mut Vec<Function<'tree>>) {
    if matches!(node.kind(), "function_declaration" | "method_declaration")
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
/// 匹配口径(从严到宽):
/// 1. 名字 + 起始行 + 结束行全等;
/// 2. 名字 + 起始行;
/// 3. 名字对得上且行区间包含目标起始行。
///
/// 目标给了名字(`target.name` 非空)时,名字对不上的候选一律不参与:行号只是辅助
/// 证据,顶不掉名字——否则目标行恰好落在别的函数开头时,会把异名函数的 CFG 当成
/// 目标的。只有目标完全没给名字,才退回纯行号的"起始行相同"。
///
/// 同分候选先比跨度更大、再比结束行更近:跨度大的是外层包含者,同结束行的内层嵌套
/// 函数跨度更小,不能靠"看起来更精确"抢走外层函数的目标。
fn pick_function<'tree>(
    functions: &[Function<'tree>],
    target: &FnCfgTarget,
) -> Option<TsNode<'tree>> {
    let wants_name = !target.name.trim().is_empty();
    let mut best: Option<(u32, u32, u32, TsNode<'tree>)> = None;
    for function in functions {
        let name_match = name_matches(&target.name, &function.name);
        // 名字是硬门槛:目标未被收录时宁可 `target_not_found` 安全降级,也不按
        // 起止行回退到异名外层函数。
        if wants_name && !name_match {
            continue;
        }
        let exact_start = function.start_line == target.start_line;
        let contains =
            function.start_line <= target.start_line && target.start_line <= function.end_line;
        if !exact_start && !contains {
            continue;
        }
        let rank = match (exact_start, function.end_line == target.end_line) {
            (true, true) => 3,
            (true, false) => 2,
            (false, _) => 1,
        };
        let span = function.end_line.saturating_sub(function.start_line);
        let end_distance = function.end_line.abs_diff(target.end_line);
        let better = match best {
            None => true,
            Some((best_rank, best_span, best_end, _)) => {
                rank > best_rank
                    || (rank == best_rank
                        && (span > best_span || (span == best_span && end_distance < best_end)))
            }
        };
        if better {
            best = Some((rank, span, end_distance, function.body));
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
    if function_name.is_empty() || target_name.is_empty() {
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
struct Lower<'a, 'tree> {
    file: &'a str,
    source: &'a str,
    /// 词法作用域栈:每层按源码顺序记录该作用域内已登记的 `defer` 语句。
    scopes: Vec<Vec<TsNode<'tree>>>,
    /// 函数字面量嵌套深度:闭包里的 `return`/`defer` 不属于外层函数。
    closures: usize,
}

impl<'a, 'tree> Lower<'a, 'tree> {
    fn new(file: &'a str, source: &'a str) -> Lower<'a, 'tree> {
        Lower {
            file,
            source,
            scopes: Vec::new(),
            closures: 0,
        }
    }

    /// 把一个函数体降级成完整 CFG。
    fn function(mut self, body: TsNode<'tree>, target: &FnCfgTarget) -> BusinessCfg {
        // 函数体本身是顶层词法作用域:它登记的 `defer` 挂在隐式出口上。
        self.scopes.push(Vec::new());
        let mut outline = self.statements(body);
        let cleanup = self.scope_cleanup();
        self.scopes.pop();
        if !cleanup.is_empty() {
            outline = CfgOutline::seq(vec![outline, cleanup]);
        }
        CfgBuilder::new(
            target.fn_id.clone(),
            self.file,
            Language::Go,
            (target.start_line, target.end_line),
        )
        .build(&outline)
    }

    // ---- 作用域与 defer ----------------------------------------------------

    /// 顺序展开一组语句(不新开词法作用域)。
    fn statements(&mut self, node: TsNode<'tree>) -> CfgOutline {
        let mut items = Vec::new();
        for child in named_children(node) {
            if child.kind() == "statement_list" {
                for statement in named_children(child) {
                    items.push(self.statement(statement));
                }
                continue;
            }
            items.push(self.statement(child));
        }
        CfgOutline::seq(items)
    }

    /// `block`/`statement_list` 展开成顺序块,并开一层新的词法作用域。
    fn block(&mut self, node: TsNode<'tree>) -> CfgOutline {
        self.scopes.push(Vec::new());
        let outline = self.statements(node);
        self.scopes.pop();
        outline
    }

    /// 登记 `defer`(不产出节点):挂在作用域栈顶,LIFO 顺序由登记顺序反推。
    fn defer_statement(&mut self, node: TsNode<'tree>) -> CfgOutline {
        // 闭包体有自己的词法作用域,里面登记的 `defer` 由闭包自己的出口消费,
        // 不会漏到外层函数。
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(node);
        }
        empty_outline()
    }

    /// 当前作用域栈里已登记的 `defer`,按 LIFO(后登记先执行)排序。
    fn cleanup_stack(&self) -> Vec<TsNode<'tree>> {
        self.scopes
            .iter()
            .flat_map(|scope| scope.iter().copied())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    }

    /// 函数体顶层作用域的清理步骤(隐式出口)。
    fn scope_cleanup(&mut self) -> CfgOutline {
        let mut defers = self.scopes.last().cloned().unwrap_or_default();
        defers.reverse();
        CfgOutline::seq(
            defers
                .into_iter()
                .map(|defer| self.defer_step(defer))
                .collect(),
        )
    }

    /// 把一条 `defer` 语句展开成清理步骤。
    fn defer_step(&mut self, node: TsNode<'tree>) -> CfgOutline {
        let call = named_children(node)
            .into_iter()
            .find(|child| !is_comment(*child));
        let Some(call) = call else {
            return CfgOutline::action(line_of(node), self.text(node));
        };
        let function = call.child_by_field_name("function");
        // `defer func(){ … }()`:真正的清理步骤在闭包体的控制流里。
        if function.is_some_and(|function| function.kind() == "func_literal")
            && let Some(body) = function.and_then(|function| function.child_by_field_name("body"))
        {
            self.closures += 1;
            // 闭包体自带词法作用域:里面登记的内层 `defer` 挂在闭包自己的出口上,
            // 既不漏到外层函数,也不会整段丢掉。
            self.scopes.push(Vec::new());
            let mut outline = self.statements(body);
            let cleanup = self.scope_cleanup();
            self.scopes.pop();
            self.closures -= 1;
            if !cleanup.is_empty() {
                outline = CfgOutline::seq(vec![outline, cleanup]);
            }
            if !outline.is_empty() {
                return outline;
            }
        }
        let callee = function.map(|function| self.callee_name(function));
        // 标签只用调用本身,避免把 `defer` 注释一起带进节点。
        let label = truncate_label(&self.text(call), LABEL_CHARS);
        match callee.as_deref().and_then(effect_of) {
            Some(kind) => CfgOutline::effect(line_of(node), label, CfgEffect::new(kind, "")),
            None => CfgOutline::call(line_of(node), label, callee),
        }
    }

    // ---- 语句 -------------------------------------------------------------

    fn statement(&mut self, node: TsNode<'tree>) -> CfgOutline {
        match node.kind() {
            "block" | "statement_list" => self.block(node),
            "if_statement" => self.if_statement(node),
            "for_statement" => self.loop_statement(node),
            "expression_switch_statement" | "type_switch_statement" | "select_statement" => {
                self.switch_statement(node)
            }
            "return_statement" => self.return_statement(node),
            "defer_statement" => self.defer_statement(node),
            "go_statement" => self.spawn_statement(node),
            "var_declaration" | "const_declaration" => self.declarations(node),
            "expression_statement"
            | "short_var_declaration"
            | "assignment_statement"
            | "inc_statement"
            | "dec_statement"
            | "send_statement" => self.expression_or_action(node),
            "labeled_statement" => named_children(node)
                .into_iter()
                .find(|child| child.kind() != "label_name" && !is_comment(*child))
                .map(|child| self.statement(child))
                .unwrap_or_else(empty_outline),
            "break_statement" | "continue_statement" | "fallthrough_statement" => empty_outline(),
            "goto_statement" => CfgOutline::opaque(line_of(node), self.text(node), "goto"),
            "func_literal" => CfgOutline::opaque(line_of(node), self.text(node), "func_literal"),
            "function_declaration" | "method_declaration" | "type_declaration" => empty_outline(),
            // 注释既不是步骤,也不能顶掉 `case`/`defer`/`else` 的分支体。
            _ if is_comment(node) => empty_outline(),
            _ => self.expression_or_action(node),
        }
    }

    /// `v, err := call(); if err != nil { return …, err }` → 调用点 + 失败早退分叉。
    fn if_statement(&mut self, node: TsNode<'tree>) -> CfgOutline {
        let mut items = Vec::new();
        if let Some(initializer) = node.child_by_field_name("initializer") {
            items.push(self.expression_or_action(initializer));
        }
        let condition = node.child_by_field_name("condition");
        if let Some(condition) = condition {
            // 条件里的调用(`if isAuthorized(c) {`)也要下钻。
            items.push(self.expression(condition));
        }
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
            branch = branch.with_alternative("", self.statement(alternative));
        }
        items.push(CfgOutline::Branch(Box::new(branch)));
        CfgOutline::seq(items)
    }

    fn loop_statement(&mut self, node: TsNode<'tree>) -> CfgOutline {
        let body = node.child_by_field_name("body");
        let mut items = Vec::new();
        // 循环头里的初始化/条件/update/迭代器表达式先于循环体执行,必须下钻。
        for child in named_children(node) {
            match child.kind() {
                "block" => {}
                "comment" => {}
                "for_clause" => items.push(self.for_clause(child)),
                "range_clause" => items.push(self.range_clause(child)),
                _ => items.push(self.expression(child)),
            }
        }
        items.push(CfgOutline::loop_region(
            line_of(node),
            header_before(node, body, self.source),
            body.map(|body| self.statement(body))
                .unwrap_or_else(empty_outline),
        ));
        CfgOutline::seq(items)
    }

    /// `for i := 0; i < n; i++` 的初始化、条件与 update。
    fn for_clause(&mut self, node: TsNode<'tree>) -> CfgOutline {
        let mut items = Vec::new();
        if let Some(initializer) = node.child_by_field_name("initializer") {
            items.push(self.expression_or_action(initializer));
        }
        if let Some(condition) = node.child_by_field_name("condition") {
            items.push(self.expression(condition));
        }
        if let Some(update) = node.child_by_field_name("update") {
            items.push(self.expression_or_action(update));
        }
        CfgOutline::seq(items)
    }

    /// `for _, x := range repo.List(n)` 的被遍历表达式。
    fn range_clause(&mut self, node: TsNode<'tree>) -> CfgOutline {
        match node.child_by_field_name("right") {
            Some(right) => self.expression(right),
            None => empty_outline(),
        }
    }

    fn switch_statement(&mut self, node: TsNode<'tree>) -> CfgOutline {
        let mut items = Vec::new();
        if let Some(initializer) = node.child_by_field_name("initializer") {
            items.push(self.expression_or_action(initializer));
        }
        let value = node.child_by_field_name("value");
        if let Some(value) = value {
            items.push(self.expression(value));
        }
        let cases: Vec<TsNode<'_>> = named_children(node)
            .into_iter()
            .filter(|child| {
                matches!(
                    child.kind(),
                    "expression_case" | "type_case" | "default_case" | "communication_case"
                )
            })
            .collect();
        let mut lowered: Vec<(String, CfgOutline)> = Vec::new();
        let mut has_default = false;
        for case in cases {
            has_default = has_default || case.kind() == "default_case";
            let label = self.case_label(case);
            // `case msg := <-ch:` 的通信表达式同样要下钻。
            let communication = case
                .child_by_field_name("communication")
                .map(|communication| self.children(communication))
                .unwrap_or_else(empty_outline);
            let body = named_children(case)
                .into_iter()
                .find(|child| child.kind() == "statement_list")
                .map(|body| self.block(body))
                .unwrap_or_else(empty_outline);
            lowered.push((label, CfgOutline::seq(vec![communication, body])));
        }
        let switch_label = match value {
            Some(value) => format!("switch {}", self.text(value)),
            None if node.kind() == "select_statement" => "select".to_string(),
            None => "switch".to_string(),
        };
        if lowered.len() == 1 && has_default {
            // 只有 `default` 一路:`switch`/`select` 必然命中,根本没有分叉可言。
            // 交给 `emit_branch` 会为"零路备选"补一条假的 `BranchFalse -> NormalExit`。
            if let Some((_, body)) = lowered.pop() {
                items.push(body);
            }
            return CfgOutline::seq(items);
        }
        if let Some((first_label, first_body)) = lowered.first().cloned() {
            let mut branch = CfgBranch::new(
                classify(&first_label),
                line_of(node),
                switch_label,
                first_body,
            );
            for (label, body) in lowered.iter().skip(1) {
                branch = branch.with_alternative(label.clone(), body.clone());
            }
            if !has_default {
                // 非穷尽 `switch`:所有 case 都终止时也要保留一条隐式 fallthrough,
                // 否则 `switch` 之后的语句会被当成不可达静默删除。
                branch = branch.with_alternative("", empty_outline());
            }
            items.push(CfgOutline::Branch(Box::new(branch)));
        }
        CfgOutline::seq(items)
    }

    /// `case` 头的可读标签:只取 `value`/`communication` 字段或 `:` 之前的头部,
    /// 绝不把 case 体卷进标签。
    fn case_label(&self, case: TsNode<'_>) -> String {
        if case.kind() == "default_case" {
            return "default".to_string();
        }
        let field = match case.kind() {
            "expression_case" => case.child_by_field_name("value"),
            "communication_case" => case.child_by_field_name("communication"),
            // `type_case` 的 `type` 字段可以有多个,只能按文本切头。
            _ => None,
        };
        let label = match field {
            Some(field) => format!("case {}", self.text(field)),
            None => {
                let body = named_children(case)
                    .into_iter()
                    .find(|child| child.kind() == "statement_list");
                header_before(case, body, self.source)
            }
        };
        let label = strip_comments(&label);
        let label = label.trim().trim_end_matches(':').trim();
        if label.is_empty() {
            "case".to_string()
        } else {
            label.to_string()
        }
    }

    fn return_statement(&mut self, node: TsNode<'tree>) -> CfgOutline {
        let mut items: Vec<CfgOutline> = named_children(node)
            .into_iter()
            .filter(|child| !is_comment(*child))
            .map(|child| self.expression(child))
            .collect();
        // 闭包里的 `return` 只从闭包自身返回:它既不该挂外层函数的清理,也不能落成
        // 外层 CFG 的 `EarlyExit`——那会把闭包之后的 LIFO 清理与外层 `return` 一起
        // 截断成不可达。返回值里的调用(副作用)仍然保留;闭包体内该 `return` 之后的
        // 语句按可达处理(宁可多算一步,也不丢掉外层流程)。
        if self.closures > 0 {
            return CfgOutline::seq(items);
        }
        for defer in self.cleanup_stack() {
            items.push(self.defer_step(defer));
        }
        let text = self.text(node);
        items.push(CfgOutline::early_exit(
            line_of(node),
            text.clone(),
            propagates_error(&text),
        ));
        CfgOutline::seq(items)
    }

    fn spawn_statement(&mut self, node: TsNode<'tree>) -> CfgOutline {
        match named_children(node)
            .into_iter()
            .find(|child| !is_comment(*child))
        {
            Some(call) => {
                let label = format!("go {}", self.text(call));
                let callee = call
                    .child_by_field_name("function")
                    .map(|callee| self.callee_name(callee));
                CfgOutline::call(line_of(node), label, callee)
            }
            None => CfgOutline::action(line_of(node), self.text(node)),
        }
    }

    /// `var`/`const` 声明:下钻每一处 `var_spec`/`const_spec` 的取值表达式。
    fn declarations(&mut self, node: TsNode<'tree>) -> CfgOutline {
        let mut items = Vec::new();
        for spec in named_children(node) {
            match spec.kind() {
                // 分组声明 `var ( a = f(); b int )` 外面还有一层 list 包装。
                "var_spec_list" | "const_spec_list" => items.push(self.declarations(spec)),
                "var_spec" | "const_spec" => {
                    let value = spec
                        .child_by_field_name("value")
                        .map(|value| self.expression(value));
                    match value {
                        Some(value) if !value.is_empty() => items.push(value),
                        _ => items.push(CfgOutline::action(line_of(spec), self.text(spec))),
                    }
                }
                _ if is_comment(spec) => {}
                _ => items.push(self.statement(spec)),
            }
        }
        if items.is_empty() {
            CfgOutline::action(line_of(node), self.text(node))
        } else {
            CfgOutline::seq(items)
        }
    }

    // ---- 表达式 -----------------------------------------------------------

    fn expression(&mut self, node: TsNode<'tree>) -> CfgOutline {
        match node.kind() {
            "call_expression" => self.call(node),
            "block" | "statement_list" => self.block(node),
            "func_literal" => {
                CfgOutline::opaque(line_of(node), header_text(&self.text(node)), "func_literal")
            }
            "comment" => empty_outline(),
            // 其余容器一律下钻:Go 的表达式种类(下标/切片/断言/复合字面量/类型
            // 转换…)都只是嵌套位置,真正要保留的是里面的调用与副作用。
            _ => self.children(node),
        }
    }

    fn expression_or_action(&mut self, node: TsNode<'tree>) -> CfgOutline {
        let outline = self.children(node);
        if outline.is_empty() {
            CfgOutline::action(line_of(node), self.text(node))
        } else {
            outline
        }
    }

    fn children(&mut self, node: TsNode<'tree>) -> CfgOutline {
        CfgOutline::seq(
            named_children(node)
                .into_iter()
                .map(|child| self.expression(child))
                .collect(),
        )
    }

    fn call(&mut self, node: TsNode<'tree>) -> CfgOutline {
        let function = node.child_by_field_name("function");
        let callee = function.map(|function| self.callee_name(function));
        let mut items = Vec::new();
        // 接收者(如 `repo.Tx().Commit()`)与实参(如 `audit(repo.Find(id))`)先于
        // 调用本身求值,里面的调用与副作用必须先下钻,否则会整段丢失。
        if let Some(function) = function {
            items.push(self.callee_outline(function));
        }
        if let Some(arguments) = node.child_by_field_name("arguments") {
            items.push(self.children(arguments));
        }
        let text = self.text(node);
        let label = truncate_label(&text, LABEL_CHARS);
        let step = if callee.as_deref() == Some("panic") {
            // `panic(…)` 是终态早退,不是普通调用点。
            CfgOutline::early_exit(line_of(node), text, true)
        } else if self.is_continuation(function, callee.as_deref()) {
            CfgOutline::continuation(line_of(node), label)
        } else if let Some(kind) = callee.as_deref().and_then(effect_of) {
            CfgOutline::effect(line_of(node), label, CfgEffect::new(kind, ""))
        } else {
            CfgOutline::call(line_of(node), text, callee)
        };
        items.push(step);
        CfgOutline::seq(items)
    }

    /// 被调表达式里的嵌套调用:选择子的接收者、下标/括号包裹的调用。
    fn callee_outline(&mut self, node: TsNode<'tree>) -> CfgOutline {
        match node.kind() {
            "selector_expression" => match node.child_by_field_name("operand") {
                Some(operand) => self.expression(operand),
                None => empty_outline(),
            },
            "index_expression" | "parenthesized_expression" => self.children(node),
            _ => empty_outline(),
        }
    }

    fn callee_name(&self, node: TsNode<'_>) -> String {
        match node.kind() {
            "selector_expression" => node
                .child_by_field_name("field")
                .map(|field| self.text(field))
                .unwrap_or_else(|| self.text(node)),
            _ => self.text(node),
        }
    }

    /// 洋葱续体点(见 [`CONTINUATION_IDIOMS`])。
    ///
    /// 判据是"固定 idiom + 接收者证据",不是任意 `.Next()`:`rows.Next()`/
    /// `scanner.Next()` 是迭代器,绝不能当洋葱。接收者的证据优先取签名里的类型
    /// (`*gin.Context` / `http.Handler`),读不到类型时才退回惯例变量名。
    fn is_continuation(&self, function: Option<TsNode<'tree>>, callee: Option<&str>) -> bool {
        let (Some(function), Some(callee)) = (function, callee) else {
            return false;
        };
        if function.kind() != "selector_expression" {
            return false;
        }
        let Some(idiom) = continuation_idiom(callee) else {
            return false;
        };
        let Some(receiver) = function.child_by_field_name("operand") else {
            return false;
        };
        let receiver_text = self.text(receiver);
        let name = receiver_tail(&receiver_text);
        if name.is_empty() {
            return false;
        }
        match self.binding_type(name, receiver) {
            Some(ty) => type_tail_matches(&ty, idiom.type_name),
            None => name == idiom.receiver,
        }
    }

    /// 名字在外层签名里绑定的类型文本(读不到时返回 `None`)。
    ///
    /// 证据来源是**所有**外层声明的绑定表(方法接收者、参数、闭包参数):中间件
    /// 通常在闭包里执行 `next.ServeHTTP(…)`,只看直接参数会漏掉闭包外层的 `next`。
    fn binding_type(&self, name: &str, node: TsNode<'tree>) -> Option<String> {
        let mut current = Some(node);
        while let Some(node) = current {
            if matches!(
                node.kind(),
                "function_declaration" | "method_declaration" | "func_literal"
            ) {
                for field in ["receiver", "parameters"] {
                    let Some(list) = node.child_by_field_name(field) else {
                        continue;
                    };
                    for parameter in named_children(list) {
                        let ty = parameter
                            .child_by_field_name("type")
                            .map(|ty| text_of(ty, self.source))
                            .unwrap_or_default();
                        let mut cursor = parameter.walk();
                        for bound in parameter.children_by_field_name("name", &mut cursor) {
                            if text_of(bound, self.source) == name {
                                return Some(ty);
                            }
                        }
                    }
                }
            }
            current = node.parent();
        }
        None
    }

    fn text(&self, node: TsNode<'_>) -> String {
        text_of(node, self.source)
    }
}

/// 空顺序块。
fn empty_outline() -> CfgOutline {
    CfgOutline::seq(Vec::new())
}

/// 注释节点种类(Go 的注释是具名节点,可以出现在任何位置)。
fn is_comment(node: TsNode<'_>) -> bool {
    node.kind() == "comment"
}

/// 取 `body` 之前、且不含注释的头部文本(`for`/`case`/`switch` 的可读标题)。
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

/// 取节点文本里第一个 `{` 之前的头部(函数字面量等占位标签)。
fn header_text(text: &str) -> String {
    match text.find('{') {
        Some(index) => text.get(..index).unwrap_or(text).trim().to_string(),
        None => text.trim().to_string(),
    }
}

/// 中间件链上"下一环"的固定写法。
struct ContinuationIdiom {
    /// 方法名(只在白名单里的方法名才算续体)。
    method: &'static str,
    /// 接收者的惯例变量名(签名类型读不到时用它兜底)。
    receiver: &'static str,
    /// 接收者绑定的类型尾段(读得到签名时必须是它)。
    type_name: &'static str,
}

/// Go 生态里明确的两处洋葱入口。
///
/// 只看方法名会把 `rows.Next()`/`scanner.Next()`(迭代器)也当成续体,所以判据是
/// 「固定 idiom + 接收者证据」:接收者要么在签名里绑定成中间件类型,要么名字就是
/// 惯例变量名(`c` / `next`)。
const CONTINUATION_IDIOMS: &[ContinuationIdiom] = &[
    // gin:`c.Next()`。
    ContinuationIdiom {
        method: "Next",
        receiver: "c",
        type_name: "Context",
    },
    // net/http:`next.ServeHTTP(w, r)`(链上下一个 `Handler`)。
    ContinuationIdiom {
        method: "ServeHTTP",
        receiver: "next",
        type_name: "Handler",
    },
];

/// 按方法名找固定 idiom;不在白名单里的方法名一律不是续体。
fn continuation_idiom(method: &str) -> Option<&'static ContinuationIdiom> {
    CONTINUATION_IDIOMS
        .iter()
        .find(|idiom| idiom.method == method)
}

/// 取接收者表达式文本的尾段(`h.next` → `next`,`c` → `c`)。
fn receiver_tail(text: &str) -> &str {
    text.rsplit(['.', ':', '*', '&', ' ', '#'])
        .next()
        .unwrap_or(text)
        .trim()
}

/// 签名里的类型是否就是那个中间件类型(`*gin.Context` → `Context`)。
fn type_tail_matches(ty: &str, type_name: &str) -> bool {
    ty.rsplit('.')
        .next()
        .unwrap_or(ty)
        .trim_matches(|ch: char| !ch.is_alphanumeric())
        == type_name
}

/// `return …, err` 视为错误传播。
fn propagates_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("err") || lower.contains("error")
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
    } else if lower.contains("err") || lower.contains("error") {
        BranchSemantic::ErrorCheck
    } else if ["== nil", "!= nil", "len(", "isempty"]
        .iter()
        .any(|keyword| lower.contains(keyword))
    {
        BranchSemantic::NullCheck
    } else if ["limit", "valid", "empty"]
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
        "begin" | "begintx" => Some(EffectKind::TxBegin),
        "savepoint" => Some(EffectKind::TxSavepoint),
        "publish" | "emit" => Some(EffectKind::EventEmit),
        _ => None,
    }
}

/// 单测:验证 err 折叠、defer LIFO、循环回边与安全降级。
#[cfg(test)]
mod tests {
    use super::*;
    use karta_analysis::{CfgEdgeKind, CfgNode, CfgNodeKind, split_onion_cfg};

    fn lower_source(source: &str, target: FnCfgTarget) -> BusinessCfg {
        let file = SourceFile {
            path: "handler.go",
            source,
            language: Language::Go,
        };
        let mut cfgs = lower(&file, std::slice::from_ref(&target)).expect("降级失败");
        assert_eq!(cfgs.len(), 1);
        cfgs.remove(0)
    }

    fn lower_named(source: &str, name: &str, start_line: u32, end_line: u32) -> BusinessCfg {
        lower_source(
            source,
            FnCfgTarget::new(format!("handler.go::{name}"), name, start_line, end_line),
        )
    }

    fn lower_all(source: &str, targets: &[FnCfgTarget]) -> Vec<BusinessCfg> {
        let file = SourceFile {
            path: "handler.go",
            source,
            language: Language::Go,
        };
        lower(&file, targets).expect("降级失败")
    }

    fn labels(cfg: &BusinessCfg) -> Vec<String> {
        cfg.nodes.iter().map(|node| node.label.clone()).collect()
    }

    /// 从某节点沿 `Sequential` 前驱回溯,收集上游标签(由近到远)。
    fn sequential_chain(cfg: &BusinessCfg, tail: &str) -> Vec<String> {
        let mut chain = Vec::new();
        let mut current = tail.to_string();
        loop {
            // 先取到"上一个节点"再赋值:迭代器借用 `current`,不能跨语句保留。
            let previous = cfg
                .incoming(&current)
                .find(|edge| edge.kind == CfgEdgeKind::Sequential)
                .map(|edge| edge.src.clone());
            let Some(previous) = previous else {
                break;
            };
            assert!(chain.len() < 32, "前驱链出现环:{chain:?}");
            if let Some(node) = cfg.node(&previous) {
                chain.push(node.label.clone());
            }
            current = previous;
        }
        chain
    }

    #[test]
    fn err_check_folds_into_call_plus_early_exit() {
        let source = r#"
package handler

func (h *Handler) Create(c *gin.Context) (int, error) {
	user, err := h.repo.Find(c.Param("id"))
	if err != nil {
		return 500, err
	}
	return 200, user
}
"#;
        let cfg = lower_source(
            source,
            FnCfgTarget::new("handler.go::Handler::Create", "Create", 4, 9),
        );
        assert!(!cfg.has_opaque, "不该有降级占位:{:?}", labels(&cfg));
        let head = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::BranchHead)
            .expect("缺少分支头");
        assert_eq!(head.label, "err != nil");
        assert_eq!(head.branch_semantic, Some(BranchSemantic::ErrorCheck));
        // 调用点 + 失败早退分叉:接收者/实参里的调用照常展开,但分支不铺碎菱形。
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.kind == CfgNodeKind::CallSite)
                .count(),
            2,
            "外层 `Find` 与实参里的 `c.Param` 都该保留:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.nodes.iter().any(|node| {
                node.kind == CfgNodeKind::CallSite && node.label == r#"h.repo.Find(c.Param("id"))"#
            }),
            "实参下钻不该顶掉外层调用点:{:?}",
            labels(&cfg)
        );
        let early = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::EarlyExit)
            .expect("缺少早退");
        assert!(early.propagates_error);
        assert!(
            cfg.outgoing(&head.id)
                .any(|edge| edge.kind == CfgEdgeKind::BranchTrue && edge.dst == early.id)
        );
    }

    #[test]
    fn defers_attach_in_lifo_order_before_every_return() {
        let source = r#"
package handler

func run(mu *Mutex) (int, error) {
	tx, err := db.Begin()
	if err != nil {
		return 500, err
	}
	defer mu.Unlock()
	defer tx.Rollback()
	return 200, nil
}
"#;
        let cfg = lower_source(source, FnCfgTarget::new("handler.go::run", "run", 4, 11));
        let last_return = cfg
            .nodes
            .iter()
            .rev()
            .find(|node| node.kind == CfgNodeKind::EarlyExit)
            .expect("缺少 return");
        // 最后一个 return 的前驱链应是「先 Unlock 后 Rollback」(LIFO)。
        let unlock = cfg
            .incoming(&last_return.id)
            .find(|edge| edge.kind == CfgEdgeKind::Sequential)
            .and_then(|edge| cfg.node(&edge.src))
            .expect("缺少 LIFO 清理节点");
        assert!(
            unlock.label.contains("mu.Unlock()"),
            "实际标签:{}",
            unlock.label
        );
        let rollback = cfg
            .incoming(&unlock.id)
            .find(|edge| edge.kind == CfgEdgeKind::Sequential)
            .and_then(|edge| cfg.node(&edge.src))
            .expect("缺少第二条清理节点");
        assert!(rollback.label.contains("tx.Rollback()"));
        // 回滚原语按副作用节点保留。
        assert!(cfg.nodes.iter().any(|node| {
            node.kind == CfgNodeKind::EffectPrim
                && node
                    .effects
                    .iter()
                    .any(|effect| effect.kind == EffectKind::TxRollback)
        }));
        // defer 语句本身不产生额外节点。
        assert!(
            !cfg.nodes
                .iter()
                .any(|node| node.label.starts_with("defer ")
                    && node.kind == CfgNodeKind::ActionBlock)
        );
    }

    #[test]
    fn loops_keep_back_edges_and_switches_fan_out_as_cases() {
        let source = r#"
package handler

func run(items []int, x int) {
	switch x {
	case 1:
		use(items)
	default:
		other()
	}
	for _, item := range items {
		use(item)
	}
}
"#;
        let cfg = lower_source(source, FnCfgTarget::new("handler.go::run", "run", 4, 12));
        let case_edges = cfg
            .edges
            .iter()
            .filter(|edge| edge.kind == CfgEdgeKind::BranchCase)
            .count();
        assert_eq!(case_edges, 2, "switch 两路都应按 case 扇出");
        assert!(
            cfg.edges
                .iter()
                .any(|edge| edge.kind == CfgEdgeKind::LoopBack && edge.is_back_edge)
        );
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::LoopHeader)
        );
    }

    #[test]
    fn gotos_and_closures_stay_opaque() {
        let source = r#"
package handler

func run() {
	f := func() { work() }
	_ = f
	goto end
end:
	cleanup()
}
"#;
        let cfg = lower_source(source, FnCfgTarget::new("handler.go::run", "run", 4, 10));
        assert!(cfg.has_opaque);
        let labels = labels(&cfg);
        assert!(labels.iter().any(|label| label == "goto end"));
        assert!(labels.iter().any(|label| label.starts_with("func()")));
    }

    // ---- P1-CFG-1～6 / P1-CFG-6(Go 专项)回归 -------------------------------

    fn find_call<'a>(cfg: &'a BusinessCfg, prefix: &str) -> Option<&'a CfgNode> {
        cfg.nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::CallSite && node.label.starts_with(prefix))
    }

    #[test]
    fn if_conditions_and_var_specs_are_lowered() {
        let source = r#"
package handler

func run(c *gin.Context) {
	var user = repo.Find(c.Param("id"))
	if ok := auth.Check(c); !ok {
		abort(c)
	}
	use(user)
}
"#;
        let cfg = lower_named(source, "run", 4, 10);
        assert!(
            find_call(&cfg, "repo.Find(").is_some(),
            "`var_spec` 的取值表达式丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "auth.Check(").is_some(),
            "`if` 条件里的调用丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "abort(").is_some(),
            "分支体里的调用丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "use(").is_some(),
            "`if` 之后的语句丢了:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn switch_case_headers_parse_and_missing_default_keeps_fallthrough() {
        let source = r#"
package handler

func run(kind int) int {
	switch kind {
	case 1:
		return 10
	case 2:
		return 20
	}
	save()
	return 200
}
"#;
        let cfg = lower_named(source, "run", 4, 13);
        let head = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::BranchHead)
            .expect("缺少 switch 分支头");
        assert_eq!(head.label, "switch kind", "case 体不该被卷进分支头");
        assert!(
            !head.label.contains("return"),
            "case 体被切进标签:{:?}",
            labels(&cfg)
        );
        // 两个显式 case + 一条隐式 fallthrough。
        assert_eq!(
            cfg.edges
                .iter()
                .filter(|edge| edge.kind == CfgEdgeKind::BranchCase)
                .count(),
            3,
            "非穷尽 switch 必须保留隐式 fallthrough:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "save()").is_some(),
            "switch 之后的语句不可丢:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::EarlyExit && node.label == "return 10"),
            "case 1 的分支体丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::EarlyExit && node.label == "return 20"),
            "case 2 的分支体丢了:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn select_communication_cases_are_lowered() {
        let source = r#"
package handler

func run(ch chan int, done chan struct{}) int {
	select {
	case msg := <-ch:
		use(msg)
	case <-done:
		return 0
	}
	return 1
}
"#;
        let cfg = lower_named(source, "run", 4, 11);
        let head = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::BranchHead)
            .expect("缺少 select 分支头");
        assert_eq!(head.label, "select");
        assert!(
            !head.label.contains("use("),
            "communication_case 体被卷进标签:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "use(msg)").is_some(),
            "communication_case 的分支体丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::EarlyExit && node.label == "return 1"),
            "select 之后的语句不可丢:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn defer_keeps_lexical_scope_and_expands_closure_bodies() {
        let scoped = r#"
package handler

func run(flag bool) (int, error) {
	if flag {
		defer cleanup()
	}
	return 200, nil
}
"#;
        let cfg = lower_named(scoped, "run", 4, 9);
        assert!(
            !labels(&cfg).iter().any(|label| label.contains("cleanup")),
            "分支里登记的 defer 不该挂到后续 return:{:?}",
            labels(&cfg)
        );
        let closure = r#"
package handler

func run(mu *Mutex, tx *Tx) (int, error) {
	defer /* 兜底 */ mu.Unlock()
	defer func() {
		tx.Rollback()
	}()
	return 200, nil
}
"#;
        let cfg = lower_named(closure, "run", 4, 10);
        let last_return = cfg
            .nodes
            .iter()
            .rev()
            .find(|node| node.kind == CfgNodeKind::EarlyExit)
            .expect("缺少 return");
        let unlock = cfg
            .incoming(&last_return.id)
            .find(|edge| edge.kind == CfgEdgeKind::Sequential)
            .and_then(|edge| cfg.node(&edge.src))
            .expect("缺少清理节点");
        assert!(
            unlock.label.contains("mu.Unlock()"),
            "defer 注释污染了标签:{}",
            unlock.label
        );
        let rollback = cfg
            .incoming(&unlock.id)
            .find(|edge| edge.kind == CfgEdgeKind::Sequential)
            .and_then(|edge| cfg.node(&edge.src))
            .expect("defer func(){ … }() 的闭包体没有展开");
        assert!(
            rollback
                .effects
                .iter()
                .any(|effect| effect.kind == EffectKind::TxRollback),
            "闭包体里的回滚原语丢了:{}",
            rollback.label
        );
        assert!(
            !labels(&cfg).iter().any(|label| label.contains("兜底")),
            "注释变成了节点:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn loop_header_expressions_are_lowered() {
        let source = r#"
package handler

func run(n int) {
	for i := 0; i < n; i++ {
		use(i)
	}
	for _, item := range repo.List(n) {
		save(item)
	}
}
"#;
        let cfg = lower_named(source, "run", 4, 9);
        assert!(
            find_call(&cfg, "repo.List(n)").is_some(),
            "`range` 的迭代器表达式丢了:{:?}",
            labels(&cfg)
        );
        let headers: Vec<&str> = cfg
            .nodes
            .iter()
            .filter(|node| node.kind == CfgNodeKind::LoopHeader)
            .map(|node| node.label.as_str())
            .collect();
        assert!(
            headers.iter().any(|label| label.starts_with("for i := 0")),
            "循环头不对:{headers:?}"
        );
        assert!(
            headers
                .iter()
                .any(|label| label.starts_with("for _, item := range repo.List(n)")),
            "循环头不对:{headers:?}"
        );
        let actions: Vec<String> = cfg
            .nodes
            .iter()
            .filter(|node| node.kind == CfgNodeKind::ActionBlock)
            .map(|node| node.label.clone())
            .collect();
        assert!(
            actions.iter().any(|label| label.contains("i := 0")),
            "循环初始化丢了:{actions:?}"
        );
        assert!(
            actions.iter().any(|label| label.contains("i++")),
            "循环 update 丢了:{actions:?}"
        );
    }

    #[test]
    fn panic_becomes_a_propagating_early_exit() {
        let source = r#"
package handler

func run(v int) int {
	if v < 0 {
		panic("negative")
	}
	return v
}
"#;
        let cfg = lower_named(source, "run", 4, 8);
        let panic = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::EarlyExit && node.label.starts_with("panic("))
            .expect("panic 应是早退");
        assert!(
            panic.propagates_error,
            "panic 必须标记错误传播:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.outgoing(&panic.id).next().is_none(),
            "早退是终态,不该有出边"
        );
    }

    #[test]
    fn next_call_is_a_continuation_and_splits_onion_phases() {
        let source = r#"
package handler

func Auth(c *gin.Context) {
	if c.GetHeader("X-Token") == "" {
		c.AbortWithStatus(401)
		return
	}
	c.Next()
	audit(c)
}
"#;
        let cfg = lower_named(source, "Auth", 4, 11);
        assert_eq!(
            cfg.continuation_ids.len(),
            1,
            "`c.Next()` 必须标成续体:{:?}",
            labels(&cfg)
        );
        let split = split_onion_cfg(&cfg);
        assert!(split.has_post_phase, "续体之后应有后置阶段");
        assert!(
            split
                .post
                .nodes
                .iter()
                .any(|node| node.label.starts_with("audit(")),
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
                .any(|node| node.label.starts_with("audit(")),
            "续体之后的节点不该留在前置阶段"
        );
    }

    #[test]
    fn comments_never_become_action_blocks() {
        let source = r#"
package handler

func run(x int) {
	// 只是说明
	use(x) /* 行尾 */
}
"#;
        let cfg = lower_named(source, "run", 4, 7);
        assert!(
            !labels(&cfg).iter().any(|label| label.contains("只是说明")),
            "注释变成了节点:{:?}",
            labels(&cfg)
        );
        assert!(
            !labels(&cfg).iter().any(|label| label.contains("行尾")),
            "注释变成了节点:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "use(x)").is_some(),
            "注释顶掉了调用:{:?}",
            labels(&cfg)
        );
    }

    #[test]
    fn pick_function_matches_name_and_line_and_never_falls_back_to_outer() {
        let source = r#"
package handler

func outer() {
	work()
}

func other() {
	work()
}
"#;
        // 名字对不上、起始行落在 `outer` 体内:安全降级,绝不返回外层函数。
        let cfgs = lower_all(
            source,
            &[FnCfgTarget::new("handler.go::closure", "closure", 5, 5)],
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
        // 名字 + 起始行精确匹配时正常降级。
        let cfg = lower_named(source, "other", 8, 10);
        assert!(!cfg.has_opaque, "{:?}", labels(&cfg));
        assert_eq!(cfg.source_lines, (8, 10));
        // 不同类型上的同名方法只能按起始行区分。
        let methods = r#"
package handler

type A struct{}
type B struct{}

func (a *A) Serve() {
	a.run()
}

func (b *B) Serve() {
	b.run()
}
"#;
        let cfg = lower_named(methods, "Serve", 11, 13);
        assert!(
            find_call(&cfg, "b.run()").is_some(),
            "同名方法选错了目标:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "a.run()").is_none(),
            "把另一个同名方法的 CFG 返回了:{:?}",
            labels(&cfg)
        );
        // 起始行撞上异名函数:名字对不上就不能按行号回退(`rank 2`)。
        let aliased = r#"
package handler

func apply(fn func() int) int {
	return fn()
}
"#;
        let cfgs = lower_all(
            aliased,
            &[FnCfgTarget::new("handler.go::handler", "handler", 4, 6)],
        );
        assert!(
            cfgs[0].has_opaque
                && cfgs[0].nodes.iter().any(|node| {
                    node.kind == CfgNodeKind::OpaqueStep
                        && node.opaque_reason.as_deref() == Some("target_not_found")
                }),
            "起始行相同但名字不同,不能把 `apply` 当成 `handler`:{:?}",
            labels(&cfgs[0])
        );
        assert!(
            cfgs[0].nodes.iter().all(|node| node.label != "fn()"),
            "异名外层函数的 CFG 被返回了:{:?}",
            labels(&cfgs[0])
        );
        // 同结束行的内层函数字面量不能抢外层函数的目标。
        let same_end = r#"
package handler

func run() {
	handler := func() { work() } }
"#;
        let cfg = lower_named(same_end, "run", 4, 5);
        assert_eq!(
            cfg.source_lines,
            (4, 5),
            "目标行区间被内层闭包改写了:{:?}",
            labels(&cfg)
        );
        assert!(
            labels(&cfg).iter().any(|label| label == "func()"),
            "闭包仍应按不透明步保留:{:?}",
            labels(&cfg)
        );
        assert!(
            labels(&cfg).iter().all(|label| !label.contains("work")),
            "内层闭包被当成目标展开了:{:?}",
            labels(&cfg)
        );
    }

    // ---- R2-M3:defer 闭包与续体 idiom -------------------------------------

    #[test]
    fn closure_return_never_truncates_outer_defers() {
        let source = r#"
package handler

func run(mu *Mutex, tx *Tx) (int, error) {
	defer mu.Unlock()
	defer func() {
		tx.Rollback()
		return
	}()
	defer audit()
	return 200, nil
}
"#;
        let cfg = lower_named(source, "run", 4, 11);
        let early: Vec<&CfgNode> = cfg
            .nodes
            .iter()
            .filter(|node| node.kind == CfgNodeKind::EarlyExit)
            .collect();
        assert_eq!(
            early.len(),
            1,
            "闭包里的 `return` 被当成了外层早退:{:?}",
            labels(&cfg)
        );
        assert_eq!(early[0].label, "return 200, nil");
        // 三条 `defer` 按 LIFO 挂在唯一的外层 `return` 前:audit → 闭包体 → Unlock。
        let chain = sequential_chain(&cfg, &early[0].id);
        assert!(chain.len() >= 3, "LIFO 清理链断了:{chain:?}");
        assert!(chain[0].contains("mu.Unlock()"), "LIFO 顺序不对:{chain:?}");
        assert!(
            chain[1].contains("tx.Rollback()"),
            "闭包体的清理丢了:{chain:?}"
        );
        assert!(chain[2].contains("audit()"), "LIFO 顺序不对:{chain:?}");
    }

    #[test]
    fn closure_return_inside_a_branch_keeps_the_outer_flow() {
        let source = r#"
package handler

func run(mu *Mutex, tx *Tx) (int, error) {
	defer mu.Unlock()
	defer func() {
		if r := recover(); r != nil {
			tx.Rollback()
			return
		}
		flush()
	}()
	return 200, nil
}
"#;
        let cfg = lower_named(source, "run", 4, 12);
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.kind == CfgNodeKind::EarlyExit)
                .count(),
            1,
            "闭包分支里的 `return` 不该落成外层早退:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.nodes.iter().any(|node| {
                node.kind == CfgNodeKind::EffectPrim
                    && node
                        .effects
                        .iter()
                        .any(|effect| effect.kind == EffectKind::TxRollback)
            }),
            "闭包体里的回滚丢了:{:?}",
            labels(&cfg)
        );
        let tail = cfg
            .nodes
            .iter()
            .rev()
            .find(|node| node.kind == CfgNodeKind::EarlyExit)
            .expect("缺少外层 return");
        // 闭包体的条件、后续调用与回滚都还在(闭包体内的分支不落外层终态)。
        assert!(
            find_call(&cfg, "recover()").is_some(),
            "闭包体的条件调用丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "flush()").is_some(),
            "闭包体的后续调用丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::BranchHead && node.label == "r != nil"),
            "闭包体内的分叉丢了:{:?}",
            labels(&cfg)
        );
        // 闭包体 → 外层 LIFO 清理 → 外层 `return`。
        let chain = sequential_chain(&cfg, &tail.id);
        assert!(
            chain[0].contains("mu.Unlock()"),
            "外层 LIFO 清理丢了:{chain:?}"
        );
        assert_eq!(
            chain.get(1).map(String::as_str),
            Some("flush()"),
            "{chain:?}"
        );
    }

    #[test]
    fn defer_inside_a_deferred_closure_attaches_to_the_closure() {
        let source = r#"
package handler

func run(tx *Tx) (int, error) {
	defer func() {
		defer tx.Close()
		tx.Rollback()
	}()
	return 200, nil
}
"#;
        let cfg = lower_named(source, "run", 4, 9);
        let tail = cfg
            .nodes
            .iter()
            .rev()
            .find(|node| node.kind == CfgNodeKind::EarlyExit)
            .expect("缺少外层 return");
        let chain = sequential_chain(&cfg, &tail.id);
        // 闭包自己的 `defer` 也按 LIFO 挂在闭包出口上(内层先执行)。
        assert!(chain[0] == "tx.Close()", "闭包内的 defer 丢了:{chain:?}");
        assert!(
            chain[1].contains("tx.Rollback()"),
            "闭包体顺序不对:{chain:?}"
        );
        assert!(
            chain.iter().all(|label| !label.contains("defer ")),
            "defer 语句本身不该产节点:{chain:?}"
        );
    }

    #[test]
    fn middleware_idioms_are_continuations_but_iterators_are_not() {
        let handler = r#"
package handler

func Trace(next http.Handler, w http.ResponseWriter, r *http.Request) {
	start := now()
	next.ServeHTTP(w, r)
	audit(w, start)
}
"#;
        let cfg = lower_named(handler, "Trace", 4, 9);
        assert_eq!(
            cfg.continuation_ids.len(),
            1,
            "`next.ServeHTTP` 是 net/http 中间件链的续体:{:?}",
            labels(&cfg)
        );
        let split = split_onion_cfg(&cfg);
        assert!(split.has_post_phase, "续体之后应有后置阶段");
        assert!(
            split
                .post
                .nodes
                .iter()
                .any(|node| node.label.starts_with("audit(")),
            "续体之后的审计节点丢了:{:?}",
            split
                .post
                .nodes
                .iter()
                .map(|node| node.label.clone())
                .collect::<Vec<_>>()
        );

        // 迭代器的 `.Next()` 不是洋葱(`rows.Next()`/`scanner.Next()`)。
        let iterator = r#"
package handler

func drain(rows *sql.Rows, scanner *bufio.Scanner) {
	for rows.Next() {
		use(scanner.Next())
	}
}
"#;
        let cfg = lower_named(iterator, "drain", 4, 8);
        assert!(
            cfg.continuation_ids.is_empty(),
            "迭代器的 `Next()` 被当成了续体:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "rows.Next()").is_some(),
            "`rows.Next()` 应保留为普通调用点:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "scanner.Next()").is_some(),
            "`scanner.Next()` 应保留为普通调用点:{:?}",
            labels(&cfg)
        );

        // 惯例变量名 + 非中间件类型:类型证据优先,不算续体。
        let cursor = r#"
package handler

func walk(c *collection) {
	c.Next()
}
"#;
        let cfg = lower_named(cursor, "walk", 4, 6);
        assert!(
            cfg.continuation_ids.is_empty(),
            "`*collection` 上的 `c.Next()` 不是续体:{:?}",
            labels(&cfg)
        );
        assert!(find_call(&cfg, "c.Next()").is_some(), "{:?}", labels(&cfg));
        let not_handler = r#"
package handler

func feed(next *iterator) {
	next.ServeHTTP()
}
"#;
        let cfg = lower_named(not_handler, "feed", 4, 6);
        assert!(
            cfg.continuation_ids.is_empty(),
            "`*iterator` 上的 `ServeHTTP()` 不是续体:{:?}",
            labels(&cfg)
        );
    }

    // ---- R2-M5:单个穷尽分支 ------------------------------------------------

    #[test]
    fn single_exhaustive_branch_is_not_a_fabricated_fork() {
        let source = r#"
package handler

func run(kind int) int {
	switch kind {
	default:
		fallback()
	}
	return 200
}
"#;
        let cfg = lower_named(source, "run", 4, 9);
        assert!(
            !cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::BranchHead),
            "只有 `default` 一路的 switch 必然命中,不该有分支头:{:?}",
            labels(&cfg)
        );
        assert!(
            !cfg.edges
                .iter()
                .any(|edge| edge.kind == CfgEdgeKind::BranchFalse),
            "不该捏造 `BranchFalse -> NormalExit`:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "fallback()").is_some(),
            "default 分支体丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::EarlyExit && node.label == "return 200"),
            "switch 之后的 `return` 丢了:{:?}",
            labels(&cfg)
        );

        // `select` 同口径。
        let select = r#"
package handler

func run(ch chan int) int {
	select {
	default:
		poll(ch)
	}
	return 1
}
"#;
        let cfg = lower_named(select, "run", 4, 9);
        assert!(
            !cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::BranchHead),
            "只有 `default` 一路的 select 必然命中:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "poll(ch)").is_some(),
            "default 分支体丢了:{:?}",
            labels(&cfg)
        );

        // 非穷尽:隐式后续仍要保留。
        let open = r#"
package handler

func run(kind int) int {
	switch kind {
	case 1:
		use(kind)
	}
	save()
	return 200
}
"#;
        let cfg = lower_named(open, "run", 4, 9);
        assert!(
            cfg.edges
                .iter()
                .any(|edge| edge.kind == CfgEdgeKind::BranchFalse),
            "非穷尽 switch 的隐式后续丢了:{:?}",
            labels(&cfg)
        );
        assert!(
            find_call(&cfg, "save()").is_some(),
            "switch 之后的语句丢了:{:?}",
            labels(&cfg)
        );
    }
}
