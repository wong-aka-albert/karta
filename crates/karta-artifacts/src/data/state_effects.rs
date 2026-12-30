//! 五类状态变更与事务原语的独立静态扫描(Phase 3 Step 3,单一入口)。
//!
//! 本文件包含:
//! - [`extract`] —唯一入口:一段源码 + 既有 AST 分片 → [`FlowFileFacts`](副作用与抛出事实);
//! - [`code_view`] —把注释与字符串**内容**换成空格的代码视图(引号、换行、字节长度都不变),
//!   后续所有形态判断只在"看得见的代码"上做,测试夹具/日志文案不会变成副作用;
//! - [`CondMap`] —保守的条件上下文:花括号块(Rust/Go/Java/TS/JS)与缩进块(Python)
//!   的"是否位于条件分支内"逐行标记;
//! - [`Window`] —按语句合并的多行窗口(跨行调用、`.execute(…)` 方法链),代码视图与原文
//!   逐字节对齐,因此窗口内既能在代码上找调用点,又能在原文里读字面量;
//! - [`FnIndex`]/[`FnSpan`] —从 `existing.nodes` 的函数/方法起止行与签名还原归属,
//!   含参数名(用于 `mutated_param` 与"写参数"判定);
//! - 扫描器:`scan_transactions`(SQL/ORM 事务原语)、`scan_spring_transactional`
//!   (`@Transactional` 七种传播)、`scan_cache_calls`([`super::cache`] 矩阵)、
//!   `scan_events`(发布/Outbox)、`scan_external`(RFC 9110 读写与幂等 + gRPC 只读前缀)、
//!   `scan_sql_literals`(嵌入式 SQL 的 `BEGIN`/`COMMIT`/`SELECT`/`INSERT`/`UPDATE`/`DELETE`)、
//!   `scan_state_line`(`StateMut` 逃逸判定)、`scan_throw_line`(`MayThrow`);
//! - [`finish`] —按函数归并、事务栈回填 `tx_escaped`/`transactional_outbox`,
//!   再走 [`FlowFileFacts::normalize`] 得到确定排序。
//!
//! 字段口径(主线接入时按此消费):
//! - `RawEffect.fn_id` 一律来自 `existing.nodes` 里**最内层**包含该行的函数/方法节点;
//!   行号落在任何函数之外(如 Python/JS 顶层脚本)时**不产出**事实——跨过程摘要只按
//!   函数建模,顶层代码没有可挂载的入口;
//! - `resource`:数据库表名经 [`karta_index::canonical_table_name`] 归一;缓存记键族字面量;
//!   事件记 `event:<broker>:<topic>` 规范通道 ID;外部 HTTP 记字面量 URL(模板段归一为
//!   `{param}`);gRPC 记方法名;`StateMut` 记字段路径;事务记空串(SAVEPOINT/
//!   ROLLBACK TO 记保存点名);
//! - `conditional`:位于条件分支(含 `if`/`else`/循环/`match`/`switch`/`catch`/`except`
//!   等块内)时为 `true`,跨过程摘要据此把 `Must` 降级成 `May`;
//! - `tx_escaped`:Rust 函数内已开启显式事务、但写操作走的是 `&pool` 而非事务变量时置位;
//!   执行器线索只取**同一条语句/方法链**的行,不会把下一句 `tx.commit()` 算进来;
//! - `transactional_outbox`:同一**事务作用域**内先写 Outbox 表(`event_publication`/
//!   `*outbox*`)、再发布的 `EventEmit` 才置位;事务外的发布不是 Outbox;
//! - `auto_commit_on_return`:闭包/上下文管理器事务(`conn.transaction(|tx| …)`、
//!   `with transaction.atomic():`、`prisma.$transaction(async …)`)与 Spring 声明式
//!   事务在正常返回时由库/代理提交,ICFG 不能按"作用域结束即回滚"处理;
//! - `idempotent`:按 RFC 9110 §9.2,读方法与 `PUT`/`DELETE` 为 `true`,`POST`/`PATCH` 为 `false`;
//! - `propagation`:`Spring @Transactional` 的七种传播;其它事务原语为 `None`;
//! - `scope`/`mutated_param`:`self`/`this` 记 0,普通参数从 1 起(与 `RawEffect` 文档一致);
//! - `transaction_id`:统一填所属函数 ID,供 ICFG 在同一函数内把
//!   begin/commit/rollback/savepoint 配成一个事务作用域。
//!
//! 纪律:只在可核实处产出事实。动态 SQL、动态 URL、动态主题、跨文件事务变量一律不猜;
//! 函数内新分配局部对象(`let mut buf = …; buf.push(…)`)不产生 `StateMut`;
//! 生产代码不使用 `unwrap`/`expect`。
//!
//! 已知边界(宁漏不猜,留给后续 Step 补):
//! - `@Transactional` 的 `rollbackFor`/`noRollbackFor` 已产出到 `TxBegin`,传播行为里
//!   的挂起/违例语义仍由 ICFG 结算;
//! - 不含 SQL 字面量的 ORM 构造器写(`diesel::insert_into`、`prisma.user.create`、
//!   TypeORM `repository.save`)不产出 `DbWrite`:看不到表名就不猜;
//! - 值形参(Rust `mut x: T`、Go 非指针/非 map/slice)的写不算逃逸;Rust 共享引用形参
//!   只有类型自带内部可变性(`&AtomicU64`/`&Mutex<T>`/`&RefCell<T>`/`Arc<Mutex<T>>`)
//!   且调用内部可变性方法(`borrow_mut`/`lock`/`store`/`fetch_add`…)时才记
//!   `StateMut(Param)`——`&str::replace` 这类返回新值的方法不算;
//! - 形参的纯重赋值(`id = id.trim()`、`count += 1`)只改本函数绑定,不产出 `StateMut`;
//! - 通用命令式 API(`.execute("GET")`)没有 Redis 接收者、命令文本又不专用时一律
//!   不猜:宁可漏掉 `r.Do(ctx, "GET", …)`,也不把任意运行时的 `execute` 当缓存;
//! - 调用括号中断接收链(`sqlx::query(…).fetch(&pool)`)看起来和裸 `fetch(url)` 一样,
//!   `fetch` 只在出现 URL 字面量/HTTP 客户端/`method:` 选项或 JS/TS 全局调用时才算外部
//!   HTTP。

use std::collections::{BTreeMap, BTreeSet};

use karta_index::{
    FileFragment, SourceFile, canonical_event_topic, canonical_table_name, event_channel_id,
};
use karta_model::{
    CallModalityFact, EffectKind, FlowFileFacts, Language, MayThrowFact, NodeKind, RawEffect,
    Relation, StateScope, TxPropagation,
};

use super::cache::{self};
use crate::support::mask;
use crate::support::text;

/// 单次扫描最多合并多少物理行成一条语句窗口(与 `text::logical_lines` 同量级)。
const MAX_WINDOW_LINES: usize = 40;

/// 函数归属回看窗口:嵌套函数很少,回看 64 个足够且把单行查找压成常数级。
const MAX_FN_LOOKBACK: usize = 64;

/// 事务执行器线索的截断长度(窗口代码文本)。
const MAX_EXECUTOR_CHARS: usize = 400;

/// Spring 注解到目标方法之间允许跨越的行数。
const MAX_ANNOTATION_GAP: u32 = 20;

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

/// 扫描一个源码文件的五类状态变更与抛出事实。
///
/// `existing` 只用于读取 AST 已产出的函数/方法节点(起止行 + 签名),不会被修改;
/// 返回值已按 [`FlowFileFacts::normalize`] 排序去重,可直接并入分片。
pub(crate) fn extract(file: &SourceFile<'_>, existing: &FileFragment) -> FlowFileFacts {
    if !matches!(
        file.language,
        Language::Rust
            | Language::Go
            | Language::Java
            | Language::Python
            | Language::TypeScript
            | Language::JavaScript
    ) {
        return FlowFileFacts::default();
    }
    // 第一层遮蔽:多行字符串/块注释内容 → 空格(行号与字节完全保留)。
    let masked = mask::mask(file.language, file.source);
    // 第二层:注释与**所有**字符串内容 → 空格,只留代码形态。
    let view = code_view(file.language, masked.as_ref());
    let code_lines: Vec<&str> = text::lines(&view).map(|(_, line)| line).collect();
    let masked_lines: Vec<&str> = text::lines(masked.as_ref()).map(|(_, line)| line).collect();
    let index = FnIndex::build(file.language, &existing.nodes);
    let cond = CondMap::build(file.language, &view);
    let statics = collect_statics(file.language, &code_lines, &index);
    let thread_locals = collect_thread_locals(file.language, &code_lines);
    let lower_view = view.to_ascii_lowercase();
    let mut sink = Sink {
        language: file.language,
        index,
        cond,
        statics,
        thread_locals,
        gin_like: lower_view.contains("gin.") || lower_view.contains("echo."),
        flask_like: lower_view.contains("flask"),
        grpc_like: lower_view.contains("grpc")
            || lower_view.contains("tonic")
            || lower_view.contains("blockingstub")
            || lower_view.contains("newstub"),
        tx_vars: BTreeMap::new(),
        facts: Vec::new(),
        throws: Vec::new(),
    };

    // 1) 语句窗口:事务/ORM、缓存、事件、外部 HTTP 与 gRPC。
    for window in windows(&view, masked.as_ref()) {
        sink.scan_window(&window);
        sink.scan_state_methods(&window);
    }
    // 2) 嵌入式 SQL 字面量:保留字符串内容与多行 SQL(只遮注释)。
    let literal_source = mask::mask_comments(file.language, file.source);
    sink.scan_sql_literals(literal_source.as_ref());
    // 3) 逐行:局部 StateMut 与 MayThrow。
    for (line_no, code_line) in text::lines(&view) {
        let source_line = masked_lines
            .get(line_no.saturating_sub(1) as usize)
            .copied()
            .unwrap_or("");
        sink.scan_state_line(line_no, code_line, source_line);
        sink.scan_throw_line(line_no, code_line);
    }
    // 4) Spring 声明式事务注解(Java)。
    if file.language == Language::Java {
        sink.scan_spring_transactional(&code_lines, &masked_lines);
    }
    let mut output = finish(
        std::mem::take(&mut sink.facts),
        std::mem::take(&mut sink.throws),
        file.path,
        file.language,
    );
    output.call_modalities = collect_call_modalities(&sink.cond, existing);
    output.normalize();
    output
}

/// 条件分支中的调用点也必须跨过程保留模态。
/// 同文件边携带完整目标 ID；跨文件方法在链接前只有短名，摘要构建时按两种键依次匹配。
fn collect_call_modalities(cond: &CondMap, existing: &FileFragment) -> Vec<CallModalityFact> {
    let mut output = BTreeSet::new();
    for edge in existing
        .edges
        .iter()
        .filter(|edge| edge.relation == Relation::Calls && cond.at(edge.line))
    {
        output.insert(CallModalityFact {
            caller: edge.src.clone(),
            callee: edge.dst.clone(),
            line: edge.line,
            conditional: true,
            dynamic: false,
        });
    }
    for reference in existing
        .unresolved
        .iter()
        .filter(|reference| reference.relation == Relation::Calls && cond.at(reference.line))
    {
        output.insert(CallModalityFact {
            caller: reference.src.clone(),
            callee: reference.name.clone(),
            line: reference.line,
            conditional: true,
            dynamic: false,
        });
    }
    output.into_iter().collect()
}

// ---------------------------------------------------------------------------
// 代码视图
// ---------------------------------------------------------------------------

/// 生成"只有代码"的等长视图:注释与字符串内容替换成空格,引号/换行/字节偏移不变。
///
/// 为什么要等长:窗口里的调用点用代码视图定位,字面量却要用原文读取;两者偏移一致才
/// 能在不重复扫描的前提下拿到 `"SELECT …"`、`"/api/orders"`、`"orders.created"`。
fn code_view(language: Language, source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            // Python 的 `//` 是整除运算符:`if (n // 2) > 0:` 不能当注释抹掉,
            // 否则括号配平与 CondMap 都会错。Python 只认 `#`。
            b'/' if language != Language::Python && bytes.get(index + 1) == Some(&b'/') => {
                let end = source
                    .get(index..)
                    .and_then(|rest| rest.find('\n'))
                    .map_or(bytes.len(), |offset| index + offset);
                blank_range(&mut out, index, end);
                index = end;
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                let end = source
                    .get(index + 2..)
                    .and_then(|rest| rest.find("*/"))
                    .map_or(bytes.len(), |offset| index + 2 + offset + 2);
                blank_range(&mut out, index, end);
                index = end;
            }
            b'#' if language == Language::Python => {
                let end = source
                    .get(index..)
                    .and_then(|rest| rest.find('\n'))
                    .map_or(bytes.len(), |offset| index + offset);
                blank_range(&mut out, index, end);
                index = end;
            }
            b'r' if language == Language::Rust => {
                if let Some((content_start, content_end, next)) =
                    mask::rust_raw_string(bytes, index)
                {
                    blank_range(&mut out, content_start, content_end);
                    index = next;
                } else {
                    index += 1;
                }
            }
            quote @ (b'"' | b'\'' | b'`') => {
                if language == Language::Rust && quote == b'\'' {
                    match rust_char_literal(bytes, index) {
                        Some(end) => {
                            blank_range(&mut out, index + 1, end.saturating_sub(1));
                            index = end;
                        }
                        None => index += 1,
                    }
                    continue;
                }
                if matches!(language, Language::Python | Language::Java)
                    && bytes.get(index..index.saturating_add(3))
                        == Some([quote, quote, quote].as_slice())
                {
                    let terminator = [quote, quote, quote];
                    let end =
                        find_bytes(bytes, index + 3, &terminator).map_or(bytes.len(), |at| at + 3);
                    blank_range(&mut out, index + 3, end.saturating_sub(3));
                    index = end;
                    continue;
                }
                let end = if language == Language::Go && quote == b'`' {
                    find_bytes(bytes, index + 1, b"`").map_or(bytes.len(), |at| at + 1)
                } else {
                    skip_quoted(bytes, index, quote)
                };
                blank_range(&mut out, index + 1, end.saturating_sub(1));
                index = end;
            }
            _ => index += 1,
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| source.to_string())
}

/// Rust 字符字面量 `'a'`/`'\n'`:返回闭引号之后的下标;生命周期返回 `None`。
fn rust_char_literal(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'\'') {
        return None;
    }
    let mut index = start + 1;
    if bytes.get(index) == Some(&b'\\') {
        index += 1;
        while bytes
            .get(index)
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        {
            index += 1;
        }
        return (bytes.get(index) == Some(&b'\'')).then_some(index + 1);
    }
    // `'a'`/`'{'` 三字节;`'a` 这类生命周期不算。
    let first = *bytes.get(index)?;
    if first == b'\n' {
        return None;
    }
    index += 1;
    (bytes.get(index) == Some(&b'\'')).then_some(index + 1)
}

/// 引号字符串的结束下标(闭引号之后);未闭合按文本末尾算。
fn skip_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut index = start + 1;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index += 2;
            continue;
        }
        if bytes[index] == quote {
            return index + 1;
        }
        index += 1;
    }
    bytes.len()
}

/// 在字节流里找一段标记。
fn find_bytes(haystack: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() {
        return None;
    }
    let mut index = from;
    while index + needle.len() <= haystack.len() {
        if haystack.get(index..index + needle.len()) == Some(needle) {
            return Some(index);
        }
        index += 1;
    }
    None
}

/// 把 `[start, end)` 里除换行外的字节替换成空格。
fn blank_range(output: &mut [u8], start: usize, end: usize) {
    let start = start.min(output.len());
    let end = end.min(output.len());
    if start >= end {
        return;
    }
    for byte in &mut output[start..end] {
        if !matches!(*byte, b'\n' | b'\r') {
            *byte = b' ';
        }
    }
}

// ---------------------------------------------------------------------------
// 条件上下文
// ---------------------------------------------------------------------------

/// 逐行"是否位于条件分支内"的保守标记。
struct CondMap {
    flags: Vec<bool>,
}

impl CondMap {
    fn build(language: Language, view: &str) -> Self {
        match language {
            Language::Python => Self::build_python(view),
            _ => Self::build_braces(language, view),
        }
    }

    /// 该行是否位于条件上下文(1 基行号)。
    fn at(&self, line: u32) -> bool {
        self.flags
            .get(line.saturating_sub(1) as usize)
            .copied()
            .unwrap_or(false)
    }

    /// 花括号语言:跟踪 `{`/`}` 块的"是否由条件关键字开启"。
    ///
    /// 关键字只有出现在**语句/块头起点**才算分支:`impl Display for MyType {` 里的
    /// `for`、`let select = …` / `re.match(x)` 这类普通标识符都不是分支头。否则
    /// trait 实现体里的所有写入都会被误降级成 `May`。
    fn build_braces(language: Language, view: &str) -> Self {
        let line_count = view.bytes().filter(|byte| *byte == b'\n').count() + 2;
        let mut flags = vec![false; line_count];
        let bytes = view.as_bytes();
        let mut stack: Vec<bool> = Vec::new();
        let mut conditional_depth = 0usize;
        let mut header_conditional = false;
        // 当前位置是否处在语句/块头起点(文件开头、`;`/`{`/`}`/`=`/`(`/`:` 之后)。
        let mut header_start = true;
        let mut line = 1usize;
        let mut index = 0usize;
        while index < bytes.len() {
            let byte = bytes[index];
            match byte {
                b'\n' => {
                    let carry = header_conditional;
                    line += 1;
                    if let Some(slot) = flags.get_mut(line - 1) {
                        *slot = conditional_depth > 0 || carry;
                    }
                    index += 1;
                }
                b'{' => {
                    if header_conditional {
                        conditional_depth += 1;
                        if let Some(slot) = flags.get_mut(line - 1) {
                            *slot = true;
                        }
                    }
                    stack.push(header_conditional);
                    header_conditional = false;
                    header_start = true;
                    index += 1;
                }
                b'}' => {
                    if stack.pop() == Some(true) {
                        conditional_depth = conditional_depth.saturating_sub(1);
                    }
                    header_conditional = false;
                    header_start = true;
                    index += 1;
                }
                b';' => {
                    header_conditional = false;
                    header_start = true;
                    index += 1;
                }
                b'=' | b'(' | b':' => {
                    // `let x = match y {`、`foo(if c {`、`case 1:` 之后都是"头起点"。
                    header_start = true;
                    index += 1;
                }
                byte if byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'$') => {
                    let (ident, end) = text::read_ident(view, index).unwrap_or(("", index + 1));
                    let after = skip_spaces(view, end);
                    let labelled = bytes.get(after) == Some(&b':');
                    if header_start
                        && !labelled
                        && is_conditional_keyword(language, ident)
                        && opens_branch(language, view, end, ident)
                    {
                        header_conditional = true;
                        header_start = true;
                        if let Some(slot) = flags.get_mut(line - 1) {
                            *slot = true;
                        }
                    } else {
                        header_start = continues_header(ident);
                    }
                    index = end;
                }
                _ => index += 1,
            }
        }
        Self { flags }
    }

    /// Python:按缩进栈标记;`if`/`elif`/`else`/`for`/`while`/`except`/`match`/`case` 之后
    /// 的块算条件块,`def`/`class`/`with`/`try`/`finally` 不算。
    fn build_python(view: &str) -> Self {
        let lines: Vec<&str> = view.split('\n').collect();
        let mut flags = vec![false; lines.len() + 1];
        let mut stack: Vec<(usize, bool)> = Vec::new();
        for (offset, raw) in lines.iter().enumerate() {
            let line_no = offset + 1;
            let trimmed = raw.trim_start();
            let indent = raw.len().saturating_sub(trimmed.len());
            if trimmed.is_empty() {
                let inside = stack.iter().any(|(_, conditional)| *conditional);
                if let Some(slot) = flags.get_mut(line_no - 1) {
                    *slot = inside;
                }
                continue;
            }
            while let Some((level, _)) = stack.last() {
                if *level >= indent {
                    stack.pop();
                } else {
                    break;
                }
            }
            let inside = stack.iter().any(|(_, conditional)| *conditional);
            match python_block(trimmed) {
                Some(conditional) => {
                    stack.push((indent, conditional));
                    if let Some(slot) = flags.get_mut(line_no - 1) {
                        *slot = inside || conditional;
                    }
                }
                None => {
                    if let Some(slot) = flags.get_mut(line_no - 1) {
                        *slot = inside;
                    }
                }
            }
        }
        Self { flags }
    }
}

/// Python 的块起始行:`Some(true)` = 条件块,`Some(false)` = 必进块。
fn python_block(trimmed: &str) -> Option<bool> {
    let head = trimmed.trim_end();
    if !head.ends_with(':') {
        return None;
    }
    let keyword = head
        .split(|c: char| c.is_whitespace() || c == '(' || c == ':')
        .find(|part| !part.is_empty())?;
    Some(match keyword {
        "if" | "elif" | "else" | "for" | "while" | "except" | "match" | "case" => true,
        "def" | "class" | "with" | "try" | "finally" | "async" => false,
        _ => return None,
    })
}

/// 会开启条件块的关键字(**按语言**)。
///
/// 关键字表必须带语言:同一个词在不同语言里身份完全不同。
/// - `select` 是 Go 的 `select { case … }`,而在 Rust/TS/JS/Java 里谁都可以叫 `select`;
/// - `match` 是 Rust 的分支表达式,TS/JS 里 `let match = re.exec(line)` 是合法变量名;
/// - `switch` 只在 C 系语言里是关键字;`catch` 不在 Rust/Go/Python 里;
/// - `unless` 是 Ruby 的,本仓支持的语言里都没有。
///
/// 误把变量名当分支头会把它之后的整个块(无分号的 JS/TS 甚至是后面每一行)
/// 都标成 `conditional`,把 `Must` 副作用整体降级成 `May`。
fn is_conditional_keyword(language: Language, ident: &str) -> bool {
    match ident {
        "if" | "else" | "for" | "while" => true,
        "match" => language == Language::Rust,
        "select" => language == Language::Go,
        "loop" => language == Language::Rust,
        "switch" => matches!(
            language,
            Language::Go
                | Language::Java
                | Language::Cpp
                | Language::TypeScript
                | Language::JavaScript
        ),
        "catch" => matches!(
            language,
            Language::Java | Language::Cpp | Language::TypeScript | Language::JavaScript
        ),
        "elif" | "except" => language == Language::Python,
        _ => false,
    }
}

/// 这些词之后仍然处在"语句/表达式起点",其后的分支关键字算数
/// (`return if …`、`let x = match …`、`else if …`)。
fn continues_header(ident: &str) -> bool {
    matches!(
        ident,
        "return"
            | "let"
            | "mut"
            | "else"
            | "do"
            | "try"
            | "finally"
            | "in"
            | "of"
            | "await"
            | "yield"
            | "move"
            | "async"
            | "unsafe"
            | "case"
            | "default"
            | "then"
            | "throw"
            | "new"
    )
}

/// 关键字真的开启了分支块吗?
///
/// 两类歧义要按结构排除:
/// - Rust 的 `for` 也是 trait 实现语法的一部分(`impl Display for MyType {`),
///   只有在头部出现 `in` 时才是循环(Go `for range` 也没有 `in`);
/// - `match`/`select`/`switch`/`catch` 在别的语言里可以当标识符
///   (`let select = …`、`let match = re.exec(line)`):头部必须真的走到 `{`,
///   先遇到 `;`/换行/未包在括号里的 `=` 就说明是赋值目标而不是分支。
fn opens_branch(language: Language, view: &str, from: usize, ident: &str) -> bool {
    if language == Language::Rust && ident == "for" {
        return rust_for_has_in(view, from);
    }
    match ident {
        "match" | "select" | "switch" | "catch" => opens_brace_header(view, from),
        _ => true,
    }
}

/// Rust `for` 头部是否出现 `in`(`for x in xs {` 是循环,`impl a for B {` 不是)。
fn rust_for_has_in(view: &str, from: usize) -> bool {
    let bytes = view.as_bytes();
    let mut index = from;
    while index < bytes.len() {
        match bytes[index] {
            b'{' | b'}' | b';' | b'\n' => return false,
            byte if byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'$') => {
                let (word, end) = text::read_ident(view, index).unwrap_or(("", index + 1));
                if word == "in" {
                    return true;
                }
                index = end;
            }
            _ => index += 1,
        }
    }
    false
}

/// 分支关键字之后、同一行内是否先遇到 `{`(而不是赋值 `=`)。
///
/// 只看一层语句:遇到 `;` 或换行就放弃(头跨行的写法极少,宁可少标条件)。
/// 括号里的 `=` 不算(`switch (x = y) {`),`==`/`=>` 也不算赋值。
fn opens_brace_header(view: &str, from: usize) -> bool {
    let bytes = view.as_bytes();
    let mut index = from;
    let mut depth = 0i32;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b'\n' | b';' => return false,
            b'{' if depth == 0 => return true,
            b'(' | b'[' => {
                depth += 1;
                index += 1;
            }
            b')' | b']' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
                index += 1;
            }
            b'=' if depth == 0 => {
                let previous = index.checked_sub(1).and_then(|at| bytes.get(at)).copied();
                let next = bytes.get(index + 1).copied();
                if next == Some(b'=') || next == Some(b'>') || previous == Some(b'=') {
                    index += 1;
                    continue;
                }
                return false;
            }
            _ => index = advance(view, index),
        }
    }
    false
}

