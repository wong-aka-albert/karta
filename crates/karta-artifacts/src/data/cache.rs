//! Redis / Memcached 缓存命令读写矩阵(缓存副作用判定的唯一来源)。
//!
//! 本文件包含:
//! - [`CacheOp`] —缓存读/写/失效三态,以及到 [`EffectKind`] 的映射;
//! - [`classify_command`] —按 Redis 官方 `COMMAND` 的 readonly/write 标志与
//!   Memcached 命令表归类单个命令(大小写、`_`/`-` 分隔符都不敏感);
//! - [`receiver_is_cache`] —客户端接收者线索(`redis-rs`、`go-redis`、
//!   `ioredis`/`node-redis`、`Jedis`/`Lettuce`、`redis-py`、`gomemcache` 等);
//! - [`classify_method`] —跨客户端方法名 → 命令。歧义方法(`get`/`set`/`del`/
//!   `delete`/`expire`/`eval`/`unlink`…)必须带客户端线索,专用方法(`hget`/`setex`/
//!   `zadd`…)可以直接判定;
//! - [`classify_command_style`] —命令式 API(`cmd("HGET")`、`redis.call("setex", …)`)
//!   按**字面量命令**归类,并要求方法存在 Redis 客户端证据。
//!
//! 纪律:
//! - 矩阵只收"语义确定"的命令:先查失效、再查写、最后查读,同一命令只归一类;
//! - `PUBLISH` 按 `COMMAND` 的 write 标志归 [`CacheOp::Write`](与 Redis Pub/Sub
//!   是 Redis 自身的写入一致);事件总线上的 `publish` 由事件扫描负责,调用方按
//!   接收者线索二选一,不在这里猜;
//! - `EVAL`/`EVALSHA` 未标 `no-writes` 时按写处理,显式的 `EVAL_RO`/`EVALSHA_RO`
//!   才归读;
//! - `PERSIST` 只取消 TTL、键值仍然在,所以是写而不是失效;
//! - 名称本身就是通用 API 的(`eval`/`unlink`/`send`/`execute`/`call`…)一律要求
//!   接收者线索:JS/Python 的 `eval(...)`、`fs.unlink(...)`、任意对象的
//!   `.execute(...)`/`.call(...)`/`.invoke(...)`/`.command(...)` 都不是缓存;
//! - 未知命令/含参数的命令文本一律返回 `None`,宁可漏报也不把 `get(key)` 之外的
//!   任意方法当成缓存命令。

use karta_index::EffectKind;

/// 缓存命令的三种语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum CacheOp {
    /// 只读(`GET`/`HGET`…)。
    Read,
    /// 写入(`SET`/`SETEX`/`HSET`…)。
    Write,
    /// 失效/删除(`DEL`/`UNLINK`/`EXPIRE`/`HDEL`…)。
    Invalidate,
}

impl CacheOp {
    /// 映射到流程事实里的副作用类别。
    pub(crate) fn effect_kind(self) -> EffectKind {
        match self {
            Self::Read => EffectKind::CacheRead,
            Self::Write => EffectKind::CacheWrite,
            Self::Invalidate => EffectKind::CacheInvalidate,
        }
    }
}

/// Redis `COMMAND` 里带 readonly 标志(或 Memcached 只读)的命令。
const READ_COMMANDS: &[&str] = &[
    "get",
    "gets",
    "mget",
    "hget",
    "hmget",
    "hgetall",
    "hkeys",
    "hvals",
    "hexists",
    "hlen",
    "hstrlen",
    "exists",
    "sismember",
    "smembers",
    "scard",
    "srandmember",
    "sinter",
    "sintercard",
    "sunion",
    "sdiff",
    "zscore",
    "zmscore",
    "zrange",
    "zrangebyscore",
    "zrevrange",
    "zrank",
    "zrevrank",
    "zcard",
    "zcount",
    "ttl",
    "pttl",
    "expiretime",
    "pexpiretime",
    "llen",
    "lrange",
    "lindex",
    "lpos",
    "strlen",
    "getrange",
    "getbit",
    "bitcount",
    "pfcount",
    "type",
    "keys",
    "scan",
    "sscan",
    "hscan",
    "zscan",
    "dbsize",
    "ping",
    "info",
    "dump",
    "evalro",
    "evalsharo",
    "fcallro",
    "memory",
    "object",
    "randomkey",
    "time",
    // Memcached 只读命令。
    "gat",
    "gats",
    "stats",
    "version",
];

