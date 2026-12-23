//! `review.md` `R2-M8` 五项边界的端到端回归(走生产入口 `ContractExtractor::enrich_source`)。
//!
//! 本文件包含:
//! - [`scan`] —把一个源码文件喂给制品提取器,拿到合并后的流程事实;
//! - `python_floor_division…` —Python `//` 在 `text::calls`/`text::split_args` 里不是注释;
//! - `c_style_line_comments…` —Rust/Go 的 `//` 仍然是注释(不能被上面的修复连坐);
//! - `js_binding_names…` —`let select =`/`let match =` 不触发 `header_conditional`,
//!   同时 Rust `match`、Go `select` 的真实分支语义保留;
//! - `cell_replace…` —`replace` 只在单参数时算 `StateMut`;
//! - `rustfmt_multiline_sqlx…` —`)`/`.method()` 换行仍是同一条链,下一句 `tx.commit` 不被吞;
//! - `object_fetch_and_route_registration…` —`store.fetch()` 不是外部读,
//!   `app.post`/`router.post` 不是外部写,真实 `fetch`/`axios` 仍要提取。
//!
//! 夹具全部内联,不落盘;断言只看 `flow_facts`,`FlowFileFacts::normalize`
//! 已保证确定性输出。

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

/// 按 `(行号, 类别, 资源)` 列出副作用(已排序,便于整段对比)。
fn effects(facts: &FlowFileFacts) -> Vec<(u32, EffectKind, String)> {
    let mut output: Vec<(u32, EffectKind, String)> = facts
        .raw_effects
        .iter()
        .map(|effect| (effect.line, effect.kind, effect.resource.clone()))
        .collect();
    output.sort();
    output
}

/// 只看外部 HTTP 读写(`ExternalRead`/`ExternalWrite`)。
fn externals(facts: &FlowFileFacts) -> Vec<(u32, EffectKind, String)> {
    effects(facts)
        .into_iter()
        .filter(|(_, kind, _)| matches!(kind, EffectKind::ExternalRead | EffectKind::ExternalWrite))
        .collect()
}

/// 按资源取第一条副作用(资源是表名/URL/字段路径时最稳)。
fn effect_of<'a>(
    facts: &'a FlowFileFacts,
    kind: EffectKind,
    resource: &str,
) -> Option<&'a RawEffect> {
    facts
        .raw_effects
        .iter()
        .find(|effect| effect.kind == kind && effect.resource == resource)
}

/// `StateMut` 的 `(行号, 作用域, 形参序号, 资源)` 列表。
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

// ---------------------------------------------------------------------------
// R2-M8 ①:Python `//` 是整除运算符,不是行注释
// ---------------------------------------------------------------------------

