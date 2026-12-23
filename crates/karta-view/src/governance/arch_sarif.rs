//! OASIS SARIF 2.1.0 导出(纯函数,零新依赖)。
//!
//! 本文件包含:
//! - [`reflexion_to_sarif`] —把架构违规边转成合法 SARIF 2.1.0 文档;
//! - [`stable_fingerprint`] —内置确定性 64 位 FNV-1a,格式化成 16 位十六进制;
//! - [`RULE_FORBID`]/[`RULE_ALLOWLIST`]/[`RULE_BASELINE`] —三条固定规则 ID。
//!
//! 指纹口径:只喂 `模块对 + 关系 + 文件 + 端点`,**不含行号**,所以上下插入代码导致
//! 行号漂移时同一处违规仍被 GitHub Code Scanning 认成同一个结果。

use serde_json::{Value, json};

use crate::domain::shared::arch_spec::ReflexionEdge;

/// 命中 `[[forbid]]` 的跨模块违规。
pub const RULE_FORBID: &str = "CG-ARCH-001";
/// `allowlist` 未授权的跨模块依赖。
pub const RULE_ALLOWLIST: &str = "CG-ARCH-002";
/// 基线超限或未归档扩展(保留位)。
pub const RULE_BASELINE: &str = "CG-ARCH-003";

/// SARIF 结果 URI 基线(相对工作区根)。
const URI_BASE_ID: &str = "%SRCROOT%";

/// 确定性 64 位 FNV-1a;输出 16 位十六进制字符串。
///
/// 自己实现而不是引入散列 crate:指纹只用来给结果一个稳定身份,不需要密码学强度,
/// 也不该为一个诊断字段给 `karta-model`/`karta-index` 增加依赖。
pub fn stable_fingerprint(input: &str) -> String {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:016x}")
}

/// 把文件路径归一化成 SARIF `artifactLocation.uri`(统一 `/` 分隔,去掉 `./` 前缀)。
fn normalize_uri(file: &str) -> String {
    let normalized = file.replace('\\', "/");
    normalized
        .strip_prefix("./")
        .unwrap_or(normalized.as_str())
        .to_string()
}

/// 违规边对应的规则 ID:`forbid` 命中的走 001,allowlist 未授权的走 002。
///
/// 判据是**精确比对核心自己生成的固定文案**,不是 `contains("allowlist")`——
/// `[[forbid]].reason` 由用户填写,里面出现 "allowlist" 字样不该被误分类。
fn rule_id(edge: &ReflexionEdge) -> &'static str {
    if edge.reason.as_deref() == Some(crate::domain::shared::arch_spec::ALLOWLIST_VIOLATION_REASON)
    {
        RULE_ALLOWLIST
    } else {
        RULE_FORBID
    }
}

/// 每条 SARIF 结果共用的消息体。
fn message_text(edge: &ReflexionEdge, sample: Option<&karta_analysis::query::PathEdge>) -> String {
    let reason = edge.reason.as_deref().unwrap_or("架构违规");
    match sample {
        Some(sample) => format!(
            "{} → {} [{}] ({} -> {})",
            edge.src, edge.dst, reason, sample.src, sample.dst
        ),
        None => format!("{} → {} [{}]", edge.src, edge.dst, reason),
    }
}

