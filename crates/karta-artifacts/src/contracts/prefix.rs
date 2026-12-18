//! 静态路由前缀解析(`.nest` / `.use` / `Group` / `include_router` / `APIRouter(prefix=)`).
//!
//! 本文件包含:
//! - [`Prefix`] —静态前缀或"无法确定"(动态/多义);
//! - [`Prefixes`] —变量 → 直接前缀 + 嵌套关系(`child` 被 `parent` 以某个前缀挂载);
//! - [`Prefixes::of`] —递归解析一个变量的完整前缀,任何一环不明或多义都返回
//!   [`Prefix::Unknown`],由调用方丢弃该变量上的全部路由(绝不猜路径)。
//!
//! 为什么单独建模:框架的嵌套注册(`nest("/api/view", api)`)意味着 `api` 上注册的
//! `/arch` 真实路径是 `/api/view/arch`。只看局部路径会造出错误端点(比漏掉更有害),
//! 所以解析不到就整组丢弃,而不是退回局部路径。
//!
//! 段归一:所有静态前缀在登记时都按**段**归一(`/api/` → `/api`、`//api/v1` →
//! `/api/v1`,见 [`super::route_trie::Segments`])。同一个 router 被 `.nest("/api/", …)`
//! 与 `.nest("/api", …)` 挂两次不再被判成"多义",重复斜杠也不会凑出假前缀。

use std::collections::BTreeMap;

use super::route_trie::Segments;
use crate::support::methods::join_path;

/// 静态前缀或"无法确定"。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Prefix {
    /// 可静态确认的前缀(空串 = 没有前缀)。
    Static(String),
    /// 动态拼接、未知子路由或多义绑定。
    Unknown,
}

impl Prefix {
    /// 取静态值;`Unknown` 返回 `None`。
    pub(crate) fn value(&self) -> Option<&str> {
        match self {
            Self::Static(value) => Some(value),
            Self::Unknown => None,
        }
    }

    /// 段归一之后的同一个前缀(`/api/` → `/api`,`//api/v1` → `/api/v1`)。
    ///
    /// 只影响**比较与拼接**:端点身份仍由 `http_endpoint_id` 决定,归一读不全
    /// (含 `..`、空白、段内表达式)时保持原样,宁可比较失败也不改写用户写的字面量。
    fn normalized(self) -> Self {
        match self {
            Self::Static(path) => Self::Static(
                Segments::parse(&path)
                    .map(|segments| segments.path().to_string())
                    .unwrap_or(path),
            ),
            Self::Unknown => Self::Unknown,
        }
    }
}

/// 一个文件内的路由前缀模型。
#[derive(Debug, Default)]
pub(crate) struct Prefixes {
    /// 变量 → 直接前缀(同一变量多次不同赋值视为多义)。
    direct: BTreeMap<String, Vec<Prefix>>,
    /// 子变量 → 被哪些 (前缀, 父变量) 挂载。
    nested: BTreeMap<String, Vec<(Prefix, String)>>,
    /// 局部变量 → 返回路由的函数(`let api = api_routes()`):嵌套挂载按别名归并。
    alias: BTreeMap<String, String>,
}

impl Prefixes {
    /// 记录别名:`let api = api_routes()` 意味着两处指的是同一组路由。
    pub(crate) fn set_alias(&mut self, var: &str, target: &str) {
        let var = var.trim();
        let target = target.trim();
        if var.is_empty() || target.is_empty() || var == target || !is_var(var) || !is_var(target) {
            return;
        }
        self.alias.insert(var.to_string(), target.to_string());
    }

    /// 记录变量的直接前缀(如 `router = APIRouter(prefix="/api")`)。
    pub(crate) fn set_direct(&mut self, var: &str, prefix: Prefix) {
        let var = var.trim();
        if var.is_empty() || !is_var(var) {
            return;
        }
        self.direct
            .entry(var.to_string())
            .or_default()
            .push(prefix.normalized());
    }

    /// 记录嵌套关系:子变量被父变量以某个前缀挂载。
    pub(crate) fn add_nest(&mut self, parent: &str, child: &str, prefix: Prefix) {
        let child = child.trim();
        if child.is_empty() || !is_var(child) {
            return;
        }
        let parent = parent.trim();
        self.nested
            .entry(child.to_string())
            .or_default()
            .push((prefix.normalized(), parent.to_string()));
    }

    /// 解析变量的完整静态前缀;未知/多义/成环返回 [`Prefix::Unknown`]。
    pub(crate) fn of(&self, var: &str) -> Prefix {
        let mut visited: Vec<String> = Vec::new();
        self.resolve(var.trim(), &mut visited)
    }

    fn resolve(&self, var: &str, visited: &mut Vec<String>) -> Prefix {
        if var.is_empty() {
            return Prefix::Static(String::new());
        }
        if visited.len() > 8 || visited.iter().any(|seen| seen == var) {
            return Prefix::Unknown;
        }
        visited.push(var.to_string());
        let direct = match self.single(self.direct.get(var)) {
            Some(prefix) => prefix,
            None => return Prefix::Unknown,
        };
        let nested = match self.effective_nested(var) {
            Some(entries) if entries.len() == 1 => {
                let Some((prefix, parent)) = entries.first().map(|entry| (&entry.0, &entry.1))
                else {
                    return Prefix::Unknown;
                };
                let parent_prefix = self.resolve(parent, visited);
                combine(&parent_prefix, prefix)
            }
            // 同一子路由被多个父路由挂载:真实前缀不唯一,不猜。
            Some(entries) if !entries.is_empty() => return Prefix::Unknown,
            _ => Prefix::Static(String::new()),
        };
        combine(&nested, &direct)
    }

    /// 该变量的嵌套项,外加"别名指向它"的嵌套项(`let api = api_routes()` 后
    /// `.nest(prefix, api)` 也要作用到 `api_routes` 上注册的路由)。
    fn effective_nested(&self, var: &str) -> Option<Vec<(Prefix, String)>> {
        let mut entries: Vec<(Prefix, String)> = Vec::new();
        if let Some(list) = self.nested.get(var) {
            entries.extend(list.iter().cloned());
        }
        for (alias, target) in &self.alias {
            if target == var
                && alias != var
                && let Some(list) = self.nested.get(alias)
            {
                entries.extend(list.iter().cloned());
            }
        }
        let mut unique: Vec<(Prefix, String)> = Vec::new();
        for entry in entries {
            if !unique.contains(&entry) {
                unique.push(entry);
            }
        }
        (!unique.is_empty()).then_some(unique)
    }

    fn single(&self, entries: Option<&Vec<Prefix>>) -> Option<Prefix> {
        let Some(entries) = entries else {
            return Some(Prefix::Static(String::new()));
        };
        let mut distinct: Vec<&Prefix> = Vec::new();
        for entry in entries {
            if !distinct.contains(&entry) {
                distinct.push(entry);
            }
        }
        if distinct.len() == 1 {
            distinct.first().map(|prefix| (*prefix).clone())
        } else {
            None
        }
    }
}

/// 两段前缀拼接;任一侧 Unknown 即 Unknown。
fn combine(parent: &Prefix, child: &Prefix) -> Prefix {
    match (parent.value(), child.value()) {
        (Some(parent), Some(child)) => Prefix::Static(join_path(parent, child)),
        _ => Prefix::Unknown,
    }
}

/// 变量名是否可当路由句柄使用。
fn is_var(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || matches!(first, '_' | '$'))
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$'))
}
