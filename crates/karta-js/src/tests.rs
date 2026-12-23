//! JS/TS 解析器的夹具测试:节点 ID、导入边、签名口径、未解析引用。
//!
//! 每个用例都是「一段源码 → 断言节点/边集合」,不依赖文件系统。

use karta_index::{Extractor, FileFragment, SourceFile};
use karta_model::{EdgeScope, Language, NodeKind, Relation};

use crate::paths::relative_candidates;
use crate::{JsExtractor, TsExtractor};

/// 解析一段源码。
fn fragment(language: Language, path: &str, source: &str) -> FileFragment {
    let file = SourceFile {
        path,
        source,
        language,
    };
    match language {
        Language::TypeScript => TsExtractor::new().extract(&file),
        _ => JsExtractor::new().extract(&file),
    }
    .expect("抽取失败")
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

/// 指定边的作用域(找不到边时直接失败,便于定位)。
fn edge_scope(fragment: &FileFragment, src: &str, relation: Relation, dst: &str) -> EdgeScope {
    fragment
        .edges
        .iter()
        .find(|edge| edge.src == src && edge.relation == relation && edge.dst == dst)
        .unwrap_or_else(|| {
            panic!(
                "缺少边 {src} -[{relation:?}]-> {dst};实际有 {:?}",
                fragment.edges
            )
        })
        .scope
}

/// 导入边的目标 → 作用域。
fn import_scopes(fragment: &FileFragment) -> Vec<(String, EdgeScope)> {
    let mut imports: Vec<(String, EdgeScope)> = fragment
        .edges
        .iter()
        .filter(|edge| edge.relation == Relation::Imports)
        .map(|edge| (edge.dst.clone(), edge.scope))
        .collect();
    imports.sort();
    imports
}

/// 某个导入目标的作用域。
fn import_scope(fragment: &FileFragment, dst: &str) -> EdgeScope {
    import_scopes(fragment)
        .into_iter()
        .find(|(target, _)| target == dst)
        .unwrap_or_else(|| panic!("缺少到 {dst} 的导入边:{:?}", import_scopes(fragment)))
        .1
}

#[test]
fn javascript_items_and_calls() {
    let source = r#"
import { helper } from "./util";

export class Store {
  constructor() { this.count = 0; }
  bump() { helper(); }
}

function helper2() {}

const arrow = () => { helper2(); };
"#;
    let fragment = fragment(Language::JavaScript, "web/src/store.js", source);
    assert_eq!(
        ids(&fragment),
        vec![
            "web/src/store.js::Store",
            "web/src/store.js::Store::bump",
            "web/src/store.js::Store::constructor",
            "web/src/store.js::arrow",
            "web/src/store.js::helper2",
        ]
    );
    assert!(
        fragment
            .edges
            .iter()
            .any(|edge| edge.dst == "file:web/src/util.js")
    );
    assert!(
        fragment
            .nodes
            .iter()
            .all(|node| node.language.as_deref() == Some("javascript")),
        "JS 节点的 language tag 必须是 javascript"
    );
}

#[test]
fn typescript_interfaces_and_types() {
    let source = r#"
export interface Options { retries: number }
export type Mode = "fast" | "slow";
export enum Level { Low, High }
class Worker {
  run(options: Options): void {}
}
"#;
    let fragment = fragment(Language::TypeScript, "web/src/worker.ts", source);
    assert_eq!(
        ids(&fragment),
        vec![
            "web/src/worker.ts::Level",
            "web/src/worker.ts::Mode",
            "web/src/worker.ts::Options",
            "web/src/worker.ts::Worker",
            "web/src/worker.ts::Worker::run",
        ]
    );
    let kinds: Vec<NodeKind> = fragment.nodes.iter().map(|node| node.kind).collect();
    assert!(kinds.contains(&NodeKind::Trait), "interface 是 Trait");
    assert!(kinds.contains(&NodeKind::TypeAlias), "type 是 TypeAlias");
    assert!(kinds.contains(&NodeKind::Enum), "enum 是 Enum");
    assert!(
        fragment
            .nodes
            .iter()
            .all(|node| node.language.as_deref() == Some("typescript")),
        "TS 节点的 language tag 必须是 typescript"
    );
}

#[test]
fn tsx_extracts_jsx_calls_interface_trait_implements_and_signatures() {
    let source = r#"
export interface Options {
  retries: number;
}

export class Worker implements Options {
  retries = 3;
  run(options: Options): string {
    return "ok";
  }
}

export function Panel(props: Options) {
  return (
    <div>
      <Badge />
      <Header title="hi">text</Header>
    </div>
  );
}

function Badge() {
  return <span>ok</span>;
}
"#;
    let fragment = fragment(Language::TypeScript, "web/src/Panel.tsx", source);
    let options = fragment
        .nodes
        .iter()
        .find(|node| node.label == "Options")
        .expect("Options interface");
    assert_eq!(options.kind, NodeKind::Trait);
    assert!(
        options
            .signature
            .as_deref()
            .is_some_and(|sig| sig.contains("interface Options"))
    );

    let panel = fragment
        .nodes
        .iter()
        .find(|node| node.label == "Panel")
        .expect("Panel fn");
    assert!(
        panel
            .signature
            .as_deref()
            .is_some_and(|sig| sig.contains("function Panel(props: Options)"))
    );

    assert!(
        has_edge(
            &fragment,
            "web/src/Panel.tsx::Worker",
            Relation::Implements,
            "web/src/Panel.tsx::Options"
        ),
        "class implements interface 应生成 Implements 边: {:?}",
        fragment.edges
    );
    assert!(
        has_edge(
            &fragment,
            "web/src/Panel.tsx::Panel",
            Relation::Calls,
            "web/src/Panel.tsx::Badge"
        ),
        "同文件 JSX 组件 <Badge /> 应生成 Calls 边: {:?}",
        fragment.edges
    );
    assert!(
        fragment
            .unresolved
            .iter()
            .any(|reference| reference.src == "web/src/Panel.tsx::Panel"
                && reference.name == "Header"
                && reference.relation == Relation::Calls),
        "跨文件 JSX 组件 <Header /> 应记录未解析调用: {:?}",
        fragment.unresolved
    );
    assert!(
        !fragment
            .unresolved
            .iter()
            .any(|reference| reference.name == "div" || reference.name == "span"),
        "小写 HTML 标签不应记为组件调用: {:?}",
        fragment.unresolved
    );
}

#[test]
fn typescript_fields_and_parameter_properties_are_has_field() {
    let source = r#"
interface Item {}
interface User {}
interface Store {}
interface Ignored {}
class Order {
  items: ReadonlyArray<Item>;
  owner?: Promise<User>;
  constructor(private readonly store: Store, plain: Ignored) {}
}
interface OrderView { order: Order }
"#;
    let fragment = fragment(Language::TypeScript, "web/model.ts", source);
    for (src, dst) in [
        ("web/model.ts::Order", "web/model.ts::Item"),
        ("web/model.ts::Order", "web/model.ts::User"),
        ("web/model.ts::Order", "web/model.ts::Store"),
        ("web/model.ts::OrderView", "web/model.ts::Order"),
    ] {
        assert!(
            has_edge(&fragment, src, Relation::HasField, dst),
            "{src} -> {dst}"
        );
        assert!(!has_edge(&fragment, src, Relation::References, dst));
    }
    assert!(!has_edge(
        &fragment,
        "web/model.ts::Order",
        Relation::HasField,
        "web/model.ts::Ignored"
    ));
    assert!(
        fragment
            .unresolved
            .iter()
            .all(|reference| { !matches!(reference.name.as_str(), "ReadonlyArray" | "Promise") })
    );
}

#[test]
fn relative_specifiers_expand_like_bundlers() {
    assert_eq!(
        relative_candidates("web/src/app.js", "./util", &["js", "ts"], &["index"]),
        vec![
            "web/src/util".to_string(),
            "web/src/util.js".to_string(),
            "web/src/util.ts".to_string(),
            "web/src/util/index.js".to_string(),
            "web/src/util/index.ts".to_string(),
        ]
    );
    assert_eq!(
        relative_candidates("web/src/app/x.js", "../y", &["js"], &["index"]),
        vec![
            "web/src/y".to_string(),
            "web/src/y.js".to_string(),
            "web/src/y/index.js".to_string(),
        ]
    );
}

#[test]
fn bare_specifiers_are_external() {
    assert!(relative_candidates("src/a.js", "react", &["js"], &["index"]).is_empty());
}

// ---- 纯类型导入 / 导出 ---------------------------------------------------------

#[test]
fn import_type_statements_are_type_only() {
    let source = r#"
import type { Foo } from "./types";
import type Widget from "./widget";
import { helper } from "./util";
"#;
    let fragment = fragment(Language::TypeScript, "web/src/app.ts", source);
    assert_eq!(
        import_scope(&fragment, "file:web/src/types.ts"),
        EdgeScope::TypeOnly
    );
    assert_eq!(
        import_scope(&fragment, "file:web/src/widget.ts"),
        EdgeScope::TypeOnly
    );
    assert_eq!(
        import_scope(&fragment, "file:web/src/util.ts"),
        EdgeScope::Production,
        "普通 import 是生产依赖"
    );
}

#[test]
fn inline_type_specifiers_are_type_only_only_when_every_name_is_a_type() {
    let source = r#"
import { type OnlyTypes } from "./all-type";
import { type Mixed, value } from "./mixed";
import Default, { type Other } from "./default-and-type";
"#;
    let fragment = fragment(Language::TypeScript, "web/src/app.ts", source);
    assert_eq!(
        import_scope(&fragment, "file:web/src/all-type.ts"),
        EdgeScope::TypeOnly
    );
    assert_eq!(
        import_scope(&fragment, "file:web/src/mixed.ts"),
        EdgeScope::Production,
        "`import {{ type Mixed, value }}` 里有值导入,整条不是纯类型"
    );
    assert_eq!(
        import_scope(&fragment, "file:web/src/default-and-type.ts"),
        EdgeScope::Production,
        "默认导入是值位置"
    );
}

#[test]
fn type_annotations_and_heritage_are_type_only() {
    let source = r#"
interface Options { retries: number }
interface Base {}
interface Derived extends Base {}

class Worker implements Options {
  options: Options;
  constructor(private readonly store: Options) {}
  run(input: Options): Options { return input; }
}

class Parent {}
class Child extends Parent {}
"#;
    let fragment = fragment(Language::TypeScript, "web/model.ts", source);
    // 参数/返回/字段/参数属性都是编译期位置。
    assert_eq!(
        edge_scope(
            &fragment,
            "web/model.ts::Worker::run",
            Relation::References,
            "web/model.ts::Options"
        ),
        EdgeScope::TypeOnly
    );
    assert_eq!(
        edge_scope(
            &fragment,
            "web/model.ts::Worker",
            Relation::HasField,
            "web/model.ts::Options"
        ),
        EdgeScope::TypeOnly
    );
    assert_eq!(
        edge_scope(
            &fragment,
            "web/model.ts::Worker",
            Relation::Implements,
            "web/model.ts::Options"
        ),
        EdgeScope::TypeOnly
    );
    // 接口 `extends` 只在编译期;类 `extends` 是运行期原型链。
    assert_eq!(
        edge_scope(
            &fragment,
            "web/model.ts::Derived",
            Relation::Inherits,
            "web/model.ts::Base"
        ),
        EdgeScope::TypeOnly
    );
    assert_eq!(
        edge_scope(
            &fragment,
            "web/model.ts::Child",
            Relation::Inherits,
            "web/model.ts::Parent"
        ),
        EdgeScope::Production
    );
}

#[test]
fn runtime_uses_stay_production() {
    let source = r#"
class Store {}
function helper() {}
export function boot() {
  helper();
  return new Store();
}
"#;
    let fragment = fragment(Language::TypeScript, "web/boot.ts", source);
    assert_eq!(
        edge_scope(
            &fragment,
            "web/boot.ts::boot",
            Relation::Calls,
            "web/boot.ts::helper"
        ),
        EdgeScope::Production
    );
    assert_eq!(
        edge_scope(
            &fragment,
            "web/boot.ts::boot",
            Relation::References,
            "web/boot.ts::Store"
        ),
        EdgeScope::Production,
        "`new Store()` 是运行期引用"
    );
}

#[test]
fn barrel_reexports_keep_the_module_specifier_shape() {
    let source = r#"
export { helper } from "./util";
export * from "./all";
export type { Options } from "./types";
export { type Mode } from "./mode";
import Legacy = require("./legacy");
"#;
    let fragment = fragment(Language::TypeScript, "web/index.ts", source);
    assert_eq!(
        import_scope(&fragment, "file:web/util.js"),
        EdgeScope::Production,
        "具名值重导出"
    );
    assert_eq!(
        import_scope(&fragment, "file:web/all.ts"),
        EdgeScope::Production,
        "`export * from` 是值重导出"
    );
    assert_eq!(
        import_scope(&fragment, "file:web/types.ts"),
        EdgeScope::TypeOnly
    );
    assert_eq!(
        import_scope(&fragment, "file:web/mode.ts"),
        EdgeScope::TypeOnly
    );
    assert!(
        import_scopes(&fragment)
            .iter()
            .any(|(target, _)| target == "file:web/legacy.ts"),
        "`import Legacy = require(...)` 的说明符挂在 import_require_clause 上:{:?}",
        import_scopes(&fragment)
    );
}

// ---- 测试文件 -----------------------------------------------------------------

#[test]
fn test_file_edges_are_all_marked_test() {
    let source = r#"
import { helper } from "./util";
import type { Options } from "./types";

interface Local {}

export class Store {
  run(options: Options): Local { helper(); return {} as Local; }
}
"#;
    let fragment = fragment(Language::TypeScript, "web/src/store.test.ts", source);
    let scopes: Vec<EdgeScope> = fragment
        .edges
        .iter()
        .filter(|edge| edge.relation != Relation::Contains)
        .map(|edge| edge.scope)
        .collect();
    assert!(!scopes.is_empty());
    assert!(
        scopes.iter().all(|scope| *scope == EdgeScope::Test),
        "测试文件里发出的引用一律 Test(优先于 TypeOnly):{:?}",
        fragment.edges
    );
    assert!(
        fragment
            .unresolved
            .iter()
            .all(|reference| reference.scope == EdgeScope::Test),
        "测试文件的未解析引用也要标 Test:{:?}",
        fragment.unresolved
    );
    assert!(!fragment.unresolved.is_empty());
}

#[test]
fn tests_directory_and_spec_suffix_are_test_files() {
    for path in [
        "web/src/__tests__/store.ts",
        "web/src/store.spec.tsx",
        "web/store.test.mjs",
    ] {
        let fragment = fragment(
            Language::JavaScript,
            path,
            "import { helper } from \"./util\";\nhelper();\n",
        );
        let scopes = import_scopes(&fragment);
        assert!(!scopes.is_empty(), "{path} 应有相对导入边");
        assert!(
            scopes.iter().all(|(_, scope)| *scope == EdgeScope::Test),
            "{path} 是测试文件:{scopes:?}"
        );
    }
    // 生产文件不受影响。
    let production = fragment(
        Language::TypeScript,
        "web/src/testing.ts",
        "import { helper } from \"./util\";\nhelper();\n",
    );
    assert_eq!(
        import_scope(&production, "file:web/src/util.js"),
        EdgeScope::Production
    );
}

#[test]
fn jsdoc_doc_and_deprecated_metadata_attach_to_functions() {
    let source = r#"
/**
 * Finds a user by id. Extra sentence.
 * @param id user identifier
 * @deprecated use findUserV2 instead
 */
export async function findUser(id: string): Promise<User> {
  return load(id);
}

/** Builds a fresh user. */
export const buildUser = (name: string) => ({ name });

/* regular block comment is not JSDoc */
export function plain() {}

/** Legacy API. */
export function legacy() {}
"#;
    let fragment = fragment(Language::TypeScript, "web/users.ts", source);
    let find = fragment
        .nodes
        .iter()
        .find(|node| node.label == "findUser")
        .expect("findUser 节点");
    assert_eq!(find.doc.as_deref(), Some("Finds a user by id."));
    assert!(find.deprecated);
    let build = fragment
        .nodes
        .iter()
        .find(|node| node.label == "buildUser")
        .expect("buildUser 节点");
    assert_eq!(build.doc.as_deref(), Some("Builds a fresh user."));
    assert!(!build.deprecated);
    let plain = fragment
        .nodes
        .iter()
        .find(|node| node.label == "plain")
        .expect("plain 节点");
    assert_eq!(plain.doc, None);
    assert!(!plain.deprecated);
    let legacy = fragment
        .nodes
        .iter()
        .find(|node| node.label == "legacy")
        .expect("legacy 节点");
    assert_eq!(legacy.doc.as_deref(), Some("Legacy API."));
    assert!(!legacy.deprecated);
}

#[test]
fn ts_class_and_enum_signatures_are_compact_summaries() {
    let source = r#"
export abstract class BaseDto {
  id: number = 1;
  readonly name?: string;
  private #secret: Foo;
  static count: number;
  tags: Array<string>;
  plain = 42;
  handler = () => {};
  constructor(private injected: string) {}
  get value(): number { return 1; }
  run(): void {}
}

export class Empty {}

export enum Status {
  Active,
  Pending = 2,
  Failed = 'x',
}

export interface Options {
  retries: number;
}

export type Alias = { a: string };
"#;
    let fragment = fragment(Language::TypeScript, "web/models.ts", source);
    let by_label = |label: &str| {
        fragment
            .nodes
            .iter()
            .find(|node| node.label == label)
            .unwrap_or_else(|| panic!("缺少节点 {label}"))
    };
    let base = by_label("BaseDto");
    assert_eq!(base.kind, NodeKind::Struct);
    assert_eq!(
        base.signature.as_deref(),
        Some("id: number, name: string, #secret: Foo, tags: Array<string>, plain")
    );
    let empty = by_label("Empty");
    assert_eq!(empty.kind, NodeKind::Struct);
    assert_eq!(empty.signature, None);
    let status = by_label("Status");
    assert_eq!(status.kind, NodeKind::Enum);
    assert_eq!(status.signature.as_deref(), Some("Active, Pending, Failed"));
    let options = by_label("Options");
    assert_eq!(options.kind, NodeKind::Trait);
    assert!(
        options
            .signature
            .as_deref()
            .is_some_and(|sig| sig.contains("interface Options")),
        "interface 签名口径不改: {:?}",
        options.signature
    );
    let alias = by_label("Alias");
    assert_eq!(alias.kind, NodeKind::TypeAlias);
    assert!(
        alias
            .signature
            .as_deref()
            .is_some_and(|sig| sig.starts_with("type Alias")),
        "type alias 签名口径不改: {:?}",
        alias.signature
    );
}

#[test]
fn js_class_signature_keeps_untyped_field_names_only() {
    let source = r#"
class Counter {
  count = 0;
  #hidden = 1;
  static shared = 2;
  handler = () => {};
  increment() { this.count += 1; }
  get value() { return this.count; }
}
class Empty {}
"#;
    let fragment = fragment(Language::JavaScript, "web/counter.js", source);
    let by_label = |label: &str| {
        fragment
            .nodes
            .iter()
            .find(|node| node.label == label)
            .unwrap_or_else(|| panic!("缺少节点 {label}"))
    };
    let counter = by_label("Counter");
    assert_eq!(counter.kind, NodeKind::Struct);
    assert_eq!(counter.signature.as_deref(), Some("count, #hidden"));
    let empty = by_label("Empty");
    assert_eq!(empty.kind, NodeKind::Struct);
    assert_eq!(empty.signature, None);
}