// ---------------------------------------------------------------------------
// 语句窗口
// ---------------------------------------------------------------------------

/// 按语句合并的多行窗口:代码侧做形态判断,原文侧读字面量/实参(偏移逐字节对齐)。
struct Window {
    base: u32,
    code: String,
    source: String,
}

impl Window {
    fn line_at(&self, offset: usize) -> u32 {
        text::line_of_offset(&self.code, self.base, offset)
    }

    /// 窗口内的字面量实参(必须整段就是一个字符串/模板字面量)。
    fn literal(&self, span: (usize, usize)) -> Option<String> {
        text::literal_arg(&self.source, span)
    }

    /// 窗口内的实参原文(用于 `Method::POST`、`Propagation.REQUIRES_NEW` 这类代码/字面量混排)。
    fn raw(&self, span: (usize, usize)) -> &str {
        self.source.get(span.0..span.1).unwrap_or("")
    }

    /// 截断后的执行器线索(整条语句的代码文本)。
    fn executor(&self) -> String {
        let mut text: String = self.code.chars().take(MAX_EXECUTOR_CHARS).collect();
        text.push(';');
        text
    }
}

/// 把整份源码切成"语句窗口":括号未闭合、行尾运算符、下一行以 `.` 等续行符开头时合并。
fn windows(view: &str, source: &str) -> Vec<Window> {
    let code_lines: Vec<&str> = view.split('\n').map(strip_cr).collect();
    let source_lines: Vec<&str> = source.split('\n').map(strip_cr).collect();
    let mut windows = Vec::new();
    let mut index = 0usize;
    while index < code_lines.len() {
        let base = index;
        let mut code = String::from(code_lines.get(index).copied().unwrap_or(""));
        let mut raw = String::from(source_lines.get(index).copied().unwrap_or(""));
        let mut lines = 1usize;
        while lines < MAX_WINDOW_LINES {
            let Some(next) = code_lines.get(index + 1).copied() else {
                break;
            };
            if !needs_continuation(&code, next) {
                break;
            }
            code.push('\n');
            code.push_str(next);
            raw.push('\n');
            raw.push_str(source_lines.get(index + 1).copied().unwrap_or(""));
            lines += 1;
            index += 1;
        }
        windows.push(Window {
            base: u32::try_from(base.saturating_add(1)).unwrap_or(u32::MAX),
            code,
            source: raw,
        });
        index += 1;
    }
    windows
}

fn strip_cr(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

/// 当前窗口是否需要吞下下一行。
fn needs_continuation(code: &str, next: &str) -> bool {
    if paren_balance(code) > 0 {
        return true;
    }
    let trimmed = code.trim_end();
    if trimmed.ends_with(['.', ',', '+', '-', '*', '/', '%', '=', '?', '\\', '&', '|']) {
        return true;
    }
    next.trim_start()
        .starts_with(['.', ')', ']', ',', '?', '&', '|', '+', '*', '/', '%'])
}

/// `(`/`[` 的净开合数(花括号是块,不能把整块并成一个窗口)。
fn paren_balance(code: &str) -> i32 {
    let mut balance = 0i32;
    for byte in code.bytes() {
        match byte {
            b'(' | b'[' => balance += 1,
            b')' | b']' => balance -= 1,
            _ => {}
        }
    }
    balance
}

// ---------------------------------------------------------------------------
// 函数归属
// ---------------------------------------------------------------------------

/// 一个形参:名字 + 是否 `&mut`(Rust)/`*T`(Go) + 是否带内部可变性。
#[derive(Debug, Clone)]
struct Param {
    name: String,
    mutable: bool,
    /// 值/共享引用形参,但类型自带内部可变性(`&AtomicU64`、`&Mutex<…>`、`Arc<Mutex<…>>`)。
    /// 这类形参经 `fetch_add`/`lock`/`borrow_mut` 写的是调用方可见的状态。
    interior: bool,
}

/// 一个函数/方法的作用域与形参。
#[derive(Debug, Clone)]
struct FnSpan {
    id: String,
    start: u32,
    end: u32,
    params: Vec<Param>,
    /// Go 接收者变量名与是否指针接收者。
    receiver: Option<Param>,
}

impl FnSpan {
    /// 形参按 `RawEffect` 约定编号:普通参数从 1 起。
    fn param_index(&self, name: &str) -> Option<u16> {
        self.params
            .iter()
            .position(|param| param.name == name)
            .and_then(|index| u16::try_from(index.saturating_add(1)).ok())
    }
}

/// 按起始行升序存放的函数表。
struct FnIndex {
    spans: Vec<FnSpan>,
}

impl FnIndex {
    fn build(language: Language, nodes: &[karta_model::Node]) -> Self {
        let mut spans: Vec<FnSpan> = nodes
            .iter()
            .filter(|node| matches!(node.kind, NodeKind::Function | NodeKind::Method))
            .filter(|node| node.line > 0)
            .map(|node| build_span(language, node))
            .collect();
        spans.sort_by(|left, right| {
            left.start
                .cmp(&right.start)
                .then_with(|| left.end.cmp(&right.end))
                .then_with(|| left.id.cmp(&right.id))
        });
        // 结束行缺失时退到"下一个函数起始行 - 1",至少让归属可用。
        for index in 0..spans.len() {
            if spans[index].end > spans[index].start {
                continue;
            }
            let next_start = spans
                .get(index + 1)
                .map(|span| span.start)
                .unwrap_or(u32::MAX);
            spans[index].end = next_start.saturating_sub(1).max(spans[index].start);
        }
        Self { spans }
    }

    /// 最内层包含该行的函数/方法。
    fn at(&self, line: u32) -> Option<&FnSpan> {
        let end = self.spans.partition_point(|span| span.start <= line);
        self.spans
            .get(..end)?
            .iter()
            .rev()
            .take(MAX_FN_LOOKBACK)
            .find(|span| span.end >= line)
    }

    /// 该行之后最近的函数/方法(注解下方的方法)。
    fn next_after(&self, line: u32) -> Option<&FnSpan> {
        let index = self.spans.partition_point(|span| span.start <= line);
        self.spans.get(index)
    }
}

/// 从一个 AST 节点还原函数作用域与形参。
fn build_span(language: Language, node: &karta_model::Node) -> FnSpan {
    let mut span = FnSpan {
        id: node.id.clone(),
        start: node.line,
        end: node.end_line.max(node.line),
        params: Vec::new(),
        receiver: None,
    };
    let Some(signature) = node.signature.as_deref() else {
        return span;
    };
    let (receiver, params) = parse_signature(language, &node.label, signature);
    if language == Language::Go {
        span.receiver = receiver;
        span.params = params;
    } else if params
        .first()
        .is_some_and(|param| param.name == "self" || param.name == "this")
    {
        span.params = params.into_iter().skip(1).collect();
    } else {
        span.params = params;
    }
    span
}

/// 解析签名:返回(Go 接收者, 形参列表)。
fn parse_signature(
    language: Language,
    label: &str,
    signature: &str,
) -> (Option<Param>, Vec<Param>) {
    let Some(open) = params_open(language, label, signature) else {
        return (None, Vec::new());
    };
    let params = text::split_args_in(language, signature, open)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|span| parse_param(language, signature.get(span.0..span.1)?))
        .collect();
    if language == Language::Go {
        return (go_receiver(signature), params);
    }
    (None, params)
}

/// 找到形参列表的 `(`:Go 跳过接收者组,其余语言跳过标签后的泛型实参。
fn params_open(language: Language, label: &str, signature: &str) -> Option<usize> {
    let bytes = signature.as_bytes();
    let mut search = 0usize;
    if language == Language::Go {
        let func_at = signature.find("func")?;
        let mut cursor = skip_spaces(signature, func_at + 4);
        if bytes.get(cursor) == Some(&b'(') {
            cursor = text::close_paren_in(language, signature, cursor)?.saturating_add(1);
        }
        return signature
            .get(cursor..)?
            .find('(')
            .map(|offset| cursor + offset);
    }
    if let Some(position) = find_word(signature, label) {
        search = position.saturating_add(label.len());
    }
    let mut cursor = skip_spaces(signature, search);
    if bytes.get(cursor) == Some(&b'<')
        && let Some(end) = skip_angle_group(signature, cursor)
    {
        cursor = skip_spaces(signature, end);
    }
    if bytes.get(cursor) == Some(&b'(') {
        return Some(cursor);
    }
    signature
        .get(cursor..)?
        .find('(')
        .map(|offset| cursor + offset)
}

/// 跳过一段 `<>` 泛型实参(内部的 `(…)` 整组跳过),返回 `>` 之后的下标。
fn skip_angle_group(signature: &str, open: usize) -> Option<usize> {
    let bytes = signature.as_bytes();
    if bytes.get(open) != Some(&b'<') {
        return None;
    }
    let mut depth = 0usize;
    let mut index = open;
    while index < bytes.len() {
        match bytes[index] {
            b'<' => {
                depth += 1;
                index += 1;
            }
            b'>' => {
                depth = depth.saturating_sub(1);
                index += 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            b'(' => {
                index = text::close_paren(signature, index)?.saturating_add(1);
            }
            _ => index += 1,
        }
    }
    None
}

/// Go 接收者:`func (s *Server)`。
fn go_receiver(signature: &str) -> Option<Param> {
    let bytes = signature.as_bytes();
    let func_at = signature.find("func")?;
    let open = skip_spaces(signature, func_at + 4);
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let close = text::close_paren(signature, open)?;
    let inner = signature.get(open + 1..close)?.trim();
    let name = inner.split_whitespace().next()?.trim_start_matches('*');
    if name.is_empty() || name.contains('*') || !text::is_ident(name) {
        return None;
    }
    Some(Param {
        name: name.to_string(),
        mutable: inner.contains('*'),
        interior: false,
    })
}

/// 解析单个形参文本。
fn parse_param(language: Language, raw: &str) -> Option<Param> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    match language {
        Language::Rust => {
            // 只有 `&mut`/`*mut` 形参的写才会逃逸;`mut x: T` 只是本函数内的可变副本。
            let mutable = is_mutable_reference(raw);
            let head = raw.split(':').next().unwrap_or(raw).trim();
            let name = head
                .trim_start_matches('&')
                .trim_start_matches("mut ")
                .trim()
                .trim_matches(|c| matches!(c, '*' | '&'))
                .trim();
            let declared = raw.split_once(':').map_or("", |(_, ty)| ty);
            Some(Param {
                name: simple_ident(name)?.to_string(),
                mutable,
                interior: !mutable && is_interior_mutability_param(raw, declared),
            })
        }
        Language::Go => {
            let first = raw.split_whitespace().next()?;
            let name = simple_ident(first.trim_start_matches('*'))?;
            // 指针、map、slice、interface、chan 形参的写都会落到调用方可见的对象上。
            let mutable = raw.contains('*')
                || raw.contains("map[")
                || raw.contains("[]")
                || raw.contains("interface{")
                || raw.contains("chan ");
            Some(Param {
                name: name.to_string(),
                mutable,
                interior: false,
            })
        }
        Language::Java => {
            let name = raw
                .split_whitespace()
                .next_back()?
                .trim_matches(|c| matches!(c, ',' | ';'));
            Some(Param {
                name: simple_ident(name)?.to_string(),
                mutable: false,
                interior: false,
            })
        }
        Language::Python => {
            let head = raw
                .split([':', '='])
                .next()
                .unwrap_or(raw)
                .trim()
                .trim_start_matches('*');
            Some(Param {
                name: simple_ident(head)?.to_string(),
                mutable: false,
                interior: false,
            })
        }
        _ => {
            let head = raw
                .split([':', '=', '?'])
                .next()
                .unwrap_or(raw)
                .trim()
                .trim_start_matches('*');
            Some(Param {
                name: simple_ident(head)?.to_string(),
                mutable: false,
                interior: false,
            })
        }
    }
}

/// Rust 形参是否"借用/共享且类型自带内部可变性":`&AtomicU64`、`&Mutex<…>`、
/// `&RefCell<…>`、`Arc<Mutex<…>>`。
///
/// 只看类型名不够:值形参 `mut buf: Vec<u8>` 与共享引用 `&str` 都不该因为
/// `.replace(…)`/`.set(…)` 变成状态变更。
fn is_interior_mutability_param(raw: &str, declared: &str) -> bool {
    let trimmed = raw.trim_start();
    let lower = declared.to_ascii_lowercase();
    let shared = trimmed.starts_with('&')
        || trimmed.contains(": &")
        || lower.contains("arc<")
        || lower.contains("rc<");
    if !shared {
        return false;
    }
    [
        "atomic",
        "mutex",
        "rwlock",
        "refcell",
        "unsafecell",
        "oncecell",
        "oncelock",
        "lazy",
        "semaphore",
        "cell<",
    ]
    .iter()
    .any(|hint| lower.contains(hint))
}

/// Rust 形参是不是可变引用(`&mut T` / `&'a mut T` / `*mut T`)。
fn is_mutable_reference(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while let Some(offset) = text.get(index..).and_then(|rest| rest.find('&')) {
        let at = index + offset;
        let mut cursor = skip_spaces(text, at + 1);
        if bytes.get(cursor) == Some(&b'\'') {
            while cursor < bytes.len() && !bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            cursor = skip_spaces(text, cursor);
        }
        if text
            .get(cursor..)
            .is_some_and(|rest| rest.starts_with("mut"))
        {
            let after = cursor + 3;
            if bytes
                .get(after)
                .is_none_or(|byte| byte.is_ascii_whitespace() || matches!(byte, b'(' | b'[' | b'<'))
            {
                return true;
            }
        }
        index = at + 1;
    }
    text.contains("*mut ")
}

/// 纯标识符才接受(带 `[]`/`()`/空白的类型片段直接放弃)。
fn simple_ident(text: &str) -> Option<&str> {
    text::is_ident(text).then_some(text)
}

fn skip_spaces(text: &str, mut index: usize) -> usize {
    let bytes = text.as_bytes();
    while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
        index += 1;
    }
    index
}

fn skip_spaces_backward(text: &str, mut index: usize) -> usize {
    let bytes = text.as_bytes();
    while index > 0 && bytes.get(index - 1).is_some_and(u8::is_ascii_whitespace) {
        index -= 1;
    }
    index
}

/// 前进一个字符(按 UTF-8 边界;下标非法时退化为 1 字节)。
fn advance(text: &str, index: usize) -> usize {
    text.get(index..)
        .and_then(|rest| rest.chars().next())
        .map_or(index.saturating_add(1), |ch| {
            index.saturating_add(ch.len_utf8())
        })
}

/// 找 `needle` 作为独立标识符出现的位置。
fn find_word(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    let bytes = haystack.as_bytes();
    let mut from = 0usize;
    while let Some(offset) = haystack.get(from..)?.find(needle) {
        let at = from + offset;
        let before_ok = at == 0 || !is_ident_byte(bytes[at - 1]);
        let after = at + needle.len();
        let after_ok = after >= bytes.len() || !is_ident_byte(bytes[after]);
        if before_ok && after_ok {
            return Some(at);
        }
        from = at + needle.len();
    }
    None
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$')
}

/// 归一化命令/方法/调用名:小写,丢 `_`/`-`/`$`,拒绝非纯标识符文本。
fn normalize(token: &str) -> Option<String> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut key = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() {
            key.push(ch.to_ascii_lowercase());
        } else if matches!(ch, '_' | '-' | '$') {
            // 分隔符直接丢掉:`set_ex` → `setex`、`publish_event` → `publishevent`。
        } else {
            return None;
        }
    }
    (!key.is_empty()).then_some(key)
}

// ---------------------------------------------------------------------------
// 事实与累加器
// ---------------------------------------------------------------------------

/// 扫描期的中间事实(收尾时才回填事务逃逸与 Outbox 标记)。
#[derive(Debug, Clone)]
struct Fact {
    fn_id: String,
    kind: EffectKind,
    resource: String,
    line: u32,
    conditional: bool,
    scope: StateScope,
    mutated_param: Option<u16>,
    propagation: TxPropagation,
    idempotent: bool,
    transaction_id: Option<String>,
    executor: Option<String>,
    binding: Option<String>,
    /// 声明式事务的 `rollbackFor`/`noRollbackFor` 规则与默认异常语义。
    rollback_for: Vec<String>,
    no_rollback_for: Vec<String>,
    checked_exception_commits: bool,
    auto_commit_on_return: bool,
}

impl Fact {
    fn effect(
        fn_id: &str,
        kind: EffectKind,
        resource: String,
        line: u32,
        conditional: bool,
    ) -> Self {
        Self {
            fn_id: fn_id.to_string(),
            kind,
            resource,
            line,
            conditional,
            scope: StateScope::Unknown,
            mutated_param: None,
            propagation: TxPropagation::None,
            idempotent: false,
            transaction_id: None,
            executor: None,
            binding: None,
            rollback_for: Vec::new(),
            no_rollback_for: Vec::new(),
            checked_exception_commits: false,
            auto_commit_on_return: false,
        }
    }
}

/// 单文件扫描状态。
struct Sink {
    language: Language,
    index: FnIndex,
    cond: CondMap,
    statics: BTreeSet<String>,
    thread_locals: BTreeSet<String>,
    gin_like: bool,
    flask_like: bool,
    grpc_like: bool,
    /// 已见到的显式事务变量(`let mut tx = pool.begin()`),按**函数**分组:
    /// 同名 `tx` 出现在另一个函数里不能被当成本函数的嵌套事务。
    tx_vars: BTreeMap<String, BTreeSet<String>>,
    facts: Vec<Fact>,
    throws: Vec<MayThrowFact>,
}

impl Sink {
    fn fn_id(&self, line: u32) -> Option<&str> {
        self.index.at(line).map(|span| span.id.as_str())
    }

    fn conditional(&self, line: u32) -> bool {
        self.cond.at(line)
    }

    /// 一个接收者根标识符在当前行所属函数里的逃逸范围。
    fn root_scope(&self, line: u32, root: &str) -> Option<(StateScope, Option<u16>)> {
        match root {
            "self" if matches!(self.language, Language::Rust | Language::Python) => {
                Some((StateScope::SelfField, Some(0)))
            }
            "this"
                if matches!(
                    self.language,
                    Language::Java | Language::TypeScript | Language::JavaScript
                ) =>
            {
                Some((StateScope::SelfField, Some(0)))
            }
            "req" | "request"
                if matches!(
                    self.language,
                    Language::TypeScript | Language::JavaScript | Language::Python | Language::Java
                ) =>
            {
                Some((StateScope::ReqContext, None))
            }
            "res" | "response"
                if matches!(
                    self.language,
                    Language::TypeScript | Language::JavaScript | Language::Java
                ) =>
            {
                Some((StateScope::ReqContext, None))
            }
            "session" if matches!(self.language, Language::Python | Language::Java) => {
                Some((StateScope::Session, None))
            }
            "g" if self.language == Language::Python && self.flask_like => {
                Some((StateScope::ReqContext, None))
            }
            "c" | "ctx" if self.language == Language::Go && self.gin_like => {
                Some((StateScope::ReqContext, None))
            }
            _ => {
                if self.thread_locals.contains(root) {
                    return Some((StateScope::Session, None));
                }
                if self.statics.contains(root) {
                    return Some((StateScope::GlobalStatic, None));
                }
                let span = self.index.at(line)?;
                if let Some(index) = span.param_index(root) {
                    // Rust/Go 的值形参写的是本函数副本,不构成外部状态变更;只有 `&mut`/`*T`
                    // (以及 Go 的 map/slice/interface)才可能逃逸到调用方。
                    let mutable = span
                        .params
                        .get(index.saturating_sub(1) as usize)
                        .is_some_and(|param| param.mutable);
                    let escapes =
                        !matches!(self.language, Language::Rust | Language::Go) || mutable;
                    return escapes.then_some((StateScope::Param, Some(index)));
                }
                if let Some(receiver) = &span.receiver
                    && receiver.name == root
                    && receiver.mutable
                {
                    return Some((StateScope::SelfField, Some(0)));
                }
                None
            }
        }
    }

    /// 方法式写入的作用域判定:值形参只有内部可变性方法才可能写到共享状态。
    fn method_write_scope(
        &self,
        line: u32,
        root: &str,
        method: &str,
    ) -> Option<(StateScope, Option<u16>)> {
        // `root_scope` 已经把 Rust/Go 的值形参挡掉了:`Some((Param, i))` 一定意味着
        // `&mut`/`*T`/map/slice 这类能逃逸的形参。
        if let Some(found) = self.root_scope(line, root) {
            return Some(found);
        }
        // 共享引用形参(`&AtomicU64`/`&Mutex<T>`/`&RefCell<T>`/`Arc<Mutex<T>>`)在
        // `root_scope` 里不算逃逸,但内部可变性方法写的是调用方可见的状态。
        if self.language != Language::Rust || !is_interior_mutability_method(method) {
            return None;
        }
        let span = self.index.at(line)?;
        let index = span.param_index(root)?;
        let param = span.params.get(index.saturating_sub(1) as usize)?;
        param.interior.then_some((StateScope::Param, Some(index)))
    }

    fn push(&mut self, fact: Fact) {
        self.facts.push(fact);
    }

    fn push_effect(
        &mut self,
        fn_id: &str,
        kind: EffectKind,
        resource: String,
        line: u32,
        conditional: bool,
    ) {
        self.push(Fact::effect(fn_id, kind, resource, line, conditional));
    }

    fn push_throw(&mut self, fact: MayThrowFact) {
        self.throws.push(fact);
    }

    // -----------------------------------------------------------------------
    // 语句窗口扫描
    // -----------------------------------------------------------------------

    fn scan_window(&mut self, window: &Window) {
        self.scan_transactions(window);
        self.scan_cache_calls(window);
        self.scan_events(window);
        self.scan_external(window);
    }

    /// SQL/ORM 事务原语(程序化 `begin`/`commit`/`rollback`/`savepoint`)。
    fn scan_transactions(&mut self, window: &Window) {
        let window_lower = window.code.to_ascii_lowercase();
        for call in text::calls_in(self.language, &window.code) {
            let line = window.line_at(call.open);
            let Some(fn_id) = self.fn_id(line).map(str::to_string) else {
                continue;
            };
            let Some(name) = normalize(&call.name) else {
                continue;
            };
            let receiver = call.receiver.as_deref().unwrap_or("");
            let receiver_lower = receiver.to_ascii_lowercase();
            let receiver_root = receiver_lower
                .split(['.', ':', '-'])
                .next()
                .unwrap_or(receiver_lower.as_str());
            let nested = self
                .tx_vars
                .get(&fn_id)
                .is_some_and(|vars| vars.contains(receiver_root));
            let conditional = self.conditional(line);
            let Some(kind) = tx_kind(
                self.language,
                &name,
                &receiver_lower,
                window_lower.contains("transaction"),
                nested,
            ) else {
                continue;
            };
            let mut fact = Fact::effect(&fn_id, kind, String::new(), line, conditional);
            fact.transaction_id = Some(fn_id.clone());
            if matches!(kind, EffectKind::TxBegin | EffectKind::TxSavepoint) {
                // 嵌套事务/保存点的句柄同样要登记,后续 `.commit()`/`.rollback()` 才认得出。
                fact.binding = rust_let_binding(&window.code);
                if let Some(binding) = &fact.binding {
                    self.tx_vars
                        .entry(fn_id.clone())
                        .or_default()
                        .insert(binding.clone());
                }
            }
            if kind == EffectKind::TxBegin {
                fact.executor = Some(window.executor());
                // 闭包/上下文管理器事务(`conn.transaction(|tx| …)`、`with atomic():`、
                // `prisma.$transaction(async () => …)`)在正常返回时由库提交,不能被
                // ICFG 当成"作用域结束即回滚"。
                fact.auto_commit_on_return =
                    tx_auto_commits(self.language, &name, &receiver_lower, &window.code);
            }
            self.push(fact);
        }
    }

    /// 缓存读写失效([`super::cache`] 矩阵)。
    fn scan_cache_calls(&mut self, window: &Window) {
        for call in text::calls_in(self.language, &window.code) {
            let line = window.line_at(call.open);
            let Some(fn_id) = self.fn_id(line).map(str::to_string) else {
                continue;
            };
            let Some(args) = text::split_args_in(self.language, &window.code, call.open) else {
                continue;
            };
            let literals: Vec<Option<String>> =
                args.iter().map(|span| window.literal(*span)).collect();
            let first_literal = literals.iter().flatten().next().cloned();
            let method_style = cache::classify_method(call.receiver.as_deref(), &call.name);
            let (op, method_style) = match method_style {
                Some(op) => (op, true),
                None => {
                    let Some(op) = cache::classify_command_style(
                        call.receiver.as_deref(),
                        &call.name,
                        first_literal.as_deref(),
                    ) else {
                        continue;
                    };
                    (op, false)
                }
            };
            let resource = cache_resource(&literals, method_style);
            let conditional = self.conditional(line);
            self.push_effect(&fn_id, op.effect_kind(), resource, line, conditional);
        }
    }

