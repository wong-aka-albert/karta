//! Go 解析器的夹具测试:节点 ID、确定的边、未解析引用与导入候选。
//!
//! 每个用例都是「一段源码 → 断言节点/边集合」,不依赖文件系统。

use karta_index::{Extractor, FileFragment, SourceFile};
use karta_model::{EdgeScope, Language, Relation};

use crate::GoExtractor;
use crate::paths::import_dirs;
use crate::walk::{go_package_name, is_major_version};

/// 解析一段源码。
fn fragment(path: &str, source: &str) -> FileFragment {
    GoExtractor::new()
        .extract(&SourceFile {
            path,
            source,
            language: Language::Go,
        })
        .expect("解析失败")
}

fn ids(fragment: &FileFragment) -> Vec<String> {
    let mut ids: Vec<String> = fragment.nodes.iter().map(|node| node.id.clone()).collect();
    ids.sort();
    ids
}

fn has_edge(fragment: &FileFragment, src: &str, relation: Relation, dst: &str) -> bool {
    fragment
        .edges
        .iter()
        .any(|edge| edge.src == src && edge.relation == relation && edge.dst == dst)
}

/// 某个源节点发出的调用目标(按行序)。
fn call_edges(fragment: &FileFragment, src: &str) -> Vec<String> {
    fragment
        .edges
        .iter()
        .filter(|edge| edge.src == src && edge.relation == Relation::Calls)
        .map(|edge| edge.dst.clone())
        .collect()
}

/// 待链接引用(名字, 限定路径)。
fn unresolved(fragment: &FileFragment) -> Vec<(&str, &str)> {
    fragment
        .unresolved
        .iter()
        .map(|reference| (reference.name.as_str(), reference.qualifier.as_str()))
        .collect()
}

#[test]
fn go_external_selectors_do_not_become_local_calls() {
    // 实测 gitea 上的两类误连:`fmt.Errorf(...)` 连到本仓 `Errorf`,
    // `w.Header().Set(...)`(receiver 是调用结果)连到本仓 `Set`。
    let source = r#"
package util

func Save() error {
	return fmt.Errorf("boom")
}

func Header(w http.ResponseWriter) {
	w.Header().Set("Content-Length", "1")
}
"#;
    let fragment = fragment("pkg/util/util.go", source);
    assert!(
        fragment
            .edges
            .iter()
            .all(|edge| edge.relation != Relation::Calls),
        "external 选择子不该落成本地调用: {:?}",
        fragment
            .edges
            .iter()
            .filter(|edge| edge.relation == Relation::Calls)
            .collect::<Vec<_>>()
    );
    let unresolved: Vec<&str> = fragment
        .unresolved
        .iter()
        .filter(|reference| reference.name == "Set")
        .map(|reference| reference.name.as_str())
        .collect();
    assert!(
        unresolved.is_empty(),
        "reciver 是调用结果时连引用都不该记: {unresolved:?}"
    );
}

#[test]
fn go_package_scope_and_methods() {
    let source = r#"
package util

import "example.com/mod/store"

type Cache struct {
	Count int
}

type Reader interface {
	Read() int
}

func New() *Cache {
	return &Cache{}
}

func (c *Cache) Bump() int {
	return c.Count
}

func Helper() {
	store.Save()
}
"#;
    let fragment = fragment("pkg/util/util.go", source);
    assert_eq!(
        ids(&fragment),
        vec![
            "pkg/util/util.go::util::Cache",
            "pkg/util/util.go::util::Cache::Bump",
            "pkg/util/util.go::util::Helper",
            "pkg/util/util.go::util::New",
            "pkg/util/util.go::util::Reader",
        ]
    );
    assert!(
        fragment.edges.iter().any(|edge| edge.dst == "file:store/"),
        "import 要落成包目录: {:?}",
        fragment.edges
    );
    assert!(
        fragment
            .unresolved
            .iter()
            .any(|reference| reference.name == "Save" && reference.qualifier == "store"),
        "包限定调用要带包名: {:?}",
        fragment.unresolved
    );
}

#[test]
fn go_struct_fields_and_embedded_types_are_has_field() {
    let source = r#"
package model
type Item struct{}
type User struct{}
type Order struct {
    Items []Item
    Owner *User
    Item
    Count int
}
"#;
    let fragment = fragment("pkg/model.go", source);
    for target in ["Item", "User"] {
        let dst = format!("pkg/model.go::model::{target}");
        assert!(has_edge(
            &fragment,
            "pkg/model.go::model::Order",
            Relation::HasField,
            &dst
        ));
    }
    assert!(
        fragment
            .unresolved
            .iter()
            .all(|reference| reference.name != "int")
    );
}

