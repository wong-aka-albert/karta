//! HTTP 路由段匹配:按 Method 分桶的**逐段** Trie(纯数据、零 I/O、零三方依赖)。
//!
//! 为什么不是整段 regex / 跨段 substring:路由里的"动态"只发生在**段**这一级
//! (`/users/:id` 只把 `:id` 这一段当参数)。用整段正则或跨段字符串比较,会把
//! `/users/42/detail` 误判成 `/users/:id`、把 `/api` 误判成 `/api/v2`,也解释不了
//! "同一字面量路径为什么连不上参数路由"。本文件只做三件事:
//!
//! - [`Segments::parse`] —把路径切成段并保守归一:`:id`/`{id}`/`${id}`/`<int:id>`/
//!   `{param}` 一律归成一段参数,`%s`/`%d` 这类 printf 占位同义,`*`/`*rest` 只允许
//!   作为**尾段**通配;重复斜杠直接吞掉(不产生空段),`..`/`.`/空白/引号/段内星号
//!   一律判为不可解析,宁漏不猜;
//! - [`RouteTrie::insert`] —按 method 分桶登记 pattern:同一归一 pattern 重复注册
//!   (例如 `/users/:id` 与 `/users/{id}`)只留一次,输出与注册顺序无关;
//! - [`RouteTrie::lookup`] / [`RouteTrie::match_route`] —method + path 逐段查询,命中多个
//!   候选时取"静态段最多、其次不含尾段通配"的最具体者;同精度多义
//!   (`/a/{p}/x` 与 `/a/x/{p}`)不挑一个,由调用方保守放弃。
//!
//! 为什么放在核心:同一套段语义必须同时服务两处匹配,否则两处会各自漂移——
//! - 制品侧(`karta-artifacts` 的 `Builder`):**同文件**路由注册 ↔ 客户端字面量调用;
//! - 核心链接阶段的 [`crate::Linker`]:**全仓**真实端点 ↔ 跨文件客户端调用
//!   (`GET /users/42` 汇合到别的文件里定义的 `GET /users/{param}`)。
//!
//! 纪律:`BTreeMap` 保证遍历顺序确定,查询不改状态;路径大小写原样保留(它进
//! `endpoint:http:<METHOD>:<path>` 身份),不做任何大小写折叠。

use std::cmp::Ordering;
use std::collections::BTreeMap;

use crate::extract::canonical_http_path;

/// 单段参数在规范路径里的固定写法(与 [`canonical_http_path`] 同口径)。
const PARAM_SEGMENT: &str = "{param}";

/// 归一化之后的单段。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    /// 静态字面量段(大小写原样保留)。
    Static(String),
    /// 单段参数:只吃一段,不吃跨段。
    Param,
    /// 尾段通配(`*` / `*rest`):吃至少一段,且只能收尾。
    Wildcard,
}

/// 一条路径切出来的段序列(附带规范文本)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segments {
    /// 规范路径文本(`/api/users/{param}`):回代端点 ID 时直接用它。
    path: String,
    /// 逐段的匹配语义,与 `path` 的分段一一对应。
    segments: Vec<Segment>,
}

impl Segments {
    /// 切段 + 保守归一;任何一段读不全都返回 `None`。
    ///
    /// 归一规则完全复用 [`canonical_http_path`]:端点 ID 用哪套口径切段,
    /// 匹配就用哪套,不给"ID 是 `{param}` 但匹配看 `:id`"这类错位留口子。
    pub fn parse(path: &str) -> Option<Self> {
        let canonical = canonical_http_path(path)?;
        let mut segments: Vec<Segment> = Vec::new();
        if canonical != "/" {
            for raw in canonical.trim_start_matches('/').split('/') {
                segments.push(classify(raw)?);
            }
        }
        // 尾段通配只能收尾:中间出现 `*` 说明这是拼接残片或正则片段,不参与匹配。
        let wildcard_at = segments
            .iter()
            .position(|segment| *segment == Segment::Wildcard);
        if wildcard_at.is_some_and(|index| index + 1 != segments.len()) {
            return None;
        }
        Some(Self {
            path: canonical,
            segments,
        })
    }

