//! Java 解析器的夹具测试:节点 ID、导入边、确定的关系与未解析引用。
//!
//! 每个用例都是"一段源码 → 断言节点/边集合",不依赖文件系统。

use karta_index::{Extractor, FileFragment, SourceFile};
use karta_model::{EdgeScope, Language, NodeKind, Relation};

use crate::JavaExtractor;
use crate::paths::java_import_candidates_for;
use crate::walk::is_test_file;

/// 解析一段源码。
fn fragment(path: &str, source: &str) -> FileFragment {
    JavaExtractor::new()
        .extract(&SourceFile {
            path,
            source,
            language: Language::Java,
        })
        .expect("解析失败")
}

fn ids(fragment: &FileFragment) -> Vec<String> {
    let mut ids: Vec<String> = fragment.nodes.iter().map(|node| node.id.clone()).collect();
    ids.sort();
    ids
}

fn node_kind(fragment: &FileFragment, id: &str, kind: NodeKind) -> bool {
    fragment
        .nodes
        .iter()
        .any(|node| node.id == id && node.kind == kind)
}

fn has_edge(fragment: &FileFragment, src: &str, relation: Relation, dst: &str) -> bool {
    fragment
        .edges
        .iter()
        .any(|edge| edge.src == src && edge.relation == relation && edge.dst == dst)
}

fn has_unresolved(fragment: &FileFragment, name: &str, qualifier: &str) -> bool {
    fragment
        .unresolved
        .iter()
        .any(|reference| reference.name == name && reference.qualifier == qualifier)
}

#[test]
fn java_package_and_items() {
    let source = r#"
package com.example.app;

import com.example.util.Helper;

public class Service {
    public Service() {}

    public int bump(int value) {
        Helper.run();
        return value + 1;
    }
}

interface Task { void go(); }
enum Mode { FAST, SLOW }
record Pair(int left, int right) {}
"#;
    let fragment = fragment("src/main/java/com/example/app/Service.java", source);
    assert_eq!(
        ids(&fragment),
        vec![
            "src/main/java/com/example/app/Service.java::Mode",
            "src/main/java/com/example/app/Service.java::Pair",
            "src/main/java/com/example/app/Service.java::Service",
            "src/main/java/com/example/app/Service.java::Service::Service",
            "src/main/java/com/example/app/Service.java::Service::bump",
            "src/main/java/com/example/app/Service.java::Task",
            "src/main/java/com/example/app/Service.java::Task::go",
        ]
    );
    assert!(
        fragment
            .edges
            .iter()
            .any(|edge| edge.dst == "file:src/main/java/com/example/util/Helper.java"),
        "import 要落到 Helper.java: {:?}",
        fragment.edges
    );
    // 同包隐式导入(目录级)
    assert!(
        fragment
            .edges
            .iter()
            .any(|edge| edge.dst == "file:src/main/java/com/example/app/"),
        "package 要落成同包目录导入: {:?}",
        fragment.edges
    );
    // `Helper.run()` 是类型限定调用,同文件找不到 → 留给链接阶段
    assert!(
        has_unresolved(&fragment, "run", "Helper"),
        "应留下 Helper.run 的未解析引用: {:?}",
        fragment.unresolved
    );
}

#[test]
fn java_class_and_record_fields_are_has_field() {
    let source = r#"
class Item {}
class User {}
class Order { List<Item> items; User owner; }
record Pair(User user, Item item) {}
"#;
    let fragment = fragment("src/Model.java", source);
    for (src, dst) in [
        ("src/Model.java::Order", "src/Model.java::Item"),
        ("src/Model.java::Order", "src/Model.java::User"),
        ("src/Model.java::Pair", "src/Model.java::Item"),
        ("src/Model.java::Pair", "src/Model.java::User"),
    ] {
        assert!(
            has_edge(&fragment, src, Relation::HasField, dst),
            "{src} -> {dst}"
        );
    }
    assert!(
        fragment
            .unresolved
            .iter()
            .all(|reference| reference.name != "List")
    );
}

