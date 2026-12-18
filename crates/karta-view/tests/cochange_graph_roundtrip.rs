//! 共变快照经图文件落盘/恢复的跨模块回归。
//!
//! 真实 Git 仓库采集 + 索引构建 + `GraphFile` 原子写盘横跨 `cochange`、`index` 与
//! `store` 三层，放在 crate 级集成测试里消费公开 API，避免底层共变模块的测试
//! 反向依赖持久化模块。

#![cfg(feature = "fs")]

use std::process::Command;

use karta_index::{
    ExtractorRegistry, GraphFile, IndexCache, IndexOptions, build_index_cached, display_path,
};

#[test]
fn temporary_git_repository_snapshot_survives_graph_json() {
    let git_available = Command::new("git")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    if !git_available {
        return;
    }
    let directory = tempfile::tempdir().expect("临时 Git 仓库");
    let root = directory.path();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .expect("执行 git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q", "."]);
    git(&["config", "user.name", "Karta Test"]);
    git(&["config", "user.email", "karta@example.com"]);
    std::fs::create_dir_all(root.join("src")).expect("创建 src");
    for index in 0..10 {
        std::fs::write(
            root.join(format!("src/f{index}.rs")),
            format!("pub fn f{index}() {{}}\n"),
        )
        .expect("写源码");
    }
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "initial"]);
    for round in 0..3 {
        for file in ["f0", "f1"] {
            std::fs::write(
                root.join(format!("src/{file}.rs")),
                format!("pub fn {file}() {{ let _ = {round}; }}\n"),
            )
            .expect("更新共变文件");
        }
        git(&["add", "src/f0.rs", "src/f1.rs"]);
        git(&["commit", "-q", "-m", &format!("change {round}")]);
    }

    let options = IndexOptions {
        collect_cochange: true,
        ..Default::default()
    };
    let registry = ExtractorRegistry::new();
    let result = build_index_cached(root, &options, &registry, &IndexCache::default())
        .expect("索引临时仓库");
    let snapshot = result.graph.cochange.as_ref().expect("已采集快照");
    assert!(snapshot.valid_commits >= 3);
    assert!(snapshot.files.iter().all(|path| !path.contains('\\')));
    assert!(snapshot.pairs.is_empty(), "小样本必须降级而不是强行产边");

    let graph_path = root.join(".karta/graph.json");
    GraphFile::from_graph(&result.graph, &display_path(root))
        .save_atomic(&graph_path)
        .expect("保存 graph.json");
    let json = std::fs::read_to_string(&graph_path).expect("读取 graph.json");
    let decoded: GraphFile = serde_json::from_str(&json).expect("纯 serde 反序列化 graph.json");
    assert!(decoded.cochange.is_some());
    let restored = decoded.to_graph().expect("恢复内存图");
    assert_eq!(restored.cochange, result.graph.cochange);
}