    /// 规范路径文本(段归一之后)。
    pub fn path(&self) -> &str {
        &self.path
    }
}

/// 单段归一;`None` 表示这一段读不全,整条路径不参与匹配。
fn classify(raw: &str) -> Option<Segment> {
    if raw == PARAM_SEGMENT {
        return Some(Segment::Param);
    }
    // 尾段通配:`*`(Express/Flask)或 `*rest`(Axum `/*rest`、Gin `/*action`)。
    if let Some(name) = raw.strip_prefix('*') {
        let named = !name.is_empty()
            && name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
        if raw == "*" || named {
            return Some(Segment::Wildcard);
        }
        // `*` 后面还接了别的东西(正则/拼接):这一段不是单纯的尾通配。
        return None;
    }
    // printf 占位(`%s`/`%d`/`%v` ...):Go/Java 包装层里与 `:id` 同义。
    if is_printf_placeholder(raw) {
        return Some(Segment::Param);
    }
    // 静态段里残留参数写法/不可见字符 = 拼出来的路径:不参与匹配,宁漏不猜。
    if raw.chars().any(|ch| {
        ch.is_control()
            || ch.is_whitespace()
            || matches!(ch, '"' | '\'' | '`' | '\\' | '{' | '}' | '<' | '>' | '*')
    }) {
        return None;
    }
    Some(Segment::Static(raw.to_string()))
}

/// `%s` / `%d` / `%v` 这类 printf 占位(整段只有一个转换字母)。
fn is_printf_placeholder(raw: &str) -> bool {
    raw.strip_prefix('%')
        .is_some_and(|verb| matches!(verb, "s" | "d" | "i" | "v" | "q" | "f"))
}

/// 按 HTTP method 分桶的段前缀 Trie。
///
/// 边只有三种:静态段、单段参数、尾段通配。查询与登记两侧都先归一到段,
/// 所以不存在"跨段吃掉一段"或"多个斜杠凑成假匹配"。
///
/// `method` 必须是**已归一**的大写方法([`crate::extract::normalize_http_method`] 的产物):
/// 分桶按字面量字符串比较,`get` 与 `GET` 会落进两个桶。
#[derive(Debug, Default, Clone)]
pub struct RouteTrie {
    /// method(大写)→ 段树。
    buckets: BTreeMap<String, Node>,
}

impl RouteTrie {
    /// 登记一条已归一 pattern;返回 `true` 表示这是 `(method, pattern)` 的首次登记。
    ///
    /// 重复 pattern(`/users/:id` 与 `/users/{id}` 归一后相同)只留第一次:
    /// 它们本来就是同一条路由,重复登记不该产出第二个端点。
    pub fn insert(&mut self, method: &str, segments: &Segments) -> bool {
        let static_count = segments
            .segments
            .iter()
            .filter(|segment| matches!(segment, Segment::Static(_)))
            .count();
        let wildcard_tail = segments.segments.last() == Some(&Segment::Wildcard);
        let terminal = Terminal {
            pattern: segments.path.clone(),
            static_count,
            wildcard_tail,
        };
        self.buckets
            .entry(method.to_string())
            .or_default()
            .insert(&segments.segments, &terminal)
    }

    /// method + path 逐段查询,命中返回注册时的**规范 pattern 文本**(可直接回代端点 ID)。
    ///
    /// 多个候选同时命中时取最具体的一个(静态段最多,其次不含尾段通配);
    /// 同精度多义与没有候选都返回 `None`:调用方宁可漏一条边,也不连到猜出来的端点。
    /// 需要区分"多义"与"没有候选"时用 [`Self::match_route`]。
    pub fn lookup<'a>(&'a self, method: &str, segments: &Segments) -> Option<&'a str> {
        self.match_route(method, segments).pattern()
    }

    /// 同 [`Self::lookup`],但把"同精度多义"与"没有候选"分开报给调用方。
    ///
    /// 链接阶段必须区分这两者:多义要计数丢弃,没有候选才允许继续物化占位——
    /// 多义时把字面量占位物化出来,等于把"猜不到"伪装成"已定义"。
    pub fn match_route<'a>(&'a self, method: &str, segments: &Segments) -> RouteMatch<'a> {
        let Some(root) = self.buckets.get(method) else {
            return RouteMatch::Miss;
        };
        let mut best = Best::default();
        root.collect(&segments.segments, &mut best);
        if best.ambiguous {
            return RouteMatch::Ambiguous;
        }
        best.terminal.map_or(RouteMatch::Miss, |terminal| {
            RouteMatch::Hit(&terminal.pattern)
        })
    }
}

