//! 请求管道静态还原:五栈中间件、DI 绑定、异常映射与前端拦截器。
//!
//! 本文件包含:
//! - [`scan`] —按语言分派到 `axum`/`gin`/`spring`/`fastapi`/`ts_client`,统一归一;
//! - [`MiddlewareSpec`] —中间件绑定构造器(槽位、顺序、作用域、续体与中止/跳过标记);
//! - [`owner_node`]/[`owner_id`]/[`unique_node`] —用既有 AST 节点把事实落到所属函数;
//! - [`body_lines`]/[`find_needle`] —在函数体行范围内做静态查找(不执行代码);
//! - [`status_from_number`]/[`status_from_http_const`] —状态码常量归一;
//! - [`path_literal`] —调用参数里的整段字符串字面量与真实行号;
//! - [`binding_id`] —稳定中间件 ID;
//! - [`code_only`]/[`strip_comments`] —把字符串字面量与注释换成空格(行注释只遮到
//!   行尾),或只去注释、保留字符串原文;两者字节长度与下标都不变,注释形态按
//!   [`CodeStyle`] 的语言口径(Python 的 `//` 是整除运算符,不是注释)。
//!
//! 纪律:
//! - 只读源码文本与既有节点的 `label`/`line`/`end_line`,不执行代码、不引入依赖、
//!   不猜测动态值;读不全就跳过(宁漏不猜);
//! - 所有列表由 [`karta_core::FlowFileFacts::normalize`] 统一排序去重;
//! - 生产路径不 `unwrap`/`expect`,扫描对畸形源码保守返回。

mod axum;
mod fastapi;
mod gin;
mod spring;
mod ts_client;

#[cfg(test)]
mod tests;

use karta_core::{
    FileFragment, FlowFileFacts, Language, MiddlewareBinding, MiddlewareScope, Node, NodeKind,
    PipelineSlot, SourceFile,
};

use crate::text;

/// 扫描一个源码文件里的请求管道事实。
///
/// `file.source` 是已按语言遮蔽过多行字符串/块注释的文本,`existing` 是主语言 AST
/// 已产出的分片(只用于按行定位所属函数/方法)。
pub(crate) fn scan(file: &SourceFile<'_>, existing: &FileFragment) -> FlowFileFacts {
    let mut facts = FlowFileFacts::default();
    match file.language {
        Language::Rust => axum::scan(file, existing, &mut facts),
        Language::Go => gin::scan(file, existing, &mut facts),
        Language::Java => spring::scan(file, existing, &mut facts),
        Language::Python => fastapi::scan(file, existing, &mut facts),
        Language::TypeScript | Language::JavaScript => ts_client::scan(file, existing, &mut facts),
        _ => {}
    }
    facts.normalize();
    facts
}

/// 中间件绑定构造规格。
///
/// 字段与 [`MiddlewareBinding`] 一一对应,用链式方法设置非默认项,避免长参数列表;
/// [`MiddlewareSpec::into_binding`] 负责生成稳定 ID。
pub(crate) struct MiddlewareSpec {
    label: String,
    slot: PipelineSlot,
    order: i32,
    scope: MiddlewareScope,
    framework: &'static str,
    line: u32,
    endpoint_id: Option<String>,
    handler_id: Option<String>,
    continuation_line: Option<u32>,
    abort_status: Option<u16>,
    abort_requires_guard: bool,
    skips_post_on_exception: bool,
    after_response: bool,
    matched_routes_only: bool,
}

impl MiddlewareSpec {
    /// 新建一条绑定规格(默认 `Unknown` 作用域、无目标)。
    pub(crate) fn new(
        framework: &'static str,
        label: impl Into<String>,
        slot: PipelineSlot,
        line: u32,
    ) -> Self {
        Self {
            label: label.into(),
            slot,
            order: 0,
            scope: MiddlewareScope::Unknown,
            framework,
            line,
            endpoint_id: None,
            handler_id: None,
            continuation_line: None,
            abort_status: None,
            abort_requires_guard: false,
            skips_post_on_exception: false,
            after_response: false,
            matched_routes_only: false,
        }
    }