#[test]
fn python_floor_division_keeps_calls_and_arguments() {
    // 第 2 行的 `n // 2` 是真分支头(不是注释),第 3/4 行的 `//` 出现在实参里:
    // 旧行为把 `//` 当行注释,`calls` 截断整行、`split_args` 直接返回 None,
    // 于是这两条调用一条事实都产不出来。
    let source = r#"def charge(request, n):
    if n // 2 > 0:
        requests.post("https://pay.example.com/charge", {"n": n // 2})
    redis_client.hget("user:1", n // 2)
    return None"#;
    let facts = scan(
        "src/app.py",
        Language::Python,
        source,
        vec![function(
            "src/app.py::charge",
            1,
            5,
            "def charge(request, n)",
        )],
    );
    let external = externals(&facts);
    assert_eq!(
        external,
        vec![(
            3,
            EffectKind::ExternalWrite,
            "https://pay.example.com/charge".to_string()
        )],
        "`if n // 2` 里的外部写不能被当成注释截断:{:?}",
        effects(&facts)
    );
    let post = effect_of(
        &facts,
        EffectKind::ExternalWrite,
        "https://pay.example.com/charge",
    )
    .expect("POST 外部写");
    assert!(post.conditional, "写在 `if` 块内必须标条件");
    assert!(!post.idempotent, "POST 不是幂等写");

    // 第二个实参里带 `//`,参数切分仍要拿到第一个字面量(`hget` 的键)。
    let read = effect_of(&facts, EffectKind::CacheRead, "user:1")
        .unwrap_or_else(|| panic!("`hget` 的键要在 `//` 之后仍可读:{:?}", effects(&facts)));
    assert_eq!(read.line, 4);
    assert!(!read.conditional, "第 4 行在函数体里,不是分支内");
}

#[test]
fn c_style_line_comments_still_hide_calls() {
    // 反向保护:Go 的 `//` 仍是注释,被注释掉的 `http.Post` 不能变成外部写。
    let go = r#"package router

func register(r *gin.Engine, h Handler) {
	// http.Post("https://api.example.com/orders", "application/json", nil)
	r.POST("/orders", h.Create)
}"#;
    let go_facts = scan(
        "src/router.go",
        Language::Go,
        go,
        vec![function(
            "src/router.go::register",
            3,
            5,
            "func register(r *gin.Engine, h Handler)",
        )],
    );
    assert!(
        externals(&go_facts).is_empty(),
        "注释里的 http.Post 与路由注册都不是外部调用:{:?}",
        effects(&go_facts)
    );

    // Rust 同理:注释掉的写入不产生 DbWrite。
    let rust = r#"async fn load(pool: &PgPool) -> Result<(), Error> {
    // sqlx::query("DELETE FROM users").execute(pool).await?;
    let _ = pool;
    Ok(())
}"#;
    let rust_facts = scan(
        "src/app.rs",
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
        !rust_facts
            .raw_effects
            .iter()
            .any(|effect| effect.kind == EffectKind::DbWrite),
        "`//` 注释里的 SQL 不是写入:{:?}",
        effects(&rust_facts)
    );
}

// ---------------------------------------------------------------------------
// R2-M8 ②:`let select =` / `let match =` 是绑定名,不是分支头
// ---------------------------------------------------------------------------

#[test]
fn js_binding_names_do_not_pollute_later_lines() {
    // 无分号 TS:`let match = …` / `let select = …` 若被当成 `match`/分支关键字,
    // `header_conditional` 会一直带到后面每一行,把函数体里的写入全降级成 May。
    let source = r#"export function pick(req: Request, db: Db) {
  let match = parse(req.query.q)
  let select = choose(match)
  db.query("DELETE FROM sessions")
  return select
}"#;
    let facts = scan(
        "src/app.ts",
        Language::TypeScript,
        source,
        vec![function(
            "src/app.ts::pick",
            1,
            6,
            "export function pick(req: Request, db: Db)",
        )],
    );
    let write = effect_of(&facts, EffectKind::DbWrite, "sessions")
        .unwrap_or_else(|| panic!("第 4 行的 DB 写必须产出:{:?}", effects(&facts)));
    assert!(
        !write.conditional,
        "`let select=`/`let match=` 不是分支头,第 4 行不在条件分支里:{:?}",
        effects(&facts)
    );
    assert_eq!(write.line, 4);
}

#[test]
fn real_match_and_select_branches_stay_conditional() {
    // Rust 的 `match` 是真正的分支表达式:臂里的写入仍是 May。
    let rust = r#"fn route(kind: u8, db: &Pool) -> Result<(), Error> {
    match kind {
        1 => { sqlx::query("DELETE FROM inside_match").execute(db).await?; }
        _ => {}
    }
    sqlx::query("DELETE FROM after_match").execute(db).await?;
    Ok(())
}"#;
    let rust_facts = scan(
        "src/app.rs",
        Language::Rust,
        rust,
        vec![function(
            "src/app.rs::route",
            1,
            7,
            "fn route(kind: u8, db: &Pool) -> Result<(), Error>",
        )],
    );
    let inside = effect_of(&rust_facts, EffectKind::DbWrite, "inside_match")
        .unwrap_or_else(|| panic!("match 臂内的写入:{:?}", effects(&rust_facts)));
    assert!(
        inside.conditional,
        "match 臂内是条件分支:{:?}",
        effects(&rust_facts)
    );
    let after = effect_of(&rust_facts, EffectKind::DbWrite, "after_match")
        .unwrap_or_else(|| panic!("match 之后的写入:{:?}", effects(&rust_facts)));
    assert!(
        !after.conditional,
        "match 块之外的写入不受影响:{:?}",
        effects(&rust_facts)
    );

    // Go 的 `select { case … }` 同理。
    let go = r#"package handler

func run(rdb *redis.Client, ch chan int) {
	select {
	case <-ch:
		rdb.Set("inside_select", 1, 0)
	default:
	}
	rdb.Set("after_select", 1, 0)
}"#;
    let go_facts = scan(
        "src/handler.go",
        Language::Go,
        go,
        vec![function(
            "src/handler.go::run",
            3,
            10,
            "func run(rdb *redis.Client, ch chan int)",
        )],
    );
    let inside = effect_of(&go_facts, EffectKind::CacheWrite, "inside_select")
        .unwrap_or_else(|| panic!("select 分支内的写入:{:?}", effects(&go_facts)));
    assert!(
        inside.conditional,
        "select 分支内是条件分支:{:?}",
        effects(&go_facts)
    );
    let after = effect_of(&go_facts, EffectKind::CacheWrite, "after_select")
        .unwrap_or_else(|| panic!("select 之后的写入:{:?}", effects(&go_facts)));
    assert!(
        !after.conditional,
        "select 块之外的写入不受影响:{:?}",
        effects(&go_facts)
    );
}

// ---------------------------------------------------------------------------
// R2-M8 ③:`replace` 只有单参数的原地写法才是 StateMut
// ---------------------------------------------------------------------------

#[test]
fn single_argument_replace_is_state_mut_but_string_replace_is_not() {
    let source = r#"struct Store {
    slot: Cell<u32>,
    name: String,
}

impl Store {
    fn refresh(&self) -> u32 {
        self.slot.replace(7);
        self.name.replace("a", "b");
        self.slot.get()
    }
}