/// Redis `COMMAND` 里带 write 标志(或 Memcached 写入)的命令。
const WRITE_COMMANDS: &[&str] = &[
    "set",
    "setex",
    "psetex",
    "setnx",
    "setxx",
    "hset",
    "hmset",
    "hsetnx",
    "hincrby",
    "hincrbyfloat",
    "incr",
    "decr",
    "incrby",
    "decrby",
    "incrbyfloat",
    "zadd",
    "zincrby",
    "zunionstore",
    "zinterstore",
    "zdiffstore",
    "lpush",
    "rpush",
    "lpushx",
    "rpushx",
    "linsert",
    "lset",
    "sadd",
    "smove",
    "spop",
    "sinterstore",
    "sunionstore",
    "sdiffstore",
    "publish",
    "spublish",
    "eval",
    "evalsha",
    "fcall",
    "append",
    "mset",
    "msetnx",
    "setrange",
    "getset",
    "getdel",
    "getex",
    "persist",
    "pfadd",
    "pfmerge",
    "rename",
    "renamenx",
    "restore",
    "sort",
    "bitfield",
    "setbit",
    "bitop",
    "copy",
    // Memcached 写入命令。
    "add",
    "replace",
    "cas",
];

/// 失效/删除类命令。
const INVALIDATE_COMMANDS: &[&str] = &[
    "del",
    "delete",
    "unlink",
    "flushdb",
    "flushall",
    "expire",
    "pexpire",
    "expireat",
    "pexpireat",
    "hdel",
    "srem",
    "zrem",
    "zremrangebyrank",
    "zremrangebyscore",
    "lpop",
    "rpop",
    "ltrim",
    "lrem",
    "touch",
];

/// 方法名里出现这些片段才当成缓存客户端接收者(小写)。
const RECEIVER_HINTS: &[&str] = &[
    "redis", "memcach", "jedis", "lettuce", "redisson", "valkey", "cache",
];

/// 接收者里出现这些片段时反而不像缓存客户端(避免 `git`/`repo` 之类误判)。
const RECEIVER_EXCLUDES: &[&str] = &["git", "repo", "repository", "branch", "commitlog"];