/// 一次段匹配的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteMatch<'a> {
    /// 命中了唯一的最具体 pattern(注册时的规范文本)。
    Hit(&'a str),
    /// 多条**同精度** pattern 同时命中:调用方必须放弃,不许挑一个。
    Ambiguous,
    /// 没有任何已登记 pattern 能逐段吃完整条路径。
    Miss,
}

impl<'a> RouteMatch<'a> {
    /// 命中时取 pattern 文本;多义与未命中都返回 `None`。
    pub fn pattern(self) -> Option<&'a str> {
        match self {
            Self::Hit(pattern) => Some(pattern),
            Self::Ambiguous | Self::Miss => None,
        }
    }
}

/// 段树节点。
#[derive(Debug, Default, Clone)]
struct Node {
    /// 静态段边(键为段原文,`BTreeMap` 保证遍历顺序确定)。
    statics: BTreeMap<String, Node>,
    /// 单段参数边(至多一条)。
    param: Option<Box<Node>>,
    /// 尾段通配边(至多一条,必是叶子)。
    wildcard: Option<Box<Node>>,
    /// 该节点是否为某个已登记 pattern 的终点。
    terminal: Option<Terminal>,
}

impl Node {
    /// 递归登记:沿段下降,末端写入终点。
    fn insert(&mut self, rest: &[Segment], terminal: &Terminal) -> bool {
        let Some((first, tail)) = rest.split_first() else {
            if self.terminal.is_some() {
                return false;
            }
            self.terminal = Some(terminal.clone());
            return true;
        };
        self.child_mut(first).insert(tail, terminal)
    }

    /// 取/建一段的子节点。
    fn child_mut(&mut self, segment: &Segment) -> &mut Node {
        match segment {
            Segment::Static(text) => self.statics.entry(text.clone()).or_default(),
            Segment::Param => self.param.get_or_insert_with(Box::default).as_mut(),
            Segment::Wildcard => self.wildcard.get_or_insert_with(Box::default).as_mut(),
        }
    }

    /// 顺着目标段下降,把所有命中的终点交给 `best` 挑最具体的一个。
    fn collect<'a>(&'a self, rest: &[Segment], best: &mut Best<'a>) {
        // 只有目标段**全部**吃完,当前节点才算命中:参数/通配都不能吃掉不该吃的段。
        if rest.is_empty() {
            if let Some(terminal) = &self.terminal {
                best.offer(terminal);
            }
            return;
        }
        let Some((first, tail)) = rest.split_first() else {
            return;
        };
        // 静态段只吃同名的静态目标段。
        if let Segment::Static(text) = first
            && let Some(child) = self.statics.get(text)
        {
            child.collect(tail, best);
        }
        // 参数段吃一段静态目标段(具体 id 落到参数路由上),也吃目标段本来就是参数的情况。
        if let Some(child) = &self.param
            && !matches!(first, Segment::Wildcard)
        {
            child.collect(tail, best);
        }
        // 尾段通配吃剩下的全部段,至少一段(`rest` 非空已保证)。
        if let Some(child) = &self.wildcard
            && let Some(terminal) = &child.terminal
        {
            best.offer(terminal);
        }
    }
}

/// 一条已登记 pattern 的匹配元数据。
#[derive(Debug, Clone)]
struct Terminal {
    /// 登记时的规范路径文本。
    pattern: String,
    /// pattern 里的静态段数:特异性第一关键字(越多越具体)。
    static_count: usize,
    /// pattern 是否以尾段通配收尾:特异性第二关键字(不含通配者更具体)。
    wildcard_tail: bool,
}

