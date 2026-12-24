//! MCP 侧实时同步契机的**公共 API** 集成测试(宿主视角)。
//!
//! 本文件模拟 `karta-cli` 的用法:同步器只持 `Weak<GraphService>`,在
//! `sync_before_query` / `force_refresh` 里做增量同步并通过 `publish_snapshot`
//! 一次性发布新快照。断言的重点不是"某个函数被调用过",而是:
//!
//! - [`crate::GraphSynchronizer`] 的实现者能在**不持有 `Arc<GraphService>`** 的前提下发布;
//! - `tools::call` 的读屏障每次查询都经过同步器,并把显式路径/模式原样传下去;
//! - `refresh` 必须走 `force_refresh`,同步失败时保留旧图但 `freshness` 诚实降级;
//! - 响应里的 `freshness.generation` 与图/清单统计同代。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use karta_index::{IndexManifest, UnresolvedRef};
use karta_mcp::{GraphService, GraphSynchronizer, QuerySyncHint, SyncTelemetry, tools};
use karta_model::{Graph, KartaError, Node, NodeKind, Result};
use serde_json::{Value, json};

/// 一代自洽夹具:`count` 个文件节点 + `src/lib.rs::run`,`dropped` 与清单戳也等于 `count`。
fn fixture(count: usize) -> (Arc<Graph>, Arc<IndexManifest>, Vec<UnresolvedRef>) {
    let mut graph = Graph::new();
    for index in 0..count {
        graph.add_node(Node::file(&format!("src/g{index}.rs")));
    }
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "src/lib.rs::run".into(),
        label: "run".into(),
        kind: NodeKind::Function,
        file: "src/lib.rs".into(),
        line: 1,
        end_line: 2,
        signature: None,
        language: Some("rust".into()),
    });
    let mut manifest = IndexManifest::empty(std::path::Path::new("/repo"), "host-test");
    manifest.root = "/repo".into();
    manifest.generated_at_ms = count as u64;
    let dropped = (0..count)
        .map(|index| UnresolvedRef {
            src: format!("src/lib.rs::caller{index}"),
            relation: karta_model::Relation::Calls,
            name: format!("missing_{index}"),
            qualifier: String::new(),
            method_owner: None,
            file: "src/lib.rs".into(),
            line: (index + 1) as u32,
            scope: Default::default(),
            provenance: Default::default(),
        })
        .collect();
    (Arc::new(graph), Arc::new(manifest), dropped)
}

/// 同步器剧本:一次同步要发布的那一代(图/清单/盲区/摘要)。
type ScriptedGeneration = (
    Arc<Graph>,
    Arc<IndexManifest>,
    Vec<UnresolvedRef>,
    SyncTelemetry,
);

/// 宿主侧同步器:只持弱引用,像 `karta-cli/src/sync.rs` 一样发布结果。
struct HostSynchronizer {
    service: Mutex<Weak<GraphService>>,
    hints: Mutex<Vec<QuerySyncHint>>,
    forces: AtomicUsize,
    fail: Mutex<Option<String>>,
    next: Mutex<Option<ScriptedGeneration>>,
}

impl HostSynchronizer {
    fn new() -> Self {
        Self {
            service: Mutex::new(Weak::new()),
            hints: Mutex::new(Vec::new()),
            forces: AtomicUsize::new(0),
            fail: Mutex::new(None),
            next: Mutex::new(None),
        }
    }

    fn bind(&self, service: &Arc<GraphService>) {
        *self.service.lock().expect("同步器锁") = Arc::downgrade(service);
    }

    fn script(
        &self,
        graph: Arc<Graph>,
        manifest: Arc<IndexManifest>,
        dropped: Vec<UnresolvedRef>,
        telemetry: SyncTelemetry,
    ) {
        *self.next.lock().expect("同步器锁") = Some((graph, manifest, dropped, telemetry));
    }

    fn publish(&self, telemetry: SyncTelemetry) {
        let Some((graph, manifest, dropped, _)) = self.next.lock().expect("同步器锁").clone()
        else {
            return;
        };
        let service = self
            .service
            .lock()
            .expect("同步器锁")
            .upgrade()
            .expect("宿主仍持服务");
        service.publish_snapshot("/repo", Some(graph), Some(manifest), dropped, telemetry);
    }
}

impl GraphSynchronizer for HostSynchronizer {
    fn sync_before_query(&self, hint: &QuerySyncHint) -> Result<SyncTelemetry> {
        self.hints.lock().expect("同步器锁").push(hint.clone());
        if let Some(reason) = self.fail.lock().expect("同步器锁").clone() {
            return Err(KartaError::Unsupported(reason));
        }
        let telemetry = self
            .next
            .lock()
            .expect("同步器锁")
            .as_ref()
            .map(|(_, _, _, telemetry)| telemetry.clone())
            .unwrap_or_default();
        self.publish(telemetry.clone());
        Ok(telemetry)
    }