fn bump(cell: &Cell<u32>) {
    cell.replace(1);
}"#;
    let facts = scan(
        "src/store.rs",
        Language::Rust,
        source,
        vec![
            method(
                "src/store.rs::Store::refresh",
                7,
                11,
                "fn refresh(&self) -> u32",
            ),
            function("src/store.rs::bump", 14, 16, "fn bump(cell: &Cell<u32>)"),
        ],
    );
    let states = states(&facts);
    // `Cell::replace(v)` 是原地写:字段路径进 StateMut(`self` 记形参 0)。
    assert!(
        states.contains(&(8, StateScope::SelfField, Some(0), "slot".to_string())),
        "`self.slot.replace(7)` 必须产生 StateMut:{states:?}"
    );
    // `String::replace(from, to)` 返回新字符串、不动接收者。
    assert!(
        !states.iter().any(|state| state.0 == 9),
        "两参数的 `replace` 不是状态变更:{states:?}"
    );
    // `&Cell<u32>` 形参:内部可变性 + 单参数 replace → 写的是调用方可见状态。
    assert!(
        states.contains(&(15, StateScope::Param, Some(1), String::new())),
        "`&Cell<u32>` 的 `replace` 是形参写:{states:?}"
    );
}

// ---------------------------------------------------------------------------
// R2-M8 ④:rustfmt 把链拆到 `)` / `.execute(…)` 两行,仍要识别 tx_escaped
// ---------------------------------------------------------------------------

#[test]
fn rustfmt_multiline_sqlx_chain_detects_pool_escape() {
    let source = r#"async fn pay(pool: &PgPool) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE accounts SET balance = 0 WHERE id = $1",
    )
    .execute(&pool)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn pay_tx(pool: &PgPool) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE accounts SET balance = 1 WHERE id = $1",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}"#;
    let facts = scan(
        "src/pay.rs",
        Language::Rust,
        source,
        vec![
            function(
                "src/pay.rs::pay",
                1,
                9,
                "async fn pay(pool: &PgPool) -> Result<(), Error>",
            ),
            function(
                "src/pay.rs::pay_tx",
                11,
                19,
                "async fn pay_tx(pool: &PgPool) -> Result<(), Error>",
            ),
        ],
    );
    let escaped = effect_of(&facts, EffectKind::DbWrite, "accounts").expect("第一条写入事实");
    assert!(
        escaped.tx_escaped,
        "`)` / `.execute(&pool)` 换行仍是同一条链,必须标成事务逃逸:{:?}",
        effects(&facts)
    );
    assert_eq!(escaped.line, 4, "事实行号落在 SQL 字面量上");
    // 下一句 `tx.commit()` 没被当成链的一部分:提交事实必须单独存在。
    assert!(
        facts
            .raw_effects
            .iter()
            .any(|effect| effect.kind == EffectKind::TxCommit && effect.line == 8),
        "`tx.commit()` 必须仍是独立事实:{:?}",
        effects(&facts)
    );
    // 走事务句柄的写入不是逃逸(同一条链上出现 `tx` 就说明没绕开事务)。
    let escaped_writes = facts
        .raw_effects
        .iter()
        .filter(|effect| effect.kind == EffectKind::DbWrite && effect.tx_escaped)
        .count();
    assert_eq!(
        escaped_writes,
        1,
        "只有走 `&pool` 的那条是逃逸:{:?}",
        effects(&facts)
    );
    assert_eq!(
        facts
            .raw_effects
            .iter()
            .filter(|effect| effect.kind == EffectKind::TxCommit)
            .count(),
        2,
        "两个函数各有一句 `tx.commit()`:{:?}",
        effects(&facts)
    );
}

// ---------------------------------------------------------------------------
// R2-M8 ⑤:对象自带的 `fetch` / 路由注册都不是外部 HTTP
// ---------------------------------------------------------------------------

#[test]
fn object_fetch_and_route_registration_are_not_external_http() {
    let source = r#"export async function handler(req: Request, res: Response) {
  await store.fetch(req.params.id);
  app.post("/orders", createOrder);
  router.post("/orders", requireAuth, createOrder);
  const rows = await fetch("/api/orders");
  await axios.post("/api/charge", { amount: 1 });
}"#;
    let facts = scan(
        "src/app.ts",
        Language::TypeScript,
        source,
        vec![function(
            "src/app.ts::handler",
            1,
            7,
            "export async function handler(req: Request, res: Response)",
        )],
    );
    assert_eq!(
        externals(&facts),
        vec![
            (5, EffectKind::ExternalRead, "/api/orders".to_string()),
            (6, EffectKind::ExternalWrite, "/api/charge".to_string()),
        ],
        "`store.fetch()` 与 `app.post`/`router.post` 不是外部调用:{:?}",
        effects(&facts)
    );
    let read = effect_of(&facts, EffectKind::ExternalRead, "/api/orders").expect("全局 fetch");
    assert!(read.idempotent, "GET 幂等");
}