/// 查询候选收集器:留最具体的终点,并记下"同精度多义"。
#[derive(Debug, Default)]
struct Best<'a> {
    terminal: Option<&'a Terminal>,
    /// 是否出现过与当前最佳同精度、但 pattern 不同的候选。
    ambiguous: bool,
}

impl<'a> Best<'a> {
    fn offer(&mut self, terminal: &'a Terminal) {
        let Some(current) = self.terminal else {
            self.terminal = Some(terminal);
            return;
        };
        if current.pattern == terminal.pattern {
            return;
        }
        match specificity(terminal).cmp(&specificity(current)) {
            Ordering::Greater => {
                self.terminal = Some(terminal);
                self.ambiguous = false;
            }
            Ordering::Equal => self.ambiguous = true,
            Ordering::Less => {}
        }
    }
}

/// 特异性:静态段越多越具体;静态段相同时不含尾段通配的更具体。
fn specificity(terminal: &Terminal) -> (usize, bool) {
    (terminal.static_count, !terminal.wildcard_tail)
}

#[cfg(test)]
mod tests {
    //! 段归一与 Trie 语义单测:占位写法、method 隔离、静态优先、尾通配与同精度多义。

    use super::{RouteMatch, RouteTrie, Segments};

    // -----------------------------------------------------------------------
    // 段归一
    // -----------------------------------------------------------------------

    #[test]
    fn segments_normalize_placeholders_and_repeated_slashes() {
        // 五种占位写法 + 重复斜杠 + 尾斜杠都归到同一条规范路径。
        for raw in [
            "/api//users/:id/",
            "/api/users/{id}",
            "/api/users/${id}",
            "/api/users/<int:id>",
            "/api/users/{param}",
        ] {
            let segments = Segments::parse(raw).expect("应能切段");
            assert_eq!(segments.path(), "/api/users/{param}", "输入 {raw}");
        }
        // printf 占位与 `:id` 同义(段语义是参数),但规范文本保留原文。
        let printf = Segments::parse("/api/users/%s").expect("应能切段");
        assert_eq!(printf.path(), "/api/users/%s");
    }

    #[test]
    fn segments_accept_only_trailing_wildcards() {
        let trailing = Segments::parse("/api/*rest").expect("尾段通配应能切段");
        assert_eq!(trailing.path(), "/api/*rest");
        // 中间通配 / 段内星号 / 上跳段 / 相对路径一律不参与匹配。
        for raw in [
            "/api/*/users",
            "/api/v*",
            "/api/../users",
            "api/users",
            "/api/a b",
        ] {
            assert!(Segments::parse(raw).is_none(), "输入 {raw} 不该参与匹配");
        }
    }

    // -----------------------------------------------------------------------
    // Trie 语义
    // -----------------------------------------------------------------------

    #[test]
    fn insert_dedupes_normalized_patterns() {
        let mut trie = RouteTrie::default();
        let first = Segments::parse("/users/:id").expect("切段");
        let duplicate = Segments::parse("/users/{userId}").expect("切段");
        assert!(trie.insert("GET", &first), "首次登记");
        assert!(
            !trie.insert("GET", &duplicate),
            "归一后同一 pattern 必须去重"
        );
        assert!(trie.insert("POST", &first), "不同 method 是不同路由");
    }

    #[test]
    fn lookup_is_method_isolated() {
        let mut trie = RouteTrie::default();
        trie.insert("POST", &Segments::parse("/users").expect("切段"));
        assert!(
            trie.lookup("GET", &Segments::parse("/users").expect("切段"))
                .is_none(),
            "GET 不能借到 POST 的 pattern"
        );
        assert_eq!(
            trie.lookup("POST", &Segments::parse("/users").expect("切段"))
                .map(str::to_string),
            Some("/users".to_string())
        );
    }