    /// MQ / 异步事件发布(Outbox 标记在 [`finish`] 里回填)。
    fn scan_events(&mut self, window: &Window) {
        for call in text::calls_in(self.language, &window.code) {
            let line = window.line_at(call.open);
            let Some(fn_id) = self.fn_id(line).map(str::to_string) else {
                continue;
            };
            let receiver = call.receiver.as_deref().unwrap_or("");
            if cache::receiver_is_cache(receiver) && !is_bus_receiver(receiver) {
                continue;
            }
            let Some(args) = text::split_args_in(self.language, &window.code, call.open) else {
                continue;
            };
            if !is_event_publish(&call.name, receiver) {
                continue;
            }
            let broker = event_broker(receiver);
            let topic = args
                .iter()
                .find_map(|span| {
                    window
                        .literal(*span)
                        .or_else(|| object_topic_literal(window.raw(*span)))
                })
                .filter(|value| canonical_event_topic(value).is_some())
                .or_else(|| event_class_name(&window.source));
            let resource = topic
                .and_then(|topic| event_channel_id(broker, &topic))
                .unwrap_or_default();
            let conditional = self.conditional(line);
            self.push_effect(&fn_id, EffectKind::EventEmit, resource, line, conditional);
        }
    }

    /// 外部 HTTP / gRPC(RFC 9110 读写与幂等)。
    fn scan_external(&mut self, window: &Window) {
        for call in text::calls_in(self.language, &window.code) {
            let line = window.line_at(call.open);
            let Some(fn_id) = self.fn_id(line).map(str::to_string) else {
                continue;
            };
            let Some(name) = normalize(&call.name) else {
                continue;
            };
            let receiver = call.receiver.as_deref().unwrap_or("");
            let receiver_lower = receiver.to_ascii_lowercase();
            let Some(args) = text::split_args_in(self.language, &window.code, call.open) else {
                continue;
            };
            if cache::classify_method(Some(receiver), &call.name).is_some() {
                continue;
            }
            let conditional = self.conditional(line);
            if let Some(method) =
                self.http_method(&call.name, &name, &receiver_lower, window, &args)
            {
                let Some((kind, idempotent)) = http_kind(&method) else {
                    continue;
                };
                let resource = url_resource(window, &args);
                let mut fact = Fact::effect(&fn_id, kind, resource, line, conditional);
                fact.idempotent = idempotent;
                self.push(fact);
                continue;
            }
            if !self.grpc_like {
                continue;
            }
            let Some(read) = grpc_read(&name, &receiver_lower) else {
                continue;
            };
            let mut fact = Fact::effect(
                &fn_id,
                if read {
                    EffectKind::ExternalRead
                } else {
                    EffectKind::ExternalWrite
                },
                call.name.clone(),
                line,
                conditional,
            );
            fact.idempotent = read;
            self.push(fact);
        }
    }
}

// ---------------------------------------------------------------------------
// 事务原语分类
// ---------------------------------------------------------------------------

/// 程序化事务原语判定:按语言与接收者收窄,避免 `repo.commit()`/`cache.commit()` 误报。
fn tx_kind(
    language: Language,
    name: &str,
    receiver: &str,
    window_mentions_tx: bool,
    nested: bool,
) -> Option<EffectKind> {
    let tx = tx_receiver(receiver) || nested;
    match language {
        Language::Rust => match name {
            "begin" => {
                if nested {
                    // `tx.begin().await` 在 sqlx 里是嵌套事务(SAVEPOINT)。
                    Some(EffectKind::TxSavepoint)
                } else if tx {
                    Some(EffectKind::TxBegin)
                } else {
                    None
                }
            }
            "transaction" => tx.then_some(EffectKind::TxBegin),
            "savepoint" | "savepointrestore" => Some(EffectKind::TxSavepoint),
            "commit" => tx.then_some(EffectKind::TxCommit),
            "rollback" => tx.then_some(EffectKind::TxRollback),
            _ => None,
        },
        Language::Go => match name {
            "begin" | "begintx" | "transaction" => tx.then_some(EffectKind::TxBegin),
            "commit" => tx.then_some(EffectKind::TxCommit),
            "rollback" => tx.then_some(EffectKind::TxRollback),
            "savepoint" | "savepointrestore" => Some(EffectKind::TxSavepoint),
            _ => None,
        },
        Language::Java => match name {
            "begin" | "begintransaction" | "starttransaction" => {
                (tx || window_mentions_tx).then_some(EffectKind::TxBegin)
            }
            "commit" | "committransaction" => {
                (tx || window_mentions_tx).then_some(EffectKind::TxCommit)
            }
            "rollback" | "rollbacktransaction" | "setrollbackonly" => {
                (tx || window_mentions_tx).then_some(EffectKind::TxRollback)
            }
            "savepoint" => Some(EffectKind::TxSavepoint),
            _ => None,
        },
        Language::Python => match name {
            // `normalize` 已经去掉 `_`,所以 `begin_nested` 写作 `beginnested`。
            "begin" | "beginnested" => tx.then_some(EffectKind::TxBegin),
            "atomic" => Some(EffectKind::TxBegin),
            "commit" => tx.then_some(EffectKind::TxCommit),
            "rollback" => tx.then_some(EffectKind::TxRollback),
            "savepoint" => Some(EffectKind::TxSavepoint),
            _ => None,
        },
        Language::TypeScript | Language::JavaScript => match name {
            "transaction" | "begintransaction" | "starttransaction" => {
                tx.then_some(EffectKind::TxBegin)
            }
            "committransaction" => tx.then_some(EffectKind::TxCommit),
            "rollbacktransaction" => tx.then_some(EffectKind::TxRollback),
            "commit" => tx.then_some(EffectKind::TxCommit),
            "rollback" => tx.then_some(EffectKind::TxRollback),
            _ => None,
        },
        _ => None,
    }
}

/// 闭包/上下文管理器式事务:正常返回时由库自己提交。
///
/// - Rust `conn.transaction(move |tx| …)`、Go `db.Transaction(func(tx) error {…})`、
///   TS `prisma.$transaction(async (tx) => …)` / `sequelize.transaction(cb)`:
///   形参里带闭包,事务边界就是闭包体,正常返回即提交;
/// - Python `with transaction.atomic():` / `with conn.begin():`:`atomic` 一定是
///   上下文管理器,`begin()` 只有前面有 `with` 时才是;
/// - 显式 `tx = pool.begin()` / `queryRunner.startTransaction()` 必须显式
///   `commit()`,不算自动提交。
fn tx_auto_commits(language: Language, name: &str, receiver: &str, code: &str) -> bool {
    let head = code.trim_start();
    match language {
        Language::Rust => name == "transaction",
        Language::Go => name == "transaction",
        Language::Python => {
            name == "atomic"
                || (matches!(name, "begin" | "beginnested")
                    && (head.starts_with("with ") || head.contains(" with ")))
        }
        Language::TypeScript | Language::JavaScript => name == "transaction",
        Language::Java => receiver.contains("prisma") && name == "transaction",
        _ => false,
    }
}

/// 接收者是否像事务/数据库句柄(排除 git 仓库之类)。
fn tx_receiver(receiver: &str) -> bool {
    let lower = receiver.to_ascii_lowercase();
    if ["git", "repo", "repository", "branch"]
        .iter()
        .any(|exclude| lower.contains(exclude))
    {
        return false;
    }
    let segments: Vec<&str> = lower
        .split(['.', ':', '_', '-', '/', ' '])
        .filter(|segment| !segment.is_empty())
        .collect();
    segments.iter().any(|segment| {
        matches!(
            *segment,
            "tx" | "txn"
                | "trans"
                | "conn"
                | "connection"
                | "db"
                | "pool"
                | "session"
                | "client"
                | "database"
                | "sqlx"
                | "diesel"
                | "seaorm"
                | "entitymanager"
                | "jdbc"
                | "jdbctemplate"
                | "trx"
                | "queryrunner"
                | "datasource"
                | "sequelize"
                | "knex"
                | "prisma"
                | "manager"
        ) || segment.contains("transaction")
            || segment.contains("connection")
    })
}

/// Rust `let [mut] name = …` 的绑定名。
fn rust_let_binding(code: &str) -> Option<String> {
    let position = find_word(code, "let")?;
    let mut cursor = skip_spaces(code, position + 3);
    if code
        .get(cursor..)
        .is_some_and(|rest| rest.starts_with("mut "))
    {
        cursor = skip_spaces(code, cursor + 4);
    }
    let (name, _) = text::read_ident(code, cursor)?;
    Some(name.to_string())
}

// ---------------------------------------------------------------------------
// 缓存的键族资源
// ---------------------------------------------------------------------------

/// 缓存事实的资源文本:方法式取第一个字面量实参(键族);命令式跳过命令本身。
fn cache_resource(literals: &[Option<String>], method_style: bool) -> String {
    let mut skipped_command = method_style;
    for value in literals.iter().flatten() {
        if !skipped_command && cache::classify_command(value).is_some() {
            skipped_command = true;
            continue;
        }
        return value.trim().to_string();
    }
    String::new()
}

// ---------------------------------------------------------------------------
// 事件
// ---------------------------------------------------------------------------

/// 接收者是否像事件总线/消息队列。
fn is_bus_receiver(chain: &str) -> bool {
    let lower = chain.to_ascii_lowercase();
    let segments: Vec<&str> = lower
        .split(['.', ':', '_', '-', '/', ' '])
        .filter(|segment| !segment.is_empty())
        .collect();
    const HINTS: [&str; 15] = [
        "bus",
        "broker",
        "producer",
        "publisher",
        "queue",
        "channel",
        "topic",
        "emitter",
        "kafka",
        "nats",
        "amqp",
        "rabbit",
        "stream",
        "pubsub",
        "subject",
    ];
    segments.iter().any(|segment| {
        matches!(*segment, "mq" | "sns" | "sqs") || HINTS.iter().any(|hint| segment.contains(hint))
    })
}

/// 这次调用是不是事件发布。
fn is_event_publish(name: &str, receiver: &str) -> bool {
    let Some(key) = normalize(name) else {
        return false;
    };
    let cache_receiver = cache::receiver_is_cache(receiver);
    match key.as_str() {
        "publishevent" | "publisheventasync" | "publishmessage" | "sendmessage" | "sendevent"
        | "emitevent" | "enqueue" | "produce" => true,
        // Redis/缓存客户端的 `publish` 是 CacheWrite;事件总线上的才是 EventEmit。
        "publish" => !cache_receiver,
        "send" | "emit" | "dispatch" | "emitasync" | "sendasync" => is_bus_receiver(receiver),
        _ => false,
    }
}

/// 对象字面量发布参数里的顶层 `topic` 字符串值（kafkajs `producer.send({ topic, messages })`）。
///
/// 只接受顶层的 `topic: "..."` / `'...'` / 静态模板字面量；动态表达式、计算属性、
/// 嵌套对象里的同名键都不猜，保持"宁漏不猜"。
fn object_topic_literal(raw: &str) -> Option<String> {
    let text = raw.trim();
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'{') || bytes.last() != Some(&b'}') {
        return None;
    }
    let mut cursor = 1usize;
    loop {
        while cursor < bytes.len() && (bytes[cursor].is_ascii_whitespace() || bytes[cursor] == b',')
        {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] == b'}' {
            return None;
        }
        let key = if matches!(bytes[cursor], b'"' | b'\'') {
            let (value, next) = parse_quoted_literal(text, cursor)?;
            cursor = next;
            value
        } else {
            let (ident, end) = text::read_ident(text, cursor)?;
            cursor = end;
            ident.to_string()
        };
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b':') {
            return None;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if key == "topic" {
            let (value, _) = parse_quoted_literal(text, cursor)?;
            return Some(value);
        }
        cursor = skip_object_value(bytes, cursor)?;
    }
}

/// 解析一个无插值字符串字面量（`'` / `"` / 静态反引号），返回解码前的原文与收尾后位置。
fn parse_quoted_literal(text: &str, start: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    let quote = *bytes.get(start)?;
    if !matches!(quote, b'"' | b'\'' | b'`') {
        return None;
    }
    let mut index = start + 1;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if escaped {
            escaped = false;
            index += 1;
            continue;
        }
        if byte == b'\\' {
            escaped = true;
            index += 1;
            continue;
        }
        if byte == quote {
            let value = text.get(start + 1..index)?;
            if quote == b'`' && value.contains("${") {
                return None;
            }
            return Some((value.trim().to_string(), index + 1));
        }
        // 普通单/双引号字符串不能跨行；模板字面量可以，但静态模板里也只看原文。
        if quote != b'`' && (byte == b'\n' || byte == b'\r') {
            return None;
        }
        index += 1;
    }
    None
}

/// 跳过对象属性值：跟踪嵌套括号与字符串，停在顶层的 `,` 或对象收尾 `}`。
fn skip_object_value(bytes: &[u8], start: usize) -> Option<usize> {
    let mut index = start;
    let mut depth = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if matches!(byte, b'"' | b'\'' | b'`') {
            let quote = byte;
            index += 1;
            let mut escaped = false;
            while index < bytes.len() {
                let inner = bytes[index];
                if escaped {
                    escaped = false;
                } else if inner == b'\\' {
                    escaped = true;
                } else if inner == quote {
                    index += 1;
                    break;
                }
                index += 1;
            }
            continue;
        }
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b'}' => {
                if depth == 0 {
                    return Some(index);
                }
                depth -= 1;
            }
            b',' if depth == 0 => return Some(index),
            _ => {}
        }
        index += 1;
    }
    None
}

/// 从接收者推断协议家族(不带 SDK 名)。
fn event_broker(receiver: &str) -> &'static str {
    let lower = receiver.to_ascii_lowercase();
    if lower.contains("kafka") {
        "kafka"
    } else if lower.contains("nats") {
        "nats"
    } else if lower.contains("rabbit") || lower.contains("amqp") {
        "amqp"
    } else if lower.contains("redis") {
        "redis"
    } else {
        "bus"
    }
}

/// 事件类名(`publishEvent(new OrderCreatedEvent(…))` → `OrderCreatedEvent`)。
fn event_class_name(source: &str) -> Option<String> {
    let bytes = source.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if !(bytes[index].is_ascii_alphabetic() || matches!(bytes[index], b'_' | b'$')) {
            index += 1;
            continue;
        }
        let (ident, end) = text::read_ident(source, index).unwrap_or(("", index + 1));
        index = end;
        if ident.len() <= 5 || !ident.ends_with("Event") {
            continue;
        }
        let Some(first) = ident.chars().next() else {
            continue;
        };
        if !first.is_ascii_uppercase() {
            continue;
        }
        return Some(ident.to_string());
    }
    None
}

// ---------------------------------------------------------------------------
// 外部 HTTP / gRPC
// ---------------------------------------------------------------------------

/// RFC 9110 里的方法名(小写)。
const HTTP_VERBS: [&str; 8] = [
    "get", "post", "put", "delete", "patch", "head", "options", "trace",
];

/// 归属明确的 HTTP 客户端接收者片段(小写)。
const HTTP_HINTS: [&str; 12] = [
    "http",
    "axios",
    "requests",
    "httpx",
    "aiohttp",
    "superagent",
    "resttemplate",
    "webclient",
    "reqwest",
    "ureq",
    "surf",
    "feign",
];

/// 接收者是否像 HTTP 客户端。
fn receiver_is_http(chain: &str) -> bool {
    let lower = chain.to_ascii_lowercase();
    let segments: Vec<&str> = lower
        .split(['.', ':', '_', '-', '/', ' '])
        .filter(|segment| !segment.is_empty())
        .collect();
    segments.iter().any(|segment| {
        HTTP_HINTS.iter().any(|hint| segment.contains(hint))
            || segment.contains("client")
            || matches!(*segment, "api" | "got" | "fetch")
    })
}

/// 像路由器的接收者尾段(`r.POST(...)`、`router.post(...)`、`app.post(...)`、`e.GET(...)`)。
///
/// 只用于"路由注册不是外部调用"的排除,所以按最保守的具名清单收:`app` 是
/// Express/Koa/Fastify 的标准写法,`api`/`client` 这类更像 HTTP 客户端的名字**不在**这里
/// (它们走 [`receiver_is_http`],`api.post(url, body)` 仍记外部写)。
const ROUTER_HINTS: [&str; 12] = [
    "r", "rt", "router", "routers", "routes", "route", "mux", "engine", "group", "grp", "e", "app",
];

/// 接收者尾段是否像路由器(只用于"路由注册不是外部调用"的排除)。
fn receiver_is_router(chain: &str) -> bool {
    let tail = chain
        .rsplit(['.', ':'])
        .find(|part| !part.is_empty())
        .unwrap_or(chain);
    ROUTER_HINTS.contains(&tail.to_ascii_lowercase().as_str())
}

/// 第二个实参是不是裸处理函数(`h`、`handler.List`、`handlers.Create()`、`wrap(h)`):
/// 路由注册的形状。
fn looks_like_handler(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('&')
        || !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | ':' | '(' | ')'))
    {
        return false;
    }
    // `handlers.Create()` / `wrap(h)` 的头部仍是标识符链。
    let head = trimmed.split('(').next().unwrap_or("");
    head.rsplit(['.', ':']).next().is_some_and(text::is_ident)
}

impl Sink {
    /// 调用点对应的 HTTP 方法(大写);非外部 HTTP 调用返回 `None`。
    ///
    /// `raw_name` 保留源码拼写:Go 的 `r.POST("/orders", h)` 是**路由注册**,
    /// 与 `http.Post(url, …)` 只差在接收者和大小写。
    fn http_method(
        &self,
        raw_name: &str,
        name: &str,
        receiver: &str,
        window: &Window,
        args: &[(usize, usize)],
    ) -> Option<String> {
        if name == "fetch" {
            // `sqlx::query("…").fetch(&pool)` 的接收链被调用括号截断,和裸 `fetch(url)`
            // 长得一样:只有出现 URL 字面量 / HTTP 客户端接收者 / `method:` 选项,
            // 或者这是**裸调用的 JS/TS 全局 `fetch`** 时才算外部调用。
            // `store.fetch(key)` 是普通对象方法(缓存/ORM 的取数),不是 HTTP。
            if url_literal(window, args).is_some()
                || receiver_is_http(receiver)
                || method_from_window(self.language, window).is_some()
                || is_global_fetch(self.language, receiver)
            {
                return Some(
                    method_from_window(self.language, window).unwrap_or_else(|| "GET".to_string()),
                );
            }
            return None;
        }
        if !http_verbs_like(name) {
            // 非 HTTP 动词的具名方法仍可能带方法字面量(`.exchange(…, HttpMethod.POST)`)。
            return match name {
                // Java RestTemplate 的具名方法。
                "getforobject" | "getforentity" | "getforheaders" => Some("GET".to_string()),
                "postforobject" | "postforentity" => Some("POST".to_string()),
                "patchforobject" => Some("PATCH".to_string()),
                "headforheaders" => Some("HEAD".to_string()),
                "optionsforallow" => Some("OPTIONS".to_string()),
                "exchange" => method_from_args(window, args)
                    .or_else(|| method_from_window(self.language, window)),
                // `axios(config)`:`axios.create(...)` 没有 URL,不能当外部读。
                "axios" => method_from_window(self.language, window)
                    .or_else(|| url_literal(window, args).map(|_| "GET".to_string())),
                "newrequest" | "newrequestwithcontext" | "request" => {
                    let method = method_from_args(window, args)
                        .or_else(|| method_from_window(self.language, window));
                    if method.is_none() && !receiver_is_http(receiver) {
                        return None;
                    }
                    method
                }
                _ => None,
            };
        }
        if self.is_route_registration(raw_name, receiver, window, args) {
            return None;
        }
        if receiver_is_http(receiver) || url_literal(window, args).is_some() {
            return Some(name.to_ascii_uppercase());
        }
        None
    }

    /// 这次 `.post(...)`/`.POST(...)` 是不是服务端路由注册而不是客户端调用。
    fn is_route_registration(
        &self,
        raw_name: &str,
        receiver: &str,
        window: &Window,
        args: &[(usize, usize)],
    ) -> bool {
        if receiver_is_http(receiver) {
            return false;
        }
        // Python 装饰器注册(`@app.get("/x")`)不是客户端调用。
        if self.language == Language::Python && window.code.trim_start().starts_with('@') {
            return true;
        }
        // Gin/Echo/chi/mux:全大写方法名(`r.POST`)只出现在路由注册里。
        if raw_name.len() > 1
            && raw_name.bytes().all(|byte| byte.is_ascii_uppercase())
            && matches!(self.language, Language::Go)
        {
            return true;
        }
        // `r.POST("/orders", createOrder)` / `router.post("/x", mw, handler)` /
        // `app.post("/orders", handler)`:路由器接收者 + **路径字面量** + 最后一个实参
        // 是处理函数(中间件会让参数变成 3 个,所以看最后一个而不是第二个)。
        //
        // 保守边界:内联箭头处理函数 `app.post("/x", async (req, res) => …)` 的字面量
        // 不是"裸处理函数",这里仍按外部写处理(宁可多报一条外部写,也不把
        // `app.post("/x", body)` 这类客户端调用错当路由注册)。
        matches!(
            self.language,
            Language::Go | Language::TypeScript | Language::JavaScript
        ) && args.len() >= 2
            && receiver_is_router(receiver)
            && args
                .first()
                .and_then(|span| window.literal(*span))
                .is_some_and(|path| path.starts_with('/'))
            && args
                .last()
                .is_some_and(|span| looks_like_handler(window.raw(*span)))
    }
}

/// 裸调用(或 `window.` 前缀)的 JS/TS `fetch` 才是全局 HTTP;`store.fetch(…)` 不是。
fn is_global_fetch(language: Language, receiver: &str) -> bool {
    if !matches!(language, Language::TypeScript | Language::JavaScript) {
        return false;
    }
    let tail = receiver
        .rsplit(['.', ':'])
        .find(|part| !part.is_empty())
        .unwrap_or(receiver)
        .to_ascii_lowercase();
    receiver.is_empty() || matches!(tail.as_str(), "window" | "globalthis" | "self")
}

/// 归一化后的方法名是不是 HTTP 动词。
fn http_verbs_like(name: &str) -> bool {
    HTTP_VERBS.contains(&name)
}

/// 方法名 → 副作用类别 + 幂等性(RFC 9110 §9.2)。
fn http_kind(method: &str) -> Option<(EffectKind, bool)> {
    Some(match method {
        "GET" | "HEAD" | "OPTIONS" | "TRACE" => (EffectKind::ExternalRead, true),
        "PUT" | "DELETE" => (EffectKind::ExternalWrite, true),
        "POST" | "PATCH" => (EffectKind::ExternalWrite, false),
        _ => return None,
    })
}

/// 实参里出现的 HTTP 方法(`"POST"`、`Method::POST`、`HttpMethod.POST`、`http.MethodPost`)。
fn method_from_args(window: &Window, args: &[(usize, usize)]) -> Option<String> {
    for span in args {
        if let Some(value) = window.literal(*span)
            && let Some(method) = normalize_http_verb(&value)
        {
            return Some(method);
        }
        if let Some(method) = method_from_token(window.raw(*span)) {
            return Some(method);
        }
    }
    None
}

/// 窗口内 `method:`/`method =` 之后的方法提示。
fn method_from_window(language: Language, window: &Window) -> Option<String> {
    let lower = window.code.to_ascii_lowercase();
    if !lower.contains("method") {
        return None;
    }
    for value in text::string_literals_in(language, &window.source) {
        if let Some(method) = normalize_http_verb(&value) {
            return Some(method);
        }
    }
    method_from_token(&window.source)
}

/// 把字面量方法名归一成大写 HTTP 方法。
fn normalize_http_verb(value: &str) -> Option<String> {
    let upper = value.trim().to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "GET" | "HEAD" | "OPTIONS" | "TRACE" | "PUT" | "DELETE" | "POST" | "PATCH"
    )
    .then_some(upper)
}

/// 从 `Method::POST`/`HttpMethod.POST`/`http.MethodPost` 这类代码文本里取方法。
fn method_from_token(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    for verb in HTTP_VERBS {
        if lower.contains(&format!("method::{verb}"))
            || lower.contains(&format!("method.{verb}"))
            || lower.contains(&format!("method{verb}"))
        {
            return Some(verb.to_ascii_uppercase());
        }
    }
    None
}

/// 实参里第一个像 URL/路径的字面量。
fn url_literal(window: &Window, args: &[(usize, usize)]) -> Option<String> {
    args.iter().find_map(|span| {
        let value = window.literal(*span)?;
        looks_like_url(&value).then_some(value)
    })
}

fn looks_like_url(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.starts_with('/')
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("//")
}

/// 外部调用资源文本:字面量 URL,模板表达式归一为 `{param}`。
fn url_resource(window: &Window, args: &[(usize, usize)]) -> String {
    url_literal(window, args)
        .map(|value| stabilize_url(&value))
        .unwrap_or_default()
}