/// flat 布局(引用方不在 `src/{main,test}/java` 之下)仍按四种源码根逐个试。
#[test]
fn java_imports_try_source_roots() {
    let (files, dirs) =
        java_import_candidates_for("com/example/app/Service.java", "com.example.Store");
    assert_eq!(
        files,
        vec![
            "com/example/Store.java".to_string(),
            "src/main/java/com/example/Store.java".to_string(),
            "src/test/java/com/example/Store.java".to_string(),
            "src/com/example/Store.java".to_string(),
        ]
    );
    assert!(dirs.is_empty());
}

#[test]
fn java_wildcards_become_directories() {
    let (files, dirs) = java_import_candidates_for("com/example/app/Service.java", "com.example.*");
    assert_eq!(
        dirs,
        vec![
            "com/example/".to_string(),
            "src/main/java/com/example/".to_string(),
            "src/test/java/com/example/".to_string(),
            "src/com/example/".to_string(),
        ]
    );
    assert!(files.is_empty());
}

/// 首字母大写的 receiver 才当类型限定;小写 receiver 类型未知就丢。
#[test]
fn java_type_qualified_calls_and_unknown_receivers() {
    let source = r#"
class Service {
    void bump() {}
}

class Caller {
    void bump() {}

    void run(Service service) {
        Helper.run();
        store.save();
        bump();
        this.bump();
        service.bump();
    }
}
"#;
    let fragment = fragment("src/Calls.java", source);
    let caller = "src/Calls.java::Caller::run";
    // 无 receiver / `this.`:在本文件作用域链里解析。
    assert!(has_edge(
        &fragment,
        caller,
        Relation::Calls,
        "src/Calls.java::Caller::bump"
    ));
    // 参数类型已知(`Service service`)→ 按类型收窄到 `Service::bump`。
    assert!(has_edge(
        &fragment,
        caller,
        Relation::Calls,
        "src/Calls.java::Service::bump"
    ));
    // `Helper.run()`:类型限定,同文件没有 `Helper` → 交给链接阶段。
    assert!(
        has_unresolved(&fragment, "run", "Helper"),
        "{:?}",
        fragment.unresolved
    );
    // `store.save()`:receiver 是小写标识符,类型未知,名字对上也不能算调用。
    assert!(
        fragment
            .unresolved
            .iter()
            .all(|reference| reference.name != "save"),
        "小写 receiver 不该留下引用: {:?}",
        fragment.unresolved
    );
}

/// `extends` → `inherits`,`implements` → `implements`;`@interface` 是类型条目。
#[test]
fn java_extends_implements_and_annotation_types() {
    let source = r#"
class Base {}
interface Reader {}
interface Writer extends Reader {}

@interface Marker { String value(); }

class Impl extends Base implements Reader, Writer {
    private Base base;
}
"#;
    let fragment = fragment("src/Heritage.java", source);
    let impl_id = "src/Heritage.java::Impl";
    assert!(has_edge(
        &fragment,
        impl_id,
        Relation::Inherits,
        "src/Heritage.java::Base"
    ));
    assert!(has_edge(
        &fragment,
        impl_id,
        Relation::Implements,
        "src/Heritage.java::Reader"
    ));
    assert!(has_edge(
        &fragment,
        impl_id,
        Relation::Implements,
        "src/Heritage.java::Writer"
    ));
    assert!(has_edge(
        &fragment,
        impl_id,
        Relation::HasField,
        "src/Heritage.java::Base"
    ));
    assert!(node_kind(
        &fragment,
        "src/Heritage.java::Marker",
        NodeKind::Trait
    ));
    // 与拆分前口径一致:`interface ... extends ...` 走 `extends_interfaces`,
    // 不落 `inherits` 边(只有 class 的 `extends`/`implements` 子句参与)。
    assert!(!has_edge(
        &fragment,
        "src/Heritage.java::Writer",
        Relation::Inherits,
        "src/Heritage.java::Reader"
    ));
}