    #[test]
    fn lookup_prefers_the_most_specific_pattern() {
        let mut trie = RouteTrie::default();
        trie.insert("GET", &Segments::parse("/users/:id").expect("切段"));
        trie.insert("GET", &Segments::parse("/users/me").expect("切段"));
        trie.insert("GET", &Segments::parse("/users/*rest").expect("切段"));
        // 静态段优先于参数段,参数段优先于尾段通配。
        assert_eq!(
            trie.lookup("GET", &Segments::parse("/users/me").expect("切段"))
                .map(str::to_string),
            Some("/users/me".to_string())
        );
        assert_eq!(
            trie.lookup("GET", &Segments::parse("/users/42").expect("切段"))
                .map(str::to_string),
            Some("/users/{param}".to_string())
        );
        assert_eq!(
            trie.lookup("GET", &Segments::parse("/users/42/posts").expect("切段"))
                .map(str::to_string),
            Some("/users/*rest".to_string())
        );
        // `/users/42/` 的尾斜杠被归一掉,仍是那条参数路由。
        assert_eq!(
            trie.lookup("GET", &Segments::parse("/users/42/").expect("切段"))
                .map(str::to_string),
            Some("/users/{param}".to_string())
        );
    }

    #[test]
    fn lookup_refuses_same_specificity_ties() {
        let mut trie = RouteTrie::default();
        trie.insert("GET", &Segments::parse("/a/:p/x").expect("切段"));
        trie.insert("GET", &Segments::parse("/a/x/:p").expect("切段"));
        assert!(
            trie.lookup("GET", &Segments::parse("/a/x/x").expect("切段"))
                .is_none(),
            "同精度多义必须放弃而不是挑一个"
        );
        // 只有一条能命中时不构成多义。
        assert_eq!(
            trie.lookup("GET", &Segments::parse("/a/x/y").expect("切段"))
                .map(str::to_string),
            Some("/a/x/{param}".to_string())
        );
    }

    #[test]
    fn match_route_separates_ambiguity_from_a_miss() {
        // 链接阶段必须能区分这两种"没连上":多义计数丢弃、无候选才物化占位。
        let mut trie = RouteTrie::default();
        trie.insert("GET", &Segments::parse("/a/:p/x").expect("切段"));
        trie.insert("GET", &Segments::parse("/a/x/:p").expect("切段"));
        assert_eq!(
            trie.match_route("GET", &Segments::parse("/a/x/x").expect("切段")),
            RouteMatch::Ambiguous
        );
        assert_eq!(
            trie.match_route("GET", &Segments::parse("/a/x/y").expect("切段")),
            RouteMatch::Hit("/a/x/{param}")
        );
        assert_eq!(
            trie.match_route("GET", &Segments::parse("/nowhere").expect("切段")),
            RouteMatch::Miss
        );
        assert_eq!(
            trie.match_route("POST", &Segments::parse("/a/x/y").expect("切段")),
            RouteMatch::Miss,
            "method 不同就是没有候选,不是多义"
        );
        // 多义的 pattern() 也必须是 None:不给调用方"随便挑一个"的机会。
        assert_eq!(
            trie.match_route("GET", &Segments::parse("/a/x/x").expect("切段"))
                .pattern(),
            None
        );
    }

    #[test]
    fn trailing_wildcard_needs_at_least_one_segment() {
        let mut trie = RouteTrie::default();
        trie.insert("GET", &Segments::parse("/api/*rest").expect("切段"));
        assert!(
            trie.lookup("GET", &Segments::parse("/api").expect("切段"))
                .is_none(),
            "尾段通配不能吃掉零段"
        );
        assert!(
            trie.lookup("GET", &Segments::parse("/api/x").expect("切段"))
                .is_some()
        );
    }

    #[test]
    fn single_segment_params_do_not_swallow_extra_segments() {
        let mut trie = RouteTrie::default();
        trie.insert("GET", &Segments::parse("/users/:id").expect("切段"));
        assert!(
            trie.lookup("GET", &Segments::parse("/users/42/posts").expect("切段"))
                .is_none(),
            "参数段只吃一段,多吃一段就是另一条路由"
        );
        assert!(
            trie.lookup("GET", &Segments::parse("/users").expect("切段"))
                .is_none(),
            "少一段也不能算命中"
        );
    }
}