    /// 槽位内执行序号(升序展示,逆序阶段由调用方取反)。
    pub(crate) fn order(mut self, order: i32) -> Self {
        self.order = order;
        self
    }

    /// 挂载范围。
    pub(crate) fn scope(mut self, scope: MiddlewareScope) -> Self {
        self.scope = scope;
        self
    }

    /// 绑定的端点 ID(本文件能静态算出时才设置)。
    pub(crate) fn endpoint(mut self, endpoint_id: Option<String>) -> Self {
        self.endpoint_id = endpoint_id;
        self
    }

    /// 绑定的处理函数节点 ID。
    pub(crate) fn handler(mut self, handler_id: Option<String>) -> Self {
        self.handler_id = handler_id;
        self
    }

    /// `next.run` / `c.Next` / `call_next` 等续体行号。
    pub(crate) fn continuation(mut self, line: Option<u32>) -> Self {
        self.continuation_line = line;
        self
    }

    /// 中止状态码与"后续代码需自行检查 aborted"标记。
    pub(crate) fn abort(mut self, status: Option<u16>, requires_guard: bool) -> Self {
        self.abort_status = status;
        self.abort_requires_guard = requires_guard;
        self
    }

    /// Controller 抛异常时跳过该后置阶段(Spring `postHandle`)。
    pub(crate) fn skips_post_on_exception(mut self) -> Self {
        self.skips_post_on_exception = true;
        self
    }

    /// 清理发生在响应之后(FastAPI `scope="request"`、Filter 退出)。
    pub(crate) fn after_response(mut self) -> Self {
        self.after_response = true;
        self
    }

    /// 只对已匹配路由生效(`route_layer`)。
    pub(crate) fn matched_routes_only(mut self) -> Self {
        self.matched_routes_only = true;
        self
    }

    /// 生成绑定;`phase` 区分同一中间件的入栈(`pre`)与出栈(`post`)两条事实。
    pub(crate) fn into_binding(self, file: &str, phase: &str) -> MiddlewareBinding {
        MiddlewareBinding {
            id: binding_id(
                self.framework,
                phase,
                &self.label,
                file,
                self.line,
                self.order,
            ),
            label: self.label,
            endpoint_id: self.endpoint_id,
            handler_id: self.handler_id,
            slot: self.slot,
            order: self.order,
            scope: self.scope,
            framework: self.framework.to_string(),
            file: file.to_string(),
            line: self.line,
            continuation_line: self.continuation_line,
            abort_status: self.abort_status,
            abort_requires_guard: self.abort_requires_guard,
            skips_post_on_exception: self.skips_post_on_exception,
            after_response: self.after_response,
            matched_routes_only: self.matched_routes_only,
        }
    }
}

/// 稳定中间件 ID:框架 + 入/出栈 + 标签 + 文件行 + 槽位内序号。
///
/// 同一中间件的入栈与出栈是两条事实,`phase` 保证 ID 不冲突。
pub(crate) fn binding_id(
    framework: &str,
    phase: &str,
    label: &str,
    file: &str,
    line: u32,
    order: i32,
) -> String {
    format!("middleware:{framework}:{phase}:{label}@{file}:{line}:{order}")
}

/// 最内层所属函数/方法(行区间包含 `line`)。
pub(crate) fn owner_node<'a>(
    existing: &'a FileFragment,
    file: &str,
    line: u32,
) -> Option<&'a Node> {
    let mut best: Option<&Node> = None;
    for node in &existing.nodes {
        if node.file != file
            || !matches!(node.kind, NodeKind::Function | NodeKind::Method)
            || node.line == 0
            || node.line > line
            || line > node.end_line.max(node.line)
        {
            continue;
        }
        let better = match best {
            None => true,
            Some(current) => {
                (
                    node.line,
                    std::cmp::Reverse(node.end_line),
                    node.id.as_str(),
                ) > (
                    current.line,
                    std::cmp::Reverse(current.end_line),
                    current.id.as_str(),
                )
            }
        };
        if better {
            best = Some(node);
        }
    }
    best
}