/// record component 是字段,紧凑构造是方法,`new Pair(...)` 是指向类型的引用。
#[test]
fn java_record_compact_constructor_and_factory() {
    let source = r#"
class Item {}

record Pair(Item left, Item right) {
    static Pair of(Item left, Item right) {
        return new Pair(left, right);
    }

    Pair {
        if (left == null) {
            throw new IllegalStateException("left");
        }
    }
}
"#;
    let fragment = fragment("src/Pair.java", source);
    assert_eq!(
        ids(&fragment),
        vec![
            "src/Pair.java::Item",
            "src/Pair.java::Pair",
            "src/Pair.java::Pair::Pair",
            "src/Pair.java::Pair::of",
        ]
    );
    assert!(node_kind(
        &fragment,
        "src/Pair.java::Pair::Pair",
        NodeKind::Method
    ));
    assert!(has_edge(
        &fragment,
        "src/Pair.java::Pair",
        Relation::HasField,
        "src/Pair.java::Item"
    ));
    assert!(has_edge(
        &fragment,
        "src/Pair.java::Pair::of",
        Relation::References,
        "src/Pair.java::Pair"
    ));
}

/// 导入边的目标集合(去重排序)。
fn imports(fragment: &FileFragment) -> Vec<String> {
    let mut targets: Vec<String> = fragment
        .edges
        .iter()
        .filter(|edge| edge.relation == Relation::Imports)
        .map(|edge| edge.dst.clone())
        .collect();
    targets.sort();
    targets.dedup();
    targets
}

/// `import static a.b.C.m;` 的目标是 **C.java**,不是成员名路径。
#[test]
fn java_static_import_points_at_the_declaring_class() {
    let source = r#"
package com.example.app;

import static com.example.util.Helper.run;

class Service {
    void handle() {
        run();
    }
}
"#;
    let fragment = fragment("src/main/java/com/example/app/Service.java", source);
    let imports = imports(&fragment);
    assert!(
        imports.contains(&"file:src/main/java/com/example/util/Helper.java".into()),
        "static 导入要落到声明类的文件: {imports:?}"
    );
    assert!(
        imports
            .iter()
            .all(|target| !target.contains("/Helper/run") && !target.contains("/Helper/")),
        "成员名不该被当成包/目录: {imports:?}"
    );
    // 裸 `run()`:本文件没有 `run`,靠静态导入事实把限定名补成 `Helper`。
    assert!(
        has_unresolved(&fragment, "run", "Helper"),
        "应留下 Helper.run 的未解析引用: {:?}",
        fragment.unresolved
    );
}

/// `import static a.b.C.*;`:目标仍是类文件,任何裸调用都带上 `C`。
#[test]
fn java_static_wildcard_targets_the_class_and_qualifies_bare_calls() {
    let source = r#"
package com.example.app;

import static com.example.util.Helper.*;

class Service {
    void handle() {
        run();
        stop();
    }
}
"#;
    let fragment = fragment("src/main/java/com/example/app/Service.java", source);
    let imports = imports(&fragment);
    assert!(
        imports.contains(&"file:src/main/java/com/example/util/Helper.java".into()),
        "{imports:?}"
    );
    assert!(
        imports.iter().all(|target| !target.ends_with("/Helper/")),
        "通配静态导入不是包目录: {imports:?}"
    );
    assert!(
        has_unresolved(&fragment, "run", "Helper"),
        "{:?}",
        fragment.unresolved
    );
    assert!(
        has_unresolved(&fragment, "stop", "Helper"),
        "{:?}",
        fragment.unresolved
    );
}

/// 静态导入不能盖过本文件/本类型里的方法解析。
#[test]
fn java_static_import_keeps_local_resolution_first() {
    let source = r#"
package com.example.app;

import static com.example.util.Helper.run;

class Service {
    void run() {}

    void handle() {
        run();
    }
}
"#;
    let fragment = fragment("src/main/java/com/example/app/Service.java", source);
    assert!(has_edge(
        &fragment,
        "src/main/java/com/example/app/Service.java::Service::handle",
        Relation::Calls,
        "src/main/java/com/example/app/Service.java::Service::run"
    ));
    assert!(
        fragment
            .unresolved
            .iter()
            .all(|reference| reference.name != "run"),
        "本类型已有 `run`,不该再留引用: {:?}",
        fragment.unresolved
    );
}

/// 两处静态通配导入 → 名字归属多义,不许猜。
#[test]
fn java_ambiguous_static_wildcards_are_not_guessed() {
    let source = r#"
package com.example.app;

import static com.example.util.Helper.*;
import static com.example.other.Tools.*;

class Service {
    void handle() {
        run();
    }
}
"#;
    let fragment = fragment("src/main/java/com/example/app/Service.java", source);
    assert!(
        has_unresolved(&fragment, "run", ""),
        "多义时限定名保持空,交给链接阶段判丢: {:?}",
        fragment.unresolved
    );
}