/// 与具体客户端绑定、无需接收者线索即可判定的专用方法。
///
/// 这里刻意不收 `get`/`set`/`del`/`delete`/`expire`/`ttl`/`incr`/`decr`/`publish`/
/// `add`/`replace`/`cas`/`touch`/`keys`/`mget`:它们同时是普通容器/映射/事件总线
/// 的常见方法名,必须靠 [`receiver_is_cache`] 才能判定。
///
/// 同样不收 `eval`/`evalsha`/`eval_ro`/`evalsha_ro`(JS/Python 的 `eval()` 是语言
/// 内建)与 `unlink`(POSIX `fs.unlink()`):这两个名字脱离接收者就是普通 API。
///
/// 表必须**升序且无重复**:调用方按二分/线性查找,顺序错乱会静默漏命令,
/// 单测 `unambiguous_methods_are_sorted_and_known` 守着这条纪律。
const UNAMBIGUOUS_METHODS: &[&str] = &[
    "bitcount",
    "bitfield",
    "decrby",
    "expireat",
    "expiretime",
    "fcall",
    "fcallro",
    "flushall",
    "flushdb",
    "getbit",
    "getdel",
    "getex",
    "getrange",
    "hdel",
    "hexists",
    "hget",
    "hgetall",
    "hincrby",
    "hkeys",
    "hlen",
    "hmget",
    "hmset",
    "hscan",
    "hset",
    "hsetnx",
    "hstrlen",
    "hvals",
    "incrby",
    "incrbyfloat",
    "lindex",
    "linsert",
    "llen",
    "lpop",
    "lpush",
    "lrange",
    "lrem",
    "lset",
    "ltrim",
    "mget",
    "msetnx",
    "pexpire",
    "pexpireat",
    "pexpiretime",
    "pfadd",
    "pfcount",
    "pfmerge",
    "psetex",
    "rpop",
    "rpush",
    "sadd",
    "scard",
    "sdiff",
    "setbit",
    "setex",
    "setnx",
    "setrange",
    "setxx",
    "sinter",
    "sismember",
    "smembers",
    "smove",
    "spop",
    "srandmember",
    "srem",
    "sscan",
    "sunion",
    "sunionstore",
    "zadd",
    "zcard",
    "zcount",
    "zincrby",
    "zmscore",
    "zrange",
    "zrangebyscore",
    "zrank",
    "zrem",
    "zrevrange",
    "zscan",
    "zscore",
];

/// 只有 Redis 客户端才会用的命令式方法名:字面量命令本身就足以定案。
const REDIS_ONLY_COMMAND_METHODS: &[&str] = &["cmd", "executecommand", "rawcommand", "sendcommand"];

/// 命令式 API 的方法名(第一个字面量参数就是命令)。
///
/// 这些名字同时是普通运行时 API(`runtime.execute(…)`、`fn.call(…)`、
/// `registry.command(…)`),所以判定必须叠加接收者或字面量证据,见
/// [`classify_command_style`]。
const COMMAND_METHODS: &[&str] = &[
    "cmd",
    "command",
    "do",
    "execute",
    "executecommand",
    "rawcommand",
    "sendcommand",
    "call",
    "invoke",
];

/// 归一化命令/方法文本:小写化,丢掉 `_`/`-`/`$` 分隔符,拒绝非纯标识符文本。
fn normalize(token: &str) -> Option<String> {
    let trimmed = token
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '`' | '(' | ')'));
    if trimmed.is_empty() {
        return None;
    }
    let mut key = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() {
            key.push(ch.to_ascii_lowercase());
        } else if matches!(ch, '_' | '-' | '$') {
            // `set_ex` → `setex`、`FLUSH_ALL` → `flushall`、`$queryRaw` → `queryraw`。
        } else {
            return None;
        }
    }
    (!key.is_empty()).then_some(key)
}

/// 按官方命令表归类一个**纯命令**文本。
pub(crate) fn classify_command(token: &str) -> Option<CacheOp> {
    let key = normalize(token)?;
    if INVALIDATE_COMMANDS.contains(&key.as_str()) {
        return Some(CacheOp::Invalidate);
    }
    if WRITE_COMMANDS.contains(&key.as_str()) {
        return Some(CacheOp::Write);
    }
    if READ_COMMANDS.contains(&key.as_str()) {
        return Some(CacheOp::Read);
    }
    None
}

/// 接收者链是否像某个 Redis/Memcached 客户端。
pub(crate) fn receiver_is_cache(chain: &str) -> bool {
    let lower = chain.to_ascii_lowercase();
    if RECEIVER_EXCLUDES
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
        matches!(*segment, "rdb" | "kv") || RECEIVER_HINTS.iter().any(|hint| segment.contains(hint))
    })
}

/// 按客户端方法名归类;歧义方法必须有缓存接收者线索。
pub(crate) fn classify_method(receiver: Option<&str>, method: &str) -> Option<CacheOp> {
    let key = normalize(method)?;
    let hinted = receiver.is_some_and(receiver_is_cache);
    if !hinted && !UNAMBIGUOUS_METHODS.contains(&key.as_str()) {
        return None;
    }
    classify_command(&key)
}

