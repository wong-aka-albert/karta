//! `cache.rs` / `state_effects.rs` 的端到端回归(走生产入口 `ContractExtractor::enrich_source`)。
//!
//! 本文件包含:
//! - [`scan`] —把一个源码文件喂给制品提取器,拿到合并后的流程事实;
//! - 缓存矩阵回归:集合/位图命令补齐、`PERSIST` 不是失效、
//!   `eval`/`unlink`/`.execute`/`.call`/`.command` 的接收者校验(真实误报用例);
//! - 事务回归:真实提交/回滚(闭包事务自动提交、`&Pool` 逃逸);
//! - 状态回归:形参重赋值、Java 静态字段、Rust `impl … for`。
//!
//! 夹具全部内联,不落盘;断言只看排序后的 `flow_facts`,`FlowFileFacts::normalize`
//! 已保证确定性。

use karta_artifacts::ContractExtractor;
use karta_index::{ArtifactExtractor, FileFragment, SourceFile};
use karta_model::{EffectKind, FlowFileFacts, Language, Node, NodeKind, RawEffect, StateScope};

/// 走生产入口抽取一个源码文件的流程事实。
fn scan(path: &str, language: Language, source: &str, nodes: Vec<Node>) -> FlowFileFacts {
    let existing = FileFragment {
        nodes,
        ..FileFragment::default()
    };
    let file = SourceFile {
        path,
        source,
        language,
    };
    let fragment = ContractExtractor::new()
        .enrich_source(&file, &existing)
        .expect("enrich_source 不应失败");
    fragment.flow_facts
}

fn node(id: &str, kind: NodeKind, line: u32, end_line: u32, signature: &str) -> Node {
    Node {
        id: id.to_string(),
        label: id.rsplit("::").next().unwrap_or(id).to_string(),
        kind,
        file: "src/app".to_string(),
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

/// 按行号取一条副作用。
fn effect_at(facts: &FlowFileFacts, line: u32, kind: EffectKind) -> Option<&RawEffect> {
    facts
        .raw_effects
        .iter()
        .find(|effect| effect.line == line && effect.kind == kind)
}

fn kinds(facts: &FlowFileFacts) -> Vec<(u32, EffectKind, String)> {
    facts
        .raw_effects
        .iter()
        .map(|effect| (effect.line, effect.kind, effect.resource.clone()))
        .collect()
}

#[test]
fn redis_set_and_bitmap_commands_are_covered() {
    // go-redis 的接收者线索 + 之前漏出命令表的六个命令。
    let source = r#"package cache

func touch(rdb *redis.Client) {
	rdb.SRandMember("user:1")
	rdb.SPop("user:1")
	rdb.PFCount("hll:1")
	rdb.SInter("a", "b")
	rdb.SUnion("a", "b")
	rdb.SDiff("a", "b")
	rdb.Persist("token:1")
}"#;
    let facts = scan(
        "src/cache.go",
        Language::Go,
        source,
        vec![function(
            "src/cache.go::touch",
            3,
            10,
            "func touch(rdb *redis.Client)",
        )],
    );
    let expected = [
        (4, EffectKind::CacheRead),
        (5, EffectKind::CacheWrite),
        (6, EffectKind::CacheRead),
        (7, EffectKind::CacheRead),
        (8, EffectKind::CacheRead),
        (9, EffectKind::CacheRead),
        // PERSIST 只取消 TTL、键仍然可读:写而不是失效。
        (10, EffectKind::CacheWrite),
    ];
    for (line, kind) in expected {
        assert!(
            effect_at(&facts, line, kind).is_some(),
            "第 {line} 行应为 {kind:?}:{:?}",
            kinds(&facts)
        );
    }
    assert!(
        !facts
            .raw_effects
            .iter()
            .any(|effect| effect.kind == EffectKind::CacheInvalidate),
        "本夹具没有任何删除/失效命令:{:?}",
        kinds(&facts)
    );
}

#[test]
fn cache_exec_apis_need_a_redis_receiver() {
    let source = r#"package cache

func touch(rdb *redis.Client, fs FileSystem, runtime Runtime) {
	rdb.Eval("return 1", nil)
	rdb.Unlink("user:1")
	rdb.Cmd("HGETALL", "user:1")
	fs.Unlink("user:1")
	runtime.Execute("GET")
}"#;
    let facts = scan(
        "src/cache.go",
        Language::Go,
        source,
        vec![function(
            "src/cache.go::touch",
            3,
            9,
            "func touch(rdb *redis.Client, fs FileSystem, runtime Runtime)",
        )],
    );
    assert!(
        effect_at(&facts, 4, EffectKind::CacheWrite).is_some(),
        "`redis.Eval()` 是缓存写:{:?}",
        kinds(&facts)
    );
    assert!(
        effect_at(&facts, 5, EffectKind::CacheInvalidate).is_some(),
        "`redis.Unlink()` 是失效:{:?}",
        kinds(&facts)
    );
    assert!(
        effect_at(&facts, 6, EffectKind::CacheRead).is_some(),
        "`redis.Cmd(\"HGETALL\")` 是缓存读:{:?}",
        kinds(&facts)
    );
    assert!(
        !facts
            .raw_effects
            .iter()
            .any(|effect| effect.line == 7 || effect.line == 8),
        "POSIX `fs.Unlink` 与任意 `.Execute(\"GET\")` 不是缓存:{:?}",
        kinds(&facts)
    );
}

#[test]
fn javascript_generic_apis_are_not_cache_operations() {
    // 全仓最常见的四类误报:`eval()`、`fs.unlink()`、`runtime.execute()`、`registry.command()`。
    let source = r#"import fs from "node:fs";

export async function handler(req, res) {
  const code = eval(req.query.code);
  fs.unlink("/tmp/session");
  runtime.execute("handler");
  registry.command("deploy");
  const user = redis.get("user:1");
  return { code, user };
}"#;
    let facts = scan(
        "src/handler.js",
        Language::JavaScript,
        source,
        vec![function(
            "src/handler.js::handler",
            3,
            10,
            "export async function handler(req, res)",
        )],
    );
    let cache: Vec<(u32, EffectKind)> = facts
        .raw_effects
        .iter()
        .filter(|effect| {
            matches!(
                effect.kind,
                EffectKind::CacheRead | EffectKind::CacheWrite | EffectKind::CacheInvalidate
            )
        })
        .map(|effect| (effect.line, effect.kind))
        .collect();
    assert_eq!(
        cache,
        vec![(8, EffectKind::CacheRead)],
        "只有 `redis.get` 是缓存读:{:?}",
        kinds(&facts)
    );
}

#[test]
fn transaction_commit_and_escape_are_judged_per_statement() {
    // 正确写法:`&mut *tx` 走事务,提交后不算逃逸。
    let committed = r#"async fn pay(pool: &PgPool) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO orders (id) VALUES ($1)")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}"#;
    let facts = scan(
        "src/pay.rs",
        Language::Rust,
        committed,
        vec![function(
            "src/pay.rs::pay",
            1,
            7,
            "async fn pay(pool: &PgPool) -> Result<(), Error>",
        )],
    );
    let write = effect_at(&facts, 3, EffectKind::DbWrite).expect("应有写入");
    assert!(!write.tx_escaped, "走 `&mut *tx` 的写不该标成逃逸");
    assert!(
        effect_at(&facts, 6, EffectKind::TxCommit).is_some(),
        "{:?}",
        kinds(&facts)
    );

    // 错误写法:事务开着却把 `&pool` 交给执行器;下一句 `tx.commit()` 不能掩盖它。
    let escaped = r#"async fn pay(pool: &PgPool) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO orders (id) VALUES ($1)")
        .execute(&pool)
        .await?;
    tx.commit().await?;
    Ok(())
}"#;
    let facts = scan(
        "src/pay.rs",
        Language::Rust,
        escaped,
        vec![function(
            "src/pay.rs::pay",
            1,
            7,
            "async fn pay(pool: &PgPool) -> Result<(), Error>",
        )],
    );
    let write = effect_at(&facts, 3, EffectKind::DbWrite).expect("应有写入");
    assert!(
        write.tx_escaped,
        "`&pool` 绕过事务,提交语句在下一行也不能洗白:{:?}",
        kinds(&facts)
    );
}

#[test]
fn closure_transaction_settles_as_committed() {
    let source = r#"fn transfer(conn: &mut Conn) -> Result<(), Error> {
    conn.transaction(|tx| {
        tx.execute("INSERT INTO ledger (id) VALUES (1)")?;
        Ok(())
    })
}"#;
    let facts = scan(
        "src/ledger.rs",
        Language::Rust,
        source,
        vec![function(
            "src/ledger.rs::transfer",
            1,
            6,
            "fn transfer(conn: &mut Conn) -> Result<(), Error>",
        )],
    );
    let begin = effect_at(&facts, 2, EffectKind::TxBegin).expect("闭包事务");
    assert!(
        begin.auto_commit_on_return,
        "闭包事务正常返回由库提交,ICFG 不能当成回滚:{:?}",
        kinds(&facts)
    );
}

