//! 单仓物理层级、清单描述与欧拉序包含索引。
//!
//! 本文件包含 [`PhysicalUnit`] 纯数据树、[`ManifestModel`] 静态清单交换模型、
//! [`HierarchyModel`] 的确定性回退/装配、[`ContainmentIndex`] 的 O(1) 祖先查询，
//! 以及物理路径分组口径 [`group_of`]。所有类型均不依赖文件系统或视图投影，可直接在
//! WASM 中序列化与查询。

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use crate::graph::{EdgeScope, Graph, NodeKind};

/// 文件所属的稳定顶层分组。
///
/// 物理层级装配与所有视图投影共用这一口径：`crates/<包>`、`plugins/<插件>` 归为
/// 对应包/插件，其余路径取第一段目录，空路径或纯文件名归入 `(root)`。
pub fn group_of(file: &str) -> String {
    let normalized = file.replace('\\', "/");
    let path = normalized
        .strip_prefix("file:")
        .or_else(|| normalized.strip_prefix("dir:"))
        .unwrap_or(normalized.as_str());
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    match parts.as_slice() {
        ["crates", name, ..] => format!("crates/{name}"),
        ["plugins", name, ..] => format!("plugins/{name}"),
        [first, _, ..] => (*first).to_string(),
        _ => "(root)".to_string(),
    }
}

/// 分组 ID 的短展示名（取最后一段非空路径）。
pub(crate) fn label_of_group(group: &str) -> String {
    group
        .rsplit('/')
        .next()
        .filter(|label| !label.is_empty())
        .unwrap_or(group)
        .to_string()
}

/// 稳定物理单元 ID。
pub type UnitId = String;

/// 单仓物理树的层级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhysicalUnitKind {
    /// 工作区根。
    Workspace,
    /// 预留给后续多仓库联合索引。
    Project,
    /// Cargo/npm/Go 等包或模块。
    Package,
    /// 包内目录。
    Directory,
    /// 源码或清单文件。
    File,
}

/// 一个可序列化的物理层级节点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalUnit {
    /// 稳定 ID，例如 `pkg:crates/karta-core` 或 `dir:crates/karta-core/src`。
    pub id: UnitId,
    /// 短展示名。
    pub label: String,
    /// 层级。
    pub kind: PhysicalUnitKind,
    /// 父单元；工作区根为 `None`。
    pub parent: Option<UnitId>,
    /// 工作区相对根路径，`/` 分隔。
    pub root_path: String,
    /// 预留的多仓项目身份。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// 主要语言（未知时省略）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

/// 清单解析出的一个内部包；由宿主传给核心索引装配。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageDescriptor {
    /// 稳定包 ID，通常为 `pkg:<root_path>`。
    pub id: String,
    /// 清单中的包名。
    pub label: String,
    /// 包根目录；根包使用空串。
    pub root_path: String,
    /// 生态系统语言。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// 可选的包入口文件，用于承接清单依赖边。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_file: Option<String>,
}

/// 两个内部包之间的清单声明依赖。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestDependency {
    /// 来源包 ID。
    pub src_package: String,
    /// 目标包 ID。
    pub dst_package: String,
    /// 生产或构建/开发依赖。
    pub scope: EdgeScope,
}

/// 清单解析器的纯数据输出；不包含任何宿主句柄。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestModel {
    /// 识别出的内部包。
    pub packages: Vec<PackageDescriptor>,
    /// 只指向内部包的依赖。
    pub dependencies: Vec<ManifestDependency>,
    /// 非致命解析问题。
    pub warnings: Vec<String>,
}

impl ManifestModel {
    /// 稳定排序并去重，消除文件扫描顺序对输出的影响。
    pub fn normalize(&mut self) {
        self.packages.sort_by(|left, right| {
            left.id
                .cmp(&right.id)
                .then_with(|| left.root_path.cmp(&right.root_path))
                .then_with(|| left.label.cmp(&right.label))
        });
        self.packages.dedup_by(|left, right| left.id == right.id);
        self.dependencies.sort_by(|left, right| {
            left.src_package
                .cmp(&right.src_package)
                .then_with(|| left.dst_package.cmp(&right.dst_package))
                .then_with(|| left.scope.cmp(&right.scope))
        });
        self.dependencies.dedup();
        self.warnings.sort();
        self.warnings.dedup();
    }
}