/// 所属函数节点 ID;没有就落到 `file:<path>`(与 `Builder::owner` 同口径)。
pub(crate) fn owner_id(existing: &FileFragment, file: &str, line: u32) -> String {
    owner_node(existing, file, line).map_or_else(|| format!("file:{file}"), |node| node.id.clone())
}

/// 本文件唯一的同名函数/方法;0 个或多个返回 `None`(不猜重载)。
pub(crate) fn unique_node<'a>(
    existing: &'a FileFragment,
    file: &str,
    name: &str,
) -> Option<&'a Node> {
    let mut found: Option<&Node> = None;
    for node in &existing.nodes {
        if node.file != file
            || node.label != name
            || !matches!(node.kind, NodeKind::Function | NodeKind::Method)
        {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(node);
    }
    found
}

/// 函数体(含声明行)的行切片。
pub(crate) fn body_lines<'a>(source: &'a str, node: &Node) -> Vec<(u32, &'a str)> {
    let end = node.end_line.max(node.line);
    text::lines(source)
        .filter(|(line, _)| *line >= node.line && *line <= end)
        .collect()
}

/// 函数体内首个包含 `needle` 的行号。
pub(crate) fn find_needle(source: &str, node: &Node, needle: &str) -> Option<u32> {
    body_lines(source, node)
        .into_iter()
        .find(|(_, line)| line.contains(needle))
        .map(|(line, _)| line)
}

/// 参数区间 → 完整字符串字面量 + 真实物理行号。
pub(crate) fn path_literal(
    text_line: &str,
    base_line: u32,
    span: (usize, usize),
) -> Option<(String, u32)> {
    let value = text::literal_arg(text_line, span)?;
    let line = text::line_of_offset(text_line, base_line, span.0);
    Some((value, line))
}

/// HTTP 状态码数字(100..=599)。
pub(crate) fn status_from_number(raw: &str) -> Option<u16> {
    let trimmed = raw.trim().trim_matches(|ch: char| !ch.is_ascii_digit());
    let value: u16 = trimmed.parse().ok()?;
    (100..=599).contains(&value).then_some(value)
}

/// 失败响应的状态码(4xx/5xx:只有这些算"被拒绝")。
pub(crate) fn is_rejected_status(status: u16) -> bool {
    (400..=599).contains(&status)
}

/// 行注释与单引号字面量的语言差异。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CodeStyle {
    /// `//` 行注释与 `/* */` 块注释;`'…'` 是字符串(TS/JS)。
    Slash,
    /// 只有 `#` 是行注释(Python):`//` 是整除运算符、`/*` 不是注释;`'…'` 是字符串。
    Hash,
    /// `//` 行注释与 `/* */` 块注释;`'…'` 只在确实是字符字面量时遮蔽
    /// (Rust/Go/Java 的生命周期与 rune)。
    SlashChar,
}

/// 该语言口径下 `//`/`/*` 是不是注释开头。
///
/// Python(`Hash`)里 `//` 是**整除运算符**(`pages = total // size`),`/*` 也不是
/// 注释:把它们当行/块注释截断,同一行后面的代码(乃至后续调用)就整段被遮掉了。
const fn slash_comments(style: CodeStyle) -> bool {
    !matches!(style, CodeStyle::Hash)
}

/// 文本里要遮蔽什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MaskMode {
    /// 字符串/字符字面量与注释都遮蔽(判断语义用)。
    CodeOnly,
    /// 只遮蔽注释,字符串原样保留(读导入路径这类"写在字面量里"的证据用)。
    CommentsOnly,
}