    fn force_refresh(&self) -> Result<SyncTelemetry> {
        self.forces.fetch_add(1, Ordering::Relaxed);
        if let Some(reason) = self.fail.lock().expect("同步器锁").clone() {
            return Err(KartaError::Unsupported(reason));
        }
        let telemetry = SyncTelemetry {
            parsed_files: 2,
            sync_ms: 5,
            ..SyncTelemetry::default()
        };
        self.publish(telemetry.clone());
        Ok(telemetry)
    }
}

fn body(result: &Value) -> Value {
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    serde_json::from_str(text).expect("工具结果是 JSON 文本")
}

fn wired() -> (Arc<GraphService>, Arc<HostSynchronizer>) {
    let service = Arc::new(GraphService::from_graph(Graph::new(), "/repo"));
    let synchronizer = Arc::new(HostSynchronizer::new());
    // 先绑定弱引用再注入:同步器永远不持有 Arc<GraphService>,不会成环。
    synchronizer.bind(&service);
    service.set_synchronizer(synchronizer.clone());
    (service, synchronizer)
}

#[test]
fn host_synchronizer_publishes_through_weak_and_query_sees_one_generation() {
    let (service, synchronizer) = wired();
    let (graph, manifest, dropped) = fixture(6);
    synchronizer.script(
        graph,
        manifest,
        dropped,
        SyncTelemetry {
            parsed_files: 6,
            removed_files: 0,
            sync_ms: 3,
            fallback_full_rescan: true,
            degraded_reason: None,
            generation: 0,
        },
    );

    let result = tools::call(
        &service,
        "status",
        &json!({ "sync_mode": "strict", "changed_files": ["src/lib.rs"] }),
    )
    .expect("status 可用");
    let status = body(&result);

    assert_eq!(synchronizer.forces.load(Ordering::Relaxed), 0);
    let hints = synchronizer.hints.lock().expect("同步器锁").clone();
    assert_eq!(hints.len(), 1, "每次查询都要过读屏障");
    assert_eq!(hints[0].mode, karta_mcp::SyncMode::Strict);
    assert!(
        hints[0].target_paths.is_empty(),
        "changed_files 不再混进 target_paths: {:?}",
        hints[0].target_paths
    );
    assert_eq!(
        hints[0].changed_paths,
        vec!["src/lib.rs".to_string()],
        "显式写入声明必须走独立字段(宿主据此无条件记脏)"
    );
    assert_eq!(status["freshness"]["generation"], 2, "发布即新代");
    assert_eq!(status["files"], 6, "图统计来自新代");
    assert_eq!(status["generated_at_ms"], 6, "清单统计同样来自新代");
    assert_eq!(status["freshness"]["sync_ms"], 3);
    assert_eq!(status["freshness"]["fallback_full_rescan"], true);
    assert_eq!(status["freshness"]["state"], "ready");
}

#[test]
fn refresh_uses_force_refresh_when_a_synchronizer_is_installed() {
    let (service, synchronizer) = wired();
    let (graph, manifest, dropped) = fixture(2);
    synchronizer.script(graph, manifest, dropped, SyncTelemetry::default());

    let refreshed = body(
        &tools::call(&service, "status", &json!({ "operation": "refresh" }))
            .expect("status(refresh) 可用"),
    );
    assert_eq!(synchronizer.forces.load(Ordering::Relaxed), 1);
    assert!(
        synchronizer.hints.lock().expect("同步器锁").is_empty(),
        "refresh 自己就是同步入口,不再过读前屏障"
    );
    assert_eq!(refreshed["freshness"]["sync_mode"], "strict");
    assert_eq!(refreshed["files"], 2);
}