/// 显式成员导入的声明类型优先于通配导入。
#[test]
fn java_explicit_static_member_wins_over_wildcard() {
    let source = r#"
package com.example.app;

import static com.example.util.Helper.*;
import static com.example.other.Tools.run;

class Service {
    void handle() {
        run();
        stop();
    }
}
"#;
    let fragment = fragment("src/main/java/com/example/app/Service.java", source);
    assert!(
        has_unresolved(&fragment, "run", "Tools"),
        "显式成员导入的类型优先: {:?}",
        fragment.unresolved
    );
    assert!(
        has_unresolved(&fragment, "stop", "Helper"),
        "通配导入仍覆盖其它名字: {:?}",
        fragment.unresolved
    );
}

/// `src/test/**` 整文件的边与引用都是测试作用域。
#[test]
fn java_test_source_root_marks_edges_as_test_scope() {
    let source = r#"
package com.example.app;

import com.example.util.Helper;

class ServiceTest {
    void handle() {
        Helper.run();
    }
}
"#;
    let fragment = fragment("src/test/java/com/example/app/ServiceTest.java", source);
    assert!(!fragment.edges.is_empty());
    assert!(
        fragment
            .edges
            .iter()
            .all(|edge| edge.scope == EdgeScope::Test),
        "测试源码的边要标 Test: {:?}",
        fragment.edges
    );
    assert!(
        fragment
            .unresolved
            .iter()
            .all(|reference| reference.scope == EdgeScope::Test),
        "{:?}",
        fragment.unresolved
    );

    // 包名叫 `test` 的生产代码不是测试。
    let production = self::fragment("src/main/java/com/example/test/Service.java", source);
    assert!(
        production
            .edges
            .iter()
            .all(|edge| edge.scope == EdgeScope::Production),
        "{:?}",
        production.edges
    );
    assert!(is_test_file("src/test/java/a/B.java"));
    assert!(is_test_file("svc/src/test/java/a/B.java"));
    assert!(!is_test_file("src/main/java/com/example/test/B.java"));
}

/// 同源根:多模块仓的 import 候选要带上模块前缀,测试代码优先找主源码根。
#[test]
fn java_import_candidates_follow_the_caller_source_root() {
    let source =
        "package com.example.app;\n\nimport com.example.util.Helper;\n\nclass ServiceTest {}\n";
    let fragment = self::fragment(
        "services/foo/src/test/java/com/example/app/ServiceTest.java",
        source,
    );
    let imports = imports(&fragment);
    assert!(
        imports.contains(&"file:services/foo/src/main/java/com/example/util/Helper.java".into()),
        "测试源码要优先落到同模块的主源码根: {imports:?}"
    );
    assert!(
        imports.contains(&"file:services/foo/src/test/java/com/example/util/Helper.java".into()),
        "同模块的测试源码根同样是候选: {imports:?}"
    );
    assert!(
        imports
            .iter()
            .all(|target| !target.starts_with("file:src/")),
        "不该给出仓库根源码根(跨模块误连): {imports:?}"
    );
}

/// 同包目录 = 引用方自己的目录:非常规布局下也只有它是对的。
#[test]
fn java_package_declaration_uses_the_caller_directory() {
    let source = "package com.example.app;\n\nclass Service {}\n";
    let fragment = fragment("modules/foo/src/com/example/app/Service.java", source);
    let imports = imports(&fragment);
    assert!(
        imports.contains(&"file:modules/foo/src/com/example/app/".into()),
        "同包目录要落到引用方自己的目录: {imports:?}"
    );
}

/// 通配包导入的目录候选跟着引用方源码根走。
#[test]
fn java_wildcard_package_import_follows_the_caller_root() {
    let source = "package com.example.app;\n\nimport com.example.util.*;\n\nclass Service {}\n";
    let fragment = fragment("svc/src/main/java/com/example/app/Service.java", source);
    let imports = imports(&fragment);
    assert!(
        imports.contains(&"file:svc/src/main/java/com/example/util/".into()),
        "通配包导入要落到同源根的包目录: {imports:?}"
    );
}