/// 完整物理树的数据容器。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HierarchyModel {
    /// 扁平存储的物理单元，父 ID 表达树关系。
    pub units: Vec<PhysicalUnit>,
}

impl HierarchyModel {
    /// 从单元列表构造并稳定排序。
    pub fn new(mut units: Vec<PhysicalUnit>) -> Self {
        normalize_units(&mut units);
        Self { units }
    }

    /// 无清单时按现有分组规则和目录链构建确定性四级树。
    pub fn fallback_from_graph(graph: &Graph) -> Self {
        Self::assemble(graph, &ManifestModel::default())
    }

    /// 将清单包事实与图中的目录/文件节点装配成单仓物理树。
    pub fn assemble(graph: &Graph, manifest: &ManifestModel) -> Self {
        let workspace_id = "workspace:.".to_string();
        let mut units = vec![PhysicalUnit {
            id: workspace_id.clone(),
            label: "workspace".to_string(),
            kind: PhysicalUnitKind::Workspace,
            parent: None,
            root_path: String::new(),
            project_id: None,
            language: None,
        }];
        let mut packages = manifest.packages.clone();
        packages.sort_by(|left, right| {
            left.root_path
                .cmp(&right.root_path)
                .then_with(|| left.id.cmp(&right.id))
        });
        packages.dedup_by(|left, right| left.id == right.id);
        let manifest_package_count = packages.len();
        let mut fallback_packages = Vec::new();

        let mut known_packages: BTreeSet<String> =
            packages.iter().map(|pkg| pkg.id.clone()).collect();
        let files: Vec<_> = graph
            .nodes()
            .filter(|node| node.kind == NodeKind::File)
            .collect();
        for file in &files {
            let covered = packages[..manifest_package_count]
                .iter()
                .any(|pkg| path_within(&file.file, &pkg.root_path));
            if covered {
                continue;
            }
            let group = group_of(&file.file);
            let id = format!("pkg:{group}");
            if known_packages.insert(id.clone()) {
                fallback_packages.push(PackageDescriptor {
                    id,
                    label: group.rsplit('/').next().unwrap_or(&group).to_string(),
                    root_path: if group == "(root)" {
                        String::new()
                    } else {
                        group
                    },
                    language: None,
                    entry_file: None,
                });
            }
        }
        packages.extend(fallback_packages);
        packages.sort_by(|left, right| left.id.cmp(&right.id));
        for package in &packages {
            units.push(PhysicalUnit {
                id: package.id.clone(),
                label: if package.label.is_empty() {
                    package.root_path.clone()
                } else {
                    package.label.clone()
                },
                kind: PhysicalUnitKind::Package,
                parent: Some(workspace_id.clone()),
                root_path: package.root_path.clone(),
                project_id: None,
                language: package.language.clone(),
            });
        }

        let mut directories: BTreeMap<String, PhysicalUnit> = BTreeMap::new();
        let mut emitted_files = BTreeSet::new();
        let mut ordered_files: Vec<_> = files.into_iter().collect();
        ordered_files.sort_by(|left, right| left.id.cmp(&right.id));
        for file in ordered_files {
            if !emitted_files.insert(file.id.clone()) {
                continue;
            }
            let package = packages
                .iter()
                .filter(|pkg| path_within(&file.file, &pkg.root_path))
                .max_by_key(|pkg| pkg.root_path.len());
            let (package_id, package_root, package_language) = package.map_or_else(
                || ("pkg:(root)".to_string(), String::new(), None),
                |pkg| (pkg.id.clone(), pkg.root_path.clone(), pkg.language.clone()),
            );
            let parent_path = file.file.rsplit_once('/').map_or("", |(dir, _)| dir);
            let mut chain = Vec::new();
            if !parent_path.is_empty() && parent_path != package_root {
                let relative = if package_root.is_empty() {
                    parent_path
                } else {
                    parent_path
                        .strip_prefix(&package_root)
                        .and_then(|rest| rest.strip_prefix('/'))
                        .unwrap_or(parent_path)
                };
                let mut current = package_root.clone();
                for segment in relative.split('/').filter(|part| !part.is_empty()) {
                    current = if current.is_empty() {
                        segment.to_string()
                    } else {
                        format!("{current}/{segment}")
                    };
                    chain.push(current.clone());
                }
            }
            let mut parent = package_id;
            for directory in chain {
                let id = format!("dir:{directory}");
                let entry = directories
                    .entry(directory.clone())
                    .or_insert_with(|| PhysicalUnit {
                        id: id.clone(),
                        label: directory
                            .rsplit('/')
                            .next()
                            .unwrap_or(&directory)
                            .to_string(),
                        kind: PhysicalUnitKind::Directory,
                        parent: Some(parent.clone()),
                        root_path: directory.clone(),
                        project_id: None,
                        language: package_language.clone().or_else(|| file.language.clone()),
                    });
                parent = entry.id.clone();
            }
            units.push(PhysicalUnit {
                id: file.id.clone(),
                label: file.label.clone(),
                kind: PhysicalUnitKind::File,
                parent: Some(parent),
                root_path: file.file.clone(),
                project_id: None,
                language: file.language.clone().or(package_language),
            });
        }
        units.extend(directories.into_values());
        Self::new(units)
    }