/// 把模板串里的 `${…}` 归一成 `{param}`,让同一路径不同参数落成同一资源。
fn stabilize_url(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.trim().chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '$' && chars.peek() == Some(&'{') {
            chars.next();
            let mut depth = 1usize;
            for inner in chars.by_ref() {
                match inner {
                    '{' => depth += 1,
                    '}' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            out.push_str("{param}");
        } else {
            out.push(ch);
        }
    }
    out
}

/// gRPC 只读前缀判定(调用方先确认文件里出现过 gRPC 线索)。
fn grpc_read(name: &str, receiver: &str) -> Option<bool> {
    let tail = receiver.rsplit('.').next().unwrap_or(receiver);
    if !(tail.contains("client") || tail.contains("stub") || tail.contains("grpc")) {
        return None;
    }
    if matches!(
        name,
        "connect" | "close" | "shutdown" | "send" | "recv" | "new" | "build" | "channel"
    ) {
        return None;
    }
    let read = ["get", "list", "check", "watch"]
        .iter()
        .any(|prefix| name.starts_with(prefix));
    Some(read)
}

// ---------------------------------------------------------------------------
// 嵌入式 SQL
// ---------------------------------------------------------------------------

/// 数据库调用名(归一化后):名字命中或接收者像数据库句柄,才把字面量当 SQL。
const DB_CALLS: &[&str] = &[
    "query",
    "queryas",
    "queryscalar",
    "querydynamic",
    "queryone",
    "queryrow",
    "execute",
    "executemany",
    "executescript",
    "update",
    "delete",
    "insert",
    "fetch",
    "fetchall",
    "fetchone",
    "fetchoptional",
    "fetchmany",
    "fetchval",
    "prepare",
    "preparestatement",
    "addbatch",
    "batchupdate",
    "batch",
    "createquery",
    "createnativequery",
    "executequery",
    "executeupdate",
    "executestatement",
    "createstatement",
    "raw",
    "rawsql",
    "sqlquery",
    "sql",
    "queryraw",
    "queryrawunchecked",
    "getresult",
    "getresults",
    "load",
    "exec",
    "querycontext",
    "queryrowcontext",
    "execcontext",
    "text",
    "scalar",
];

/// 这些调用名太通用(`text`/`sql`/`raw`/`execute`/`fetch`…),光有字面量不足以判定是 SQL:
/// 还要求 SQL 里有结构关键字,或者接收者确实像数据库句柄。
const GENERIC_DB_CALLS: [&str; 21] = [
    "text",
    "raw",
    "rawsql",
    "sql",
    "sqlquery",
    "load",
    "exec",
    "batch",
    "prepare",
    "preparestatement",
    "scalar",
    "getresult",
    "getresults",
    "query",
    "queryas",
    "queryone",
    "queryrow",
    "execute",
    "update",
    "delete",
    "insert",
];

/// 接收者是否像数据库句柄。
fn receiver_is_db(receiver: Option<&str>) -> bool {
    let Some(value) = receiver else {
        return false;
    };
    let lower = value.to_ascii_lowercase();
    [
        "db",
        "sql",
        "pg",
        "mysql",
        "sqlite",
        "mongo",
        "jdbc",
        "knex",
        "diesel",
        "sqlx",
        "pool",
        "cursor",
        "session",
        "connection",
        "database",
        "prisma",
        "sequelize",
        "entitymanager",
        "repository",
    ]
    .iter()
    .any(|hint| lower.contains(hint))
}

impl Sink {
    /// 嵌入式 SQL 字面量:保留字符串内容(多行 SQL 也读得到),只遮注释。
    fn scan_sql_literals(&mut self, source: &str) {
        let lines: Vec<&str> = text::lines(source).map(|(_, line)| line).collect();
        for literal in sql_literals(self.language, source) {
            // 由内向外找: `db.execute(text("SELECT …"))` 的最内层是 `text`,
            // 真正说明这是 SQL 的是外层的 `execute`。
            let Some((name, receiver)) = enclosing_db_call(source, literal.start) else {
                continue;
            };
            let Some(fn_id) = self.fn_id(literal.line).map(str::to_string) else {
                continue;
            };
            let normalized = normalize(&name);
            let strict = normalized
                .as_deref()
                .is_some_and(|key| GENERIC_DB_CALLS.contains(&key))
                && !receiver_is_db(receiver.as_deref());
            let conditional = self.conditional(literal.line);
            let executor = (self.language == Language::Rust)
                .then(|| sql_executor(&lines, literal.line, &literal.value));
            for (offset, statement) in split_sql_statements(&literal.value) {
                let Some((kind, resource)) = classify_sql_statement(statement) else {
                    continue;
                };
                // `ui.text("Select an item")` 这类自然语言文案不是 SQL。
                if strict && !is_shaped_sql(statement) {
                    continue;
                }
                let extra = literal
                    .value
                    .get(..offset)
                    .map_or(0, |prefix| prefix.matches('\n').count());
                let line = literal
                    .line
                    .saturating_add(u32::try_from(extra).unwrap_or(u32::MAX));
                let mut fact = Fact::effect(
                    &fn_id,
                    kind,
                    resource,
                    line,
                    conditional || self.conditional(line),
                );
                if matches!(
                    kind,
                    EffectKind::TxBegin
                        | EffectKind::TxCommit
                        | EffectKind::TxRollback
                        | EffectKind::TxSavepoint
                ) {
                    fact.transaction_id = Some(fn_id.clone());
                }
                if matches!(
                    kind,
                    EffectKind::TxBegin | EffectKind::DbRead | EffectKind::DbWrite
                ) {
                    fact.executor = executor.clone();
                }
                self.push(fact);
            }
        }
    }
}

/// 一个字符串字面量:内容(不解转义)、字节范围与真实起始行。
struct SqlLiteral {
    value: String,
    start: usize,
    line: u32,
}

/// 扫描整份源码里的字符串字面量(注释先遮掉;多行原始串/模板/文本块都按真实行号记录)。
///
/// 这里不复用 `super::embedded` 的扫描器:本模块要能脱离数据提取器独立编译与测试,
/// 而 SQL 只需要"字面量内容 + 起始行"两件事。
fn sql_literals(language: Language, source: &str) -> Vec<SqlLiteral> {
    let bytes = source.as_bytes();
    let mut found = Vec::new();
    let mut index = 0usize;
    let mut line = 1u32;
    while index < bytes.len() {
        match bytes[index] {
            b'\n' => {
                line = line.saturating_add(1);
                index += 1;
            }
            b'/' if language != Language::Python && bytes.get(index + 1) == Some(&b'/') => {
                let end = source
                    .get(index..)
                    .and_then(|rest| rest.find('\n'))
                    .map_or(bytes.len(), |offset| index + offset);
                index = end;
            }
            b'/' if language != Language::Python && bytes.get(index + 1) == Some(&b'*') => {
                let end = source
                    .get(index + 2..)
                    .and_then(|rest| rest.find("*/"))
                    .map_or(bytes.len(), |offset| index + 2 + offset + 2);
                line = line.saturating_add(
                    u32::try_from(
                        source
                            .get(index..end)
                            .map_or(0, |text| text.matches('\n').count()),
                    )
                    .unwrap_or(u32::MAX),
                );
                index = end;
            }
            b'#' if language == Language::Python => {
                let end = source
                    .get(index..)
                    .and_then(|rest| rest.find('\n'))
                    .map_or(bytes.len(), |offset| index + offset);
                index = end;
            }
            b'r' if language == Language::Rust => {
                // `r"…"` / `r#"…"#` / `br#"…"#`:内容可跨行。
                if let Some((content_start, content_end, next)) =
                    mask::rust_raw_string(bytes, index)
                {
                    let value = source
                        .get(content_start..content_end)
                        .unwrap_or("")
                        .to_string();
                    let newlines = u32::try_from(value.matches('\n').count()).unwrap_or(u32::MAX);
                    found.push(SqlLiteral {
                        value,
                        start: index,
                        line,
                    });
                    line = line.saturating_add(newlines);
                    index = next;
                } else {
                    index += 1;
                }
            }
            quote @ (b'"' | b'\'' | b'`') => {
                if language == Language::Rust && quote == b'\'' {
                    // 字符字面量不是 SQL,生命周期按普通字符跳过。
                    index = rust_char_literal(bytes, index).unwrap_or(index + 1);
                    continue;
                }
                if matches!(language, Language::Go | Language::Java) && quote == b'\'' {
                    // Go/Java 单引号是字符字面量。
                    index = skip_quoted(bytes, index, quote);
                    continue;
                }
                let triple = matches!(language, Language::Python | Language::Java)
                    && bytes.get(index..index.saturating_add(3))
                        == Some([quote, quote, quote].as_slice());
                let (value_start, value_end, next) = if triple {
                    let terminator = [quote, quote, quote];
                    match find_bytes(bytes, index + 3, &terminator) {
                        Some(at) => (index + 3, at, at + 3),
                        None => (index + 3, bytes.len(), bytes.len()),
                    }
                } else if language == Language::Go && quote == b'`' {
                    match find_bytes(bytes, index + 1, b"`") {
                        Some(at) => (index + 1, at, at + 1),
                        None => (index + 1, bytes.len(), bytes.len()),
                    }
                } else if language == Language::TypeScript
                    || language == Language::JavaScript
                    || language == Language::Go
                {
                    // TS/JS 模板串与 Go 原始串都允许跨行。
                    let next = skip_quoted(bytes, index, quote);
                    (index + 1, next.saturating_sub(1).max(index + 1), next)
                } else {
                    let next = skip_quoted_line(bytes, index, quote);
                    (index + 1, next.saturating_sub(1).max(index + 1), next)
                };
                let value = source.get(value_start..value_end).unwrap_or("").to_string();
                let newlines = u32::try_from(value.matches('\n').count()).unwrap_or(u32::MAX);
                found.push(SqlLiteral {
                    value,
                    start: index,
                    line,
                });
                line = line.saturating_add(newlines);
                index = next;
            }
            _ => index += 1,
        }
    }
    found
}

/// 不跨行的引号字符串(未闭合时只吃掉开引号,避免吞掉整份源码)。
fn skip_quoted_line(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut index = start + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'\n' => return start + 1,
            byte if byte == quote => return index + 1,
            _ => index += 1,
        }
    }
    start + 1
}

/// 一个字面量外层最近的一个调用:名字、接收链,以及"继续向外找"的起点下标。
struct EnclosingCall {
    name: String,
    receiver: Option<String>,
    /// 接收链/名字的起点;从它再往前扫就能找到外层调用。
    before: usize,
}

/// 字面量所在的最内层调用。
///
/// 先看标签模板(`` sql`…` `` / `` $queryRaw`…` ``):字面量紧跟在标识符后面
/// 才是标签模板,不会被前面的 `{`(函数体/对象字面量)打断;否则向前找未配对的 `(`。
fn enclosing_call(source: &str, offset: usize) -> Option<EnclosingCall> {
    if let Some(found) = tag_template_call(source, offset) {
        return Some(found);
    }
    let bytes = source.as_bytes();
    let mut index = offset.min(bytes.len());
    let mut depth = 0usize;
    while index > 0 {
        index -= 1;
        match bytes[index] {
            b')' | b']' | b'}' => depth += 1,
            b'(' | b'[' | b'{' => {
                if depth > 0 {
                    depth -= 1;
                    continue;
                }
                // 花括号/方括号不属于调用括号:外层没有调用,交给标签模板兜底。
                if bytes[index] != b'(' {
                    return None;
                }
                let mut cursor = skip_spaces_backward(source, index);
                if cursor > 0 && bytes[cursor - 1] == b'!' {
                    // 宏调用 `query!(…)`。
                    cursor = skip_spaces_backward(source, cursor - 1);
                }
                let (name, start) = read_ident_backward(source, cursor)?;
                let receiver = text::receiver_before(source, start);
                return Some(EnclosingCall {
                    name,
                    receiver,
                    before: start,
                });
            }
            _ => {}
        }
    }
    None
}

/// 标签模板:`` sql`SELECT …` `` / `` prisma.$queryRaw`SELECT …` ``。
fn tag_template_call(source: &str, offset: usize) -> Option<EnclosingCall> {
    let bytes = source.as_bytes();
    if bytes.get(offset) != Some(&b'`') {
        return None;
    }
    let cursor = skip_spaces_backward(source, offset);
    let (name, start) = read_ident_backward(source, cursor)?;
    // `sql`(…)` 这种不是标签模板,交给 `(` 分支。
    if bytes.get(cursor) == Some(&b'(') {
        return None;
    }
    Some(EnclosingCall {
        name: name.to_string(),
        receiver: text::receiver_before(source, start),
        before: start,
    })
}

/// 字面量最内层"值得当 SQL 解析"的调用:由内向外找,`db.execute(text("SELECT …"))`
/// 取外层 `execute`。
fn enclosing_db_call(source: &str, start: usize) -> Option<(String, Option<String>)> {
    let mut cursor = start;
    for _ in 0..4 {
        let found = enclosing_call(source, cursor)?;
        if is_db_call(&found.name, found.receiver.as_deref()) {
            return Some((found.name, found.receiver));
        }
        if found.before >= cursor {
            return None;
        }
        cursor = found.before;
    }
    None
}

/// 这次调用是否值得按 SQL 解析。
fn is_db_call(name: &str, receiver: Option<&str>) -> bool {
    let Some(key) = normalize(name) else {
        return false;
    };
    DB_CALLS.contains(&key.as_str()) || receiver_is_db(receiver)
}

/// 为 Rust 的 SQL 事实取事务执行器线索:字面量**所在整条语句/方法链**的代码。
///
/// 窗口要同时向上和向下收:
/// - 向上:`rustfmt` 会把 `sqlx::query(` 和它的字面量拆成两行,字面量自己那一行
///   既没有 `(` 也不以 `.` 开头,只看向下会把 `sqlx::query(` 丢掉,后面 `)` /
///   `.execute(&pool)` 的续行判断全部落空;
/// - 向下:`)` 换行、`.execute(&pool)` 换行都还是同一条链。
///
/// 两个方向都只按结构判断(括号未闭合 / 行尾 `.` / 行首 `.`/`)`/`,`),
/// 不扫固定行数:多扫会把下一句 `tx.commit()` 也算进来,
/// `escaped_from_tx` 看到事务变量就判定"没逃逸",真逃逸(`.execute(&pool)`)被吞掉。
///
/// 保守边界:向上收的判据是"上一行字符串外还有未闭合的括号",所以
/// `wrap(tx, sqlx::query(…))` 这种**把查询写在外层实参里**的写法会把外层实参一起
/// 收进执行器线索;外层一旦出现事务变量,逃逸判定就会保守地漏报(宁漏不猜)。
fn sql_executor(lines: &[&str], line: u32, value: &str) -> String {
    let literal_line = line.saturating_sub(1) as usize;
    if literal_line >= lines.len() {
        return String::new();
    }
    let mut start = literal_line;
    let end_of_literal = literal_line
        .saturating_add(value.matches('\n').count())
        .min(lines.len().saturating_sub(1));
    // 向上:上一行还留着没闭合的括号、以 `.` 结尾,或本行以续行符开头,才算同一条链。
    let mut guard = 0usize;
    while start > 0 && guard < MAX_WINDOW_LINES {
        let previous = lines.get(start - 1).copied().unwrap_or("");
        let current = lines.get(start).copied().unwrap_or("");
        let continues = chain_balance(previous) > 0
            || previous.trim_end().ends_with('.')
            || current.trim_start().starts_with(['.', ')', ',']);
        if !continues {
            break;
        }
        start -= 1;
        guard += 1;
    }
    let mut end = end_of_literal;
    let mut code = lines.get(start..=end).unwrap_or(&[]).join("\n");
    while end + 1 < lines.len() && end.saturating_sub(start) < MAX_WINDOW_LINES {
        let next = lines.get(end + 1).copied().unwrap_or("");
        if !chain_continues(&code, next) {
            break;
        }
        code.push('\n');
        code.push_str(next);
        end += 1;
    }
    code.chars().take(MAX_EXECUTOR_CHARS).collect()
}

/// 下一行是否仍属于同一条语句/方法链。
fn chain_continues(code: &str, next: &str) -> bool {
    if chain_balance(code) > 0 {
        return true;
    }
    if code.trim_end().ends_with('.') {
        return true;
    }
    let head = next.trim_start();
    head.starts_with('.') || head.starts_with('?')
}

/// `(`/`[` 的净开合数,字符串/模板串里的括号不计。
///
/// 执行器窗口用的是"注释已遮、字符串原样"的源码,`paren_balance` 会把
/// `"(1, 2)"` 这类字面量里的括号算进去,把一个平衡的调用判成未闭合。
fn chain_balance(text: &str) -> i32 {
    let bytes = text.as_bytes();
    let mut balance = 0i32;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' | b'\'' | b'`' => match text::read_string_literal(text, index) {
                Some(literal) => index = literal.end,
                None => index += 1,
            },
            b'(' | b'[' => {
                balance += 1;
                index += 1;
            }
            b')' | b']' => {
                balance -= 1;
                index += 1;
            }
            _ => index += 1,
        }
    }
    balance
}

/// 结构关键字:出现任意一个说明这段文本有 SQL 语法骨架
/// (`Select an item` 这类自然语言文案一个都命中不了)。
const SQL_STRUCTURAL: [&str; 25] = [
    "from",
    "into",
    "where",
    "values",
    "value",
    "set",
    "table",
    "tables",
    "join",
    "limit",
    "offset",
    "exists",
    "columns",
    "indexes",
    "databases",
    "status",
    "variables",
    "partition",
    "returning",
    "conflict",
    "union",
    "intersect",
    "except",
    "using",
    "distinct",
];

/// 这段文本是否具备 SQL 语法骨架(而不是恰好以 `select` 开头的一句英文)。
fn is_shaped_sql(statement: &str) -> bool {
    let tokens = sql_tokens(statement);
    let Some(first) = tokens.first() else {
        return false;
    };
    // 事务原语本来就是单/双 token 的短句。
    if matches!(
        first.to_ascii_lowercase().as_str(),
        "begin" | "commit" | "rollback" | "abort" | "end" | "savepoint" | "release" | "start"
    ) {
        return true;
    }
    if tokens.len() < 2 {
        return false;
    }
    tokens.iter().any(|token| {
        SQL_STRUCTURAL.contains(&token.to_ascii_lowercase().as_str())
            || matches!(token.as_str(), "(" | ")" | ",")
    }) || statement.bytes().any(|byte| byte.is_ascii_digit())
        || statement.contains('*')
        || statement.contains('=')
}

/// 按顶层 `;` 切分 SQL 语句(引号里的分号不算)。
fn split_sql_statements(value: &str) -> Vec<(usize, &str)> {
    let bytes = value.as_bytes();
    let mut statements = Vec::new();
    let mut start = 0usize;
    let mut index = 0usize;
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    while index < bytes.len() {
        if let Some(current) = quote {
            if bytes[index] == current {
                quote = None;
            }
            index += 1;
            continue;
        }
        match bytes[index] {
            b'\'' | b'"' | b'`' => {
                quote = Some(bytes[index]);
                index += 1;
            }
            b'(' => {
                depth += 1;
                index += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                index += 1;
            }
            b';' if depth == 0 => {
                push_sql_statement(value, start, index, &mut statements);
                index += 1;
                start = index;
            }
            _ => index += 1,
        }
    }
    push_sql_statement(value, start, bytes.len(), &mut statements);
    statements
}

fn push_sql_statement<'a>(
    value: &'a str,
    start: usize,
    end: usize,
    statements: &mut Vec<(usize, &'a str)>,
) {
    let Some(text) = value.get(start..end) else {
        return;
    };
    if text.trim().is_empty() {
        return;
    }
    statements.push((start, text));
}

/// SQL 词法单元:关键字/标识符/括号;字符串字面量整段跳过,注释丢掉。
fn sql_tokens(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' => {
                index += 1;
                while index < bytes.len() {
                    if bytes[index] == b'\'' {
                        if bytes.get(index + 1) == Some(&b'\'') {
                            index += 2;
                            continue;
                        }
                        index += 1;
                        break;
                    }
                    index += 1;
                }
            }
            b'"' | b'`' => {
                let quote = bytes[index];
                index += 1;
                let start = index;
                while index < bytes.len() && bytes[index] != quote {
                    index += 1;
                }
                if let Some(value) = text.get(start..index) {
                    tokens.push(value.to_string());
                }
                index = index.saturating_add(1);
            }
            b'[' => {
                let start = index + 1;
                let mut cursor = start;
                while cursor < bytes.len() && bytes[cursor] != b']' {
                    cursor += 1;
                }
                if let Some(value) = text.get(start..cursor) {
                    tokens.push(value.to_string());
                }
                index = cursor.saturating_add(1);
            }
            b'(' | b')' | b',' => {
                tokens.push((bytes[index] as char).to_string());
                index += 1;
            }
            b'-' if bytes.get(index + 1) == Some(&b'-') => {
                index = text
                    .get(index..)
                    .and_then(|rest| rest.find('\n'))
                    .map_or(bytes.len(), |offset| index + offset);
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index = text
                    .get(index + 2..)
                    .and_then(|rest| rest.find("*/"))
                    .map_or(bytes.len(), |offset| index + 2 + offset + 2);
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' => {
                let start = index;
                while index < bytes.len()
                    && (bytes[index].is_ascii_alphanumeric()
                        || matches!(bytes[index], b'_' | b'$' | b'.'))
                {
                    index += 1;
                }
                if let Some(value) = text.get(start..index) {
                    tokens.push(value.to_string());
                }
            }
            byte if byte.is_ascii_digit() => {
                while index < bytes.len()
                    && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'.')
                {
                    index += 1;
                }
            }
            _ => index += 1,
        }
    }
    tokens
}

/// 分类一条 SQL 语句;不是可核实的读/写/事务原语时返回 `None`。
fn classify_sql_statement(statement: &str) -> Option<(EffectKind, String)> {
    let tokens = sql_tokens(statement);
    let first = tokens.first()?.to_ascii_lowercase();
    let table = |keyword: &str| table_after(&tokens, keyword).unwrap_or_default();
    match first.as_str() {
        "begin" => Some((EffectKind::TxBegin, String::new())),
        "start" => {
            let second = tokens.get(1)?.to_ascii_lowercase();
            (second == "transaction").then(|| (EffectKind::TxBegin, String::new()))
        }
        "commit" | "end" => Some((EffectKind::TxCommit, String::new())),
        "rollback" | "abort" => Some((
            EffectKind::TxRollback,
            savepoint_name(&tokens).unwrap_or_default(),
        )),
        "savepoint" => Some((
            EffectKind::TxSavepoint,
            tokens.get(1).cloned().unwrap_or_default(),
        )),
        "release" => Some((
            EffectKind::TxSavepoint,
            tokens
                .get(2)
                .or_else(|| tokens.get(1))
                .cloned()
                .unwrap_or_default(),
        )),
        "select" | "show" | "explain" | "describe" | "desc" | "pragma" | "analyze" | "vacuum"
        | "table" => Some((EffectKind::DbRead, table("from"))),
        "insert" | "replace" | "merge" => Some((EffectKind::DbWrite, table("into"))),
        "update" => Some((EffectKind::DbWrite, table("update"))),
        "delete" => Some((EffectKind::DbWrite, table("from"))),
        "create" | "alter" | "drop" | "truncate" | "grant" | "revoke" => {
            Some((EffectKind::DbWrite, ddl_table(&tokens).unwrap_or_default()))
        }
        "with" => {
            let aliases = cte_aliases(&tokens);
            let writes = ["insert", "update", "delete", "merge"]
                .iter()
                .any(|keyword| {
                    tokens
                        .iter()
                        .any(|token| token.eq_ignore_ascii_case(keyword))
                });
            if writes {
                let keyword = ["insert", "update", "delete", "merge"]
                    .iter()
                    .find(|keyword| {
                        tokens
                            .iter()
                            .any(|token| token.eq_ignore_ascii_case(keyword))
                    })
                    .copied()
                    .unwrap_or("into");
                let keyword = if keyword == "delete" {
                    "from"
                } else if keyword == "insert" || keyword == "merge" {
                    "into"
                } else {
                    keyword
                };
                let name = table_after(&tokens, keyword).unwrap_or_default();
                Some((EffectKind::DbWrite, filter_cte(name, &aliases)))
            } else {
                let name = table_after(&tokens, "from").unwrap_or_default();
                Some((EffectKind::DbRead, filter_cte(name, &aliases)))
            }
        }
        _ => None,
    }
}

/// WITH 的 CTE 别名(深度 0 的 `… as (` 中的名字)。
fn cte_aliases(tokens: &[String]) -> BTreeSet<String> {
    let mut aliases = BTreeSet::new();
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        match token.as_str() {
            "(" => depth += 1,
            ")" => depth = depth.saturating_sub(1),
            _ => {
                if depth == 0
                    && token.eq_ignore_ascii_case("as")
                    && let Some(previous) = index.checked_sub(1).and_then(|at| tokens.get(at))
                {
                    aliases.insert(previous.to_ascii_lowercase());
                }
            }
        }
    }
    aliases
}

fn filter_cte(name: String, aliases: &BTreeSet<String>) -> String {
    if aliases.contains(&name.to_ascii_lowercase()) {
        String::new()
    } else {
        name
    }
}

/// `ROLLBACK TO [SAVEPOINT] name` 的保存点名。
fn savepoint_name(tokens: &[String]) -> Option<String> {
    let mut iter = tokens.iter();
    while let Some(token) = iter.next() {
        if token.eq_ignore_ascii_case("to") {
            let next = iter.next()?;
            if next.eq_ignore_ascii_case("savepoint") {
                return iter.next().cloned();
            }
            return Some(next.clone());
        }
    }
    None
}

/// 找深度 0 的关键字之后的表名并归一。
fn table_after(tokens: &[String], keyword: &str) -> Option<String> {
    let mut depth = 0usize;
    let mut index = 0usize;
    while index < tokens.len() {
        let token = tokens.get(index)?;
        match token.as_str() {
            "(" => depth += 1,
            ")" => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && token.eq_ignore_ascii_case(keyword) {
            let mut next = index + 1;
            while let Some(candidate) = tokens.get(next) {
                let lower = candidate.to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "only" | "low_priority" | "high_priority" | "ignore" | "quick" | "delayed"
                ) {
                    next += 1;
                    continue;
                }
                if candidate == "(" {
                    return None;
                }
                return canonical_table_name(candidate).or_else(|| Some(candidate.clone()));
            }
            return None;
        }
        index += 1;
    }
    None
}

