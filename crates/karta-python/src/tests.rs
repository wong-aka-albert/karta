//! Python 解析器的夹具测试:节点 ID、导入边、未解析引用。
//!
//! 每个用例都是「一段源码 → 断言节点/边集合」,不依赖文件系统。
//! 迁移自 `karta-langs`(拆分前的通用引擎),断言口径保持不变。

use karta_analysis::FnCfgTarget;
use karta_index::{Extractor, FileFragment, SourceFile};
use karta_model::{Language, NodeKind, Relation};

use crate::PythonExtractor;
use crate::cfg::lower;
use crate::paths::dotted_candidates;

/// 解析一段源码。
fn fragment(path: &str, source: &str) -> FileFragment {
    PythonExtractor::new()
        .extract(&SourceFile {
            path,
            source,
            language: Language::Python,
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

#[test]
fn python_classes_functions_and_imports() {
    let source = r#"
from . import util
from pkg.mod import Thing

class Store:
    def bump(self):
        util.helper()

def run():
    pass
"#;
    let fragment = fragment("pkg/store.py", source);
    assert_eq!(
        ids(&fragment),
        vec![
            "pkg/store.py::Store",
            "pkg/store.py::Store::bump",
            "pkg/store.py::run",
        ]
    );
    assert!(
        fragment
            .edges
            .iter()
            .any(|edge| edge.dst == "file:pkg/mod.py")
    );
}

#[test]
fn python_annotated_class_and_init_fields_are_has_field() {
    let source = r#"
class Item: pass
class User: pass
class Store: pass
class Order:
    items: list[Item]
    def __init__(self, user: User):
        self.owner: User = user
        self.store = Store()
"#;
    let fragment = fragment("pkg/model.py", source);
    for target in ["pkg/model.py::Item", "pkg/model.py::User"] {
        assert!(
            has_edge(&fragment, "pkg/model.py::Order", Relation::HasField, target),
            "缺少 {target}: edges={:?}, unresolved={:?}",
            fragment.edges,
            fragment.unresolved
        );
    }
    assert!(!has_edge(
        &fragment,
        "pkg/model.py::Order",
        Relation::HasField,
        "pkg/model.py::Store"
    ));
    assert!(
        fragment
            .unresolved
            .iter()
            .all(|reference| reference.name != "list")
    );
}

#[test]
fn python_dotted_modules() {
    assert_eq!(
        dotted_candidates("pkg/app.py", "pkg.util", 0),
        vec![
            "pkg/util.py".to_string(),
            "pkg/util/__init__.py".to_string()
        ]
    );
    assert_eq!(
        dotted_candidates("pkg/sub/app.py", "util", 1),
        vec![
            "pkg/sub/util.py".to_string(),
            "pkg/sub/util/__init__.py".to_string()
        ]
    );
    assert_eq!(
        dotted_candidates("pkg/sub/app.py", "util", 2),
        vec![
            "pkg/util.py".to_string(),
            "pkg/util/__init__.py".to_string()
        ]
    );
    assert_eq!(dotted_candidates("app.py", "os", 0).len(), 2);
}

/// 待链接引用(名字, 限定路径)。
fn unresolved(fragment: &FileFragment) -> Vec<(&str, &str)> {
    fragment
        .unresolved
        .iter()
        .map(|reference| (reference.name.as_str(), reference.qualifier.as_str()))
        .collect()
}

/// 带限定名的待链接引用(构造器调用会留下无限定的类名,不在这些断言范围内)。
fn qualified_refs(fragment: &FileFragment) -> Vec<(&str, &str)> {
    fragment
        .unresolved
        .iter()
        .filter(|reference| !reference.qualifier.is_empty())
        .map(|reference| (reference.name.as_str(), reference.qualifier.as_str()))
        .collect()
}

/// 某个源节点的调用目标。
fn call_edges(fragment: &FileFragment, src: &str) -> Vec<String> {
    fragment
        .edges
        .iter()
        .filter(|edge| edge.src == src && edge.relation == Relation::Calls)
        .map(|edge| edge.dst.clone())
        .collect()
}

/// `__init__.py` 的重导出事实:包门面到被重导出模块的文件级导入边。
#[test]
fn python_init_reexports_become_import_edges() {
    let source = r#"
from .core import Thing
from . import util
from ..shared import helper
"#;
    let fragment = fragment("pkg/__init__.py", source);
    let imports: Vec<&str> = fragment
        .edges
        .iter()
        .filter(|edge| edge.relation == Relation::Imports)
        .map(|edge| edge.dst.as_str())
        .collect();
    assert!(
        imports.contains(&"file:pkg/core.py"),
        "重导出要落到被重导出的模块: {imports:?}"
    );
    assert!(imports.contains(&"file:pkg/util.py"), "{imports:?}");
    assert!(
        imports.contains(&"file:shared.py"),
        "`from ..shared import helper` 从包的上一级算: {imports:?}"
    );
}

/// L1:`self.` 与 `cls.` 都绑到当前类作用域。
#[test]
fn python_self_and_cls_calls_resolve_in_file() {
    let source = r#"
class Store:
    @classmethod
    def build(cls):
        return cls.create()

    @classmethod
    def create(cls):
        return 1

    def bump(self):
        return self.save()

    def save(self):
        return 1
"#;
    let fragment = fragment("pkg/store.py", source);
    assert_eq!(
        call_edges(&fragment, "pkg/store.py::Store::build"),
        ["pkg/store.py::Store::create"],
        "`cls.create()` 要落到本类方法: {:?}",
        fragment.edges
    );
    assert_eq!(
        call_edges(&fragment, "pkg/store.py::Store::bump"),
        ["pkg/store.py::Store::save"],
        "`self.save()` 要落到本类方法: {:?}",
        fragment.edges
    );
    assert!(
        fragment.unresolved.is_empty(),
        "两条调用都已精确命中: {:?}",
        fragment.unresolved
    );
}

/// L1 扩展:`self.attr.method()` 用类体注解 / `self.attr = Ctor()` 推属性类型。
#[test]
fn python_self_attribute_receivers_use_class_attribute_types() {
    let source = r#"
class UserService:
    def fetch(self):
        return 1

class Repo:
    def load(self):
        return 2

class Store:
    svc: UserService

    def __init__(self):
        self.repo = Repo()

    def run(self):
        self.svc.fetch()
        self.repo.load()
"#;
    let fragment = fragment("pkg/store.py", source);
    assert_eq!(
        call_edges(&fragment, "pkg/store.py::Store::run"),
        [
            "pkg/store.py::UserService::fetch",
            "pkg/store.py::Repo::load"
        ],
        "属性类型来自类体注解与构造赋值: {:?}",
        fragment.edges
    );
}

/// L2:参数/局部变量注解推 receiver 类型;`Optional[T]` 取内层,`Union`/`A | B` 不猜。
#[test]
fn python_annotations_narrow_receivers_but_unions_are_not_guessed() {
    let source = r#"
class UserService:
    def save(self):
        return 1

class Repo:
    def save(self):
        return 2

class Other:
    def save(self):
        return 3

def run(svc: UserService, repo: Optional[Repo], other: Other | None):
    svc.save()
    repo.save()
    other.save()
"#;
    let fragment = fragment("pkg/app.py", source);
    assert_eq!(
        call_edges(&fragment, "pkg/app.py::run"),
        ["pkg/app.py::UserService::save", "pkg/app.py::Repo::save"],
        "注解可判的两个 receiver 落边,`A | None` 不猜: {:?}",
        fragment.edges
    );
    assert!(
        unresolved(&fragment).is_empty(),
        "`other` 类型多义,连引用都不留: {:?}",
        fragment.unresolved
    );
}

/// L3:局部构造赋值 `svc = UserService()`(含 `pkg.UserService()`)推 receiver 类型。
#[test]
fn python_local_constructor_assignments_narrow_receivers() {
    let source = r#"
class UserService:
    def save(self):
        return 1

def build_service():
    return UserService()

def run():
    svc = UserService()
    svc.save()

    other = pkg.UserService()
    other.save()

    made = build_service()
    made.save()
"#;
    let fragment = fragment("pkg/app.py", source);
    assert_eq!(
        call_edges(&fragment, "pkg/app.py::run"),
        [
            "pkg/app.py::UserService::save",
            "pkg/app.py::UserService::save",
            "pkg/app.py::build_service"
        ],
        "构造赋值可判;函数返回值不猜(只留 `build_service()` 这条真实调用): {:?}",
        fragment.edges
    );
    assert!(
        qualified_refs(&fragment).is_empty(),
        "`build_service()` 的返回类型语法树上看不出来,不该留带类型的 receiver 引用: {:?}",
        fragment.unresolved
    );
}

/// 同名变量被赋予两种构造类型 → 多义,不落边也不留引用。
#[test]
fn python_conflicting_constructor_types_are_not_guessed() {
    let source = r#"
class UserService:
    def save(self):
        return 1

class Repo:
    def save(self):
        return 2

def run(flag):
    target = UserService()
    if flag:
        target = Repo()
    target.save()
"#;
    let fragment = fragment("pkg/app.py", source);
    assert!(
        call_edges(&fragment, "pkg/app.py::run").is_empty(),
        "两种类型都赋过,不能挑一个: {:?}",
        fragment.edges
    );
    assert!(
        qualified_refs(&fragment).is_empty(),
        "多义 receiver 直接丢,不留引用: {:?}",
        fragment.unresolved
    );
}

/// 模块别名:`import pkg.util as u` / `import pkg.util` / `from . import util`
/// 的 receiver 都要还原成模块短名,交给链接阶段按模块名收窄。
#[test]
fn python_module_aliases_become_module_qualifiers() {
    let source = r#"
import pkg.util as u
import pkg.other
from . import helpers as h

def run():
    u.helper()
    pkg.other.helper()
    h.helper()
"#;
    let fragment = fragment("pkg/app.py", source);
    assert_eq!(
        unresolved(&fragment),
        vec![
            ("helper", "util"),
            ("helper", "other"),
            ("helper", "helpers"),
        ],
        "别名/点分模块路径都要还原成模块短名: {:?}",
        fragment.unresolved
    );
}

/// 局部变量遮蔽同名模块时不许退回模块名。
#[test]
fn python_local_shadowing_blocks_module_aliases() {
    let source = r#"
import pkg.util as u

def run(u):
    u.helper()
"#;
    let fragment = fragment("pkg/app.py", source);
    assert!(
        fragment.unresolved.is_empty(),
        "参数 `u` 遮蔽了模块别名,类型未知: {:?}",
        fragment.unresolved
    );
}

/// `x = None` 只是占位,不该抹掉随后构造出来的接收者类型。
#[test]
fn python_none_placeholders_do_not_erase_receiver_types() {
    let source = r#"
class UserService:
    def save(self):
        return 1

class Repo:
    def load(self):
        return 2

def build():
    return None

class Store:
    def __init__(self):
        self.repo = Repo()
        self.repo = None

    def run(self):
        self.repo.load()

def run():
    svc = None
    svc = UserService()
    svc.save()

    other = build()
    other = UserService()
    other.save()
"#;
    let fragment = fragment("pkg/app.py", source);
    assert_eq!(
        call_edges(&fragment, "pkg/app.py::run"),
        [
            "pkg/app.py::UserService::save",
            "pkg/app.py::build",
            "pkg/app.py::UserService::save"
        ],
        "`= None` / `= build()` 之后的构造赋值要能覆盖: {:?}",
        fragment.edges
    );
    assert_eq!(
        call_edges(&fragment, "pkg/app.py::Store::run"),
        ["pkg/app.py::Repo::load"],
        "属性上的 `= None` 不该抹掉 `= Repo()`: {:?}",
        fragment.edges
    );
}

/// L1 继承:本类没有的方法按**直接基类**收窄;本类有时优先本类。
#[test]
fn python_self_calls_resolve_through_direct_bases() {
    let source = r#"
class Base:
    def save(self):
        return 1

class Other:
    def save(self):
        return 2

class Store(Base):
    def bump(self):
        return self.save()

class Override(Base):
    def save(self):
        return 3

    def bump(self):
        return self.save()
"#;
    let fragment = fragment("pkg/store.py", source);
    assert_eq!(
        call_edges(&fragment, "pkg/store.py::Store::bump"),
        ["pkg/store.py::Base::save"],
        "本类没有 `save` 时按直接基类收窄,不能连到同文件里的另一个类: {:?}",
        fragment.edges
    );
    assert_eq!(
        call_edges(&fragment, "pkg/store.py::Override::bump"),
        ["pkg/store.py::Override::save"],
        "本类自己的方法优先于基类"
    );
}

/// `self.m()` 只在当前类与直接基类里找:不许退化成「同文件唯一同名」。
#[test]
fn python_self_calls_do_not_fall_back_to_free_functions() {
    let source = r#"
def save():
    return 0

class Store:
    def bump(self):
        return self.save()
"#;
    let fragment = fragment("pkg/store.py", source);
    assert!(
        call_edges(&fragment, "pkg/store.py::Store::bump").is_empty(),
        "`self.save()` 不能连到模块级自由函数 `save`: {:?}",
        fragment.edges
    );
    assert_eq!(
        unresolved(&fragment),
        vec![("save", "")],
        "本类与基类都没有该方法:留裸名字,交给链接阶段"
    );
}

/// 属性类型也从 `__init__` 以外的方法体里取:`self.cache = Cache()`。
#[test]
fn python_attribute_types_come_from_any_method_body() {
    let source = r#"
class Cache:
    def warm(self):
        return 1

class Store:
    def load(self):
        self.cache = Cache()

    def run(self):
        self.cache.warm()
"#;
    let fragment = fragment("pkg/store.py", source);
    assert_eq!(
        call_edges(&fragment, "pkg/store.py::Store::run"),
        ["pkg/store.py::Cache::warm"],
        "方法体里构造赋值的属性类型同样可判: {:?}",
        fragment.edges
    );
}

/// 字符串前向引用注解(`x: "UserService"`)与 `Annotated[...]` 也要能取出类型。
#[test]
fn python_string_and_annotated_annotations_narrow_receivers() {
    let source = r#"
class UserService:
    def save(self):
        return 1

def run(svc: "UserService", other: Annotated[UserService, "meta"]):
    svc.save()
    other.save()
"#;
    let fragment = fragment("pkg/app.py", source);
    assert_eq!(
        call_edges(&fragment, "pkg/app.py::run"),
        [
            "pkg/app.py::UserService::save",
            "pkg/app.py::UserService::save"
        ],
        "字符串前向引用与 `Annotated[T, ...]` 都能取出 T: {:?}",
        fragment.edges
    );
}

/// 端到端协作:先用门面抽取符号区间,再按区间降到 CFG。
///
/// 放在 crate 级测试模块,避免底层 `cfg` 的内联单测反向依赖门面 `PythonExtractor`。
#[test]
fn extracted_functions_are_lowerable_by_their_symbol_ranges() {
    let source = r#"
def audit(fn):
    def wrapped(*args):
        return fn(*args)
    return wrapped

class Repo:
    def find(self, id):
        return self.db.get(id)

    @audit
    def save(self, id):
        return self.find(id)

@audit
def create(repo: Repo, id):
    if id is None:
        raise ValueError("missing")
    return repo.find(id)

async def middleware(request, call_next):
    return await call_next(request)

def outer(items):
    def inner(item):
        return item
    return inner(items[0])
"#;
    let file = SourceFile {
        path: "service.py",
        source,
        language: Language::Python,
    };
    let fragment = PythonExtractor::new().extract(&file).expect("抽取失败");
    let targets: Vec<FnCfgTarget> = fragment
        .nodes
        .iter()
        .filter(|node| matches!(node.kind, NodeKind::Function | NodeKind::Method))
        .map(|node| {
            FnCfgTarget::new(
                node.id.clone(),
                node.label.clone(),
                node.line,
                node.end_line,
            )
        })
        .collect();
    // 嵌套 `def`(wrapped/inner)没有独立符号节点,提取器只给 6 个可降级目标。
    assert_eq!(targets.len(), 6, "夹具函数数变了:{targets:?}");
    let cfgs = lower(&file, &targets).expect("降级失败");
    for (cfg, target) in cfgs.iter().zip(&targets) {
        assert_eq!(cfg.fn_id, target.fn_id);
        assert!(
            cfg.nodes
                .iter()
                .all(|node| node.opaque_reason.as_deref() != Some("target_not_found")),
            "{} 没能按符号行区间选回自己:{:?}",
            target.fn_id,
            cfg.nodes
                .iter()
                .map(|node| node.label.as_str())
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn python_docstring_and_deprecation_metadata_attach_to_functions() {
    let source = r#"
def read_user(user_id):
    """Reads a user. Extra sentence.

    More details.
    """
    return user_id

@deprecated("use read_user_v2")
def old_read():
    pass

@warnings.deprecated
def old_warn():
    """Old warn.

    Deprecated: use read_user_v2.
    """
    pass

def docstring_deprecated():
    """Old API.

    Deprecated: use new_api instead.
    """
    pass

def plain():
    pass
"#;
    let fragment = fragment("pkg/users.py", source);
    let by_label = |label: &str| {
        fragment
            .nodes
            .iter()
            .find(|node| node.label == label)
            .unwrap_or_else(|| panic!("缺少节点 {label}"))
    };
    let read = by_label("read_user");
    assert_eq!(read.doc.as_deref(), Some("Reads a user."));
    assert!(!read.deprecated);
    let old_read = by_label("old_read");
    assert_eq!(old_read.doc, None);
    assert!(old_read.deprecated);
    let old_warn = by_label("old_warn");
    assert_eq!(old_warn.doc.as_deref(), Some("Old warn."));
    assert!(old_warn.deprecated);
    let docstring_deprecated = by_label("docstring_deprecated");
    assert_eq!(docstring_deprecated.doc.as_deref(), Some("Old API."));
    assert!(docstring_deprecated.deprecated);
    let plain = by_label("plain");
    assert_eq!(plain.doc, None);
    assert!(!plain.deprecated);
}

#[test]
fn class_signature_summarizes_class_level_fields_only() {
    let source = r#"
class User(Base):
    """A user DTO."""
    id: int
    name: str = "x"
    tags = []
    _hidden: bool = False
    class_var: ClassVar[int]

    def greet(self) -> str:
        return self.name

    class Inner:
        x: int

class Empty:
    """Only docs."""
    pass
"#;
    let fragment = fragment("pkg/models.py", source);
    let by_label = |label: &str| {
        fragment
            .nodes
            .iter()
            .find(|node| node.label == label)
            .unwrap_or_else(|| panic!("缺少节点 {label}"))
    };
    let user = by_label("User");
    assert_eq!(user.kind, NodeKind::Struct);
    assert_eq!(
        user.signature.as_deref(),
        Some("id: int, name: str, tags, _hidden: bool, class_var: ClassVar[int]")
    );
    let greet = by_label("greet");
    assert_eq!(greet.kind, NodeKind::Method);
    assert!(
        greet
            .signature
            .as_deref()
            .is_some_and(|sig| sig.starts_with("def greet(self) -> str")),
        "方法签名口径不改: {:?}",
        greet.signature
    );
    let empty = by_label("Empty");
    assert_eq!(empty.kind, NodeKind::Struct);
    assert_eq!(empty.signature, None);
}