#[test]
fn go_imports_become_directory_suffixes() {
    assert_eq!(
        import_dirs(r#""example.com/mod/pkg/util""#),
        vec![
            "example.com/mod/pkg/util/".to_string(),
            "mod/pkg/util/".to_string(),
            "pkg/util/".to_string(),
            "util/".to_string(),
        ]
    );
    assert!(import_dirs(r#""fmt""#).is_empty());
}

#[test]
fn go_typed_locals_and_composite_literals_narrow_method_calls() {
    let source = r#"
package app

type App struct{}

func (a *App) Handle() {}

func Run() {
	var typed App
	typed.Handle()

	other := &App{}
	other.Handle()

	plain := App{}
	plain.Handle()
}
"#;
    let fragment = fragment("pkg/app/app.go", source);
    assert_eq!(
        call_edges(&fragment, "pkg/app/app.go::app::Run"),
        [
            "pkg/app/app.go::app::App::Handle",
            "pkg/app/app.go::app::App::Handle",
            "pkg/app/app.go::app::App::Handle"
        ],
        "`var typed App` 与复合字面量 `&App{{}}` 都是静态可判的 receiver 类型: {:?}",
        fragment.edges
    );
    assert!(
        fragment.unresolved.is_empty(),
        "三条调用都在本文件精确命中,不该留引用: {:?}",
        fragment.unresolved
    );
}

/// 函数返回值没有类型事实:只能留名字,不许猜成某个同名方法。
#[test]
fn go_call_results_do_not_narrow_methods() {
    let source = r#"
package app

type App struct{}

func (a *App) Handle() {}

func NewApp() *App { return &App{} }

func Run() {
	made := NewApp()
	made.Handle()
}
"#;
    let fragment = fragment("pkg/app/app.go", source);
    assert!(
        !call_edges(&fragment, "pkg/app/app.go::app::Run")
            .contains(&"pkg/app/app.go::app::App::Handle".to_string()),
        "`NewApp()` 的返回类型不在语法树上,不许连到 App::Handle: {:?}",
        fragment.edges
    );
    assert_eq!(
        unresolved(&fragment),
        vec![("Handle", "made")],
        "类型不明时只留 receiver 名字"
    );
}

/// 方法体内 `c.Save()`:同包接收者方法要精确命中 `包名::类型::方法`。
#[test]
fn go_receiver_method_calls_resolve_within_the_type() {
    let source = r#"
package util

type Cache struct {
	Count int
}

func (c *Cache) Save() int { return c.Count }

func (c *Cache) Bump() int {
	c.Save()
	return c.Save()
}
"#;
    let fragment = fragment("pkg/util/util.go", source);
    assert_eq!(
        call_edges(&fragment, "pkg/util/util.go::util::Cache::Bump"),
        [
            "pkg/util/util.go::util::Cache::Save",
            "pkg/util/util.go::util::Cache::Save"
        ],
        "未显式接收者的同类型方法调用要落边: {:?}",
        fragment.edges
    );
    assert!(
        fragment.unresolved.is_empty(),
        "本文件已精确命中,不该留引用: {:?}",
        fragment.unresolved
    );
}

/// 接收者类型已知但方法不存在时,不许退化成同包自由函数。
#[test]
fn go_receiver_methods_never_fall_back_to_free_functions() {
    let source = r#"
package util

type Cache struct{}

func Save() int { return 1 }

func (c *Cache) Bump() int {
	return c.Save()
}
"#;
    let fragment = fragment("pkg/util/util.go", source);
    assert!(
        call_edges(&fragment, "pkg/util/util.go::util::Cache::Bump").is_empty(),
        "`c.Save()` 的 receiver 是 *Cache,不能连到同包自由函数 Save: {:?}",
        fragment.edges
    );
    assert_eq!(
        unresolved(&fragment),
        vec![("Save", "Cache")],
        "限定路径仍要保留,交给链接阶段按类型收窄"
    );
}

/// `*_test.go` 整文件的边与引用都是测试作用域。
#[test]
fn go_test_files_mark_edges_and_references_as_test_scope() {
    let source = r#"
package util

import "example.com/mod/pkg/store"

func TestHelper(t *T) {
	helper()
	store.Save()
}
"#;
    let fragment = fragment("pkg/util/util_test.go", source);
    assert!(!fragment.edges.is_empty());
    assert!(
        fragment
            .edges
            .iter()
            .all(|edge| edge.scope == EdgeScope::Test),
        "测试文件的边要标 Test: {:?}",
        fragment.edges
    );
    assert!(
        fragment
            .unresolved
            .iter()
            .all(|reference| reference.scope == EdgeScope::Test),
        "测试文件的引用要标 Test: {:?}",
        fragment.unresolved
    );
    assert!(
        fragment
            .edges
            .iter()
            .any(|edge| edge.relation == Relation::Imports && edge.scope == EdgeScope::Test),
        "导入边也算测试作用域"
    );

    // 非测试文件保持 Production。
    let production = self::fragment("pkg/util/util.go", source);
    assert!(
        production
            .edges
            .iter()
            .all(|edge| edge.scope == EdgeScope::Production),
        "{:?}",
        production.edges
    );
}

/// 别名导入:调用处 `u.Helper()` 的限定名要还原成包名 `util`。
#[test]
fn go_import_alias_maps_calls_to_the_package_name() {
    let source = r#"
package app

import (
	u "example.com/mod/pkg/util"
)

func Run() {
	u.Helper()
}

type Item struct{}

func (i *Item) Use(c u.Cache) {}
"#;
    let fragment = fragment("pkg/app/app.go", source);
    let references = unresolved(&fragment);
    assert!(
        references.contains(&("Helper", "util")),
        "别名 `u` 要还原成包名 `util`: {references:?}"
    );
    assert!(
        references.contains(&("Cache", "util")),
        "类型引用 `u.Cache` 的限定名同样按包名收窄: {references:?}"
    );
    assert!(
        references.iter().all(|(_, qualifier)| *qualifier != "u"),
        "调用/类型处都不该留下别名 `u`: {references:?}"
    );
    assert!(
        fragment
            .edges
            .iter()
            .any(|edge| edge.dst == "file:pkg/util/"),
        "导入边仍按后缀给包目录候选: {:?}",
        fragment.edges
    );
}

/// 主版本目录(`/v2`)不是包名,取前一段。
#[test]
fn go_major_version_directories_use_the_previous_segment() {
    assert_eq!(go_package_name("example.com/mod/pkg/util"), "util");
    assert_eq!(go_package_name("example.com/mod/v2"), "mod");
    assert_eq!(go_package_name("example.com/mod/v2/util"), "util");
    assert!(is_major_version("v2"));
    assert!(is_major_version("v10"));
    assert!(!is_major_version("v"), "裸 v 不是版本目录");
    assert!(!is_major_version("util"));
    assert!(!is_major_version("v2beta1"));
    // 末段不是版本时保持末段,不因为路径里有 v2 目录就退段。
    assert_eq!(go_package_name("example.com/mod/v2/store"), "store");
}

#[test]
fn go_doc_and_deprecated_comments_attach_to_functions() {
    let source = r#"package svc

// ReadUser loads a user. Extra sentence.
// More detail on next line.
func ReadUser() {}

// OldAPI is old.
//
// Deprecated: use ReadUser instead.
func OldAPI() {}

// Deprecated: use ReadUser.
func OnlyDeprecated() {}

/* BlockDoc explains the block API. */
func BlockDoc() {}

func Plain() {}
"#;
    let fragment = fragment("svc/svc.go", source);
    let by_label = |label: &str| {
        fragment
            .nodes
            .iter()
            .find(|node| node.label == label)
            .unwrap_or_else(|| panic!("缺少节点 {label}"))
    };
    let read = by_label("ReadUser");
    assert_eq!(read.doc.as_deref(), Some("ReadUser loads a user."));
    assert!(!read.deprecated);
    let old = by_label("OldAPI");
    assert_eq!(old.doc.as_deref(), Some("OldAPI is old."));
    assert!(old.deprecated);
    let only = by_label("OnlyDeprecated");
    assert_eq!(only.doc.as_deref(), Some("Deprecated: use ReadUser."));
    assert!(only.deprecated);
    let block = by_label("BlockDoc");
    assert_eq!(
        block.doc.as_deref(),
        Some("BlockDoc explains the block API.")
    );
    assert!(!block.deprecated);
    let plain = by_label("Plain");
    assert_eq!(plain.doc, None);
    assert!(!plain.deprecated);
}

#[test]
fn struct_type_signature_summarizes_fields_and_embedded_types() {
    let source = r#"
package model

type User struct {
	ID int
	Name, Alias string `json:"name"`
	Tags []string
	Meta map[string]any
	Base
	*pkg.Embedded
}

type Temp int
type Doer interface { Do() }
type Empty struct{}
"#;
    let fragment = fragment("pkg/model/model.go", source);
    let by_label = |label: &str| {
        fragment
            .nodes
            .iter()
            .find(|node| node.label == label)
            .unwrap_or_else(|| panic!("缺少节点 {label}"))
    };
    let user = by_label("User");
    assert_eq!(user.kind, karta_model::NodeKind::Struct);
    assert_eq!(
        user.signature.as_deref(),
        Some(
            "ID: int, Name: string, Alias: string, Tags: []string, Meta: map[string]any, Base, *pkg.Embedded"
        )
    );
    let temp = by_label("Temp");
    assert_eq!(temp.kind, karta_model::NodeKind::TypeAlias);
    assert_eq!(temp.signature.as_deref(), Some("Temp int"));
    let doer = by_label("Doer");
    assert_eq!(doer.kind, karta_model::NodeKind::Trait);
    assert_eq!(doer.signature.as_deref(), Some("Doer interface"));
    assert_eq!(by_label("Empty").signature, None);
}