/// DDL 的表名:`CREATE TABLE [IF NOT EXISTS] x`、`ALTER TABLE x`、`DROP TABLE [IF EXISTS] x`。
fn ddl_table(tokens: &[String]) -> Option<String> {
    let position = tokens
        .iter()
        .position(|token| token.eq_ignore_ascii_case("table"))?;
    let mut index = position + 1;
    while let Some(candidate) = tokens.get(index) {
        let lower = candidate.to_ascii_lowercase();
        if matches!(lower.as_str(), "if" | "not" | "exists" | "only") {
            index += 1;
            continue;
        }
        return canonical_table_name(candidate).or_else(|| Some(candidate.clone()));
    }
    None
}

// ---------------------------------------------------------------------------
// 逐行:StateMut 与 MayThrow
// ---------------------------------------------------------------------------

impl Sink {
    fn push_state(
        &mut self,
        fn_id: &str,
        line: u32,
        conditional: bool,
        scope: StateScope,
        param: Option<u16>,
        resource: String,
    ) {
        let mut fact = Fact::effect(fn_id, EffectKind::StateMut, resource, line, conditional);
        fact.scope = scope;
        fact.mutated_param = param;
        self.push(fact);
    }

    /// 字段链写方法在完整语句窗口上扫描，覆盖 `self.cache\n.write()` 等多行调用。
    fn scan_state_methods(&mut self, window: &Window) {
        let code = window.code.as_str();
        let source = window.source.as_str();
        let mut emitted: BTreeSet<(StateScope, Option<u16>, String)> = BTreeSet::new();
        let mut cursor = 0usize;
        while let Some((name, start, end)) = next_ident(code, cursor) {
            cursor = end;
            if preceded_by_member(code, start) {
                continue;
            }
            let Some(usage) = parse_field_chain(code, end) else {
                continue;
            };
            let line = window.line_at(usage.open);
            let Some(fn_id) = self.fn_id(line).map(str::to_string) else {
                continue;
            };
            let conditional = self.conditional(line);
            let method_key = usage
                .method
                .as_deref()
                .and_then(normalize)
                .unwrap_or_default();
            let Some((scope, param)) = self.method_write_scope(line, name, &method_key) else {
                continue;
            };
            let Some(method) = usage.method else {
                continue;
            };
            let Some(key) = normalize(&method) else {
                continue;
            };
            if !is_write_method(&key) {
                continue;
            }
            // `replace` 有两条互斥的签名:`Cell`/`Option`/`RefCell` 的 `replace(v)` 是单参数
            // 原地写,而 `String`/`str` 的 `replace(from, to)` 返回新字符串、不动接收者。
            // 只按方法名放行会把后者误记成 `StateMut`,按实参个数收窄。
            if key == "replace" && arg_count(self.language, code, usage.open) != Some(1) {
                continue;
            }
            let scope = refine_scope(scope, &usage.field);
            if usage.field.is_empty() && scope == StateScope::SelfField {
                continue;
            }
            // 同一次调用已经作为缓存读写计入 Cache* 时,不再重复记 StateMut。
            let chain = if usage.field.is_empty() {
                name.to_string()
            } else {
                format!("{name}.{}", usage.field)
            };
            if cache::classify_method(Some(&chain), &method).is_some() {
                continue;
            }
            let resource = if usage.field.is_empty() {
                first_literal_arg(self.language, code, source, usage.open).unwrap_or_default()
            } else {
                usage.field
            };
            if emitted.insert((scope, param, resource.clone())) {
                self.push_state(&fn_id, line, conditional, scope, param, resource);
            }
        }
    }

    /// 局部 StateMut:赋值目标与语言特有的上下文写入。
    fn scan_state_line(&mut self, line: u32, code: &str, source: &str) {
        let Some(fn_id) = self.fn_id(line).map(str::to_string) else {
            return;
        };
        let conditional = self.conditional(line);
        let mut emitted: BTreeSet<(StateScope, Option<u16>, String)> = BTreeSet::new();
        for eq in assignment_sites(code) {
            // 参数默认值(`constructor(x = …)`)与关键字参数不是状态变更。
            if paren_depth_at(code, eq) > 0 {
                continue;
            }
            let Some(lvalue) = parse_lvalue(code, eq) else {
                continue;
            };
            if looks_like_declaration(code, lvalue.start) {
                continue;
            }
            let Some((scope, param)) = self.root_scope(line, &lvalue.root) else {
                continue;
            };
            // 形参的**纯重赋值**(`req = None`、`count = 0`、`count += 1`)只改本函数的
            // 绑定,看不到调用方;`param.field = …`、`param[i] = …`、`*param = …` 才逃逸。
            if scope == StateScope::Param
                && lvalue.field.is_empty()
                && !lvalue.subscript
                && !lvalue.deref
            {
                continue;
            }
            let scope = refine_scope(scope, &lvalue.field);
            let resource = if lvalue.field.is_empty() {
                bracket_key(code, source, &lvalue.root).unwrap_or_default()
            } else {
                lvalue.field
            };
            if emitted.insert((scope, param, resource.clone())) {
                self.push_state(&fn_id, line, conditional, scope, param, resource);
            }
        }
        self.scan_state_special(&fn_id, line, code, source, conditional, &mut emitted);
    }

    /// 语言特有的上下文写入:Go `c.Set`/`context.WithValue`/`atomic.*`、
    /// Java `System.setProperty`/`request.getSession().setAttribute`。
    fn scan_state_special(
        &mut self,
        fn_id: &str,
        line: u32,
        code: &str,
        source: &str,
        conditional: bool,
        emitted: &mut BTreeSet<(StateScope, Option<u16>, String)>,
    ) {
        for call in text::calls_in(self.language, code) {
            let Some(name) = normalize(&call.name) else {
                continue;
            };
            let receiver = call.receiver.as_deref().unwrap_or("").to_ascii_lowercase();
            let mut push =
                |sink: &mut Self, scope: StateScope, param: Option<u16>, resource: String| {
                    if emitted.insert((scope, param, resource.clone())) {
                        sink.push_state(fn_id, line, conditional, scope, param, resource);
                    }
                };
            if self.language == Language::Go && name == "withvalue" && receiver.contains("context")
            {
                let args = text::split_args_in(self.language, code, call.open).unwrap_or_default();
                let resource = args
                    .get(1)
                    .and_then(|span| text::literal_arg(source, *span))
                    .unwrap_or_default();
                push(self, StateScope::ReqContext, None, resource);
                continue;
            }
            if self.language == Language::Go
                && receiver.contains("atomic")
                && is_atomic_write(&name)
            {
                let args = text::split_args_in(self.language, code, call.open).unwrap_or_default();
                let Some(first) = args.first() else {
                    continue;
                };
                let Some(target) = code.get(first.0..first.1) else {
                    continue;
                };
                let target = target.trim().trim_start_matches('&');
                let Some((root, field)) = split_root_field(target) else {
                    continue;
                };
                if let Some((scope, param)) = self.root_scope(line, &root) {
                    push(self, scope, param, field);
                }
                continue;
            }
            if self.language == Language::Java
                && name == "setproperty"
                && receiver.contains("system")
            {
                let args = text::split_args_in(self.language, code, call.open).unwrap_or_default();
                let resource = args
                    .first()
                    .and_then(|span| text::literal_arg(source, *span))
                    .unwrap_or_default();
                push(self, StateScope::GlobalStatic, None, resource);
                continue;
            }
            if self.language == Language::Java
                && matches!(name.as_str(), "setattribute" | "removeattribute")
                && code.contains("getSession()")
            {
                let args = text::split_args_in(self.language, code, call.open).unwrap_or_default();
                let resource = args
                    .first()
                    .and_then(|span| text::literal_arg(source, *span))
                    .unwrap_or_default();
                push(self, StateScope::Session, None, resource);
            }
        }
    }

    /// 可能抛出的事实。
    fn scan_throw_line(&mut self, line: u32, code: &str) {
        let Some(fn_id) = self.fn_id(line).map(str::to_string) else {
            return;
        };
        let conditional = self.conditional(line);
        match self.language {
            Language::Rust => self.throw_rust(&fn_id, line, code, conditional),
            Language::Go => self.throw_go(&fn_id, line, code, conditional),
            Language::Java => self.throw_java(&fn_id, line, code, conditional),
            Language::Python => self.throw_python(&fn_id, line, code, conditional),
            _ => self.throw_ts(&fn_id, line, code, conditional),
        }
    }

    fn throw_rust(&mut self, fn_id: &str, line: u32, code: &str, conditional: bool) {
        for (name, _) in macros(code) {
            let Some(key) = normalize(&name) else {
                continue;
            };
            // 键是 `normalize` 之后的形式(`_` 已去掉),`assert_eq!` → `asserteq`。
            let error = match key.as_str() {
                "panic" | "unreachable" | "todo" | "unimplemented" | "assert" | "asserteq"
                | "assertne" | "debugassert" | "debugasserteq" | "debugassertne"
                | "assertmatches" | "panicany" => "panic",
                "bail" | "ensure" | "anyhow" => "bail",
                _ => continue,
            };
            self.push_throw(MayThrowFact {
                fn_id: fn_id.to_string(),
                error_type: error.to_string(),
                http_status: None,
                file: String::new(),
                line,
                conditional,
            });
        }
        for call in text::calls_in(self.language, code) {
            let Some(key) = normalize(&call.name) else {
                continue;
            };
            if matches!(
                key.as_str(),
                "unwrap" | "expect" | "unwraperr" | "expecterr" | "panic"
            ) {
                self.push_throw(MayThrowFact {
                    fn_id: fn_id.to_string(),
                    error_type: "panic".to_string(),
                    http_status: None,
                    file: String::new(),
                    line,
                    conditional,
                });
            }
        }
        if has_question_operator(code) {
            self.push_throw(MayThrowFact {
                fn_id: fn_id.to_string(),
                error_type: "?".to_string(),
                http_status: None,
                file: String::new(),
                line,
                conditional,
            });
        }
        if code.trim_start().starts_with("return") && code.contains("Err(") {
            self.push_throw(MayThrowFact {
                fn_id: fn_id.to_string(),
                error_type: "Err".to_string(),
                http_status: None,
                file: String::new(),
                line,
                conditional,
            });
        }
    }

    fn throw_go(&mut self, fn_id: &str, line: u32, code: &str, conditional: bool) {
        for call in text::calls_in(self.language, code) {
            let Some(key) = normalize(&call.name) else {
                continue;
            };
            let receiver = call.receiver.as_deref().unwrap_or("").to_ascii_lowercase();
            let error = match key.as_str() {
                "panic" => "panic",
                "fatal" | "fatalf" | "fatalln" if receiver.contains("log") => "Fatal",
                "exit" if receiver.contains("os") => "Exit",
                _ => continue,
            };
            self.push_throw(MayThrowFact {
                fn_id: fn_id.to_string(),
                error_type: error.to_string(),
                http_status: None,
                file: String::new(),
                line,
                conditional,
            });
        }
        let trimmed = code.trim_start();
        if trimmed.starts_with("return")
            && (contains_word(trimmed, "err") || trimmed.contains("errors."))
        {
            self.push_throw(MayThrowFact {
                fn_id: fn_id.to_string(),
                error_type: "error".to_string(),
                http_status: None,
                file: String::new(),
                line,
                conditional,
            });
        }
    }

    fn throw_java(&mut self, fn_id: &str, line: u32, code: &str, conditional: bool) {
        if let Some(at) = find_word(code, "throw")
            && let Some(error) = ident_chain_after(code, at + 5)
        {
            self.push_throw(MayThrowFact {
                fn_id: fn_id.to_string(),
                error_type: error,
                http_status: None,
                file: String::new(),
                line,
                conditional,
            });
        }
        for call in text::calls_in(self.language, code) {
            let Some(key) = normalize(&call.name) else {
                continue;
            };
            let error = match key.as_str() {
                "orelsethrow" => "orElseThrow",
                "requirenonnull" => "NullPointerException",
                "checkargument" | "checknotnull" => "IllegalArgumentException",
                "checkstate" => "IllegalStateException",
                _ => continue,
            };
            self.push_throw(MayThrowFact {
                fn_id: fn_id.to_string(),
                error_type: error.to_string(),
                http_status: None,
                file: String::new(),
                line,
                conditional,
            });
        }
        if let Some(at) = find_word(code, "throws") {
            for error in exception_list(code, at + 6) {
                self.push_throw(MayThrowFact {
                    fn_id: fn_id.to_string(),
                    error_type: error,
                    http_status: None,
                    file: String::new(),
                    line,
                    conditional,
                });
            }
        }
    }

    fn throw_python(&mut self, fn_id: &str, line: u32, code: &str, conditional: bool) {
        if let Some(at) = find_word(code, "raise") {
            let error = ident_chain_after(code, at + 5).unwrap_or_else(|| "raise".to_string());
            let status = (error == "HTTPException")
                .then(|| status_code(code, "status_code"))
                .flatten();
            self.push_throw(MayThrowFact {
                fn_id: fn_id.to_string(),
                error_type: error,
                http_status: status,
                file: String::new(),
                line,
                conditional,
            });
        }
        for call in text::calls_in(self.language, code) {
            let Some(key) = normalize(&call.name) else {
                continue;
            };
            if key == "abort" {
                let status = status_code(code, "abort");
                self.push_throw(MayThrowFact {
                    fn_id: fn_id.to_string(),
                    error_type: "abort".to_string(),
                    http_status: status,
                    file: String::new(),
                    line,
                    conditional,
                });
            }
            if key == "httpexception" {
                let status = status_code(code, "status_code");
                self.push_throw(MayThrowFact {
                    fn_id: fn_id.to_string(),
                    error_type: "HTTPException".to_string(),
                    http_status: status,
                    file: String::new(),
                    line,
                    conditional,
                });
            }
        }
        if code.trim_start().starts_with("assert ") {
            self.push_throw(MayThrowFact {
                fn_id: fn_id.to_string(),
                error_type: "AssertionError".to_string(),
                http_status: None,
                file: String::new(),
                line,
                conditional,
            });
        }
        if code.contains("sys.exit(") {
            self.push_throw(MayThrowFact {
                fn_id: fn_id.to_string(),
                error_type: "SystemExit".to_string(),
                http_status: None,
                file: String::new(),
                line,
                conditional,
            });
        }
    }

    fn throw_ts(&mut self, fn_id: &str, line: u32, code: &str, conditional: bool) {
        if let Some(at) = find_word(code, "throw") {
            let error = ident_chain_after(code, at + 5).unwrap_or_else(|| "throw".to_string());
            self.push_throw(MayThrowFact {
                fn_id: fn_id.to_string(),
                error_type: error,
                http_status: None,
                file: String::new(),
                line,
                conditional,
            });
        }
        if code.contains("process.exit(") {
            self.push_throw(MayThrowFact {
                fn_id: fn_id.to_string(),
                error_type: "process.exit".to_string(),
                http_status: None,
                file: String::new(),
                line,
                conditional,
            });
        }
    }

    /// Spring `@Transactional`:`propagation` 七种全部建模,作用在下方的方法上。
    fn scan_spring_transactional(&mut self, code_lines: &[&str], masked_lines: &[&str]) {
        for (offset, line) in code_lines.iter().enumerate() {
            if find_word(line, "@Transactional").is_none() {
                continue;
            }
            let line_no = u32::try_from(offset.saturating_add(1)).unwrap_or(u32::MAX);
            let Some(target) = self.spring_target(code_lines, line_no) else {
                continue;
            };
            // 注解里的字符串(`rollbackForClassName = "java.io.IOException"`)要在屏蔽注释、
            // 保留字面量的视图里读;`@Transactional` 识别本身仍走代码视图。
            let annotation = join_annotation(masked_lines, offset);
            let propagation = parse_propagation(&annotation);
            let conditional = self.conditional(line_no);
            let mut fact = Fact::effect(
                &target,
                EffectKind::TxBegin,
                String::new(),
                line_no,
                conditional,
            );
            fact.propagation = propagation;
            fact.transaction_id = Some(target);
            // Spring 默认:普通返回由代理提交,受检异常不回滚;显式规则覆盖默认。
            fact.checked_exception_commits = true;
            fact.auto_commit_on_return = true;
            fact.rollback_for = exception_rules(&annotation, "rollbackFor");
            fact.no_rollback_for = exception_rules(&annotation, "noRollbackFor");
            self.push(fact);
        }
    }

    /// 注解下方最近的函数/方法;类级注解(下一个声明是 class/interface)不猜。
    fn spring_target(&self, code_lines: &[&str], line: u32) -> Option<String> {
        if let Some(span) = self.index.at(line) {
            return Some(span.id.clone());
        }
        let span = self.index.next_after(line)?;
        if span.start.saturating_sub(line) > MAX_ANNOTATION_GAP {
            return None;
        }
        let from = line.saturating_sub(1) as usize;
        let to = (span.start.saturating_sub(1) as usize).min(code_lines.len());
        if code_lines
            .get(from..to)
            .unwrap_or(&[])
            .iter()
            .any(|candidate| declares_type(candidate))
        {
            return None;
        }
        Some(span.id.clone())
    }
}

// ---------------------------------------------------------------------------
// 逐行形态判断辅助
// ---------------------------------------------------------------------------

/// 一个接收链的解析结果:`self.cache.borrow_mut()` → field=`cache`、method=`borrow_mut`。
struct Usage {
    field: String,
    method: Option<String>,
    open: usize,
}

/// 字段路径上的写方法(归一化后:小写、无分隔符)。
const WRITE_METHODS: &[&str] = &[
    "insert",
    "push",
    "pushback",
    "pushfront",
    "pop",
    "popback",
    "popfront",
    "remove",
    "retain",
    "clear",
    "extend",
    "append",
    "prepend",
    "truncate",
    "drain",
    "swap",
    "sort",
    "sortby",
    "sortbykey",
    "sortunstable",
    "fill",
    "set",
    "put",
    "add",
    "delete",
    "del",
    "update",
    "write",
    "trywrite",
    "borrowmut",
    "getmut",
    "derefmut",
    "lock",
    "store",
    "fetchadd",
    "fetchsub",
    "fetchor",
    "fetchand",
    "fetchxor",
    "fetchmax",
    "fetchmin",
    "compareexchange",
    "compareexchangeweak",
    "compareandswap",
    "increment",
    "decrement",
    "setattribute",
    "removeattribute",
    "invalidate",
    "cookie",
    "header",
    "setheader",
    "setcookie",
    "entry",
    "orinsert",
    "orinsertwith",
    "getorinsert",
    "getorinsertwith",
    "splice",
    "resize",
    "dedup",
    "reserve",
    "shrinktofit",
    "splitoff",
    "shift",
    "unshift",
    "assign",
    // 原地替换:`Cell::replace(v)`/`Option::replace(v)`/`RefCell::replace(v)`。
    // 两参数的 `String::replace(from, to)` 返回新值,由调用点按实参个数排除。
    "replace",
];

fn is_write_method(key: &str) -> bool {
    WRITE_METHODS.contains(&key)
}

/// 会不会穿透 `&T` 写共享状态(Rust 内部可变性)。
fn is_interior_mutability_method(key: &str) -> bool {
    matches!(
        key,
        "borrowmut"
            | "getmut"
            | "lock"
            | "write"
            | "trywrite"
            | "store"
            | "set"
            | "replace"
            | "swap"
            | "fetchadd"
            | "fetchsub"
            | "fetchor"
            | "fetchand"
            | "fetchxor"
            | "fetchmax"
            | "fetchmin"
            | "compareexchange"
            | "compareexchangeweak"
            | "compareandswap"
            | "getorinsert"
            | "getorinsertwith"
            | "orinsert"
            | "orinsertwith"
            | "entry"
    )
}

/// `req.session.*` 落到 Session,其余请求上下文仍是 ReqContext。
fn refine_scope(scope: StateScope, field: &str) -> StateScope {
    if scope == StateScope::ReqContext
        && (field == "session" || field.starts_with("session.") || field.starts_with("session["))
    {
        return StateScope::Session;
    }
    scope
}

/// 一行里所有赋值运算符(排除 `==`/`!=`/`<=`/`>=`/`=>`)。
fn assignment_sites(code: &str) -> Vec<usize> {
    let bytes = code.as_bytes();
    let mut sites = Vec::new();
    for index in 0..bytes.len() {
        if bytes[index] != b'=' {
            continue;
        }
        let previous = index.checked_sub(1).and_then(|at| bytes.get(at)).copied();
        let next = bytes.get(index + 1).copied();
        if matches!(previous, Some(b'=' | b'!' | b'<' | b'>' | b':')) {
            continue;
        }
        if matches!(next, Some(b'=' | b'>')) {
            continue;
        }
        sites.push(index);
    }
    sites
}