/// 一行的"代码文本":字符串字面量与注释替换成空格,字节长度与下标完全不变。
///
/// 状态码/自调用这类判断只认代码:注释里的 `// 401`、文案里的 `"status_code=401"`
/// 与 `"fetch(...)"` 都不能变成语义。多行字符串与块注释由调用方的 `mask` 预先遮蔽,
/// 这里只处理单行结构与注释。
///
/// 两条语言口径:
/// - 注释形态由 [`CodeStyle`] 决定:Python(`Hash`)只认 `#`,`//`/`/*` 是运算符与
///   普通字符,不能被当成注释截断;
/// - 入参可能是 [`text::logical_lines`] 合并出来的**多行**逻辑行:行注释因此只能遮到
///   下一个 `'\n'`,后面的物理行必须照常参与判断。
pub(crate) fn code_only(line_text: &str, style: CodeStyle) -> String {
    mask(line_text, style, MaskMode::CodeOnly)
}

/// 只遮蔽注释、保留字符串字面量原文(字节长度与下标不变)。
///
/// 用来读"写在字符串里"的导入证据(`import "github.com/gin-gonic/gin"`):
/// [`code_only`] 会把这段路径一起换成空格,在它上面找导入路径永远找不到。
pub(crate) fn strip_comments(text: &str, style: CodeStyle) -> String {
    mask(text, style, MaskMode::CommentsOnly)
}

/// 按模式遮蔽;两种模式共用同一套 UTF-8 字符边界与字节下标推进。
fn mask(text: &str, style: CodeStyle, mode: MaskMode) -> String {
    let bytes = text.as_bytes();
    let mut masked = bytes.to_vec();
    let mut index = 0usize;
    let code_only = mode == MaskMode::CodeOnly;
    while index < bytes.len() {
        match bytes[index] {
            b'"' | b'`' => {
                let end = text::read_string_literal(text, index)
                    .map_or(bytes.len(), |literal| literal.end);
                if code_only {
                    mask_range(&mut masked, index, end);
                }
                index = end;
            }
            b'\'' => match style {
                CodeStyle::Slash | CodeStyle::Hash => {
                    let end = text::read_string_literal(text, index)
                        .map_or(bytes.len(), |literal| literal.end);
                    if code_only {
                        mask_range(&mut masked, index, end);
                    }
                    index = end;
                }
                CodeStyle::SlashChar => {
                    if let Some(end) = char_literal_end(bytes, index) {
                        if code_only {
                            mask_range(&mut masked, index, end);
                        }
                        index = end;
                    } else {
                        index += 1;
                    }
                }
            },
            b'/' if slash_comments(style) && bytes.get(index + 1) == Some(&b'/') => {
                let end = line_comment_end(text, index);
                mask_range(&mut masked, index, end);
                index = end;
            }
            b'/' if slash_comments(style) && bytes.get(index + 1) == Some(&b'*') => {
                let end = text
                    .get(index + 2..)
                    .and_then(|rest| rest.find("*/"))
                    .map_or(bytes.len(), |offset| index + 2 + offset + 2);
                mask_range(&mut masked, index, end);
                index = end;
            }
            b'#' if style == CodeStyle::Hash => {
                let end = line_comment_end(text, index);
                mask_range(&mut masked, index, end);
                index = end;
            }
            _ => {
                index += text
                    .get(index..)
                    .and_then(|rest| rest.chars().next())
                    .map_or(1, char::len_utf8);
            }
        }
    }
    String::from_utf8(masked).unwrap_or_else(|_| text.to_string())
}

/// 行注释的结束下标:**下一个换行**(不含)或串尾。
///
/// 逻辑行是多条物理行拼起来的,行尾注释不能把后续物理行一起抹掉。
fn line_comment_end(text: &str, start: usize) -> usize {
    text.as_bytes()
        .get(start..)
        .and_then(|rest| rest.iter().position(|byte| *byte == b'\n'))
        .map_or(text.len(), |offset| start.saturating_add(offset))
}