#[test]
fn state_writes_ignore_parameter_rebinding_and_see_static_fields() {
    let java = r#"public class Registry {
    private static final Map<String, String> CACHE = new ConcurrentHashMap<>();

    public void register(Order order, String id) {
        id = id.trim();
        order = lookup(id);
        CACHE.put(id, order.id);
    }
}"#;
    let facts = scan(
        "src/Registry.java",
        Language::Java,
        java,
        vec![method(
            "src/Registry.java::Registry::register",
            4,
            8,
            "public void register(Order order, String id)",
        )],
    );
    let states: Vec<(u32, StateScope, String)> = facts
        .raw_effects
        .iter()
        .filter(|effect| effect.kind == EffectKind::StateMut)
        .map(|effect| (effect.line, effect.scope, effect.resource.clone()))
        .collect();
    assert!(
        !states.iter().any(|state| state.0 == 5 || state.0 == 6),
        "形参纯重赋值不是状态变更:{states:?}"
    );
    assert!(
        states
            .iter()
            .any(|state| state.0 == 7 && state.1 == StateScope::GlobalStatic),
        "缩进的 Java `static` 字段写是全局状态:{states:?}"
    );
}

#[test]
fn rust_trait_impl_body_is_not_a_conditional_branch() {
    let source = r#"impl Repo for SqlRepo {
    async fn load(&self) -> Result<(), Error> {
        sqlx::query("DELETE FROM rows").execute(&self.pool).await?;
        Ok(())
    }
}"#;
    let facts = scan(
        "src/repo.rs",
        Language::Rust,
        source,
        vec![method(
            "src/repo.rs::SqlRepo::load",
            2,
            5,
            "async fn load(&self) -> Result<(), Error>",
        )],
    );
    let delete = effect_at(&facts, 3, EffectKind::DbWrite).expect("应有写入");
    assert!(
        !delete.conditional,
        "`impl Repo for SqlRepo` 的 `for` 不是分支头,写入不能被降级成 May:{:?}",
        kinds(&facts)
    );
}
