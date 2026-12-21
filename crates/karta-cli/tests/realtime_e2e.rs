//! opt-in 真进程实时同步准确性 E2E。
//!
//! 与 `sync::tests` 的进程内单测不同，这里启动真实 `karta mcp` 子进程、真实原生
//! 监听和真实 stdio JSON-RPC；每次写入返回后不 sleep，立即查询，最后关闭进程并把
//! 刷盘图与零缓存全量 `karta index` 做 nodes/edges/dropped Oracle 对比。
//!
//! 运行：
//! ```text
//! cargo test -p karta-cli --test realtime_e2e -- --ignored --test-threads=1 --nocapture
//! ```

mod support;

use std::fs::{FileTimes, OpenOptions};

use serde_json::json;
use support::realtime::{Workspace, assert_not_visible, assert_visible, symbol_query};

#[test]
#[ignore = "opt-in real-process E2E; run with --ignored --test-threads=1"]
fn burst_edits_are_immediately_visible_and_match_oracle() {
    let workspace = Workspace::new(&[
        ("src/lib.rs", "pub fn alpha_0() {}\n"),
        ("src/other.rs", "pub fn call_alpha() { alpha_0(); }\n"),
    ]);
    workspace.index();
    let mut mcp = workspace.start_mcp();
    let ready = mcp.wait_ready();
    let generation = ready.generation();

    for round in 0..20 {
        workspace.write("src/lib.rs", &format!("pub fn target_{round}() {{}}\n"));
        workspace.write(
            "src/other.rs",
            &format!("pub fn use_target_{round}() {{ target_{round}(); }}\n"),
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    workspace.write("src/lib.rs", "pub fn omega_20() {}\n");
    workspace.write("src/other.rs", "pub fn use_omega_20() { omega_20(); }\n");

    // 最后一次 write 返回后 0 ms 立即查询。
    let found = mcp.call_tool_ok("find_symbol", symbol_query("omega_20"));
    assert!(
        found.generation() > generation,
        "末轮写入必须推进图代次: {generation} -> {}",
        found.generation()
    );
    assert_eq!(found.state(), "ready");
    assert!(
        found.parsed_files() > 0,
        "末轮查询必须实际吸收写入: {}",
        found.payload
    );
    assert!(
        !found.fallback_full_rescan(),
        "稳态源码改写的即时查询不能退化为全量对账: {}",
        found.payload
    );
    assert_visible(&found, "omega_20");
    let old = mcp.call_tool_ok("find_symbol", symbol_query("alpha_0"));
    assert_not_visible(&old, "alpha_0");

    let callers = mcp.call_tool_ok(
        "symbol_context",
        json!({ "operation": "callers", "symbol": "omega_20" }),
    );
    assert!(
        callers.mentions("src/other.rs"),
        "callers 必须看到末轮调用点: {}",
        callers.payload
    );
    let impact = mcp.call_tool_ok("impact", json!({ "target": "omega_20" }));
    assert!(
        impact.mentions("src/other.rs"),
        "impact 必须看到末轮影响文件: {}",
        impact.payload
    );
    let context = mcp.call_tool_ok("symbol_context", json!({ "symbol": "omega_20" }));
    assert!(
        context.mentions("use_omega_20") || context.mentions("src/other.rs"),
        "symbol_context 必须看到末轮调用邻域: {}",
        context.payload
    );

    let clean = mcp.call_tool_ok("find_symbol", symbol_query("omega_20"));
    assert_eq!(clean.state(), "ready");
    assert_eq!(clean.sync_ms(), 0, "无变化查询不能再次构建");
    assert_eq!(clean.generation(), callers.generation());

    // 对照组：同样立即查询，但显式携带 changed_files。
    workspace.write("src/lib.rs", "pub fn hinted_21() {}\n");
    let hinted = mcp.call_tool_ok(
        "find_symbol",
        json!({ "query": "hinted_21", "changed_files": ["src/lib.rs"] }),
    );
    assert_visible(&hinted, "hinted_21");
    assert!(
        hinted.parsed_files() > 0,
        "changed_files 对照组必须吸收显式写入: {}",
        hinted.payload
    );
    assert!(
        !hinted.fallback_full_rescan(),
        "changed_files 对照组不能退化为全量对账: {}",
        hinted.payload
    );

    mcp.shutdown();
    workspace.assert_matches_fresh_index();
}

#[test]
#[ignore = "opt-in real-process E2E; run with --ignored --test-threads=1"]
fn same_tick_equal_length_overwrite_is_visible_without_hints() {
    let workspace = Workspace::new(&[
        ("src/lib.rs", "pub fn alpha_01() {}\n"),
        ("src/app.rs", "pub fn use_alpha() { alpha_01(); }\n"),
    ]);
    workspace.index();
    let mut mcp = workspace.start_mcp();
    mcp.wait_ready();

    let path = workspace.root().join("src/lib.rs");
    let before = std::fs::metadata(&path).expect("元数据");
    let original_modified = before.modified().expect("修改时间");
    let replacement = "pub fn omega_01() {}\n";
    assert_eq!(
        replacement.len() as u64,
        before.len(),
        "同滴答剧本必须等字节"
    );
    std::fs::write(&path, replacement).expect("同滴答覆写");
    let file = OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("打开覆写文件");
    file.set_times(FileTimes::new().set_modified(original_modified))
        .expect("恢复 mtime");
    drop(file);
    let after = std::fs::metadata(&path).expect("覆写后元数据");
    assert_eq!(after.len(), before.len());
    assert_eq!(
        after.modified().expect("覆写后 mtime"),
        original_modified,
        "mtime 必须保持同滴答"
    );

    let found = mcp.call_tool_ok("find_symbol", symbol_query("omega_01"));
    assert_eq!(found.state(), "ready");
    assert_visible(&found, "omega_01");
    let old = mcp.call_tool_ok("find_symbol", symbol_query("alpha_01"));
    assert_not_visible(&old, "alpha_01");
    assert!(
        found.parsed_files() > 0,
        "等字节同戳覆写仍必须穿透元数据短路: {}",
        found.payload
    );
    assert!(
        !found.fallback_full_rescan(),
        "同文件原地覆写不能靠全量重扫蒙混: {}",
        found.payload
    );

    mcp.shutdown();
    workspace.assert_matches_fresh_index();
}

#[test]
#[ignore = "opt-in real-process E2E; run with --ignored --test-threads=1"]
fn atomic_save_cross_directory_add_remove_is_immediately_visible() {
    let workspace = Workspace::new(&[
        ("src/lib.rs", "pub fn old_leaf() {}\n"),
        ("src/other.rs", "pub fn calls_old() { old_leaf(); }\n"),
        ("src/obsolete.rs", "pub fn obsolete_leaf() {}\n"),
    ]);
    workspace.index();
    let mut mcp = workspace.start_mcp();
    mcp.wait_ready();

    workspace.atomic_replace("src/lib.rs", "pub fn atomic_new() {}\n");
    workspace.write("src/other.rs", "pub fn calls_new() { atomic_new(); }\n");
    workspace.write("src/deep/new.rs", "pub fn deep_new() {}\n");
    workspace.remove("src/obsolete.rs");

    let atomic = mcp.call_tool_ok("find_symbol", symbol_query("atomic_new"));
    assert_eq!(atomic.state(), "ready");
    assert_visible(&atomic, "atomic_new");
    let old = mcp.call_tool_ok("find_symbol", symbol_query("old_leaf"));
    assert_not_visible(&old, "old_leaf");

    let deep = mcp.call_tool_ok("find_symbol", symbol_query("deep_new"));
    assert_visible(&deep, "deep_new");
    let obsolete = mcp.call_tool_ok("find_symbol", symbol_query("obsolete_leaf"));
    assert_not_visible(&obsolete, "obsolete_leaf");

    let callers = mcp.call_tool_ok(
        "symbol_context",
        json!({ "operation": "callers", "symbol": "atomic_new" }),
    );
    assert!(
        callers.mentions("src/other.rs"),
        "rename 后的新调用点必须立即可见: {}",
        callers.payload
    );
    let impact = mcp.call_tool_ok("impact", json!({ "target": "atomic_new" }));
    assert!(
        impact.mentions("src/other.rs"),
        "跨目录 rename 后 impact 必须立即更新: {}",
        impact.payload
    );
    let map = mcp.call_tool_ok(
        "architecture",
        json!({ "operation": "map", "budget": 1_000 }),
    );
    assert!(
        map.text.contains("src/deep/new.rs") || map.text.contains("atomic_new"),
        "architecture(map) 必须立即包含新目录/新符号: {}",
        map.text
    );

    mcp.shutdown();
    workspace.assert_matches_fresh_index();
}

#[test]
#[ignore = "opt-in real-process E2E; run with --ignored --test-threads=1"]
fn ambiguity_revokes_inferred_edges_and_restores_after_delete() {
    let workspace = Workspace::new(&[
        ("src/a.rs", "pub fn shared() {}\n"),
        ("src/caller.rs", "pub fn call_shared() { shared(); }\n"),
    ]);
    workspace.index();
    let mut mcp = workspace.start_mcp();
    mcp.wait_ready();

    let unique = mcp.call_tool_ok(
        "symbol_context",
        json!({ "operation": "callers", "symbol": "shared" }),
    );
    assert!(
        unique.mentions("src/caller.rs"),
        "唯一候选时必须存在推断调用边: {}",
        unique.payload
    );

    workspace.write("src/b.rs", "pub fn shared() {}\n");
    let ambiguous = mcp.call_tool(
        "symbol_context",
        json!({ "operation": "callers", "symbol": "shared" }),
    );
    assert!(
        !ambiguous.is_error,
        "AMBIGUOUS 是可恢复状态，不应升级成工具故障: {}",
        ambiguous.text
    );
    assert!(
        ambiguous.text.contains("AMBIGUOUS"),
        "新增同名符号后必须立即拒绝猜边: {}",
        ambiguous.text
    );
    assert!(
        !ambiguous.text.contains("src/caller.rs"),
        "多义时不得继续展示旧唯一推断边: {}",
        ambiguous.text
    );

    workspace.remove("src/b.rs");
    let restored = mcp.call_tool_ok(
        "symbol_context",
        json!({ "operation": "callers", "symbol": "shared" }),
    );
    assert!(
        !restored.text.contains("AMBIGUOUS"),
        "删除同名符号后歧义必须立即解除: {}",
        restored.text
    );
    assert!(
        restored.mentions("src/caller.rs"),
        "歧义解除后推断调用边必须恢复: {}",
        restored.payload
    );

    mcp.shutdown();
    workspace.assert_matches_fresh_index();
}

#[test]
#[ignore = "opt-in real-process E2E; run with --ignored --test-threads=1"]
fn http_and_sql_contracts_refresh_across_boundaries() {
    let api = r#"
use axum::{routing::get, Router};
async fn list_orders() -> &'static str {
    let _ = sqlx::query("SELECT id FROM orders").fetch_all(&pool).await;
    "ok"
}
fn router() -> Router {
    Router::new().route("/api/orders", get(list_orders))
}
"#;
    let workspace = Workspace::new(&[
        ("src/api.rs", api),
        (
            "db/schema.sql",
            "CREATE TABLE orders (id BIGINT PRIMARY KEY);\n\
             CREATE TABLE invoices (id BIGINT PRIMARY KEY, order_id BIGINT);\n",
        ),
    ]);
    workspace.index();
    let mut mcp = workspace.start_mcp();
    mcp.wait_ready();

    let contracts = mcp.call_tool_ok("query_contracts", json!({}));
    assert!(
        contracts.mentions("/api/orders"),
        "基线 HTTP 路由缺失: {}",
        contracts.payload
    );
    let tables = mcp.call_tool_ok(
        "query_contracts",
        json!({ "kind": "tables", "table": "invoices" }),
    );
    assert!(
        !tables.mentions("src/api.rs"),
        "基线 handler 不应已经读 invoices: {}",
        tables.payload
    );

    let changed_api = r#"
use axum::{routing::get, Router};
async fn list_orders() -> &'static str {
    let _ = sqlx::query("SELECT id FROM invoices").fetch_all(&pool).await;
    "ok"
}
fn router() -> Router {
    Router::new().route("/api/checkout", get(list_orders))
}
"#;
    workspace.write("src/api.rs", changed_api);

    let contracts = mcp.call_tool_ok("query_contracts", json!({}));
    assert!(
        contracts.mentions("/api/checkout"),
        "新 HTTP 路由必须立即可见: {}",
        contracts.payload
    );
    assert!(
        !contracts.mentions("/api/orders"),
        "旧 HTTP 路由不得残留: {}",
        contracts.payload
    );
    let tables = mcp.call_tool_ok(
        "query_contracts",
        json!({ "kind": "tables", "table": "invoices" }),
    );
    assert!(
        tables.mentions("src/api.rs") || tables.mentions("list_orders"),
        "SQL 读写归属必须立即切到 invoices: {}",
        tables.payload
    );
    let flow = mcp.call_tool_ok(
        "entry_flow",
        json!({ "entry": "endpoint:http:GET:/api/checkout" }),
    );
    assert!(
        flow.mentions("endpoint:http:GET:/api/checkout"),
        "entry_flow 必须立即解析新 HTTP 入口: {}",
        flow.payload
    );

    mcp.shutdown();
    workspace.assert_matches_fresh_index();
}