/// 把一个字节区间替换成空格(区间两端都在字符边界上,替换后仍是合法 UTF-8)。
fn mask_range(bytes: &mut [u8], start: usize, end: usize) {
    for byte in bytes.iter_mut().take(end).skip(start) {
        *byte = b' ';
    }
}

/// `'x'` / `'\n'` / `'\u{1F600}'` 的结束下标;不像字符字面量时返回 `None`。
fn char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut index = start + 1;
    let mut consumed = 0usize;
    while index < bytes.len() && consumed < 12 {
        match bytes[index] {
            b'\\' => {
                index += 2;
                consumed += 2;
            }
            b'\'' => return Some(index + 1),
            b'\n' => return None,
            _ => {
                index += 1;
                consumed += 1;
            }
        }
    }
    None
}

/// 状态码常量归一:`StatusCode::NOT_FOUND`、`HttpStatus.NOT_FOUND`、
/// `http.StatusNotFound` 都映射到同一个数字。
pub(crate) fn status_from_http_const(name: &str) -> Option<u16> {
    let token = name.trim();
    let token = token.rsplit(['.', ':']).next().map_or(token, str::trim);
    let mut normalized: String = token
        .chars()
        .filter(|ch| *ch != '_' && *ch != '-')
        .flat_map(char::to_uppercase)
        .collect();
    if let Some(rest) = normalized.strip_prefix("STATUS") {
        normalized = rest.to_string();
    }
    // Servlet `HttpServletResponse.SC_UNAUTHORIZED` 等常量。
    if let Some(rest) = normalized.strip_prefix("SC") {
        normalized = rest.to_string();
    }
    match normalized.as_str() {
        "CONTINUE" => Some(100),
        "SWITCHINGPROTOCOLS" => Some(101),
        "OK" => Some(200),
        "CREATED" => Some(201),
        "ACCEPTED" => Some(202),
        "NONAUTHORITATIVEINFORMATION" => Some(203),
        "NOCONTENT" => Some(204),
        "RESETCONTENT" => Some(205),
        "PARTIALCONTENT" => Some(206),
        "MOVEDPERMANENTLY" => Some(301),
        "FOUND" => Some(302),
        "SEEOTHER" => Some(303),
        "NOTMODIFIED" => Some(304),
        "TEMPORARYREDIRECT" => Some(307),
        "PERMANENTREDIRECT" => Some(308),
        "BADREQUEST" => Some(400),
        "UNAUTHORIZED" => Some(401),
        "PAYMENTREQUIRED" => Some(402),
        "FORBIDDEN" => Some(403),
        "NOTFOUND" => Some(404),
        "METHODNOTALLOWED" => Some(405),
        "NOTACCEPTABLE" => Some(406),
        "PROXYAUTHENTICATIONREQUIRED" => Some(407),
        "REQUESTTIMEOUT" => Some(408),
        "CONFLICT" => Some(409),
        "GONE" => Some(410),
        "LENGTHREQUIRED" => Some(411),
        "PRECONDITIONFAILED" => Some(412),
        "PAYLOADTOOLARGE" | "CONTENTTOOLARGE" | "REQUESTENTITYTOOLARGE" => Some(413),
        "URITOOLONG" => Some(414),
        "UNSUPPORTEDMEDIATYPE" => Some(415),
        "RANGENOTSATISFIABLE" => Some(416),
        "EXPECTATIONFAILED" => Some(417),
        "IMATEAPOT" => Some(418),
        "UNPROCESSABLEENTITY" => Some(422),
        "LOCKED" => Some(423),
        "FAILEDDEPENDENCY" => Some(424),
        "TOOEARLY" => Some(425),
        "UPGRADEREQUIRED" => Some(426),
        "PRECONDITIONREQUIRED" => Some(428),
        "TOOMANYREQUESTS" => Some(429),
        "REQUESTHEADERFIELDSTOOLARGE" => Some(431),
        "UNAVAILABLEFORLEGALREASONS" => Some(451),
        "INTERNALSERVERERROR" => Some(500),
        "NOTIMPLEMENTED" => Some(501),
        "BADGATEWAY" => Some(502),
        "SERVICEUNAVAILABLE" => Some(503),
        "GATEWAYTIMEOUT" => Some(504),
        "HTTPVERSIONNOTSUPPORTED" => Some(505),
        "VARIANTALSONEGOTIATES" => Some(506),
        "INSUFFICIENTSTORAGE" => Some(507),
        "LOOPDETECTED" => Some(508),
        "NOTEXTENDED" => Some(510),
        "NETWORKAUTHENTICATIONREQUIRED" => Some(511),
        _ => status_from_number(token),
    }
}

