//! opt-in 大仓冷文件 E2E（5,500 文件，Windows 走 `>5,000` 跳过全量 stat 的分支）。
//!
//! 单独成 test target，避免常规 `realtime_e2e` 套件无意中生成大仓。
//! 运行：
//! ```text
//! cargo test -p karta-cli --test realtime_e2e_large -- --ignored --test-threads=1 --nocapture
//! ```

mod support;

use support::realtime::{Workspace, assert_not_visible, assert_visible, symbol_query};

const LARGE_FILES: usize = 5_500;

#[test]
#[ignore = "opt-in 5,500-file E2E; run with --ignored --test-threads=1"]
fn large_cold_file_edit_is_immediately_visible_without_full_stat() {
    let mut files = Vec::with_capacity(LARGE_FILES);
    for index in 0..LARGE_FILES {
        files.push((
            format!("src/file_{index:05}.rs"),
            format!("pub fn cold_{index:05}() {{}}\n"),
        ));
    }
    let workspace = Workspace::from_owned(files);
    workspace.index_with_threads(0);
    let mut mcp = workspace.start_mcp();
    let ready = mcp.wait_ready();
    let generation = ready.generation();

    let warm = mcp.call_tool_ok("find_symbol", symbol_query("cold_00000"));
    assert_visible(&warm, "cold_00000");

    // 该文件从未进入 hot_files；写完立即查询，刻意不传 changed_files，验证最严苛的
    // 默认路径。显式 changed_files 的对照组在小仓 burst 剧本中覆盖。
    workspace.write("src/file_05000.rs", "pub fn changed_cold_05000() {}\n");
    let changed = mcp.call_tool_ok("find_symbol", symbol_query("changed_cold_05000"));
    assert_eq!(changed.state(), "ready");
    assert!(
        changed.generation() > generation,
        "大仓冷文件修改必须立即推进代次"
    );
    assert_visible(&changed, "changed_cold_05000");
    let old = mcp.call_tool_ok("find_symbol", symbol_query("cold_05000"));
    assert_not_visible(&old, "cold_05000");
    assert!(
        changed.parsed_files() > 0,
        "冷文件修改必须被同步吸收: {}",
        changed.payload
    );
    assert!(
        !changed.fallback_full_rescan(),
        ">5,000 文件冷改不能退化为全量文件发现: {}",
        changed.payload
    );

    mcp.shutdown();
    workspace.assert_matches_fresh_index();
}