#[test]
fn sync_failure_keeps_the_old_graph_and_reports_degraded() {
    let (service, synchronizer) = wired();
    // 先发布一代正常快照,再让同步器失败。
    let (graph, manifest, dropped) = fixture(4);
    synchronizer.script(graph, manifest, dropped, SyncTelemetry::default());
    tools::call(&service, "find_symbol", &json!({ "query": "run" })).expect("首查");
    *synchronizer.fail.lock().expect("同步器锁") = Some("监听溢出".into());

    let found =
        body(&tools::call(&service, "find_symbol", &json!({ "query": "run" })).expect("查询"));
    assert_eq!(
        found["hits"].as_array().map(Vec::len),
        Some(1),
        "旧图仍可查询"
    );
    assert_eq!(found["freshness"]["state"], "stale", "失败不能伪 ready");
    assert!(
        found["freshness"]["degraded_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("监听溢出"))
    );

    // 宿主也可以主动记录失败(比如批量落盘失败),同样不换图、只标降级。
    let before = service.snapshot();
    service.record_sync_failure("checkpoint 写盘失败");
    let after = service.snapshot();
    assert_eq!(before.generation, after.generation, "数据没变就不换代");
    assert_eq!(after.freshness_state(), "stale");
    assert_eq!(
        after.last_sync.degraded_reason.as_deref(),
        Some("checkpoint 写盘失败")
    );
}

#[test]
fn public_snapshot_exposes_one_generation_for_hosts_and_tests() {
    let (service, synchronizer) = wired();
    let (graph, manifest, dropped) = fixture(8);
    synchronizer.script(graph, manifest, dropped, SyncTelemetry::default());
    tools::call(&service, "status", &json!({})).expect("status 可用");

    let snapshot = service.snapshot();
    assert_eq!(snapshot.generation, 2);
    assert_eq!(snapshot.root, "/repo");
    assert_eq!(
        snapshot.graph.as_ref().map(|graph| graph.node_count()),
        Some(9)
    );
    assert_eq!(
        snapshot
            .manifest
            .as_ref()
            .map(|manifest| manifest.generated_at_ms),
        Some(8)
    );
    assert_eq!(snapshot.dropped.len(), 8);
    assert_eq!(snapshot.freshness_state(), "ready");
    assert!(snapshot.failure.is_none());
}

#[test]
fn snapshot_mode_skips_the_host_synchronizer_entirely() {
    let (service, synchronizer) = wired();
    let result = tools::call(
        &service,
        "find_symbol",
        &json!({ "query": "run", "sync_mode": "snapshot" }),
    )
    .expect("查询可用");
    assert!(
        synchronizer.hints.lock().expect("同步器锁").is_empty(),
        "snapshot 模式必须 0 次同步"
    );
    let payload = body(&result);
    assert_eq!(payload["freshness"]["sync_mode"], "snapshot");
    assert_eq!(result["isError"], false);
}

// ---------------------------------------------------------------------------
// 请求级遥测的并发交错(H8 回归)
// ---------------------------------------------------------------------------

/// 带闸门的同步器:进入读屏障后先等主线程发布一代新快照,再按剧本成功/失败返回。
///
/// 用来确定性地制造「A 的同步跨越了 B 的发布」这一交错,不需要 sleep 或抢跑。
struct GatedSynchronizer {
    entered: Mutex<std::sync::mpsc::Sender<()>>,
    gate: Mutex<std::sync::mpsc::Receiver<()>>,
    outcome: Mutex<std::result::Result<SyncTelemetry, String>>,
}

impl GatedSynchronizer {
    fn new(
        entered: std::sync::mpsc::Sender<()>,
        gate: std::sync::mpsc::Receiver<()>,
        outcome: std::result::Result<SyncTelemetry, String>,
    ) -> Self {
        Self {
            entered: Mutex::new(entered),
            gate: Mutex::new(gate),
            outcome: Mutex::new(outcome),
        }
    }
}

impl GraphSynchronizer for GatedSynchronizer {
    fn sync_before_query(&self, _hint: &QuerySyncHint) -> Result<SyncTelemetry> {
        let _ = self.entered.lock().expect("闸门锁").send(());
        // 等主线程先发布一代更新的快照(闸门被丢弃时直接放行,绝不挂死)。
        let _ = self.gate.lock().expect("闸门锁").recv();
        match self.outcome.lock().expect("闸门锁").clone() {
            Ok(telemetry) => Ok(telemetry),
            Err(reason) => Err(KartaError::Unsupported(reason)),
        }
    }

    fn force_refresh(&self) -> Result<SyncTelemetry> {
        Err(KartaError::Unsupported("测试未使用强制刷新".into()))
    }
}

/// 起一个带闸门同步器的服务,并返回 `(服务, 进入信号, 放行开关)`。
fn gated(
    outcome: std::result::Result<SyncTelemetry, String>,
) -> (
    Arc<GraphService>,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let service = Arc::new(GraphService::from_graph(Graph::new(), "/repo"));
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (gate_tx, gate_rx) = std::sync::mpsc::channel();
    service.set_synchronizer(Arc::new(GatedSynchronizer::new(
        entered_tx, gate_rx, outcome,
    )));
    (service, entered_rx, gate_tx)
}

fn publish_generation(service: &GraphService, count: usize, telemetry: SyncTelemetry) {
    let (graph, manifest, dropped) = fixture(count);
    service.publish_snapshot("/repo", Some(graph), Some(manifest), dropped, telemetry);
}

/// 失败的查询即使跨越了另一条查询的新代发布,也必须保住自己的降级原因,
/// 且不得改写全局快照(不互清 `degraded_reason`)。
#[test]
fn a_failed_query_keeps_its_reason_when_another_query_publishes_a_new_generation() {
    let (service, entered, gate) = gated(Err("A 的监听溢出".to_string()));
    let query = {
        let service = Arc::clone(&service);
        std::thread::spawn(move || tools::call(&service, "status", &json!({})).expect("查询可用"))
    };
    entered.recv().expect("A 已进入读屏障");

    // B:后台/另一条查询先发布一代更新的快照。
    publish_generation(
        &service,
        3,
        SyncTelemetry {
            sync_ms: 5,
            ..SyncTelemetry::default()
        },
    );
    gate.send(()).expect("放行 A");

    let payload = body(&query.join().expect("A 线程"));
    assert_eq!(
        payload["freshness"]["generation"], 2,
        "A 读到的是最新一代数据"
    );
    assert_eq!(payload["files"], 3);
    assert_eq!(
        payload["freshness"]["state"], "stale",
        "A 自己的同步失败不能伪 ready: {payload}"
    );
    assert!(
        payload["freshness"]["degraded_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("A 的监听溢出")),
        "{payload}"
    );

    // 全局快照没有被 A 的失败改写:B 的遥测仍在,降级原因没有被写进全局。
    let global = service.snapshot();
    assert_eq!(global.generation, 2);
    assert_eq!(global.last_sync.sync_ms, 5, "B 的遥测不能被 A 覆盖");
    assert!(global.last_sync.degraded_reason.is_none());
    assert_eq!(global.freshness_state(), "ready");
}

/// 旧代查询的同步摘要绝不冒充新代:一旦同步期间有更新的一代发布,响应必须改用
/// **最终那一代**的权威摘要(而不是把自己的旧 `sync_ms/parsed_files` 改个代次)。
#[test]
fn an_older_query_telemetry_never_claims_the_newer_generation() {
    let (service, entered, gate) = gated(Ok(SyncTelemetry {
        sync_ms: 99,
        parsed_files: 9,
        ..SyncTelemetry::default()
    }));
    let query = {
        let service = Arc::clone(&service);
        std::thread::spawn(move || tools::call(&service, "status", &json!({})).expect("查询可用"))
    };
    entered.recv().expect("A 已进入读屏障");

    publish_generation(
        &service,
        4,
        SyncTelemetry {
            sync_ms: 5,
            parsed_files: 1,
            ..SyncTelemetry::default()
        },
    );
    gate.send(()).expect("放行 A");

    let payload = body(&query.join().expect("A 线程"));
    let snapshot = service.snapshot();
    assert_eq!(
        payload["freshness"]["generation"].as_u64(),
        Some(snapshot.generation),
        "摘要必须与返回的快照同代: {payload}"
    );
    assert_eq!(
        payload["freshness"]["sync_ms"], 5,
        "必须用最终那代的权威摘要,不能把旧代的 99ms 冒充成新代: {payload}"
    );
    assert_eq!(payload["freshness"]["parsed_files"], 1);
    assert_eq!(payload["files"], 4, "图来自最新一代");
    assert_eq!(
        payload["freshness"]["state"], "ready",
        "同代摘要本身没有降级: {payload}"
    );

    let global = service.snapshot();
    assert_eq!(global.generation, 2);
    assert_eq!(global.last_sync.sync_ms, 5, "旧代遥测不得覆盖新代");
    assert_eq!(global.last_sync.parsed_files, 1);
}

/// H8 回归:`snapshot` 模式的 `freshness` 是明确的零值遥测,不复用上一次查询的摘要。
#[test]
fn snapshot_mode_reports_zero_telemetry_instead_of_the_previous_query() {
    let (service, synchronizer) = wired();
    let (graph, manifest, dropped) = fixture(2);
    synchronizer.script(
        graph,
        manifest,
        dropped,
        SyncTelemetry {
            parsed_files: 2,
            removed_files: 1,
            sync_ms: 13,
            fallback_full_rescan: true,
            degraded_reason: None,
            generation: 0,
        },
    );
    let synced = body(&tools::call(&service, "status", &json!({})).expect("查询可用"));
    assert_eq!(synced["freshness"]["sync_ms"], 13);

    let snapshot = body(
        &tools::call(&service, "status", &json!({ "sync_mode": "snapshot" })).expect("查询可用"),
    );
    assert_eq!(snapshot["freshness"]["sync_mode"], "snapshot");
    assert_eq!(
        snapshot["freshness"]["sync_ms"], 0,
        "不能冒充上一次查询的耗时"
    );
    assert_eq!(snapshot["freshness"]["parsed_files"], 0);
    assert_eq!(snapshot["freshness"]["removed_files"], 0);
    assert_eq!(
        snapshot["freshness"]["fallback_full_rescan"].as_bool(),
        Some(false)
    );
    assert!(snapshot["freshness"].get("degraded_reason").is_none());
    assert_eq!(snapshot["freshness"]["state"], "ready");
}