/// 该字节处还有几层未闭合的 `(`。
fn paren_depth_at(code: &str, at: usize) -> i32 {
    let mut depth = 0i32;
    for byte in code.as_bytes().iter().take(at) {
        match byte {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
    }
    depth.max(0)
}

/// 一个赋值目标:`self.cache[k] = …` → 根 `self`、字段 `cache`、有下标。
struct Lvalue {
    root: String,
    /// 根之后的字段路径(去掉下标)。
    field: String,
    /// 根标识符的起始字节。
    start: usize,
    /// 目标带 `[…]` 下标(写的是容器元素,不是重绑定)。
    subscript: bool,
    /// 目标带 `*` 解引用(`*out = …`)。
    deref: bool,
}

/// 解析 `=` 左侧的被写目标。
fn parse_lvalue(code: &str, eq: usize) -> Option<Lvalue> {
    let bytes = code.as_bytes();
    let mut index = skip_spaces_backward(code, eq);
    // 复合赋值 `+=`/`-=`/`*=`…:跳过紧邻 `=` 的运算符。
    while index > 0
        && matches!(
            bytes[index - 1],
            b'+' | b'-' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^'
        )
    {
        index = skip_spaces_backward(code, index - 1);
    }
    let mut segments: Vec<String> = Vec::new();
    let mut root_start = 0usize;
    let mut subscript = false;
    loop {
        if index == 0 {
            break;
        }
        match bytes[index - 1] {
            b']' => {
                subscript = true;
                index = matching_bracket_backward(code, index - 1)?;
                continue;
            }
            byte if is_ident_byte(byte) => {
                let (name, start) = read_ident_backward(code, index)?;
                root_start = start;
                segments.push(name);
                index = skip_spaces_backward(code, start);
                if index > 0 && bytes[index - 1] == b'.' {
                    index -= 1;
                    continue;
                }
                break;
            }
            _ => break,
        }
    }
    if segments.is_empty() {
        return None;
    }
    segments.reverse();
    let root = segments.first()?.clone();
    let before = skip_spaces_backward(code, root_start);
    let deref = before > 0 && bytes[before - 1] == b'*';
    Some(Lvalue {
        root,
        field: segments[1..].join("."),
        start: root_start,
        subscript,
        deref,
    })
}

/// 赋值左侧是不是变量/字段声明(`let mut x`、`Type x`、`const x`),声明不算状态变更。
fn looks_like_declaration(code: &str, root_start: usize) -> bool {
    let before = skip_spaces_backward(code, root_start);
    if before == 0 {
        return false;
    }
    let byte = code.as_bytes()[before - 1];
    matches!(byte, b'>' | b']') || is_ident_byte(byte)
}

fn read_ident_backward(code: &str, end: usize) -> Option<(String, usize)> {
    let bytes = code.as_bytes();
    let mut start = end;
    while start > 0 && is_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    if start == end {
        return None;
    }
    let name = code.get(start..end)?;
    if name
        .as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    Some((name.to_string(), start))
}

fn matching_bracket_backward(code: &str, close: usize) -> Option<usize> {
    let bytes = code.as_bytes();
    let mut depth = 0usize;
    let mut index = close.saturating_add(1);
    while index > 0 {
        index -= 1;
        match bytes[index] {
            b']' => depth += 1,
            b'[' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn matching_bracket_forward(code: &str, open: usize) -> Option<usize> {
    let bytes = code.as_bytes();
    let mut depth = 0usize;
    let mut index = open;
    while index < bytes.len() {
        match bytes[index] {
            b'[' => depth += 1,
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// `session["user"] = …` 的键资源。
fn bracket_key(code: &str, source: &str, root: &str) -> Option<String> {
    let start = find_word(code, root)?;
    let index = skip_spaces(code, start + root.len());
    if code.as_bytes().get(index) != Some(&b'[') {
        return None;
    }
    let close = matching_bracket_forward(code, index)?;
    let inner = code.get(index + 1..close)?;
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return None;
    }
    let leading = inner.len().saturating_sub(inner.trim_start().len());
    let span = (
        index.saturating_add(1).saturating_add(leading),
        index
            .saturating_add(1)
            .saturating_add(leading)
            .saturating_add(trimmed.len()),
    );
    text::literal_arg(source, span)
}

/// 下一个标识符(不含字符串:调用方传入的是代码视图)。
fn next_ident(code: &str, cursor: usize) -> Option<(&str, usize, usize)> {
    let bytes = code.as_bytes();
    let mut index = cursor;
    while index < bytes.len() {
        if (bytes[index].is_ascii_alphabetic() || matches!(bytes[index], b'_' | b'$'))
            && let Some((name, end)) = text::read_ident(code, index)
        {
            return Some((name, index, end));
        }
        index += 1;
    }
    None
}

/// 标识符前面是否已经是成员访问(`foo.self` 不该被当成 `self`)。
fn preceded_by_member(code: &str, start: usize) -> bool {
    match start
        .checked_sub(1)
        .and_then(|at| code.as_bytes().get(at))
        .copied()
    {
        Some(b'.') | Some(b':') => true,
        Some(byte) => is_ident_byte(byte),
        None => false,
    }
}

/// 解析根标识符之后的字段链;遇到 `(` 收尾时返回方法名,否则返回字段路径。
fn parse_field_chain(code: &str, start: usize) -> Option<Usage> {
    let bytes = code.as_bytes();
    let mut index = start;
    let mut segments: Vec<String> = Vec::new();
    loop {
        index = skip_spaces(code, index);
        let byte = match bytes.get(index).copied() {
            Some(byte) => byte,
            None => break,
        };
        match byte {
            b'.' => {
                let Some((name, end)) = text::read_ident(code, index + 1) else {
                    break;
                };
                let after = skip_spaces(code, end);
                if bytes.get(after) == Some(&b'(') {
                    return Some(Usage {
                        field: segments.join("."),
                        method: Some(name.to_string()),
                        open: after,
                    });
                }
                segments.push(name.to_string());
                index = after;
            }
            b'[' => {
                index = matching_bracket_forward(code, index)?.saturating_add(1);
            }
            _ => break,
        }
    }
    if segments.is_empty() {
        return None;
    }
    Some(Usage {
        field: segments.join("."),
        method: None,
        open: 0,
    })
}

/// 调用实参里的第一个字面量(用于 `setAttribute("k", …)`/`c.Set("k", …)` 的键资源)。
fn first_literal_arg(language: Language, code: &str, source: &str, open: usize) -> Option<String> {
    let args = text::split_args_in(language, code, open)?;
    args.iter()
        .find_map(|span| text::literal_arg(source, *span))
        .map(|value| value.trim().to_string())
}

/// 调用的实参个数(`split_args` 看不全时按 `None` 处理,调用方保守放弃)。
fn arg_count(language: Language, code: &str, open: usize) -> Option<usize> {
    if open == 0 {
        return None;
    }
    text::split_args_in(language, code, open).map(|spans| spans.len())
}

fn is_atomic_write(key: &str) -> bool {
    key.starts_with("add")
        || key.starts_with("store")
        || key.starts_with("swap")
        || key.starts_with("compareandswap")
        || key.starts_with("compareexchange")
}

/// `root.field` → (root, field)。
fn split_root_field(text: &str) -> Option<(String, String)> {
    let (root, end) = text::read_ident(text, 0)?;
    let usage = parse_field_chain(text, end)?;
    if usage.field.is_empty() {
        return None;
    }
    Some((root.to_string(), usage.field))
}

/// 一行里的宏调用名(`panic!`、`assert_eq!`…)。
fn macros(code: &str) -> Vec<(String, usize)> {
    let bytes = code.as_bytes();
    let mut found = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if (bytes[index].is_ascii_alphabetic() || bytes[index] == b'_')
            && let Some((name, end)) = text::read_ident(code, index)
        {
            let after = skip_spaces(code, end);
            if bytes.get(after) == Some(&b'!') {
                found.push((name.to_string(), index));
                index = after + 1;
                continue;
            }
            index = end;
            continue;
        }
        index += 1;
    }
    found
}

/// Rust `?` 运算符(排除 `?Sized` 这类绑定)。
fn has_question_operator(code: &str) -> bool {
    let bytes = code.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'?' {
            continue;
        }
        let previous = code
            .get(..index)
            .map(|head| head.trim_end().as_bytes().last().copied())
            .unwrap_or(None);
        if previous
            .is_some_and(|byte| is_ident_byte(byte) || matches!(byte, b')' | b']' | b'"' | b'\''))
        {
            return true;
        }
    }
    false
}

/// `throw new XxxException(` / `raise Xxx(` 之后最后的标识符段。
fn ident_chain_after(code: &str, at: usize) -> Option<String> {
    let mut cursor = skip_spaces(code, at);
    // `throw new X(…)` / `throw await X(…)` / `throw await new X(…)`。
    while let Some(rest) = code.get(cursor..) {
        if rest.starts_with("new ") {
            cursor = skip_spaces(code, cursor + 4);
        } else if rest.starts_with("await ") {
            cursor = skip_spaces(code, cursor + 6);
        } else {
            break;
        }
    }
    let (_, mut end) = text::read_ident(code, cursor)?;
    let mut last = code.get(cursor..end)?.to_string();
    let bytes = code.as_bytes();
    loop {
        let after = skip_spaces(code, end);
        let separator = if bytes.get(after) == Some(&b'.') {
            1
        } else if code.get(after..).is_some_and(|rest| rest.starts_with("::")) {
            2
        } else {
            break;
        };
        let next_start = skip_spaces(code, after + separator);
        let Some((next, next_end)) = text::read_ident(code, next_start) else {
            break;
        };
        last = next.to_string();
        end = next_end;
    }
    Some(last)
}

/// Java `throws A, B` 的异常类型列表。
fn exception_list(code: &str, at: usize) -> Vec<String> {
    let tail = code.get(at..).unwrap_or("");
    tail.split(',')
        .filter_map(|part| {
            let part = part.trim().trim_end_matches(['{', ';', ')', ' ', '\n']);
            let last = part.rsplit(['.', ':']).next()?.trim();
            (text::is_ident(last)
                && last
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_uppercase()))
            .then(|| last.to_string())
        })
        .collect()
}

/// `abort(404)` / `status_code=403` 这类状态码提示。
fn status_code(code: &str, keyword: &str) -> Option<u16> {
    if !keyword.is_empty()
        && let Some(at) = find_word(code, keyword)
    {
        let tail = code.get(at..).unwrap_or("");
        if let Some(after) = tail.find(['=', '(']) {
            let digits: String = tail
                .get(after + 1..)
                .unwrap_or("")
                .trim_start()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if let Ok(status) = digits.parse::<u16>() {
                return Some(status);
            }
        }
    }
    let tail: String = code
        .chars()
        .skip_while(|ch| !ch.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    tail.parse::<u16>().ok()
}

/// 大小写不敏感的整词查找。
fn contains_word(haystack: &str, needle: &str) -> bool {
    find_word(&haystack.to_ascii_lowercase(), &needle.to_ascii_lowercase()).is_some()
}

// ---------------------------------------------------------------------------
// Spring 注解
// ---------------------------------------------------------------------------

/// 把注解行及其续行拼成一段(括号未闭合时继续吞行)。
fn join_annotation(code_lines: &[&str], offset: usize) -> String {
    let mut text = String::new();
    for index in offset..offset.saturating_add(12) {
        let Some(line) = code_lines.get(index) else {
            break;
        };
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(line);
        if paren_balance(&text) <= 0 {
            break;
        }
    }
    text
}

/// `@Transactional` 的传播行为;缺省按 Spring 默认 `REQUIRED`。
/// 读 `@Transactional` 上的异常规则属性(`rollbackFor`/`rollbackForClassName` 等)。
///
/// 支持 `rollbackFor = IOException.class`、`{IOException.class, SQLException.class}` 与
/// `rollbackForClassName = "java.io.IOException"`;只保留简单类名,顺序稳定。
fn exception_rules(annotation: &str, attribute: &str) -> Vec<String> {
    let mut names = Vec::new();
    for (start, end) in annotation_items(annotation) {
        let item = annotation.get(start..end).unwrap_or("").trim();
        let Some((name, value)) = item.split_once('=') else {
            continue;
        };
        let key = name.trim();
        let matched = key.eq_ignore_ascii_case(attribute)
            || key.eq_ignore_ascii_case(&format!("{attribute}ClassName"));
        if !matched {
            continue;
        }
        names.extend(exception_names(value));
    }
    names.sort();
    names.dedup();
    names
}

/// 注解实参按顶层逗号切成 `(起点, 终点)`;只认第一个括号组。
fn annotation_items(annotation: &str) -> Vec<(usize, usize)> {
    let Some(open) = annotation.find('(') else {
        return Vec::new();
    };
    let mut items = Vec::new();
    let mut depth = 0i32;
    let mut braces = 0i32;
    let mut start = open + 1;
    for (offset, byte) in annotation.bytes().enumerate().skip(open) {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    if offset > start {
                        items.push((start, offset));
                    }
                    return items;
                }
            }
            // `rollbackFor = {A.class, B.class}` 里的逗号属于数组字面量,不能切属性。
            b'{' => braces += 1,
            b'}' => braces -= 1,
            b',' if depth == 1 && braces == 0 => {
                items.push((start, offset));
                start = offset + 1;
            }
            _ => {}
        }
    }
    items
}

/// 从属性值里抽异常简单类名:`IOException.class` / `{A.class, B.class}` / `"java.io.IOException"`。
fn exception_names(value: &str) -> Vec<String> {
    let mut names = Vec::new();
    for token in value.split(|c: char| matches!(c, '{' | '}' | ',') || c.is_whitespace()) {
        let token = token.trim_matches(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'));
        if token.is_empty() {
            continue;
        }
        let candidate = token.strip_suffix(".class").unwrap_or(token);
        let simple = candidate.rsplit('.').next().unwrap_or(candidate).trim();
        if text::is_ident(simple) && simple.chars().next().is_some_and(|c| c.is_uppercase()) {
            names.push(simple.to_string());
        }
    }
    names
}

fn parse_propagation(text: &str) -> TxPropagation {
    let Some(at) = find_word(text, "propagation") else {
        return TxPropagation::Required;
    };
    let tail = text.get(at..).unwrap_or("");
    for part in tail.split(['=', '(', ')', ',', ' ', '\n']) {
        let part = part.trim_matches(|c| matches!(c, '"' | '\'' | '`'));
        let token = part.rsplit('.').next().unwrap_or(part);
        if let Some(propagation) = propagation_from_token(token) {
            return propagation;
        }
    }
    TxPropagation::Required
}

fn propagation_from_token(token: &str) -> Option<TxPropagation> {
    Some(match token.trim().to_ascii_uppercase().as_str() {
        "REQUIRED" => TxPropagation::Required,
        "REQUIRES_NEW" => TxPropagation::RequiresNew,
        "NESTED" => TxPropagation::Nested,
        "MANDATORY" => TxPropagation::Mandatory,
        "NEVER" => TxPropagation::Never,
        "NOT_SUPPORTED" => TxPropagation::NotSupported,
        "SUPPORTS" => TxPropagation::Supports,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// 全局静态与线程局部变量
// ---------------------------------------------------------------------------

/// 文件级可变状态名:`static`/`var`/类级 `static`/模块级 `let`。
fn collect_statics(language: Language, code_lines: &[&str], index: &FnIndex) -> BTreeSet<String> {
    let mut statics = BTreeSet::new();
    for (offset, line) in code_lines.iter().enumerate() {
        let trimmed = line.trim_start();
        let indented = trimmed.len() != line.len();
        let line_no = u32::try_from(offset.saturating_add(1)).unwrap_or(u32::MAX);
        match language {
            Language::Rust => {
                let rest = trimmed
                    .strip_prefix("pub(crate) ")
                    .or_else(|| trimmed.strip_prefix("pub "))
                    .unwrap_or(trimmed);
                if let Some(rest) = rest.strip_prefix("static ") {
                    let rest = rest.strip_prefix("mut ").unwrap_or(rest);
                    if let Some((name, _)) = text::read_ident(rest, 0) {
                        statics.insert(name.to_string());
                    }
                }
            }
            Language::Go => {
                if !indented
                    && let Some(rest) = trimmed.strip_prefix("var ")
                    && let Some((name, _)) = text::read_ident(rest, 0)
                {
                    statics.insert(name.to_string());
                }
            }
            Language::Java => {
                // Java 的类字段本来就缩进在类体里,不能因为缩进就跳过;方法体里的
                // 行没有 `static` 字段声明(局部变量不能 static),按函数归属排除。
                if trimmed.starts_with("import ") || index.at(line_no).is_some() {
                    continue;
                }
                let Some(before) = trimmed.split(['=', ';']).next() else {
                    continue;
                };
                if !contains_word(before, "static") {
                    continue;
                }
                let Some(name) = before.split_whitespace().next_back() else {
                    continue;
                };
                // `static void main(...)`、`static { … }` 不是字段。
                if !text::is_ident(name) {
                    continue;
                }
                statics.insert(name.to_string());
            }
            Language::Python => {
                if indented {
                    continue;
                }
                if let Some((name, end)) = text::read_ident(trimmed, 0) {
                    let rest = trimmed.get(end..).unwrap_or("").trim_start();
                    if rest.starts_with('=') && !rest.starts_with("==") {
                        statics.insert(name.to_string());
                    }
                }
            }
            _ => {
                if indented {
                    continue;
                }
                for prefix in ["let ", "const ", "var "] {
                    if let Some(rest) = trimmed.strip_prefix(prefix)
                        && let Some((name, _)) = text::read_ident(rest, 0)
                    {
                        statics.insert(name.to_string());
                    }
                }
            }
        }
    }
    statics
}

/// Java `ThreadLocal<T> name` 声明的变量名。
fn collect_thread_locals(language: Language, code_lines: &[&str]) -> BTreeSet<String> {
    let mut locals = BTreeSet::new();
    if language != Language::Java {
        return locals;
    }
    for line in code_lines {
        let Some(at) = line.find("ThreadLocal") else {
            continue;
        };
        let tail = line.get(at + "ThreadLocal".len()..).unwrap_or("");
        let Some(close) = tail.find('>') else {
            continue;
        };
        let rest = tail.get(close + 1..).unwrap_or("").trim_start();
        if let Some((name, _)) = text::read_ident(rest, 0) {
            locals.insert(name.to_string());
        }
    }
    locals
}

// ---------------------------------------------------------------------------
// 收尾
// ---------------------------------------------------------------------------

/// Python DB-API（psycopg2/sqlite3 等）默认不开 autocommit：显式 `conn.commit()` /
/// `rollback()` 关闭的是由本函数第一条数据库语句隐式开启的事务。源码里没有
/// `begin()` 时，在最早的无条件数据库操作前补一条隐式 `TxBegin`，供 ICFG 推导
/// `tx_scope`；有显式 begin 或没有 commit/rollback 的函数一律不补。
fn synthesize_python_implicit_transaction(group: &mut Vec<Fact>, fn_id: &str) {
    if group.iter().any(|fact| fact.kind == EffectKind::TxBegin) {
        return;
    }
    let has_end = group
        .iter()
        .any(|fact| matches!(fact.kind, EffectKind::TxCommit | EffectKind::TxRollback));
    if !has_end {
        return;
    }
    let Some(first) = group
        .iter()
        .filter(|fact| {
            !fact.conditional && matches!(fact.kind, EffectKind::DbRead | EffectKind::DbWrite)
        })
        .min_by_key(|fact| (fact.line, fact.kind, fact.resource.as_str()))
        .map(|fact| fact.line)
    else {
        return;
    };
    let mut begin = Fact::effect(fn_id, EffectKind::TxBegin, String::new(), first, false);
    begin.transaction_id = Some(fn_id.to_string());
    group.push(begin);
}

/// 按函数归并事实、回填事务逃逸与 Outbox 标记,再统一排序去重。
fn finish(
    mut facts: Vec<Fact>,
    mut throws: Vec<MayThrowFact>,
    path: &str,
    language: Language,
) -> FlowFileFacts {
    for fact in &mut throws {
        if fact.file.is_empty() {
            fact.file = path.to_string();
        }
    }
    let mut grouped: BTreeMap<String, Vec<Fact>> = BTreeMap::new();
    for fact in facts.drain(..) {
        grouped.entry(fact.fn_id.clone()).or_default().push(fact);
    }
    let mut raw_effects = Vec::new();
    for (fn_id, mut group) in grouped {
        if language == Language::Python {
            synthesize_python_implicit_transaction(&mut group, &fn_id);
        }
        group.sort_by(|left, right| {
            left.line
                .cmp(&right.line)
                // 同一行先开事务再记录读写，避免把隐式事务内的第一条语句记成事务外。
                .then_with(|| {
                    (left.kind != EffectKind::TxBegin).cmp(&(right.kind != EffectKind::TxBegin))
                })
                .then_with(|| left.kind.cmp(&right.kind))
                .then_with(|| left.resource.cmp(&right.resource))
        });
        // Outbox 必须"同一事务内先写 Outbox 表、再发布":只在函数级看一次是否写过
        // Outbox 表,会把事务外的 `publishEvent` 也当成事务性 Outbox。
        let mut tx_vars: BTreeSet<String> = BTreeSet::new();
        let mut tx_open = false;
        let mut outbox_in_tx = false;
        for fact in group {
            // Outbox 判定要在 `fact.resource` 被移进 `RawEffect` 之前做。
            let outbox_write =
                fact.kind == EffectKind::DbWrite && tx_open && is_outbox_table(&fact.resource);
            let mut effect = RawEffect {
                fn_id: fn_id.clone(),
                kind: fact.kind,
                resource: fact.resource,
                file: path.to_string(),
                line: fact.line,
                conditional: fact.conditional,
                tx_escaped: false,
                transactional_outbox: false,
                idempotent: fact.idempotent,
                propagation: fact.propagation,
                scope: fact.scope,
                mutated_param: fact.mutated_param,
                transaction_id: fact.transaction_id,
                rollback_for: fact.rollback_for,
                no_rollback_for: fact.no_rollback_for,
                checked_exception_commits: fact.checked_exception_commits,
                auto_commit_on_return: fact.auto_commit_on_return,
            };
            match fact.kind {
                EffectKind::TxBegin => {
                    tx_open = true;
                    if let Some(binding) = fact.binding {
                        tx_vars.insert(binding);
                    }
                }
                EffectKind::TxCommit | EffectKind::TxRollback => {
                    // 条件分支里的提前 `commit()`/`rollback()` 可能根本没执行:
                    // 只有无条件提交/回滚才关闭事务,否则后续写入仍处在事务作用域内。
                    if !fact.conditional {
                        tx_open = false;
                        tx_vars.clear();
                        outbox_in_tx = false;
                    }
                }
                EffectKind::EventEmit => {
                    effect.transactional_outbox = tx_open && outbox_in_tx;
                }
                EffectKind::DbRead | EffectKind::DbWrite => {
                    if outbox_write {
                        outbox_in_tx = true;
                    }
                    if tx_open && let Some(executor) = fact.executor.as_deref() {
                        effect.tx_escaped = escaped_from_tx(executor, &tx_vars);
                    }
                }
                _ => {}
            }
            raw_effects.push(effect);
        }
    }
    let mut output = FlowFileFacts {
        raw_effects,
        may_throw: throws,
        ..FlowFileFacts::default()
    };
    output.normalize();
    output
}

/// 已知 Outbox 表(Spring Modulith `event_publication` 与常见的 `*outbox*` 命名)。
fn is_outbox_table(resource: &str) -> bool {
    let lower = resource.to_ascii_lowercase();
    lower.contains("outbox") || lower == "event_publication" || lower.starts_with("published_event")
}

/// 事务作用域内的写操作是否绕过了事务执行器(直接走连接池)。
fn escaped_from_tx(executor: &str, tx_vars: &BTreeSet<String>) -> bool {
    if tx_vars.is_empty() {
        return false;
    }
    let lower = executor.to_ascii_lowercase();
    if tx_vars.iter().any(|var| contains_word(&lower, var)) {
        return false;
    }
    [
        "pool",
        "pgpool",
        "mysqlpool",
        "sqlitepool",
        "sqlxpool",
        "connection",
        "conn",
        "database",
        "db",
    ]
    .iter()
    .any(|hint| contains_word(&lower, hint))
}

/// 该行是不是 `class`/`interface`/`enum`/`record` 声明(排除 `Exception.class` 这类成员访问)。
fn declares_type(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for keyword in ["class", "interface", "enum", "record"] {
        let mut from = 0usize;
        while let Some(offset) = lower.get(from..).and_then(|rest| rest.find(keyword)) {
            let at = from + offset;
            let before_ok = at == 0
                || (!is_ident_byte(bytes[at - 1])
                    && bytes[at - 1] != b'.'
                    && bytes[at - 1] != b':');
            let after = at + keyword.len();
            let after_ok = bytes
                .get(after)
                .is_some_and(|byte| byte.is_ascii_whitespace());
            if before_ok && after_ok {
                return true;
            }
            from = at + keyword.len();
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use karta_model::{Confidence, Edge, EdgeScope, Node, Provenance};

    fn node(id: &str, kind: NodeKind, line: u32, end_line: u32, signature: &str) -> Node {
        Node {
            id: id.to_string(),
            label: id.rsplit("::").next().unwrap_or(id).to_string(),
            kind,
            file: "src/app.rs".to_string(),
            line,
            end_line,
            signature: Some(signature.to_string()),
            language: None,
            doc: None,
            deprecated: false,
        }
    }

    fn function(id: &str, line: u32, end_line: u32, signature: &str) -> Node {
        node(id, NodeKind::Function, line, end_line, signature)
    }

    fn method(id: &str, line: u32, end_line: u32, signature: &str) -> Node {
        node(id, NodeKind::Method, line, end_line, signature)
    }

    fn run(language: Language, source: &str, nodes: Vec<Node>) -> FlowFileFacts {
        let file = SourceFile {
            path: "src/app.rs",
            source,
            language,
        };
        let existing = FileFragment {
            nodes,
            ..FileFragment::default()
        };
        extract(&file, &existing)
    }

    fn effects(facts: &FlowFileFacts) -> Vec<(u32, EffectKind, String, bool)> {
        let mut output: Vec<(u32, EffectKind, String, bool)> = facts
            .raw_effects
            .iter()
            .map(|effect| {
                (
                    effect.line,
                    effect.kind,
                    effect.resource.clone(),
                    effect.conditional,
                )
            })
            .collect();
        output.sort();
        output
    }

    fn states(facts: &FlowFileFacts) -> Vec<(u32, StateScope, Option<u16>, String)> {
        let mut output: Vec<(u32, StateScope, Option<u16>, String)> = facts
            .raw_effects
            .iter()
            .filter(|effect| effect.kind == EffectKind::StateMut)
            .map(|effect| {
                (
                    effect.line,
                    effect.scope,
                    effect.mutated_param,
                    effect.resource.clone(),
                )
            })
            .collect();
        output.sort();
        output
    }

    fn throws(facts: &FlowFileFacts) -> Vec<(u32, String, Option<u16>, bool)> {
        let mut output: Vec<(u32, String, Option<u16>, bool)> = facts
            .may_throw
            .iter()
            .map(|fact| {
                (
                    fact.line,
                    fact.error_type.clone(),
                    fact.http_status,
                    fact.conditional,
                )
            })
            .collect();
        output.sort();
        output
    }

    #[test]
    fn rust_sqlx_pool_begin_write_in_tx_and_commit() {
        let source = r#"async fn pay(pool: &PgPool) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO orders (id) VALUES ($1)")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::pay",
                1,
                8,
                "async fn pay(pool: &PgPool) -> Result<(), Error>",
            )],
        );
        let effects = effects(&facts);
        assert!(
            effects.contains(&(2, EffectKind::TxBegin, String::new(), false)),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(3, EffectKind::DbWrite, "orders".to_string(), false)),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(6, EffectKind::TxCommit, String::new(), false)),
            "{effects:?}"
        );
        let write = facts
            .raw_effects
            .iter()
            .find(|effect| effect.kind == EffectKind::DbWrite)
            .expect("应有写入事实");
        assert!(!write.tx_escaped, "走 &mut *tx 的写不该标成事务逃逸");
        assert_eq!(write.fn_id, "src/app.rs::pay");
        assert_eq!(write.file, "src/app.rs");
        assert_eq!(write.transaction_id, None);
        let begin = facts
            .raw_effects
            .iter()
            .find(|effect| effect.kind == EffectKind::TxBegin)
            .expect("应有事务开始");
        assert_eq!(begin.transaction_id.as_deref(), Some("src/app.rs::pay"));
    }

    #[test]
    fn rust_sqlx_pool_escape_is_flagged() {
        let source = r#"async fn pay(pool: &PgPool) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE accounts SET balance = 0 WHERE id = $1")
        .execute(&pool)
        .await?;
    tx.rollback().await?;
    Ok(())
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::pay",
                1,
                7,
                "async fn pay(pool: &PgPool) -> Result<(), Error>",
            )],
        );
        let write = facts
            .raw_effects
            .iter()
            .find(|effect| effect.kind == EffectKind::DbWrite)
            .expect("应有写入事实");
        assert!(write.tx_escaped, "事务作用域内写 &pool 必须标成逃逸");
        assert_eq!(write.resource, "accounts");
        assert!(
            effects(&facts).contains(&(6, EffectKind::TxRollback, String::new(), false)),
            "{:?}",
            effects(&facts)
        );
    }

    #[test]
    fn rust_local_collection_write_is_filtered_but_shared_cell_is_state_mut() {
        let source = r#"fn run(&self) {
    let mut buffer = Vec::new();
    buffer.push(1);
    self.cache.borrow_mut().insert("k", 1);
    self.count.store(1, Ordering::SeqCst);
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![method("src/app.rs::Cache::run", 1, 6, "fn run(&self)")],
        );
        let states = states(&facts);
        assert_eq!(states.len(), 2, "局部 Vec::push 必须被过滤:{states:?}");
        assert_eq!(
            states[0],
            (4, StateScope::SelfField, Some(0), "cache".to_string())
        );
        assert_eq!(
            states[1],
            (5, StateScope::SelfField, Some(0), "count".to_string())
        );
        assert!(
            !facts
                .raw_effects
                .iter()
                .any(|effect| effect.kind == EffectKind::CacheWrite),
            "Rust 的 RefCell::borrow_mut 是 StateMut,不是 CacheWrite"
        );
    }

    #[test]
    fn rust_mutating_parameter_is_state_mut_with_param_index() {
        let source = r#"fn apply(ctx: &mut Context, items: &mut Vec<u8>) {
    ctx.total = 1;
    items.push(2);
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::apply",
                1,
                4,
                "fn apply(ctx: &mut Context, items: &mut Vec<u8>)",
            )],
        );
        let states = states(&facts);
        assert_eq!(
            states,
            vec![
                (2, StateScope::Param, Some(1), "total".to_string()),
                (3, StateScope::Param, Some(2), String::new()),
            ]
        );
    }

    #[test]
    fn cache_commands_map_to_read_write_and_invalidate() {
        let source = r#"fn run(redis: &mut Client, memcache: &mut Client) {
    redis.hget("user:1", "name");
    redis.set_ex("token:1", "v", 60);
    memcache.delete("token:1");
    redis.flush_all();
    redis.cmd("HGET");
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::run",
                1,
                7,
                "fn run(redis: &mut Client, memcache: &mut Client)",
            )],
        );
        let effects = effects(&facts);
        assert!(
            effects.contains(&(2, EffectKind::CacheRead, "user:1".to_string(), false)),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(3, EffectKind::CacheWrite, "token:1".to_string(), false)),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(4, EffectKind::CacheInvalidate, "token:1".to_string(), false)),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(5, EffectKind::CacheInvalidate, String::new(), false)),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(6, EffectKind::CacheRead, String::new(), false)),
            "命令式 API 要按字面量命令归类:{effects:?}"
        );
    }

    #[test]
    fn go_transaction_cache_and_residual_state() {
        let source = r#"package handler

func save(db *sql.DB, memcache *memcache.Client) error {
	tx, err := db.Begin()
	if err != nil {
		return err
	}
	_, err = tx.Exec("UPDATE users SET name = $1")
	memcache.Set("user:1", "n", 60)
	tx.Commit()
	return nil
}"#;
        let facts = run(
            Language::Go,
            source,
            vec![function(
                "src/app.go::save",
                3,
                12,
                "func save(db *sql.DB, memcache *memcache.Client) error",
            )],
        );
        let effects = effects(&facts);
        assert!(
            effects.contains(&(4, EffectKind::TxBegin, String::new(), false)),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(8, EffectKind::DbWrite, "users".to_string(), false)),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(9, EffectKind::CacheWrite, "user:1".to_string(), false)),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(10, EffectKind::TxCommit, String::new(), false)),
            "{effects:?}"
        );
        let throws = throws(&facts);
        assert!(
            throws
                .iter()
                .any(|fact| fact.0 == 6 && fact.1 == "error" && fact.3),
            "if err != nil 里的 return err 应标条件抛出:{throws:?}"
        );
    }

    #[test]
    fn go_gin_context_and_pointer_receiver_writes() {
        let source = r#"package handler

func (s *Server) Handle(c *gin.Context) {
	c.Set("user", "u1")
	s.Hits = s.Hits + 1
	_ = context.WithValue(c.Request.Context(), "trace", "t1")
}"#;
        let facts = run(
            Language::Go,
            source,
            vec![method(
                "src/app.go::Server::Handle",
                3,
                7,
                "func (s *Server) Handle(c *gin.Context)",
            )],
        );
        let states = states(&facts);
        assert!(
            states.contains(&(4, StateScope::ReqContext, None, "user".to_string())),
            "{states:?}"
        );
        assert!(
            states.contains(&(5, StateScope::SelfField, Some(0), "Hits".to_string())),
            "{states:?}"
        );
        assert!(
            states.contains(&(6, StateScope::ReqContext, None, "trace".to_string())),
            "{states:?}"
        );
    }

    #[test]
    fn python_request_state_session_and_http_throw() {
        let source = r#"@app.post("/charge")
async def charge(request: Request):
    request.state.user = "u1"
    session["cart"] = []
    try:
        redis_client.hget("user:1", "name")
        requests.post("https://pay.example.com/charge", json={})
    except Exception:
        raise HTTPException(status_code=402)
    session.commit()"#;
        let facts = run(
            Language::Python,
            source,
            vec![function(
                "src/app.py::charge",
                2,
                10,
                "async def charge(request: Request)",
            )],
        );
        let states = states(&facts);
        assert!(
            states.contains(&(3, StateScope::ReqContext, None, "state.user".to_string())),
            "{states:?}"
        );
        assert!(
            states.contains(&(4, StateScope::Session, None, "cart".to_string())),
            "{states:?}"
        );
        let effects = effects(&facts);
        assert!(
            effects.contains(&(6, EffectKind::CacheRead, "user:1".to_string(), false)),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(
                7,
                EffectKind::ExternalWrite,
                "https://pay.example.com/charge".to_string(),
                false
            )),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(10, EffectKind::TxCommit, String::new(), false)),
            "{effects:?}"
        );
        let post = facts
            .raw_effects
            .iter()
            .find(|effect| effect.kind == EffectKind::ExternalWrite)
            .expect("应有外部写");
        assert!(!post.idempotent, "POST 不是幂等写");
        let throws = throws(&facts);
        assert!(
            throws
                .iter()
                .any(|fact| fact.0 == 9 && fact.1 == "HTTPException" && fact.2 == Some(402)),
            "{throws:?}"
        );
        let raise = throws
            .iter()
            .find(|fact| fact.2 == Some(402))
            .expect("带状态码的 HTTPException");
        assert!(raise.3, "except 分支内的 raise 应标条件抛出");
    }

    #[test]
    fn typescript_express_session_locals_and_axios() {
        let source = r#"export async function handler(req: Request, res: Response) {
  req.session.userId = req.user.id;
  res.locals.traceId = "t1";
  await axios.post("/api/charge", { amount: 1 });
  await axios.put("/api/orders/1", {});
  this.cache.set("x", 1);
}"#;
        let facts = run(
            Language::TypeScript,
            source,
            vec![function(
                "src/app.ts::handler",
                1,
                7,
                "export async function handler(req: Request, res: Response)",
            )],
        );
        let states = states(&facts);
        assert!(
            states.contains(&(2, StateScope::Session, None, "session.userId".to_string())),
            "{states:?}"
        );
        assert!(
            states.contains(&(
                3,
                StateScope::ReqContext,
                None,
                "locals.traceId".to_string()
            )),
            "{states:?}"
        );
        let effects = effects(&facts);
        assert!(
            effects.contains(&(
                4,
                EffectKind::ExternalWrite,
                "/api/charge".to_string(),
                false
            )),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(
                5,
                EffectKind::ExternalWrite,
                "/api/orders/1".to_string(),
                false
            )),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(6, EffectKind::CacheWrite, "x".to_string(), false)),
            "this.cache.set 应只记一次 CacheWrite:{effects:?}"
        );
        let put = facts
            .raw_effects
            .iter()
            .find(|effect| effect.resource == "/api/orders/1")
            .expect("PUT 事实");
        assert!(put.idempotent, "PUT 是幂等写");
        let post = facts
            .raw_effects
            .iter()
            .find(|effect| effect.resource == "/api/charge")
            .expect("POST 事实");
        assert!(!post.idempotent);
    }

    #[test]
    fn java_spring_transactional_propagation_and_outbox() {
        let source = r#"@Service
public class OrderService {
    @Transactional(propagation = Propagation.REQUIRES_NEW, rollbackFor = Exception.class)
    public void place(Order order) {
        jdbcTemplate.update("INSERT INTO event_publication (id) VALUES (?)");
        eventPublisher.publishEvent(new OrderCreatedEvent(order));
    }
    @Transactional
    public void cancel(Order order) {
        session.setAttribute("order", order);
        throw new IllegalStateException("boom");
    }
}"#;
        let facts = run(
            Language::Java,
            source,
            vec![
                method(
                    "src/OrderService.java::OrderService::place",
                    4,
                    7,
                    "public void place(Order order)",
                ),
                method(
                    "src/OrderService.java::OrderService::cancel",
                    9,
                    12,
                    "public void cancel(Order order)",
                ),
            ],
        );
        let begin = facts
            .raw_effects
            .iter()
            .filter(|effect| effect.kind == EffectKind::TxBegin)
            .collect::<Vec<_>>();
        assert_eq!(begin.len(), 2, "{begin:?}");
        let place = begin
            .iter()
            .find(|effect| effect.line == 3)
            .expect("place 的事务开始");
        assert_eq!(place.propagation, TxPropagation::RequiresNew);
        let cancel = begin
            .iter()
            .find(|effect| effect.line == 8)
            .expect("cancel 的事务开始");
        assert_eq!(cancel.propagation, TxPropagation::Required);
        let effects = effects(&facts);
        assert!(
            effects.contains(&(
                5,
                EffectKind::DbWrite,
                "event_publication".to_string(),
                false
            )),
            "{effects:?}"
        );
        let emit = facts
            .raw_effects
            .iter()
            .find(|effect| effect.kind == EffectKind::EventEmit)
            .expect("应有事件发布");
        assert_eq!(emit.resource, "event:bus:ordercreatedevent");
        assert!(
            emit.transactional_outbox,
            "同事务写 event_publication ⇒ Outbox"
        );
        let states = states(&facts);
        assert!(
            states.contains(&(10, StateScope::Session, None, "order".to_string())),
            "{states:?}"
        );
        let throws = throws(&facts);
        assert!(
            throws
                .iter()
                .any(|fact| fact.1 == "IllegalStateException" && !fact.3),
            "{throws:?}"
        );
    }

    #[test]
    fn external_http_rfc9110_and_grpc_prefixes() {
        let source = r#"use tonic::transport::Channel;

async fn call(client: &mut OrderClient<Channel>, http: &reqwest::Client) -> Result<(), Error> {
    client.get_order(Request::new(GetOrderRequest {})).await?;
    client.create_order(Request::new(CreateOrderRequest {})).await?;
    http.get("https://api.example.com/orders").send().await?;
    http.delete("https://api.example.com/orders/1").send().await?;
    Ok(())
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::call",
                3,
                9,
                "async fn call(client: &mut OrderClient<Channel>, http: &reqwest::Client) -> Result<(), Error>",
            )],
        );
        let effects = effects(&facts);
        assert!(
            effects.contains(&(4, EffectKind::ExternalRead, "get_order".to_string(), false)),
            "gRPC Get 前缀是只读:{effects:?}"
        );
        assert!(
            effects.contains(&(
                5,
                EffectKind::ExternalWrite,
                "create_order".to_string(),
                false
            )),
            "gRPC 非只读前缀是写:{effects:?}"
        );
        assert!(
            effects.contains(&(
                6,
                EffectKind::ExternalRead,
                "https://api.example.com/orders".to_string(),
                false
            )),
            "{effects:?}"
        );
        let delete = facts
            .raw_effects
            .iter()
            .find(|effect| effect.resource.ends_with("/orders/1"))
            .expect("DELETE 事实");
        assert_eq!(delete.kind, EffectKind::ExternalWrite);
        assert!(delete.idempotent, "DELETE 是幂等写");
    }

    #[test]
    fn grpc_calls_are_ignored_without_a_grpc_signal() {
        let source = r#"async fn call(client: &mut OrderClient<Channel>) -> Result<(), Error> {
    client.get_order(Request::new(GetOrderRequest {})).await?;
    Ok(())
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::call",
                1,
                4,
                "async fn call(client: &mut OrderClient<Channel>) -> Result<(), Error>",
            )],
        );
        assert!(
            !facts.raw_effects.iter().any(|effect| matches!(
                effect.kind,
                EffectKind::ExternalRead | EffectKind::ExternalWrite
            )),
            "{:?}",
            effects(&facts)
        );
    }

    #[test]
    fn sql_transaction_statements_and_resource_tables() {
        let source = r#"async fn reset(pool: &PgPool) -> Result<(), Error> {
    sqlx::query("BEGIN").execute(pool).await?;
    sqlx::query("UPDATE counters SET value = 0").execute(pool).await?;
    sqlx::query("COMMIT").execute(pool).await?;
    Ok(())
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::reset",
                1,
                6,
                "async fn reset(pool: &PgPool) -> Result<(), Error>",
            )],
        );
        let effects = effects(&facts);
        assert!(
            effects.contains(&(2, EffectKind::TxBegin, String::new(), false)),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(3, EffectKind::DbWrite, "counters".to_string(), false)),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(4, EffectKind::TxCommit, String::new(), false)),
            "{effects:?}"
        );
    }

    #[test]
    fn multi_line_raw_sql_is_read_as_one_statement() {
        let source = r##"async fn load(pool: &PgPool) -> Result<(), Error> {
    sqlx::query(r#"
        SELECT id FROM users WHERE id = $1
    "#)
    .fetch_one(pool)
    .await?;
    Ok(())
}"##;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::load",
                1,
                7,
                "async fn load(pool: &PgPool) -> Result<(), Error>",
            )],
        );
        let effects = effects(&facts);
        assert!(
            effects.iter().any(|effect| effect.1 == EffectKind::DbRead
                && effect.2 == "users"
                && effect.0 == 2),
            "多行原始串里的 SELECT 要按字面量起始行归属:{effects:?}"
        );
    }

    #[test]
    fn conditional_branches_are_marked() {
        let source = r#"fn run(pool: &PgPool) -> Result<(), Error> {
    sqlx::query("DELETE FROM sessions").execute(pool).await?;
    if 1 == 1 {
        sqlx::query("DELETE FROM tokens").execute(pool).await?;
    }
    Ok(())
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::run",
                1,
                6,
                "fn run(pool: &PgPool) -> Result<(), Error>",
            )],
        );
        let effects = effects(&facts);
        let sessions = effects
            .iter()
            .find(|effect| effect.2 == "sessions")
            .expect("sessions 写入");
        assert!(!sessions.3, "必进路径不该标条件:{effects:?}");
        let tokens = effects
            .iter()
            .find(|effect| effect.2 == "tokens")
            .expect("tokens 写入");
        assert!(tokens.3, "if 块内必须标条件:{effects:?}");
    }

    #[test]
    fn effects_outside_any_function_are_dropped() {
        let facts = run(
            Language::Python,
            "requests.get(\"https://example.com/x\")\n",
            Vec::new(),
        );
        assert!(facts.raw_effects.is_empty(), "{:?}", effects(&facts));
        assert!(facts.may_throw.is_empty());
    }

    #[test]
    fn facts_are_deterministic_and_deduplicated() {
        let source = "fn run(&self) {
    self.first = 1; self.first = 1;
}";
        let nodes = vec![method("src/app.rs::run", 1, 3, "fn run(&self)")];
        let first = run(Language::Rust, source, nodes.clone());
        let second = run(Language::Rust, source, nodes);
        assert_eq!(first, second);
        assert_eq!(
            first
                .raw_effects
                .iter()
                .filter(|effect| effect.kind == EffectKind::StateMut)
                .count(),
            1,
            "同位置同资源的重复写要归并:{:?}",
            states(&first)
        );
        let mut sorted = first.raw_effects.clone();
        sorted.sort();
        assert_eq!(sorted, first.raw_effects, "输出必须已排序");
    }

    #[test]
    fn rust_panic_and_question_mark_are_may_throw() {
        let source = r#"fn run(value: Option<u8>) -> Result<(), Error> {
    let value = value.unwrap();
    if value == 0 {
        panic!("zero");
    }
    Ok(())
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::run",
                1,
                6,
                "fn run(value: Option<u8>) -> Result<(), Error>",
            )],
        );
        let throws = throws(&facts);
        assert!(
            throws
                .iter()
                .any(|fact| fact.0 == 2 && fact.1 == "panic" && !fact.3),
            "{throws:?}"
        );
        assert!(
            throws
                .iter()
                .any(|fact| fact.0 == 4 && fact.1 == "panic" && fact.3),
            "{throws:?}"
        );
    }

    #[test]
    fn spring_propagation_matrix_is_complete() {
        let source = r#"public class T {
    @Transactional(propagation = Propagation.MANDATORY)
    public void a() {}
    @Transactional(propagation = Propagation.NEVER)
    public void b() {}
    @Transactional(propagation = Propagation.NOT_SUPPORTED)
    public void c() {}
    @Transactional(propagation = Propagation.SUPPORTS)
    public void d() {}
    @Transactional(propagation = Propagation.NESTED)
    public void e() {}
    @Transactional(propagation = Propagation.REQUIRED)
    public void f() {}
}"#;
        let nodes = vec![
            method("t::a", 3, 3, "public void a()"),
            method("t::b", 5, 5, "public void b()"),
            method("t::c", 7, 7, "public void c()"),
            method("t::d", 9, 9, "public void d()"),
            method("t::e", 11, 11, "public void e()"),
            method("t::f", 13, 13, "public void f()"),
        ];
        let facts = run(Language::Java, source, nodes);
        let mut found: Vec<(u32, TxPropagation)> = facts
            .raw_effects
            .iter()
            .filter(|effect| effect.kind == EffectKind::TxBegin)
            .map(|effect| (effect.line, effect.propagation))
            .collect();
        found.sort();
        assert_eq!(
            found,
            vec![
                (2, TxPropagation::Mandatory),
                (4, TxPropagation::Never),
                (6, TxPropagation::NotSupported),
                (8, TxPropagation::Supports),
                (10, TxPropagation::Nested),
                (12, TxPropagation::Required),
            ]
        );
    }

    #[test]
    fn rust_nested_begin_on_a_tx_variable_is_savepoint() {
        let source = r#"async fn nested(pool: &PgPool) -> Result<(), Error> {
    let mut outer = pool.begin().await?;
    let mut inner = outer.begin().await?;
    inner.commit().await?;
    outer.commit().await?;
    Ok(())
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::nested",
                1,
                7,
                "async fn nested(pool: &PgPool) -> Result<(), Error>",
            )],
        );
        let effects = effects(&facts);
        assert!(
            effects.contains(&(2, EffectKind::TxBegin, String::new(), false)),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(3, EffectKind::TxSavepoint, String::new(), false)),
            "事务变量上再 begin 是嵌套 SAVEPOINT:{effects:?}"
        );
        assert_eq!(
            effects
                .iter()
                .filter(|effect| effect.1 == EffectKind::TxCommit)
                .count(),
            2,
            "{effects:?}"
        );
    }

    #[test]
    fn typescript_fetch_reads_method_from_options() {
        let source = r#"async function send() {
  await fetch("/api/orders", { method: "PUT", body: "{}" });
  await fetch("/api/orders");
}"#;
        let facts = run(
            Language::TypeScript,
            source,
            vec![function("src/app.ts::send", 1, 4, "async function send()")],
        );
        let effects = effects(&facts);
        let put = facts
            .raw_effects
            .iter()
            .find(|effect| effect.line == 2 && effect.kind == EffectKind::ExternalWrite)
            .expect("PUT 写");
        assert!(put.idempotent);
        assert_eq!(put.resource, "/api/orders");
        assert!(
            effects.contains(&(
                3,
                EffectKind::ExternalRead,
                "/api/orders".to_string(),
                false
            )),
            "{effects:?}"
        );
    }

    #[test]
    fn go_new_request_and_java_resttemplate_are_external_calls() {
        let go = r#"package client

func send() {
	_, _ = http.NewRequest("POST", "https://api.example.com/orders", nil)
}"#;
        let go_facts = run(
            Language::Go,
            go,
            vec![function("src/client.go::send", 3, 5, "func send()")],
        );
        let go_write = go_facts
            .raw_effects
            .iter()
            .find(|effect| effect.kind == EffectKind::ExternalWrite)
            .expect("Go NewRequest 是外部写");
        assert!(!go_write.idempotent, "POST 不是幂等写");
        assert_eq!(go_write.resource, "https://api.example.com/orders");

        let java = r#"public class Client {
    public String load() {
        return restTemplate.getForObject("https://api.example.com/x", String.class);
    }
}"#;
        let java_facts = run(
            Language::Java,
            java,
            vec![method("c::Client::load", 2, 4, "public String load()")],
        );
        assert!(
            effects(&java_facts).contains(&(
                3,
                EffectKind::ExternalRead,
                "https://api.example.com/x".to_string(),
                false
            )),
            "{:?}",
            effects(&java_facts)
        );
    }

    #[test]
    fn bus_send_is_event_but_redis_publish_is_cache_write() {
        let source = r#"async function notify(redis: Client) {
  eventBus.send("orders.created", payload);
  redis.publish("orders.created", "payload");
}"#;
        let facts = run(
            Language::TypeScript,
            source,
            vec![function(
                "src/app.ts::notify",
                1,
                4,
                "async function notify(redis: Client)",
            )],
        );
        let events: Vec<&RawEffect> = facts
            .raw_effects
            .iter()
            .filter(|effect| effect.kind == EffectKind::EventEmit)
            .collect();
        assert_eq!(events.len(), 1, "{:?}", effects(&facts));
        assert_eq!(events[0].line, 2);
        assert_eq!(events[0].resource, "event:bus:orders.created");
        assert!(
            effects(&facts).contains(&(
                3,
                EffectKind::CacheWrite,
                "orders.created".to_string(),
                false
            )),
            "Redis PUBLISH 按缓存写归类:{:?}",
            effects(&facts)
        );
    }

    #[test]
    fn python_indentation_marks_conditional_effects() {
        let source = r#"def run(db):
    db.execute("DELETE FROM sessions")
    if flag:
        db.execute("DELETE FROM tokens")
    return None"#;
        let facts = run(
            Language::Python,
            source,
            vec![function("src/app.py::run", 1, 5, "def run(db)")],
        );
        let effects = effects(&facts);
        let sessions = effects
            .iter()
            .find(|effect| effect.2 == "sessions")
            .expect("sessions 写入");
        assert!(!sessions.3, "{effects:?}");
        let tokens = effects
            .iter()
            .find(|effect| effect.2 == "tokens")
            .expect("tokens 写入");
        assert!(tokens.3, "缩进块内的写必须标条件:{effects:?}");
    }

    #[test]
    fn sql_savepoint_rollback_to_and_cte_reads() {
        let source = r#"def run(conn):
    conn.execute("SAVEPOINT sp1")
    conn.execute("ROLLBACK TO SAVEPOINT sp1")
    conn.execute("WITH recent AS (SELECT id FROM orders) SELECT * FROM recent")"#;
        let facts = run(
            Language::Python,
            source,
            vec![function("src/app.py::run", 1, 4, "def run(conn)")],
        );
        let effects = effects(&facts);
        assert!(
            effects.contains(&(2, EffectKind::TxSavepoint, "sp1".to_string(), false)),
            "{effects:?}"
        );
        assert!(
            effects.contains(&(3, EffectKind::TxRollback, "sp1".to_string(), false)),
            "{effects:?}"
        );
        let read = facts
            .raw_effects
            .iter()
            .find(|effect| effect.kind == EffectKind::DbRead)
            .expect("CTE 读");
        assert_eq!(read.line, 4);
        assert_eq!(read.resource, "", "CTE 别名不是真实表");
    }

    #[test]
    fn python_and_typescript_self_field_writes() {
        let python = r#"class Repo:
    def add(self, item):
        self.items.append(item)
        self.count += 1"#;
        let python_facts = run(
            Language::Python,
            python,
            vec![method("r::Repo::add", 2, 4, "def add(self, item)")],
        );
        let python_states = states(&python_facts);
        assert!(
            python_states.contains(&(3, StateScope::SelfField, Some(0), "items".to_string())),
            "{python_states:?}"
        );
        assert!(
            python_states.contains(&(4, StateScope::SelfField, Some(0), "count".to_string())),
            "{python_states:?}"
        );

        let ts = r#"class Store {
  save() {
    this.items.push(1);
  }
}"#;
        let ts_facts = run(
            Language::TypeScript,
            ts,
            vec![method("s::Store::save", 2, 4, "save()")],
        );
        assert!(
            states(&ts_facts).contains(&(3, StateScope::SelfField, Some(0), "items".to_string())),
            "{:?}",
            states(&ts_facts)
        );
    }

    #[test]
    fn grpc_list_watch_and_check_are_reads() {
        let source = r#"use tonic::transport::Channel;

async fn feed(client: &mut FeedClient<Channel>) -> Result<(), Error> {
    let _ = client.list_items(Request::new(ListRequest {})).await?;
    let _ = client.watch_items(Request::new(WatchRequest {})).await?;
    let _ = client.check_health(Request::new(CheckRequest {})).await?;
    Ok(())
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::feed",
                3,
                8,
                "async fn feed(client: &mut FeedClient<Channel>) -> Result<(), Error>",
            )],
        );
        let mut reads: Vec<(u32, &str)> = facts
            .raw_effects
            .iter()
            .filter(|effect| effect.kind == EffectKind::ExternalRead)
            .map(|effect| (effect.line, effect.resource.as_str()))
            .collect();
        reads.sort();
        assert_eq!(
            reads,
            vec![(4, "list_items"), (5, "watch_items"), (6, "check_health")]
        );
    }

    #[test]
    fn unsupported_language_produces_no_facts() {
        let facts = run(Language::Cpp, "int main() { return 0; }", Vec::new());
        assert!(facts.is_empty(), "{:?}", effects(&facts));
    }
    #[test]
    fn spring_transactional_exception_policy_is_scanned() {
        let source = r##"public class T {
    @Transactional(rollbackFor = IOException.class)
    public void a() throws IOException { throw new IOException("boom"); }
    @Transactional(rollbackFor = {IOException.class, SQLException.class})
    public void b() {}
    @Transactional(noRollbackFor = IOException.class)
    public void c() {}
    @Transactional(rollbackForClassName = "java.io.IOException")
    public void d() {}
    @Transactional
    public void e() {}
}"##;
        let nodes = vec![
            method("t::a", 3, 3, "public void a() throws IOException"),
            method("t::b", 5, 5, "public void b()"),
            method("t::c", 7, 7, "public void c()"),
            method("t::d", 9, 9, "public void d()"),
            method("t::e", 11, 11, "public void e()"),
        ];
        let facts = run(Language::Java, source, nodes);
        let begins: Vec<&RawEffect> = facts
            .raw_effects
            .iter()
            .filter(|effect| effect.kind == EffectKind::TxBegin)
            .collect();
        let policy = |line: u32| {
            begins
                .iter()
                .find(|effect| effect.line == line)
                .unwrap_or_else(|| panic!("missing TxBegin at line {line}"))
        };
        // 声明式事务默认语义:正常返回由代理提交,受检异常不回滚。
        for line in [2, 4, 6, 8, 10] {
            assert!(policy(line).checked_exception_commits, "line {line}");
            assert!(policy(line).auto_commit_on_return, "line {line}");
        }
        assert_eq!(policy(2).rollback_for, vec!["IOException"]);
        assert!(policy(2).no_rollback_for.is_empty());
        assert_eq!(policy(4).rollback_for, vec!["IOException", "SQLException"]);
        assert_eq!(policy(6).no_rollback_for, vec!["IOException"]);
        assert!(policy(6).rollback_for.is_empty());
        assert_eq!(policy(8).rollback_for, vec!["IOException"]);
        assert!(policy(10).rollback_for.is_empty(), "无规则时留空");
        assert!(policy(10).no_rollback_for.is_empty());

        // `throw new IOException(…)` 必须带出类型,ICFG 的异常出口才能按类型结算。
        let thrown: Vec<&MayThrowFact> = facts
            .may_throw
            .iter()
            .filter(|fact| fact.line == 3 && fact.error_type.contains("IOException"))
            .collect();
        assert_eq!(thrown.len(), 1, "{:?}", facts.may_throw);
    }

    // -----------------------------------------------------------------------
    // P1-ART-7 回归:归一化死模式、Python `//`、Rust 分支块、内部可变性
    // -----------------------------------------------------------------------

    #[test]
    fn normalized_macro_and_method_patterns_are_live() {
        let source = r#"fn run(value: Result<u8, Error>) {
    assert_eq!(value, value);
    let _ = value.unwrap_err();
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::run",
                1,
                4,
                "fn run(value: Result<u8, Error>)",
            )],
        );
        let throws = throws(&facts);
        assert!(
            throws.iter().any(|fact| fact.0 == 2 && fact.1 == "panic"),
            "`assert_eq!` 归一成 `asserteq` 后仍要认出:{throws:?}"
        );
        assert!(
            throws.iter().any(|fact| fact.0 == 3 && fact.1 == "panic"),
            "`unwrap_err` 归一成 `unwraperr` 后仍要认出:{throws:?}"
        );
    }

    #[test]
    fn python_begin_nested_is_a_transaction_primitive() {
        let source = r#"def run(session):
    tx = session.begin_nested()
    return tx"#;
        let facts = run(
            Language::Python,
            source,
            vec![function("src/app.py::run", 1, 3, "def run(session)")],
        );
        assert!(
            effects(&facts).contains(&(2, EffectKind::TxBegin, String::new(), false)),
            "`begin_nested` 归一成 `beginnested` 后仍要认出:{:?}",
            effects(&facts)
        );
    }

    #[test]
    fn python_floor_division_is_not_a_line_comment() {
        let source = r#"def run(db):
    if (count // 2) > 0:
        db.execute("DELETE FROM tokens")
    db.execute("DELETE FROM sessions")
    return None"#;
        let facts = run(
            Language::Python,
            source,
            vec![function("src/app.py::run", 1, 5, "def run(db)")],
        );
        let effects = effects(&facts);
        let tokens = effects
            .iter()
            .find(|effect| effect.2 == "tokens")
            .expect("tokens 写入");
        assert!(
            tokens.3,
            "整除运算符 `//` 不是注释,if 块内必须标条件:{effects:?}"
        );
        let sessions = effects
            .iter()
            .find(|effect| effect.2 == "sessions")
            .expect("sessions 写入");
        assert!(!sessions.3, "`//` 被当注释会连括号配平一起破坏:{effects:?}");
    }

    #[test]
    fn rust_trait_impl_and_plain_identifiers_are_not_branch_blocks() {
        let source = r#"impl Repo for SqlRepo {
    fn load(&self) -> Result<(), Error> {
        sqlx::query("DELETE FROM rows").execute(&self.pool).await?;
        Ok(())
    }
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![method(
                "src/app.rs::SqlRepo::load",
                2,
                5,
                "fn load(&self) -> Result<(), Error>",
            )],
        );
        let delete = facts
            .raw_effects
            .iter()
            .find(|effect| effect.kind == EffectKind::DbWrite)
            .expect("应有写入");
        assert!(
            !delete.conditional,
            "`impl Trait for Type` 的 `for` 不是分支头:{:?}",
            effects(&facts)
        );

        // `select` 作为形参名不能把后面的函数体变成条件块。
        let idents = r#"fn pick(select: bool, db: &Pool) -> Result<(), Error> {
    sqlx::query("DELETE FROM idents").execute(db).await?;
    Ok(())
}"#;
        let ident_facts = run(
            Language::Rust,
            idents,
            vec![function(
                "src/app.rs::pick",
                1,
                4,
                "fn pick(select: bool, db: &Pool) -> Result<(), Error>",
            )],
        );
        let delete = ident_facts
            .raw_effects
            .iter()
            .find(|effect| effect.kind == EffectKind::DbWrite)
            .expect("应有写入");
        assert!(
            !delete.conditional,
            "标识符 `select` 不是分支关键字:{:?}",
            effects(&ident_facts)
        );
    }

    #[test]
    fn rust_shared_reference_interior_mutability_is_state_mut() {
        let source = r#"fn bump(counter: &AtomicU64, shared: &Mutex<Vec<u8>>, name: &str) {
    counter.fetch_add(1, Ordering::SeqCst);
    shared.lock();
    let _ = name.replace("a", "b");
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::bump",
                1,
                5,
                "fn bump(counter: &AtomicU64, shared: &Mutex<Vec<u8>>, name: &str)",
            )],
        );
        let states = states(&facts);
        assert!(
            states
                .iter()
                .any(|state| state.0 == 2 && state.1 == StateScope::Param && state.2 == Some(1)),
            "`&AtomicU64` 经 fetch_add 写的是调用方可见状态:{states:?}"
        );
        assert!(
            states
                .iter()
                .any(|state| state.0 == 3 && state.1 == StateScope::Param && state.2 == Some(2)),
            "`&Mutex<T>` 经 lock 写的是调用方可见状态:{states:?}"
        );
        assert!(
            !states.iter().any(|state| state.0 == 4),
            "`&str` 的 replace 不是状态变更:{states:?}"
        );
    }

    #[test]
    fn rust_multiline_rwlock_write_on_self_field_is_state_mut() {
        let source = r#"impl Bridge {
    fn store_spec(&self) {
        self.arch_spec
            .write()
            .map(|mut slot| {
                *slot = None;
            })
    }
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![method(
                "src/bridge.rs::Bridge::store_spec",
                2,
                7,
                "fn store_spec(&self)",
            )],
        );
        let states = states(&facts);
        assert!(
            states.contains(&(4, StateScope::SelfField, Some(0), "arch_spec".to_string())),
            "多行 RwLock::write 必须保留 self 字段与准确行号:{states:?}"
        );
    }

    #[test]
    fn rust_conditional_calls_cover_local_edges_and_unresolved_methods() {
        let source = r#"impl Bridge {
    fn run(&self, flag: bool) {
        if flag {
            self.local();
            self.remote();
        }
    }
}"#;
        let file = SourceFile {
            path: "src/app.rs",
            source,
            language: Language::Rust,
        };
        let existing = FileFragment {
            nodes: vec![method(
                "src/app.rs::Bridge::run",
                2,
                7,
                "fn run(&self, flag: bool)",
            )],
            edges: vec![Edge {
                src: "src/app.rs::Bridge::run".into(),
                dst: "src/app.rs::Bridge::local".into(),
                relation: Relation::Calls,
                confidence: Confidence::Extracted,
                file: Some("src/app.rs".into()),
                line: 4,
                scope: EdgeScope::Production,
                provenance: Provenance::HeuristicAst,
            }],
            unresolved: vec![karta_index::UnresolvedRef {
                src: "src/app.rs::Bridge::run".into(),
                relation: Relation::Calls,
                name: "remote".into(),
                qualifier: "Bridge".into(),
                method_owner: Some("Bridge".into()),
                file: "src/app.rs".into(),
                line: 5,
                scope: EdgeScope::Production,
                provenance: Provenance::HeuristicAst,
            }],
            ..FileFragment::default()
        };
        let facts = extract(&file, &existing);
        let actual: BTreeSet<(String, u32, bool)> = facts
            .call_modalities
            .iter()
            .map(|fact| (fact.callee.clone(), fact.line, fact.conditional))
            .collect();
        assert_eq!(
            actual,
            BTreeSet::from([
                ("remote".to_string(), 5, true),
                ("src/app.rs::Bridge::local".to_string(), 4, true),
            ])
        );
    }

    #[test]
    fn java_indented_static_field_writes_are_global_state() {
        let source = r#"public class Registry {
    private static final Map<String, String> CACHE = new ConcurrentHashMap<>();

    public void register(String key, String value) {
        CACHE.put(key, value);
    }
}"#;
        let facts = run(
            Language::Java,
            source,
            vec![method(
                "src/Registry.java::Registry::register",
                4,
                6,
                "public void register(String key, String value)",
            )],
        );
        let states = states(&facts);
        assert!(
            states
                .iter()
                .any(|state| state.0 == 5 && state.1 == StateScope::GlobalStatic),
            "缩进的 Java 类字段同样是全局静态:{states:?}"
        );
    }

    // -----------------------------------------------------------------------
    // P1-ART-7 回归:sqlx 逃逸、条件回滚、闭包事务、Outbox 作用域
    // -----------------------------------------------------------------------

    #[test]
    fn rust_pool_escape_survives_a_following_commit_line() {
        let source = r#"async fn pay(pool: &PgPool) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE accounts SET balance = 0 WHERE id = $1")
        .execute(&pool)
        .await?;
    tx.commit().await?;
    Ok(())
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::pay",
                1,
                7,
                "async fn pay(pool: &PgPool) -> Result<(), Error>",
            )],
        );
        let write = facts
            .raw_effects
            .iter()
            .find(|effect| effect.kind == EffectKind::DbWrite)
            .expect("应有写入事实");
        assert!(
            write.tx_escaped,
            "下一句 `tx.commit()` 不能掩盖 `.execute(&pool)` 的逃逸:{:?}",
            effects(&facts)
        );
    }

    #[test]
    fn conditional_early_rollback_keeps_the_transaction_scope_open() {
        let source = r#"async fn pay(pool: &PgPool, ok: bool) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    if !ok {
        tx.rollback().await?;
        return Ok(());
    }
    sqlx::query("UPDATE accounts SET balance = 0 WHERE id = $1")
        .execute(&pool)
        .await?;
    tx.commit().await?;
    Ok(())
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![function(
                "src/app.rs::pay",
                1,
                11,
                "async fn pay(pool: &PgPool, ok: bool) -> Result<(), Error>",
            )],
        );
        let write = facts
            .raw_effects
            .iter()
            .find(|effect| effect.kind == EffectKind::DbWrite)
            .expect("应有写入事实");
        assert!(
            write.tx_escaped,
            "条件分支里的提前 rollback 之后,`.execute(&pool)` 仍然绕过事务:{:?}",
            effects(&facts)
        );
    }

    #[test]
    fn transaction_variables_do_not_leak_across_functions() {
        let source = r#"async fn first(pool: &PgPool) -> Result<(), Error> {
    let tx = pool.begin().await?;
    tx.commit().await?;
    Ok(())
}