    /// 构建运行期欧拉序索引。
    pub fn containment_index(&self) -> ContainmentIndex {
        ContainmentIndex::build(&self.units)
    }
}

/// 文件是否位于包根内；空根匹配整个工作区，且按路径段边界比较。
fn path_within(path: &str, root: &str) -> bool {
    root.is_empty()
        || path == root
        || path
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn normalize_units(units: &mut Vec<PhysicalUnit>) {
    units.sort_by(|left, right| left.id.cmp(&right.id));
    units.dedup_by(|left, right| left.id == right.id);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Interval {
    tin: u32,
    tout: u32,
}

/// 由欧拉进入/离开时间支撑的只读包含索引。
#[derive(Debug, Default, Clone)]
pub struct ContainmentIndex {
    parents: BTreeMap<UnitId, Option<UnitId>>,
    intervals: BTreeMap<UnitId, Interval>,
}

impl ContainmentIndex {
    /// 对确定性森林做 DFS；异常父引用或环会被隔离，不影响其余有效树。
    pub fn build(units: &[PhysicalUnit]) -> Self {
        let mut sorted = units.to_vec();
        normalize_units(&mut sorted);
        let ids: HashSet<String> = sorted.iter().map(|unit| unit.id.clone()).collect();
        let parents: BTreeMap<UnitId, Option<UnitId>> = sorted
            .iter()
            .map(|unit| {
                let parent = unit.parent.as_ref().and_then(|parent| {
                    if parent != &unit.id && ids.contains(parent) {
                        Some(parent.clone())
                    } else {
                        None
                    }
                });
                (unit.id.clone(), parent)
            })
            .collect();
        let mut children: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut roots = Vec::new();
        for (id, parent) in &parents {
            if let Some(parent) = parent {
                children.entry(parent.clone()).or_default().push(id.clone());
            } else {
                roots.push(id.clone());
            }
        }
        for child in children.values_mut() {
            child.sort();
        }
        roots.sort();
        let mut index = Self {
            parents,
            intervals: BTreeMap::new(),
        };
        let mut clock = 0u32;
        let mut visiting = HashSet::new();
        for root in roots {
            visit_unit(
                &root,
                &children,
                &mut visiting,
                &mut index.intervals,
                &mut clock,
            );
        }
        // 父关系成环时没有根；从最小 ID 开始拆开一个确定性的遍历入口。
        for id in index.parents.keys() {
            if !index.intervals.contains_key(id) {
                visit_unit(
                    id,
                    &children,
                    &mut visiting,
                    &mut index.intervals,
                    &mut clock,
                );
            }
        }
        index
    }

    /// O(1) 判断 `anc` 是否为 `node` 的祖先（包含自身）。
    pub fn is_ancestor(&self, anc: &str, node: &str) -> bool {
        self.intervals
            .get(anc)
            .zip(self.intervals.get(node))
            .is_some_and(|(ancestor, descendant)| {
                ancestor.tin <= descendant.tin && descendant.tout <= ancestor.tout
            })
    }

    /// 找到文件在当前可见前沿中的最近祖先；文件不可见时沿父链向上回退。
    pub fn ancestor_at_frontier(
        &self,
        file: &str,
        visible_frontier: &BTreeSet<UnitId>,
    ) -> Option<UnitId> {
        let file_id = if self.parents.contains_key(file) {
            file.to_string()
        } else {
            format!("file:{}", file.strip_prefix("file:").unwrap_or(file))
        };
        let mut current = Some(file_id);
        let mut visited = HashSet::new();
        while let Some(id) = current {
            if !visited.insert(id.clone()) {
                return None;
            }
            if visible_frontier.contains(&id) {
                return Some(id);
            }
            current = self.parents.get(&id).cloned().flatten();
        }
        None
    }

    /// 查询单元的欧拉区间，主要用于测试和布局诊断。
    pub fn interval(&self, id: &str) -> Option<(u32, u32)> {
        self.intervals
            .get(id)
            .map(|interval| (interval.tin, interval.tout))
    }
}

fn visit_unit(
    id: &str,
    children: &BTreeMap<String, Vec<String>>,
    visiting: &mut HashSet<String>,
    intervals: &mut BTreeMap<UnitId, Interval>,
    clock: &mut u32,
) {
    if intervals.contains_key(id) || !visiting.insert(id.to_string()) {
        return;
    }
    let tin = *clock;
    *clock = clock.saturating_add(1);
    for child in children.get(id).into_iter().flatten() {
        visit_unit(child, children, visiting, intervals, clock);
    }
    let tout = *clock;
    *clock = clock.saturating_add(1);
    visiting.remove(id);
    intervals.insert(id.to_string(), Interval { tin, tout });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Node;

    fn unit(id: &str, parent: Option<&str>, kind: PhysicalUnitKind) -> PhysicalUnit {
        PhysicalUnit {
            id: id.to_string(),
            label: id.to_string(),
            kind,
            parent: parent.map(str::to_string),
            root_path: String::new(),
            project_id: None,
            language: None,
        }
    }

    #[test]
    fn euler_intervals_answer_nested_ancestry_exactly() {
        let units = vec![
            unit("workspace:.", None, PhysicalUnitKind::Workspace),
            unit("pkg:a", Some("workspace:."), PhysicalUnitKind::Package),
            unit("dir:a/src", Some("pkg:a"), PhysicalUnitKind::Directory),
            unit(
                "dir:a/src/deep",
                Some("dir:a/src"),
                PhysicalUnitKind::Directory,
            ),
            unit(
                "file:a/src/deep/x.rs",
                Some("dir:a/src/deep"),
                PhysicalUnitKind::File,
            ),
            unit("file:a/src/y.rs", Some("dir:a/src"), PhysicalUnitKind::File),
            unit("pkg:b", Some("workspace:."), PhysicalUnitKind::Package),
        ];
        let index = ContainmentIndex::build(&units);
        for (ancestor, descendant, expected) in [
            ("workspace:.", "file:a/src/deep/x.rs", true),
            ("pkg:a", "file:a/src/deep/x.rs", true),
            ("dir:a/src", "file:a/src/deep/x.rs", true),
            ("dir:a/src/deep", "file:a/src/y.rs", false),
            ("pkg:b", "file:a/src/y.rs", false),
            ("pkg:a", "pkg:a", true),
        ] {
            assert_eq!(index.is_ancestor(ancestor, descendant), expected);
        }
        let frontier = BTreeSet::from(["dir:a/src".to_string()]);
        assert_eq!(
            index.ancestor_at_frontier("a/src/deep/x.rs", &frontier),
            Some("dir:a/src".to_string())
        );
    }

    #[test]
    fn fallback_builds_package_directory_file_tree() {
        let graph = Graph::from_parts(
            vec![
                Node::file("build.rs"),
                Node::file("crates/core/src/lib.rs"),
                Node::file("crates/core/src/view/arch.rs"),
                Node::file("scripts/build-wasm.sh"),
                Node::file("web/src/main.ts"),
            ],
            Vec::new(),
        );
        let hierarchy = HierarchyModel::fallback_from_graph(&graph);
        let index = hierarchy.containment_index();
        assert!(index.is_ancestor("pkg:crates/core", "file:crates/core/src/view/arch.rs"));
        assert!(index.is_ancestor("dir:crates/core/src", "file:crates/core/src/lib.rs"));
        assert!(!index.is_ancestor("pkg:web", "file:crates/core/src/lib.rs"));
        assert!(index.is_ancestor("pkg:(root)", "file:build.rs"));
        assert!(index.is_ancestor("pkg:scripts", "file:scripts/build-wasm.sh"));
        assert!(!index.is_ancestor("pkg:(root)", "file:scripts/build-wasm.sh"));
    }
}