/// 把架构违规转成 SARIF 2.1.0 文档。
///
/// `violations` 由调用方按稳定顺序给出(通常是 `reflexion_view` 的 `Divergent` 边,
/// 已是 `src/dst` 升序);`sample_callsites` 已在核心内稳定排序,这里不再重排。
pub fn reflexion_to_sarif(
    view: &crate::domain::shared::arch_spec::ReflexionView,
    violations: &[&ReflexionEdge],
    tool_version: &str,
) -> Value {
    let mut results: Vec<Value> = Vec::new();
    for edge in violations {
        if edge.sample_callsites.is_empty() {
            // 没有可定位证据时仍给一条结果:架构违规本身必须可见,只是不带 location。
            results.push(json!({
                "ruleId": rule_id(edge),
                "level": "error",
                "message": { "text": message_text(edge, None) },
                "partialFingerprints": {
                    "primaryLocationLineHash": stable_fingerprint(&format!(
                        "{}|{}|||",
                        edge.src, edge.dst
                    )),
                },
                "properties": {
                    "refCount": edge.ref_count,
                    "relations": edge.relation_counts,
                },
            }));
            continue;
        }
        for sample in &edge.sample_callsites {
            let mut result = json!({
                "ruleId": rule_id(edge),
                "level": "error",
                "message": { "text": message_text(edge, Some(sample)) },
                "partialFingerprints": {
                    "primaryLocationLineHash": stable_fingerprint(&format!(
                        "{}|{}|{}|{}|{}|{}",
                        edge.src,
                        edge.dst,
                        sample.relation.as_str(),
                        sample.file.as_deref().unwrap_or(""),
                        sample.src,
                        sample.dst
                    )),
                },
                "properties": {
                    "refCount": edge.ref_count,
                    "relation": sample.relation.as_str(),
                    "confidence": sample.confidence.as_str(),
                },
            });
            if let Some(file) = sample.file.as_deref().filter(|file| !file.is_empty()) {
                result["locations"] = json!([{
                    "physicalLocation": {
                        "artifactLocation": {
                            "uri": normalize_uri(file),
                            "uriBaseId": URI_BASE_ID,
                        },
                        "region": { "startLine": sample.line.max(1) },
                    }
                }]);
            }
            results.push(result);
        }
    }

    json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {
                "driver": {
                    "name": "karta",
                    "version": tool_version,
                    "rules": [
                        {
                            "id": RULE_FORBID,
                            "name": "ForbiddenCrossModuleDependency",
                            "shortDescription": { "text": "命中 [[forbid]] 的跨模块依赖" },
                        },
                        {
                            "id": RULE_ALLOWLIST,
                            "name": "UndeclaredCrossModuleDependency",
                            "shortDescription": { "text": "allowlist 模式下未声明的跨模块依赖" },
                        },
                        {
                            "id": RULE_BASELINE,
                            "name": "ArchBaselineExceeded",
                            "shortDescription": { "text": "超出架构基线额度或未归档" },
                        }
                    ],
                }
            },
            "results": results,
            "properties": {
                "moduleCount": view.summary.module_count,
                "fileCount": view.summary.file_count,
                "convergentCount": view.summary.convergent_count,
                "divergentCount": view.summary.divergent_count,
                "forbiddenCount": view.summary.forbidden_count,
                "absentCount": view.summary.absent_count,
            },
        }],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::arch_spec::{
        ARCH_SPEC_VERSION, ArchMode, ArchModule, ArchSpec, ReflexionOptions, reflexion_view,
    };
    use karta_analysis::query::PathEdge;
    use karta_model::graph::{Confidence, Edge, Graph, Node, NodeKind, Relation};

    fn graph(line: u32) -> Graph {
        let mut graph = Graph::new();
        graph.add_node(Node::file_with_meta("web/src/app.ts", 10, Some("rust")));
        graph.add_node(Node::file_with_meta("core/src/lib.rs", 10, Some("rust")));
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: "web/src/app.ts::caller".into(),
            label: "caller".into(),
            kind: NodeKind::Function,
            file: "web/src/app.ts".into(),
            line: 2,
            end_line: 3,
            signature: Some("fn caller()".into()),
            language: Some("rust".into()),
        });
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: "core/src/lib.rs::run".into(),
            label: "run".into(),
            kind: NodeKind::Function,
            file: "core/src/lib.rs".into(),
            line: 2,
            end_line: 3,
            signature: Some("fn run()".into()),
            language: Some("rust".into()),
        });
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "web/src/app.ts::caller".into(),
            dst: "core/src/lib.rs::run".into(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some("web/src/app.ts\\app.ts".into()),
            line,
        });
        graph
    }

    fn spec() -> ArchSpec {
        ArchSpec {
            version: ARCH_SPEC_VERSION,
            mode: ArchMode::Allowlist,
            discovery: Default::default(),
            domains: vec![
                ArchModule {
                    id: "web".into(),
                    include_globs: vec!["web/**".into()],
                    ..ArchModule::default()
                },
                ArchModule {
                    id: "core".into(),
                    include_globs: vec!["core/**".into()],
                    ..ArchModule::default()
                },
            ],
            allow: Vec::new(),
            forbid: Vec::new(),
        }
    }

    #[test]
    fn sarif_output_conforms_to_2_1_0_with_stable_fingerprints() {
        let view = reflexion_view(&graph(7), &spec(), &ReflexionOptions::default());
        let divergent: Vec<&ReflexionEdge> = view
            .edges
            .iter()
            .filter(|edge| {
                edge.state == crate::domain::shared::arch_spec::ReflexionState::Divergent
            })
            .collect();
        assert!(!divergent.is_empty(), "夹具应产出违规边");
        let sarif = reflexion_to_sarif(&view, &divergent, "0.1.0");

        assert_eq!(sarif["version"], "2.1.0");
        assert_eq!(
            sarif["$schema"],
            "https://json.schemastore.org/sarif-2.1.0.json"
        );
        let rules = sarif["runs"][0]["tool"]["driver"]["rules"]
            .as_array()
            .expect("rules");
        let ids: Vec<&str> = rules
            .iter()
            .filter_map(|rule| rule["id"].as_str())
            .collect();
        assert_eq!(ids, vec![RULE_FORBID, RULE_ALLOWLIST, RULE_BASELINE]);
        assert_eq!(sarif["runs"][0]["tool"]["driver"]["version"], "0.1.0");

        let results = sarif["runs"][0]["results"].as_array().expect("results");
        assert!(!results.is_empty());
        for result in results {
            assert_eq!(result["level"], "error");
            assert!(
                result["ruleId"] == RULE_FORBID || result["ruleId"] == RULE_ALLOWLIST,
                "ruleId 必须是 001/002: {}",
                result["ruleId"]
            );
            let location = &result["locations"][0]["physicalLocation"];
            let uri = location["artifactLocation"]["uri"]
                .as_str()
                .expect("uri 是字符串");
            assert!(!uri.contains('\\'), "URI 必须 / 分隔: {uri}");
            assert_eq!(location["artifactLocation"]["uriBaseId"], URI_BASE_ID);
            assert!(
                location["region"]["startLine"].as_u64().unwrap_or(0) >= 1,
                "startLine 至少 1"
            );
            assert!(
                result["partialFingerprints"]["primaryLocationLineHash"]
                    .as_str()
                    .is_some_and(|hash| hash.len() == 16),
                "指纹应是 16 位十六进制"
            );
        }
        assert_eq!(
            sarif["runs"][0]["properties"]["divergentCount"],
            view.summary.divergent_count
        );

        // 行号漂移不改变指纹。
        let moved = reflexion_view(&graph(99), &spec(), &ReflexionOptions::default());
        let moved_edges: Vec<&ReflexionEdge> = moved
            .edges
            .iter()
            .filter(|edge| {
                edge.state == crate::domain::shared::arch_spec::ReflexionState::Divergent
            })
            .collect();
        let moved_sarif = reflexion_to_sarif(&moved, &moved_edges, "0.1.0");
        let before: Vec<&str> = results
            .iter()
            .filter_map(|result| result["partialFingerprints"]["primaryLocationLineHash"].as_str())
            .collect();
        let after: Vec<&str> = moved_sarif["runs"][0]["results"]
            .as_array()
            .expect("results")
            .iter()
            .filter_map(|result| result["partialFingerprints"]["primaryLocationLineHash"].as_str())
            .collect();
        assert_eq!(before, after, "指纹不应随行号变化");
    }

    #[test]
    fn fingerprint_is_deterministic_and_hex() {
        assert_eq!(stable_fingerprint("a|b"), stable_fingerprint("a|b"));
        assert_ne!(stable_fingerprint("a|b"), stable_fingerprint("a|c"));
        assert_eq!(stable_fingerprint("a|b").len(), 16);
        assert!(
            stable_fingerprint("a|b")
                .chars()
                .all(|c| c.is_ascii_hexdigit())
        );
        // 空证据边也要能产出结果(不带 location)。
        let edge = ReflexionEdge {
            src: "web".into(),
            dst: "core".into(),
            state: crate::domain::shared::arch_spec::ReflexionState::Divergent,
            ref_count: 1,
            relation_counts: Default::default(),
            sample_callsites: Vec::<PathEdge>::new(),
            reason: Some("[[forbid]] 明确禁止".into()),
        };
        let view = reflexion_view(&graph(1), &spec(), &ReflexionOptions::default());
        let sarif = reflexion_to_sarif(&view, &[&edge], "0.1.0");
        let results = sarif["runs"][0]["results"].as_array().expect("results");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["ruleId"], RULE_FORBID);
        assert!(results[0].get("locations").is_none());
        assert!(results[0]["partialFingerprints"]["primaryLocationLineHash"].is_string());
    }

    #[test]
    fn custom_forbid_reason_mentioning_allowlist_still_maps_to_forbid_rule() {
        let view = reflexion_view(&graph(1), &spec(), &ReflexionOptions::default());
        let mut edge = view
            .edges
            .iter()
            .find(|edge| edge.state == crate::domain::shared::arch_spec::ReflexionState::Divergent)
            .expect("夹具应有违规边")
            .clone();
        // 用户自定义的 [[forbid]].reason 里出现 "allowlist" 字样,不该被误分类成 002。
        edge.reason = Some("这条规则与 allowlist 白名单冲突,但仍然禁止".into());
        let sarif = reflexion_to_sarif(&view, &[&edge], "0.1.0");
        assert_eq!(sarif["runs"][0]["results"][0]["ruleId"], RULE_FORBID);

        // 核心自己生成的固定文案必须走 002。
        edge.reason = Some(crate::domain::shared::arch_spec::ALLOWLIST_VIOLATION_REASON.into());
        let sarif = reflexion_to_sarif(&view, &[&edge], "0.1.0");
        assert_eq!(sarif["runs"][0]["results"][0]["ruleId"], RULE_ALLOWLIST);
    }
}