#[test]
#[ignore = "opt-in real-process E2E; run with --ignored --test-threads=1"]
fn gitignore_and_manifest_changes_apply_without_explicit_hints() {
    let workspace = Workspace::new(&[
        (".gitignore", "src/hidden.rs\n"),
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/app\"]\nresolver = \"2\"\n",
        ),
        (
            "crates/app/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        ("crates/app/src/lib.rs", "pub fn app_root() {}\n"),
        (
            "crates/zeta/Cargo.toml",
            "[package]\nname = \"zeta\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        ("crates/zeta/src/lib.rs", "pub fn zeta_leaf() {}\n"),
        ("src/lib.rs", "pub fn visible_root() {}\n"),
        ("src/hidden.rs", "pub fn hidden_leaf() {}\n"),
    ]);
    workspace.init_git();
    workspace.index();
    let mut mcp = workspace.start_mcp();
    let ready = mcp.wait_ready();
    let generation = ready.generation();

    let hidden = mcp.call_tool_ok("find_symbol", symbol_query("hidden_leaf"));
    assert_not_visible(&hidden, "hidden_leaf");

    workspace.write(".gitignore", "# no ignores\n");
    workspace.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/app\", \"crates/zeta\"]\nresolver = \"2\"\n",
    );
    workspace.write(
        "crates/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\
         [dependencies]\nzeta = { path = \"../zeta\" }\n",
    );

    let hidden = mcp.call_tool_ok("find_symbol", symbol_query("hidden_leaf"));
    assert_visible(&hidden, "hidden_leaf");
    assert!(
        hidden.generation() > generation,
        "忽略规则改写必须立即推进代次"
    );

    let arch = mcp.call_tool_ok(
        "architecture",
        json!({ "src": "crates/app", "dst": "crates/zeta" }),
    );
    assert_eq!(arch.state(), "ready");
    let has_manifest_edge = arch.payload["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|package| package["file_pairs"].as_array().into_iter().flatten())
        .flat_map(|pair| pair["callsites"].as_array().into_iter().flatten())
        .any(|site| {
            site["relation"] == "manifest_dep"
                && site["src"] == "file:crates/app/src/lib.rs"
                && site["dst"] == "file:crates/zeta/src/lib.rs"
        });
    assert!(
        has_manifest_edge,
        "Cargo 清单变化必须产生 app -> zeta 的真实 manifest_dep 边: {}",
        arch.payload
    );

    mcp.shutdown();
    workspace.assert_matches_fresh_index();
}

#[test]
#[ignore = "opt-in real-process E2E; run with --ignored --test-threads=1"]
fn multilingual_ts_python_go_edits_are_immediately_visible() {
    let workspace = Workspace::new(&[
        ("web/app.ts", "export function tsAlpha() { return 1; }\n"),
        ("py/app.py", "def py_alpha():\n    return 1\n"),
        (
            "go/app.go",
            "package app\n\nfunc GoAlpha() int { return 1 }\n",
        ),
    ]);
    workspace.index();
    let mut mcp = workspace.start_mcp();
    mcp.wait_ready();

    workspace.write("web/app.ts", "export function tsBeta() { return 2; }\n");
    workspace.write("py/app.py", "def py_beta():\n    return 2\n");
    workspace.write(
        "go/app.go",
        "package app\n\nfunc GoBeta() int { return 2 }\n",
    );

    let ts = mcp.call_tool_ok("find_symbol", symbol_query("tsBeta"));
    assert_visible(&ts, "tsBeta");
    let ts_old = mcp.call_tool_ok("find_symbol", symbol_query("tsAlpha"));
    assert_not_visible(&ts_old, "tsAlpha");

    let py = mcp.call_tool_ok("find_symbol", symbol_query("py_beta"));
    assert_visible(&py, "py_beta");
    let py_old = mcp.call_tool_ok("find_symbol", symbol_query("py_alpha"));
    assert_not_visible(&py_old, "py_alpha");

    let go = mcp.call_tool_ok("find_symbol", symbol_query("GoBeta"));
    assert_visible(&go, "GoBeta");
    let go_old = mcp.call_tool_ok("find_symbol", symbol_query("GoAlpha"));
    assert_not_visible(&go_old, "GoAlpha");
    assert!(
        !ts.fallback_full_rescan(),
        "多语言原地改写不能退化为全量对账: {}",
        ts.payload
    );

    mcp.shutdown();
    workspace.assert_matches_fresh_index();
}
