//! 同包纯入口门面识别：标准入口名、几乎没有独立定义、只通过代码级转发边
//! 重导出同一物理包内的文件。门面没有自己的实现，不能仅凭跨 crate 扇入把它
//! 剥离成共享底座；它应跟随被转发的实现文件归属。
//!
//! `manifest_dep` 是包之间的依赖声明，不是模块转发，不参与这里的判定。

use std::collections::{BTreeMap, BTreeSet};

use karta_model::graph::{EdgeScope, Graph, NodeKind, Relation};
use karta_model::hierarchy::group_of;

use super::types::AffinityData;

/// 纯入口门面及它实际转发的同包实现文件。
pub(crate) struct FacadeIndex {
    pure: Vec<bool>,
    delegated_targets: Vec<BTreeSet<usize>>,
}

impl FacadeIndex {
    pub(crate) fn build(graph: &Graph, data: &AffinityData) -> Self {
        let file_ids = data
            .files
            .iter()
            .enumerate()
            .map(|(index, file)| (file.as_str(), index))
            .collect::<BTreeMap<_, _>>();
        let mut node_file = BTreeMap::new();
        let mut independent_definition = vec![false; data.len()];
        for node in graph.nodes() {
            let Some(&index) = file_ids.get(node.file.as_str()) else {
                continue;
            };
            node_file.insert(node.id.as_str(), index);
            // Module 只是模块声明；File 是文件本身。结构体、别名、常量、函数、方法等
            // 都是独立定义，哪怕没有可执行函数也不再是“几乎无独立定义”的门面。
            if !matches!(node.kind, NodeKind::File | NodeKind::Module) {
                independent_definition[index] = true;
            }
        }
        let mut delegated_targets = vec![BTreeSet::new(); data.len()];
        let mut non_delegating_code = vec![false; data.len()];
        for edge in graph.edges() {
            if !matches!(edge.scope, EdgeScope::Production | EdgeScope::TypeOnly) {
                continue;
            }
            if matches!(
                edge.relation,
                Relation::Contains | Relation::Defines | Relation::ManifestDep
            ) {
                continue;
            }
            let (Some(&src), Some(&dst)) = (
                node_file.get(edge.src.as_str()),
                node_file.get(edge.dst.as_str()),
            ) else {
                continue;
            };
            if src == dst {
                continue;
            }
            if matches!(edge.relation, Relation::Imports | Relation::References) {
                delegated_targets[src].insert(dst);
            } else {
                non_delegating_code[src] = true;
            }
        }
        let pure = data
            .files
            .iter()
            .enumerate()
            .map(|(file, path)| {
                !independent_definition[file]
                    && !non_delegating_code[file]
                    && is_standard_entry(path)
                    && !delegated_targets[file].is_empty()
                    && delegated_targets[file]
                        .iter()
                        .all(|target| group_of(path) == group_of(&data.files[*target]))
            })
            .collect();
        Self {
            pure,
            delegated_targets,
        }
    }

    pub(crate) fn is_pure(&self, file: usize) -> bool {
        self.pure.get(file).copied().unwrap_or(false)
    }

    pub(crate) fn targets(&self, file: usize) -> &BTreeSet<usize> {
        static EMPTY: BTreeSet<usize> = BTreeSet::new();
        self.delegated_targets.get(file).unwrap_or(&EMPTY)
    }

    #[cfg(test)]
    pub(crate) fn targets_mut(&mut self, file: usize) -> &mut BTreeSet<usize> {
        &mut self.delegated_targets[file]
    }
}