/// 命令式 API:`cmd("HGET")`、`redis.call("setex", …)`、`client.execute("HGETALL")`。
///
/// `call`/`invoke`/`execute`/`command`/`do` 同时是无数普通运行时的方法名
/// (`fn.call(x)`、`runtime.execute(task)`、`registry.command("deploy")`),
/// 只有命令文本本身不构成证据。判定顺序:
/// 1. 方法名是 Redis 客户端独有的(`cmd`/`rawcommand`/`sendcommand`/`executecommand`)
///    → 只凭字面量命令;
/// 2. 接收者是缓存客户端(`redis`/`jedis`/`cache`…)→ 只凭字面量命令;
/// 3. 字面量命令本身是专用 Redis 命令(`HGETALL`/`SETEX`/`SRANDMEMBER`…)
///    → 任何接收者都算(`client.execute("HGETALL")` 仍是缓存读)。
pub(crate) fn classify_command_style(
    receiver: Option<&str>,
    method: &str,
    first_literal: Option<&str>,
) -> Option<CacheOp> {
    let key = normalize(method)?;
    if !COMMAND_METHODS.contains(&key.as_str()) {
        return None;
    }
    let literal = first_literal?;
    let op = classify_command(literal)?;
    if REDIS_ONLY_COMMAND_METHODS.contains(&key.as_str())
        || receiver.is_some_and(receiver_is_cache)
        || is_unambiguous_command(literal)
    {
        return Some(op);
    }
    None
}