/// `static` 必须自成关键字:`import staticfoo.Bar;` 是普通导入,不能当静态导入截断。
#[test]
fn java_static_keyword_is_not_confused_with_package_names() {
    let source = "package app;\n\nimport staticfoo.Bar;\n\nclass Service {}\n";
    let fragment = fragment("src/main/java/app/Service.java", source);
    let imports = imports(&fragment);
    assert!(
        imports
            .iter()
            .any(|target| target.ends_with("/staticfoo/Bar.java")),
        "包名 `staticfoo` 不能被截断: {imports:?}"
    );
    assert!(
        fragment
            .unresolved
            .iter()
            .all(|reference| reference.qualifier != "Bar"),
        "普通导入不该产生静态成员事实: {:?}",
        fragment.unresolved
    );
}

#[test]
fn java_javadoc_and_deprecated_annotation_attach_to_methods() {
    let source = r#"
package app;

public class UserController {
    /**
     * Reads a user. Extra sentence.
     *
     * @param id user identifier
     */
    @Deprecated
    public User read(long id) { return null; }

    /** Creates a user. */
    public User create(String name) { return null; }

    // Plain comment summary. Details are dropped.
    public void plain() {}

    @java.lang.Deprecated
    public void qualified(long id) {}
}
"#;
    let fragment = fragment("src/main/java/app/UserController.java", source);
    let by_label = |label: &str| {
        fragment
            .nodes
            .iter()
            .find(|node| node.label == label)
            .unwrap_or_else(|| panic!("缺少节点 {label}"))
    };
    let read = by_label("read");
    assert_eq!(read.doc.as_deref(), Some("Reads a user."));
    assert!(read.deprecated);
    let create = by_label("create");
    assert_eq!(create.doc.as_deref(), Some("Creates a user."));
    assert!(!create.deprecated);
    let plain = by_label("plain");
    assert_eq!(plain.doc.as_deref(), Some("Plain comment summary."));
    assert!(!plain.deprecated);
    let qualified = by_label("qualified");
    assert!(qualified.deprecated);
    assert_eq!(qualified.doc, None);
}

#[test]
fn type_signatures_summarize_instance_fields_records_and_enum_constants() {
    let source = r#"
package app;

public class Service {
    private static final Logger LOG = LoggerFactory.getLogger(Service.class);
    private long id;
    protected String name, alias;
    public int[] scores;
    public String labels[];
    static int counter;
    public Service() {}
    public int bump(int value) { return value + 1; }
}

record Pair(int left, String right) {}
record Log(String fmt, Object... args) {}
record Empty() {}

enum Status {
    ACTIVE,
    INACTIVE(1),
    PENDING { void go() {} };
    private final int code;
    Status() { this.code = 0; }
}

interface Task { void go(); }
"#;
    let fragment = fragment("src/main/java/app/Service.java", source);
    let by_label = |label: &str| {
        fragment
            .nodes
            .iter()
            .find(|node| node.label == label)
            .unwrap_or_else(|| panic!("缺少节点 {label}"))
    };
    let service = by_label("Service");
    assert_eq!(service.kind, NodeKind::Struct);
    assert_eq!(
        service.signature.as_deref(),
        Some("id: long, name: String, alias: String, scores: int[], labels: String[]")
    );
    let pair = by_label("Pair");
    assert_eq!(pair.kind, NodeKind::Struct);
    assert_eq!(pair.signature.as_deref(), Some("left: int, right: String"));
    assert_eq!(
        by_label("Log").signature.as_deref(),
        Some("fmt: String, args: Object...")
    );
    assert_eq!(by_label("Empty").signature, None);
    let status = by_label("Status");
    assert_eq!(status.kind, NodeKind::Enum);
    assert_eq!(
        status.signature.as_deref(),
        Some("ACTIVE, INACTIVE, PENDING")
    );
    let task = by_label("Task");
    assert_eq!(task.kind, NodeKind::Trait);
    assert!(
        task.signature
            .as_deref()
            .is_some_and(|sig| sig.contains("interface Task")),
        "interface 签名口径不改: {:?}",
        task.signature
    );
}