/// 一行源码的花括号净增量(跳过字符串、字符字面量与行注释)。
///
/// 单引号只在确实是字符字面量(`'{'`、`'\n'`)时才跳过,避免把 Rust 生命周期
/// `&'static str` 当成未闭合的字符串。
pub(crate) fn brace_delta(line_text: &str) -> i32 {
    let bytes = line_text.as_bytes();
    let mut delta = 0i32;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => {
                index = skip_quoted(bytes, index, b'"');
            }
            b'\'' => {
                index = skip_char_literal(bytes, index);
            }
            b'/' if bytes.get(index + 1) == Some(&b'/') => return delta,
            b'{' => {
                delta += 1;
                index += 1;
            }
            b'}' => {
                delta -= 1;
                index += 1;
            }
            _ => index += 1,
        }
    }
    delta
}

/// 跳过一段引号字符串(遇到换行即停止)。
fn skip_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut index = start + 1;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index += 2;
        } else if bytes[index] == quote {
            return index + 1;
        } else if bytes[index] == b'\n' {
            return index;
        } else {
            index += 1;
        }
    }
    bytes.len()
}

/// 跳过字符字面量;不像字符字面量(如生命周期)时只前进一个字节。
fn skip_char_literal(bytes: &[u8], start: usize) -> usize {
    let mut index = start + 1;
    let mut consumed = 0usize;
    while index < bytes.len() && consumed < 4 {
        if bytes[index] == b'\\' {
            index += 2;
            consumed += 2;
        } else if bytes[index] == b'\'' {
            return index + 1;
        } else if bytes[index] == b'\n' {
            return start + 1;
        } else {
            index += 1;
            consumed += 1;
        }
    }
    start + 1
}

/// 源文件是否位于测试目录/测试文件(测试装配与横切面不应采集成生产事实)。
///
/// 路径可能是仓库相对路径(`web/src/__tests__/a.ts`)、带前导 `./` 的相对路径或
/// 工作区根相对路径(`__tests__/a.ts`、`tests/b.go`),因此按**目录段**判断,
/// 不要求前导 `/`;文件名侧 Java 用保留大小写的 `Test.java`/`Tests.java`
/// (避免 `Latest.java` 被当成 `*Test.java`),JS/TS 用 `.test.*`/`.spec.*` 后缀。
pub(crate) fn is_test_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./");
    let lower = trimmed.to_ascii_lowercase();
    let parts: Vec<&str> = lower.split('/').collect();
    // 最后一段是文件名,它之前的每一段都是目录。
    let directories = parts.len().saturating_sub(1);
    let in_test_dir = parts
        .iter()
        .take(directories)
        .any(|segment| matches!(*segment, "test" | "tests" | "__tests__" | "__mocks__"));
    in_test_dir
        // Java 用保留大小写的文件名判断,避免 `Latest.java` 被当成 `*Test.java`。
        || trimmed.ends_with("Test.java")
        || trimmed.ends_with("Tests.java")
        || [
            ".test.ts",
            ".test.tsx",
            ".test.js",
            ".test.jsx",
            ".spec.ts",
            ".spec.tsx",
            ".spec.js",
            ".spec.jsx",
        ]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}