async fn second(pool: &PgPool) -> Result<(), Error> {
    let tx = pool.begin().await?;
    tx.commit().await?;
    Ok(())
}"#;
        let facts = run(
            Language::Rust,
            source,
            vec![
                function(
                    "src/app.rs::first",
                    1,
                    5,
                    "async fn first(pool: &PgPool) -> Result<(), Error>",
                ),
                function(
                    "src/app.rs::second",
                    7,
                    11,
                    "async fn second(pool: &PgPool) -> Result<(), Error>",
                ),
            ],
        );
        let begins: Vec<&RawEffect> = facts
            .raw_effects
            .iter()
            .filter(|effect| effect.kind == EffectKind::TxBegin)
            .collect();
        assert_eq!(begins.len(), 2, "两个函数各自 BEGIN:{:?}", effects(&facts));
        assert!(
            !effects(&facts)
                .iter()
                .any(|effect| effect.1 == EffectKind::TxSavepoint),
            "另一个函数的 `tx` 不能被当成本函数的嵌套事务:{:?}",
            effects(&facts)
        );
    }

    #[test]
    fn closure_and_context_manager_transactions_auto_commit() {
        let rust = r#"fn transfer(conn: &mut Conn) -> Result<(), Error> {
    conn.transaction(|tx| {
        tx.execute("INSERT INTO ledger (id) VALUES (1)")?;
        Ok(())
    })
}"#;
        let rust_facts = run(
            Language::Rust,
            rust,
            vec![function(
                "src/app.rs::transfer",
                1,
                6,
                "fn transfer(conn: &mut Conn) -> Result<(), Error>",
            )],
        );
        let begin = rust_facts
            .raw_effects
            .iter()
            .find(|effect| effect.kind == EffectKind::TxBegin)
            .expect("Rust 闭包事务");
        assert!(
            begin.auto_commit_on_return,
            "`conn.transaction(|tx| …)` 正常返回即提交"
        );

        let python = r#"def charge(session):
    with transaction.atomic():
        session.execute("INSERT INTO ledger (id) VALUES (1)")
    return None"#;
        let python_facts = run(
            Language::Python,
            python,
            vec![function("src/app.py::charge", 1, 4, "def charge(session)")],
        );
        let begin = python_facts
            .raw_effects
            .iter()
            .find(|effect| effect.kind == EffectKind::TxBegin)
            .expect("`with transaction.atomic()`");
        assert!(
            begin.auto_commit_on_return,
            "上下文管理器事务退出即提交:{:?}",
            effects(&python_facts)
        );
    }

    #[test]
    fn prisma_transaction_callback_auto_commits() {
        let source = r#"async function transfer(prisma: PrismaClient) {
  await prisma.$transaction(async (tx) => {
    await tx.$executeRaw("UPDATE accounts SET balance = 0");
  });
}"#;
        let facts = run(
            Language::TypeScript,
            source,
            vec![function(
                "src/app.ts::transfer",
                1,
                5,
                "async function transfer(prisma: PrismaClient)",
            )],
        );
        let begin = facts
            .raw_effects
            .iter()
            .find(|effect| effect.kind == EffectKind::TxBegin)
            .expect("prisma 事务");
        assert!(
            begin.auto_commit_on_return,
            "`prisma.$transaction(async …)` 回调正常返回即提交"
        );
    }

    #[test]
    fn outbox_flag_requires_the_same_transaction() {
        let source = r#"@Service
public class OutboxService {
    @Transactional
    public void inside(Order order) {
        jdbcTemplate.update("INSERT INTO outbox_event (id) VALUES (?)");
        eventPublisher.publishEvent(new OrderCreatedEvent(order));
    }

    public void outside(Order order) {
        eventPublisher.publishEvent(new OrderUpdatedEvent(order));
    }

    public void emitFirst(Order order) {
        eventPublisher.publishEvent(new OrderCancelledEvent(order));
        jdbcTemplate.update("INSERT INTO outbox_event (id) VALUES (?)");
    }
}"#;
        let facts = run(
            Language::Java,
            source,
            vec![
                method(
                    "src/OutboxService.java::OutboxService::inside",
                    4,
                    7,
                    "public void inside(Order order)",
                ),
                method(
                    "src/OutboxService.java::OutboxService::outside",
                    9,
                    11,
                    "public void outside(Order order)",
                ),
                method(
                    "src/OutboxService.java::OutboxService::emitFirst",
                    13,
                    16,
                    "public void emitFirst(Order order)",
                ),
            ],
        );
        let emit = |fn_suffix: &str| {
            facts
                .raw_effects
                .iter()
                .find(|effect| {
                    effect.kind == EffectKind::EventEmit && effect.fn_id.ends_with(fn_suffix)
                })
                .unwrap_or_else(|| panic!("missing EventEmit for {fn_suffix}"))
        };
        assert!(
            emit("::inside").transactional_outbox,
            "同事务内先写 Outbox 表再发布才是事务性 Outbox"
        );
        assert!(
            !emit("::outside").transactional_outbox,
            "没有事务的发布不是 Outbox"
        );
        assert!(
            !emit("::emitFirst").transactional_outbox,
            "先发布后写 Outbox 表不是同事务的 Outbox 语义"
        );
    }

    // -----------------------------------------------------------------------
    // P1-ART-7 回归:外部调用误报、SQL 字面量/模板、形参重赋值
    // -----------------------------------------------------------------------

    #[test]
    fn sqlx_fetch_and_go_route_registration_are_not_external_calls() {
        let rust = r#"async fn load(pool: &PgPool) -> Result<(), Error> {
    sqlx::query("SELECT id FROM users").fetch(pool).await?;
    Ok(())
}"#;
        let rust_facts = run(
            Language::Rust,
            rust,
            vec![function(
                "src/app.rs::load",
                1,
                4,
                "async fn load(pool: &PgPool) -> Result<(), Error>",
            )],
        );
        assert!(
            !rust_facts.raw_effects.iter().any(|effect| matches!(
                effect.kind,
                EffectKind::ExternalRead | EffectKind::ExternalWrite
            )),
            "sqlx 的 `.fetch(pool)` 不是外部 HTTP:{:?}",
            effects(&rust_facts)
        );

        let go = r#"package router