/// 标准入口文件名（大小写不敏感，只看最后一段）。
fn is_standard_entry(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    matches!(
        name.as_str(),
        "lib.rs"
            | "mod.rs"
            | "index.ts"
            | "index.tsx"
            | "index.js"
            | "index.jsx"
            | "index.mjs"
            | "index.cjs"
            | "__init__.py"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::domain_engine::weights::build_structural_affinity;
    use karta_model::graph::{Confidence, Edge, Node, Provenance};

    fn add_file(graph: &mut Graph, path: &str) {
        graph.add_node(Node::file_with_meta(path, 10, Some("rust")));
    }

    fn add_struct(graph: &mut Graph, path: &str) {
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: format!("{path}::Thing"),
            label: "Thing".into(),
            kind: NodeKind::Struct,
            file: path.into(),
            line: 1,
            end_line: 3,
            signature: None,
            language: Some("rust".into()),
        });
    }

    fn reference(src: &str, dst: &str) -> Edge {
        Edge {
            src: format!("file:{src}"),
            dst: format!("{dst}::Thing"),
            relation: Relation::References,
            confidence: Confidence::Extracted,
            file: Some(src.into()),
            line: 2,
            scope: EdgeScope::Production,
            provenance: Provenance::StaticNormalized,
        }
    }

    fn index_for(graph: &Graph) -> (AffinityData, FacadeIndex) {
        let data = build_structural_affinity(graph, 1.0);
        let index = FacadeIndex::build(graph, &data);
        (data, index)
    }

    #[test]
    fn standard_same_package_barrel_is_pure_facade() {
        let mut graph = Graph::new();
        for path in ["crates/market/src/lib.rs", "crates/market/src/model.rs"] {
            add_file(&mut graph, path);
        }
        add_struct(&mut graph, "crates/market/src/model.rs");
        graph.add_edge(reference(
            "crates/market/src/lib.rs",
            "crates/market/src/model.rs",
        ));
        let (data, index) = index_for(&graph);
        let facade = data
            .files
            .iter()
            .position(|file| file.ends_with("lib.rs"))
            .unwrap();
        assert!(index.is_pure(facade));
        assert_eq!(index.targets(facade).len(), 1);
        assert!(
            !index.is_pure(
                data.files
                    .iter()
                    .position(|file| file.ends_with("model.rs"))
                    .unwrap()
            )
        );
    }

    #[test]
    fn cross_package_reexport_is_not_a_same_package_facade() {
        let mut graph = Graph::new();
        add_file(&mut graph, "crates/market/src/lib.rs");
        add_file(&mut graph, "crates/fin-types/src/date.rs");
        add_struct(&mut graph, "crates/fin-types/src/date.rs");
        graph.add_edge(reference(
            "crates/market/src/lib.rs",
            "crates/fin-types/src/date.rs",
        ));
        let (data, index) = index_for(&graph);
        let facade = data
            .files
            .iter()
            .position(|file| file.ends_with("lib.rs"))
            .unwrap();
        assert!(!index.is_pure(facade));
    }

    #[test]
    fn independent_definition_non_entry_name_and_manifest_only_are_not_facades() {
        let mut graph = Graph::new();
        add_file(&mut graph, "crates/market/src/lib.rs");
        add_file(&mut graph, "crates/market/src/model.rs");
        add_struct(&mut graph, "crates/market/src/model.rs");
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: "crates/market/src/lib.rs::helper".into(),
            label: "helper".into(),
            kind: NodeKind::Function,
            file: "crates/market/src/lib.rs".into(),
            line: 1,
            end_line: 3,
            signature: None,
            language: Some("rust".into()),
        });
        let (data, index) = index_for(&graph);
        assert!(
            !index.is_pure(
                data.files
                    .iter()
                    .position(|file| file.ends_with("lib.rs"))
                    .unwrap()
            )
        );

        let mut graph = Graph::new();
        add_file(&mut graph, "crates/market/src/helpers.rs");
        add_file(&mut graph, "crates/market/src/model.rs");
        add_struct(&mut graph, "crates/market/src/model.rs");
        graph.add_edge(reference(
            "crates/market/src/helpers.rs",
            "crates/market/src/model.rs",
        ));
        let (_data, index) = index_for(&graph);
        assert!(!index.is_pure(0));

        let mut graph = Graph::new();
        add_file(&mut graph, "crates/market/src/lib.rs");
        add_file(&mut graph, "crates/market/src/model.rs");
        graph.add_edge(Edge {
            src: "file:crates/market/src/lib.rs".into(),
            dst: "file:crates/market/src/model.rs".into(),
            relation: Relation::ManifestDep,
            confidence: Confidence::Extracted,
            file: Some("crates/market/src/lib.rs".into()),
            line: 1,
            scope: EdgeScope::Production,
            provenance: Provenance::ExactCompiler,
        });
        let (data, index) = index_for(&graph);
        let facade = data
            .files
            .iter()
            .position(|file| file.ends_with("lib.rs"))
            .unwrap();
        assert!(!index.is_pure(facade), "manifest_dep 不是模块重导出");
    }
}