/// 命令文本本身是不是专用 Redis 命令(脱离接收者也无歧义)。
fn is_unambiguous_command(token: &str) -> bool {
    normalize(token).is_some_and(|key| UNAMBIGUOUS_METHODS.contains(&key.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_table_is_case_and_separator_insensitive() {
        assert_eq!(classify_command("HGET"), Some(CacheOp::Read));
        assert_eq!(classify_command("hget"), Some(CacheOp::Read));
        assert_eq!(classify_command("SetEx"), Some(CacheOp::Write));
        assert_eq!(classify_command("SET_EX"), Some(CacheOp::Write));
        assert_eq!(classify_command("Del"), Some(CacheOp::Invalidate));
        assert_eq!(classify_command("FLUSH_ALL"), Some(CacheOp::Invalidate));
        assert_eq!(classify_command("EVAL_RO"), Some(CacheOp::Read));
        assert_eq!(classify_command("unknown_command"), None);
        assert_eq!(classify_command("GET key"), None);
    }

    #[test]
    fn plan_examples_map_to_expected_kinds() {
        assert_eq!(
            classify_command("HGET").map(CacheOp::effect_kind),
            Some(EffectKind::CacheRead)
        );
        assert_eq!(
            classify_command("SETEX").map(CacheOp::effect_kind),
            Some(EffectKind::CacheWrite)
        );
        assert_eq!(
            classify_command("DEL").map(CacheOp::effect_kind),
            Some(EffectKind::CacheInvalidate)
        );
    }

    #[test]
    fn ambiguous_methods_need_a_client_hint() {
        assert_eq!(classify_method(None, "get"), None);
        assert_eq!(classify_method(Some("map"), "get"), None);
        assert_eq!(classify_method(Some("redis"), "get"), Some(CacheOp::Read));
        assert_eq!(classify_method(Some("r"), "get"), None);
        assert_eq!(classify_method(Some("cache"), "set"), Some(CacheOp::Write));
        assert_eq!(
            classify_method(Some("self.cache"), "delete"),
            Some(CacheOp::Invalidate)
        );
        assert_eq!(
            classify_method(Some("self.cache"), "Expire"),
            Some(CacheOp::Invalidate)
        );
        assert_eq!(
            classify_method(Some("cache"), "publish"),
            Some(CacheOp::Write)
        );
    }

    #[test]
    fn unambiguous_methods_work_without_hints() {
        assert_eq!(classify_method(None, "hget"), Some(CacheOp::Read));
        assert_eq!(classify_method(None, "set_ex"), Some(CacheOp::Write));
        assert_eq!(classify_method(None, "Del"), None);
        assert_eq!(classify_method(None, "zadd"), Some(CacheOp::Write));
        assert_eq!(classify_method(None, "lpush"), Some(CacheOp::Write));
        assert_eq!(classify_method(None, "sismember"), Some(CacheOp::Read));
        assert_eq!(classify_method(None, "expire"), None);
    }

    #[test]
    fn multi_client_receivers_are_recognised() {
        for receiver in [
            "redis",
            "redisClient",
            "self.redis_conn",
            "rdb",
            "r.cache",
            "cacheClient",
            "memcache",
            "memcachedClient",
            "jedis",
            "lettuceConnection",
            "redissonClient",
            "valkey",
        ] {
            assert!(receiver_is_cache(receiver), "{receiver} 应识别为缓存客户端");
        }
        for receiver in ["git", "repo", "repository.commit", "db", "conn", "map"] {
            assert!(
                !receiver_is_cache(receiver),
                "{receiver} 不应识别为缓存客户端"
            );
        }
    }

    #[test]
    fn command_style_calls_need_receiver_or_distinctive_command() {
        // `cmd`/`rawcommand` 是 Redis 客户端独有方法名:光字面量就够。
        assert_eq!(
            classify_command_style(None, "cmd", Some("HGET")),
            Some(CacheOp::Read)
        );
        assert_eq!(
            classify_command_style(None, "rawCommand", Some("SETEX")),
            Some(CacheOp::Write)
        );
        // 接收者像缓存客户端:`execute`/`call`/`do` 才成立。
        assert_eq!(
            classify_command_style(Some("redis"), "execute", Some("del")),
            Some(CacheOp::Invalidate)
        );
        assert_eq!(
            classify_command_style(Some("self.redisConn"), "Do", Some("GET")),
            Some(CacheOp::Read)
        );
        assert_eq!(
            classify_command_style(Some("jedis"), "call", Some("setex")),
            Some(CacheOp::Write)
        );
        // 字面量本身是专用 Redis 命令:任意接收者成立(`client.execute("HGETALL")`)。
        assert_eq!(
            classify_command_style(Some("client"), "execute", Some("HGETALL")),
            Some(CacheOp::Read)
        );
        assert_eq!(
            classify_command_style(Some("runner"), "invoke", Some("srandmember")),
            Some(CacheOp::Read)
        );
        // 通用运行时 API + 通用命令文本:不是缓存。
        assert_eq!(
            classify_command_style(None, "call", Some("del")),
            None,
            "`call(\"del\")` 的命令文本本身有歧义,又没有缓存接收者"
        );
        // 字面量是专用 Redis 命令时,通用方法名也能定案(`client.execute("SETEX")`)。
        assert_eq!(
            classify_command_style(None, "call", Some("setex")),
            Some(CacheOp::Write)
        );
        assert_eq!(
            classify_command_style(Some("runtime"), "execute", Some("handler")),
            None
        );
        assert_eq!(
            classify_command_style(Some("registry"), "command", Some("deploy")),
            None
        );
        assert_eq!(
            classify_command_style(Some("pool"), "execute", Some("GET")),
            None,
            "`pool.execute(\"GET\")` 缺缓存证据,不能当缓存读"
        );
        assert_eq!(
            classify_command_style(Some("redis"), "hget", Some("GET")),
            None
        );
        assert_eq!(classify_command_style(Some("redis"), "cmd", None), None);
    }

    #[test]
    fn eval_unlink_and_persist_follow_redis_semantics() {
        // `eval`/`unlink` 是通用 API 名:没有缓存接收者就不成立。
        assert_eq!(classify_method(None, "eval"), None);
        assert_eq!(classify_method(None, "unlink"), None);
        assert_eq!(classify_method(Some("fs"), "unlink"), None);
        assert_eq!(classify_method(Some("serde_json"), "eval"), None);
        // 带接收者线索时仍然是 Redis 语义。
        assert_eq!(classify_method(Some("redis"), "eval"), Some(CacheOp::Write));
        assert_eq!(
            classify_method(Some("redisClient"), "eval_sha"),
            Some(CacheOp::Write)
        );
        assert_eq!(
            classify_method(Some("redis"), "UNLINK"),
            Some(CacheOp::Invalidate)
        );
        // PERSIST 只取消 TTL、键仍然可读:是写而不是失效。
        assert_eq!(
            classify_method(Some("redis"), "persist"),
            Some(CacheOp::Write)
        );
        assert_eq!(
            classify_command("PERSIST").map(CacheOp::effect_kind),
            Some(EffectKind::CacheWrite)
        );
    }

    #[test]
    fn set_and_sorted_set_family_is_complete() {
        for (command, expected) in [
            ("srandmember", CacheOp::Read),
            ("sinter", CacheOp::Read),
            ("sunion", CacheOp::Read),
            ("sdiff", CacheOp::Read),
            ("pfcount", CacheOp::Read),
            ("spop", CacheOp::Write),
        ] {
            assert_eq!(classify_command(command), Some(expected), "{command}");
            assert_eq!(
                classify_method(None, command),
                Some(expected),
                "{command} 是无接收者也能判定的专用命令"
            );
        }
    }

    #[test]
    fn unambiguous_methods_are_sorted_and_known() {
        // 死代码回归:UNAMBIGUOUS_METHODS 里任何一条都必须真的落到命令表,
        // 否则就是"漏表 → 永远返回 None"。
        for method in UNAMBIGUOUS_METHODS {
            assert!(
                classify_command(method).is_some(),
                "{method} 在专用方法表里但不在命令表(永远返回 None)"
            );
        }
        let mut sorted = UNAMBIGUOUS_METHODS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, UNAMBIGUOUS_METHODS, "专用方法表必须升序且无重复");
        for (name, table) in [
            ("READ_COMMANDS", READ_COMMANDS),
            ("WRITE_COMMANDS", WRITE_COMMANDS),
            ("INVALIDATE_COMMANDS", INVALIDATE_COMMANDS),
        ] {
            let mut unique = table.to_vec();
            unique.sort_unstable();
            unique.dedup();
            assert_eq!(unique.len(), table.len(), "{name} 不能有重复条目");
        }
        // 同一命令只能归一类(判定顺序:失效 → 写 → 读)。
        for command in READ_COMMANDS {
            assert!(
                !WRITE_COMMANDS.contains(command) && !INVALIDATE_COMMANDS.contains(command),
                "{command} 同时出现在读表与写/失效表"
            );
        }
        for command in WRITE_COMMANDS {
            assert!(
                !INVALIDATE_COMMANDS.contains(command),
                "{command} 同时出现在写表与失效表"
            );
        }
    }

    #[test]
    fn memcached_commands_are_covered() {
        for method in ["get", "gets", "stats"] {
            assert_eq!(
                classify_method(Some("memcache"), method),
                Some(CacheOp::Read),
                "{method} 应为只读"
            );
        }
        for method in ["set", "add", "replace", "incr", "decr", "cas"] {
            assert_eq!(
                classify_method(Some("memcache"), method),
                Some(CacheOp::Write),
                "{method} 应为写入"
            );
        }
        for method in ["delete", "flush_all", "touch"] {
            assert_eq!(
                classify_method(Some("memcache"), method),
                Some(CacheOp::Invalidate),
                "{method} 应为失效"
            );
        }
        // `incr` 同时是 Redis/Memcached 的写命令,没有线索时不猜。
        assert_eq!(classify_method(None, "incr"), None);
    }
}