func register(r *gin.Engine, h Handler) {
	r.POST("/orders", h.Create)
	r.GET("/orders", h.List)
	_, _ = http.Post("https://api.example.com/orders", "application/json", nil)
}"#;
        let go_facts = run(
            Language::Go,
            go,
            vec![function(
                "src/router.go::register",
                3,
                7,
                "func register(r *gin.Engine, h Handler)",
            )],
        );
        let resources: Vec<&str> = go_facts
            .raw_effects
            .iter()
            .filter(|effect| {
                matches!(
                    effect.kind,
                    EffectKind::ExternalRead | EffectKind::ExternalWrite
                )
            })
            .map(|effect| effect.resource.as_str())
            .collect();
        assert_eq!(
            resources,
            vec!["https://api.example.com/orders"],
            "`r.POST(...)` 是路由注册,只有 http.Post 是外部写:{:?}",
            effects(&go_facts)
        );
    }

    #[test]
    fn sql_literals_need_a_shape_and_tagged_templates_are_reachable() {
        let source = r#"async function render(db: Db, ui: UI) {
  ui.text("Select an item");
  const rows = await db.query(sql`SELECT id FROM users`);
}"#;
        let facts = run(
            Language::TypeScript,
            source,
            vec![function(
                "src/app.ts::render",
                1,
                4,
                "async function render(db: Db, ui: UI)",
            )],
        );
        let reads: Vec<(u32, &str)> = facts
            .raw_effects
            .iter()
            .filter(|effect| effect.kind == EffectKind::DbRead)
            .map(|effect| (effect.line, effect.resource.as_str()))
            .collect();
        assert_eq!(
            reads,
            vec![(3, "users")],
            "UI 文案不是 SQL,`` sql`…` `` 标签模板必须在 `{{` 之后仍可解析:{:?}",
            effects(&facts)
        );
    }

    #[test]
    fn parameter_rebinding_is_not_state_mutation_in_any_language() {
        let java = r#"public class Handler {
    public void handle(Order order, String id) {
        id = id.trim();
        order = lookup(id);
        order.status = "ok";
    }
}"#;
        let java_facts = run(
            Language::Java,
            java,
            vec![method(
                "src/Handler.java::Handler::handle",
                2,
                6,
                "public void handle(Order order, String id)",
            )],
        );
        let java_states = states(&java_facts);
        assert!(
            java_states.iter().all(|state| state.0 >= 5),
            "形参重赋值不是状态变更:{java_states:?}"
        );
        assert!(
            java_states
                .iter()
                .any(|state| state.0 == 5 && state.3 == "status"),
            "`order.status = …` 仍然逃逸:{java_states:?}"
        );

        let python = r#"def charge(request, user_id):
    user_id = int(user_id)
    request.state.user = "u1"
    return None"#;
        let python_facts = run(
            Language::Python,
            python,
            vec![function(
                "src/app.py::charge",
                1,
                4,
                "def charge(request, user_id)",
            )],
        );
        let python_states = states(&python_facts);
        assert!(
            python_states.iter().all(|state| state.0 >= 3),
            "Python 形参重赋值不是状态变更:{python_states:?}"
        );
        assert!(
            python_states
                .iter()
                .any(|state| state.0 == 3 && state.1 == StateScope::ReqContext),
            "{python_states:?}"
        );

        let ts = r#"export function handler(req: Request, id: string) {
  id = normalize(id);
  req.session.userId = id;
}"#;
        let ts_facts = run(
            Language::TypeScript,
            ts,
            vec![function(
                "src/app.ts::handler",
                1,
                4,
                "export function handler(req: Request, id: string)",
            )],
        );
        let ts_states = states(&ts_facts);
        assert!(
            ts_states.iter().all(|state| state.0 >= 3),
            "TS 形参重赋值不是状态变更:{ts_states:?}"
        );
        assert!(
            ts_states
                .iter()
                .any(|state| state.0 == 3 && state.1 == StateScope::Session),
            "{ts_states:?}"
        );
    }

    #[test]
    fn ts_kafkajs_send_object_extracts_top_level_topic_literal() {
        let source = r#"async function create(producer: Producer, topicVar: string) {
  await producer.send({ topic: "order.created", messages: [{ value: "x" }] });
  await producer.send({ messages: [], topic: 'order.cancelled' });
  await producer.send({ topic: topicVar, messages: [] });
}"#;
        let facts = run(
            Language::TypeScript,
            source,
            vec![function(
                "src/order.ts::create",
                1,
                5,
                "async function create(producer: Producer, topicVar: string)",
            )],
        );
        let mut emitted: Vec<(u32, &str)> = facts
            .raw_effects
            .iter()
            .filter(|effect| effect.kind == EffectKind::EventEmit)
            .map(|effect| (effect.line, effect.resource.as_str()))
            .collect();
        emitted.sort_by_key(|(line, _)| *line);
        assert_eq!(
            emitted,
            vec![
                (2, "event:bus:order.created"),
                (3, "event:bus:order.cancelled"),
                (4, ""),
            ],
            "只提取对象顶层静态 topic，动态主题保留发布事实但资源未知:{:?}",
            effects(&facts)
        );
    }

    #[test]
    fn python_commit_without_begin_synthesizes_implicit_transaction_scope() {
        let source = r#"def capture(conn, cursor, order_id):
    cursor.execute("SELECT total_cents FROM orders WHERE id = %s", (order_id,))
    cursor.execute("UPDATE orders SET payment_status = 'paid' WHERE id = %s", (order_id,))
    conn.commit()

def explicit(conn, cursor):
    conn.begin()
    cursor.execute("DELETE FROM sessions")
    conn.commit()

def commit_only(conn):
    conn.commit()
"#;
        let facts = run(
            Language::Python,
            source,
            vec![
                function(
                    "src/pay.py::capture",
                    1,
                    4,
                    "def capture(conn, cursor, order_id)",
                ),
                function("src/pay.py::explicit", 6, 9, "def explicit(conn, cursor)"),
                function("src/pay.py::commit_only", 11, 12, "def commit_only(conn)"),
            ],
        );
        let starts: Vec<(u32, &str)> = facts
            .raw_effects
            .iter()
            .filter(|effect| effect.kind == EffectKind::TxBegin)
            .map(|effect| (effect.line, effect.fn_id.as_str()))
            .collect();
        assert_eq!(
            starts,
            vec![(2, "src/pay.py::capture"), (7, "src/pay.py::explicit")],
            "仅无显式 begin 且有 commit 的 DB-API 函数补隐式事务:{:?}",
            effects(&facts)
        );
        let capture_begin = facts
            .raw_effects
            .iter()
            .find(|effect| {
                effect.kind == EffectKind::TxBegin && effect.fn_id == "src/pay.py::capture"
            })
            .expect("implicit TxBegin");
        assert_eq!(
            capture_begin.transaction_id.as_deref(),
            Some("src/pay.py::capture")
        );
        assert!(!capture_begin.auto_commit_on_return);
    }
}
