//! 路径与命名的 Java 约定:点分导入 → 源码根候选文件 / 包目录。
//!
//! 本文件包含三件事:
//! - [`java_import_candidates_for`] —按**同源根**推导模块前缀的导入候选:多模块
//!   Maven/Gradle 仓(`services/foo/src/main/java/...`)里的 `import a.b.C` 也能落到
//!   `services/foo/src/main/java/a/b/C.java`,而不是只认仓库根;
//! - [`static_import_candidates_for`] / [`static_member`] —`import static` 的声明类与
//!   「成员名 → 类型短名」事实;
//! - [`caller_directory`] —同包目录的精确来源(引用方自己的目录)。
//!
//! 纪律:
//! - 纯字符串运算,解析器零 I/O——"候选是否存在"由 `karta_analysis::index` 合并边时丢弃;
//! - 候选按常见 Maven/Gradle 源码根给出(`""`、`src/main/java`、`src/test/java`、`src`),
//!   多给的候选若不存在自然消失;
//! - 通配符与同包导入给的是**目录**(尾斜杠 `file:a/b/`),由索引归一化成 `dir:` 节点;
//! - `import static a.b.C.member` / `import static a.b.C.*` 的目标是**类文件** `a/b/C.java`,
//!   不是成员名/目录 —— `static` 导入的是类型成员,不是包。

/// 常规 Maven/Gradle 源码根(`""` 是仓库根/flat 布局)。
const ROOTS: [&str; 4] = ["", "src/main/java", "src/test/java", "src"];

/// 源码根(长在前:先认 `src/main/java`,再退 `src`)。
const SRC_ROOTS: [&str; 3] = ["src/main/java", "src/test/java", "src"];

/// 带引用方路径的候选:同源根优先,并带上多模块仓的模块前缀。
///
/// `src/main/java/com/example/app/Service.java` 里的 `import com.example.util.Helper`
/// 会先试 `src/main/java/com/example/util/Helper.java`;若引用方在
/// `services/foo/src/test/java/...`,则带上 `services/foo/` 前缀,并优先试
/// `src/main/java`(测试代码依赖主源码)——这就是「同源根目录消歧」。
///
/// 具体类型导入 → 文件候选;通配导入(`a.b.*`)与包声明 → 目录候选;空说明符 → 空候选。
pub(crate) fn java_import_candidates_for(
    caller: &str,
    specifier: &str,
) -> (Vec<String>, Vec<String>) {
    let roots: Vec<String> = caller_roots(caller)
        .into_iter()
        .map(|root| format!("{}{root}", module_prefix(caller)))
        .collect();
    candidates_at(&roots, specifier)
}

/// 引用方自己所在包的目录(`dir_of(caller)`):`package` 声明之外的另一条精确事实。
///
/// 常规布局里它与「包名 + 源码根」重合;非常规布局(比如源码根不在仓库根上)时
/// 只有这一条是对的,所以排在候选第一位。
pub(crate) fn caller_directory(caller: &str) -> Option<String> {
    let dir = caller.rsplit_once('/').map(|(dir, _)| dir)?;
    (!dir.is_empty()).then(|| format!("{dir}/"))
}

/// 拆出「模块前缀 + 命中的源码根」。
///
/// `services/foo/src/main/java/com/example/app/Service.java`
/// → (`services/foo/`, `src/main/java`);flat 布局 → (`""`, `None`)。
/// 源码根可以出现在路径中段(多模块仓),也可以出现在开头(单模块仓)。
fn split_caller(caller: &str) -> (String, Option<&'static str>) {
    for root in SRC_ROOTS {
        if caller.starts_with(root) && caller[root.len()..].starts_with('/') {
            return (String::new(), Some(root));
        }
        // 中段命中:`/<root>/`,模块前缀必须带尾斜杠。
        if let Some(index) = caller.find(&format!("/{root}/")) {
            return (caller[..=index].to_string(), Some(root));
        }
    }
    (String::new(), None)
}

/// 引用方路径里的模块前缀(`services/foo/src/main/java/...` → `services/foo/`)。
fn module_prefix(caller: &str) -> String {
    split_caller(caller).0
}

/// 引用方要试的源码根(同源根优先,带模块前缀由调用方补)。
///
/// - `src/test/java`:先主源码根(测试依赖主代码),再测试根,最后 `src`;
/// - `src/main/java`:主根 + `src`;
/// - `src`:`src` + 仓库根;
/// - flat 布局:仓库根 + 三种常规根(四种源码根全试)。
fn caller_roots(caller: &str) -> Vec<&'static str> {
    match split_caller(caller).1 {
        Some("src/test/java") => vec!["src/main/java", "src/test/java", "src"],
        Some("src/main/java") => vec!["src/main/java", "src"],
        Some(_) => vec!["src", ""],
        None => ROOTS.to_vec(),
    }
}

/// 按给定源码根展开候选。
fn candidates_at(roots: &[String], specifier: &str) -> (Vec<String>, Vec<String>) {
    let segments: Vec<&str> = specifier
        .split('.')
        .map(str::trim)
        .filter(|segment| !segment.is_empty() && *segment != "*")
        .collect();
    if segments.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let wildcard = specifier.trim_end().ends_with('*');
    let relative = segments.join("/");
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for root in roots {
        let prefix = if root.is_empty() {
            String::new()
        } else {
            format!("{root}/")
        };
        let candidate = format!("{prefix}{relative}");
        if wildcard {
            push_unique(&mut dirs, format!("{candidate}/"));
        } else {
            push_unique(&mut files, format!("{candidate}.java"));
        }
    }
    (files, dirs)
}

/// 静态导入(`import static a.b.C.member` / `import static a.b.C.*`)的目标类文件候选。
///
/// `static` 导入的是**类型成员**:最后一个点段是成员名(或 `*`),它前面才是类型路径。
/// 类型路径本身可能是嵌套类(`a.b.Outer.Inner`),所以从长到短给到**第一个大写段**为止的
/// 每个前缀一个 `".java"` 候选(`a/b/Outer/Inner.java`、`a/b/Outer.java`),由索引按真实
/// 文件筛。包段按 Java 约定是小写,不能当成类文件(`com/example/util.java` 是噪声)。
pub(crate) fn static_import_candidates_for(caller: &str, specifier: &str) -> Vec<String> {
    let (_, type_path) = split_static_specifier(specifier);
    let segments: Vec<&str> = type_path
        .split('.')
        .map(str::trim)
        .filter(|segment| !segment.is_empty() && *segment != "*")
        .collect();
    // 第一个大写段才是类型起点(之前都是包);没有大写段就不是合法的静态导入。
    let Some(first_type) = segments
        .iter()
        .position(|segment| segment.chars().next().is_some_and(char::is_uppercase))
    else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for end in (first_type + 1..=segments.len()).rev() {
        let relative = segments[..end].join("/");
        for root in caller_roots(caller) {
            let prefix = if root.is_empty() {
                String::new()
            } else {
                format!("{root}/")
            };
            push_unique(&mut files, format!("{prefix}{relative}.java"));
        }
    }
    files
}

/// `import static a.b.C.member` → (`a.b.C.member`, `a.b.C`);`import static a.b.C.*` → 同左。
///
/// 说明符已经是去掉 `import` / `static` / 分号之后的文本。
pub(crate) fn split_static_specifier(specifier: &str) -> (String, String) {
    let specifier = specifier.trim().trim_end_matches(';').trim();
    match specifier.rsplit_once('.') {
        Some((type_path, member)) if !type_path.is_empty() && !member.is_empty() => {
            (specifier.to_string(), type_path.to_string())
        }
        // 没有点段:不是合法的 Java 导入,交给上层按空候选处理。
        _ => (specifier.to_string(), String::new()),
    }
}

/// 静态导入引入的名字事实:显式成员名或 `*` 通配,以及声明它的类型短名。
///
/// 单个文件就能确定:显式导入的成员名在调用处不带限定,链接阶段只能靠
/// 「成员名 → 类型短名」这条事实把 `run()` 收窄到 `Helper::run`。
#[derive(Debug, Clone, Copy)]
pub(crate) struct StaticMember<'a> {
    /// 成员名;`*` 表示通配。
    pub member: &'a str,
    /// 声明类型短名(`a.b.C` → `C`,`a.b.C.Inner` → `Inner`)。
    pub type_name: &'a str,
}

/// 从(已去掉 `import`/`static`/分号的)说明符里取静态成员事实。
pub(crate) fn static_member(specifier: &str) -> Option<StaticMember<'_>> {
    let specifier = specifier.trim().trim_end_matches(';').trim();
    let (type_path, member) = specifier.rsplit_once('.')?;
    let type_name = type_path.rsplit('.').next()?;
    if type_name.is_empty() || member.is_empty() {
        return None;
    }
    Some(StaticMember { member, type_name })
}

/// 追加并保持首次出现顺序(候选列表可能被多个源码根共享前缀)。
fn push_unique(out: &mut Vec<String>, candidate: String) {
    if !out.contains(&candidate) {
        out.push(candidate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_prefix_and_caller_roots() {
        assert_eq!(module_prefix("src/main/java/a/B.java"), "");
        assert_eq!(
            module_prefix("services/foo/src/main/java/com/example/a/B.java"),
            "services/foo/"
        );
        assert_eq!(
            module_prefix("services/foo/src/test/java/com/example/a/B.java"),
            "services/foo/"
        );
        assert_eq!(module_prefix("flat/a/B.java"), "");
        assert_eq!(
            caller_roots("services/foo/src/test/java/com/example/a/B.java"),
            vec!["src/main/java", "src/test/java", "src"]
        );
        assert_eq!(
            caller_roots("src/main/java/com/example/a/B.java"),
            vec!["src/main/java", "src"]
        );
        assert_eq!(caller_roots("src/com/example/a/B.java"), vec!["src", ""]);
        assert_eq!(caller_roots("app/B.java"), ROOTS.to_vec());
    }

    #[test]
    fn same_source_root_prefers_the_caller_module() {
        let (files, dirs) = java_import_candidates_for(
            "services/foo/src/main/java/com/example/app/Service.java",
            "com.example.util.Helper",
        );
        assert_eq!(
            files,
            vec![
                "services/foo/src/main/java/com/example/util/Helper.java".to_string(),
                "services/foo/src/com/example/util/Helper.java".to_string(),
            ],
            "多模块仓要带上模块前缀"
        );
        assert!(dirs.is_empty());

        let (files, _) = java_import_candidates_for(
            "services/foo/src/test/java/com/example/app/ServiceTest.java",
            "com.example.util.Helper",
        );
        assert_eq!(
            files,
            vec![
                "services/foo/src/main/java/com/example/util/Helper.java".to_string(),
                "services/foo/src/test/java/com/example/util/Helper.java".to_string(),
                "services/foo/src/com/example/util/Helper.java".to_string(),
            ],
            "测试代码优先找主源码根"
        );
    }

    #[test]
    fn wildcard_directory_follows_the_caller_root() {
        let (files, dirs) = java_import_candidates_for(
            "svc/src/main/java/com/example/app/Service.java",
            "com.example.util.*",
        );
        assert!(files.is_empty());
        assert_eq!(
            dirs,
            vec![
                "svc/src/main/java/com/example/util/".to_string(),
                "svc/src/com/example/util/".to_string(),
            ]
        );
        assert_eq!(
            caller_directory("svc/src/main/java/com/example/app/Service.java"),
            Some("svc/src/main/java/com/example/app/".to_string())
        );
        assert_eq!(caller_directory("Service.java"), None);
    }

    #[test]
    fn static_imports_point_at_the_declaring_class() {
        assert_eq!(
            split_static_specifier("com.example.util.Helper.run"),
            (
                "com.example.util.Helper.run".to_string(),
                "com.example.util.Helper".to_string()
            )
        );
        assert_eq!(
            split_static_specifier("com.example.util.Helper.*"),
            (
                "com.example.util.Helper.*".to_string(),
                "com.example.util.Helper".to_string()
            )
        );
        let files = static_import_candidates_for(
            "src/main/java/com/example/app/Service.java",
            "com.example.util.Helper.run",
        );
        assert_eq!(
            files,
            vec![
                "src/main/java/com/example/util/Helper.java".to_string(),
                "src/com/example/util/Helper.java".to_string(),
            ],
            "static 导入的目标是类文件,不是成员名路径: {files:?}"
        );
        // 嵌套类:`a.b.Outer.Inner.m` → 两个前缀候选。
        let nested = static_import_candidates_for(
            "src/main/java/com/example/app/Service.java",
            "com.example.Outer.Inner.run",
        );
        assert!(nested.contains(&"src/main/java/com/example/Outer/Inner.java".to_string()));
        assert!(nested.contains(&"src/main/java/com/example/Outer.java".to_string()));
        // 成员名/枚举常量不会变成目录候选。
        assert!(
            static_import_candidates_for("src/main/java/A.java", "com.example.Helper.*")
                .iter()
                .all(|candidate| candidate.ends_with("Helper.java"))
        );
    }

    #[test]
    fn static_member_keeps_declaring_type() {
        let member = static_member("com.example.util.Helper.run").expect("成员事实");
        assert_eq!(member.member, "run");
        assert_eq!(member.type_name, "Helper");
        let wildcard = static_member("com.example.util.Helper.*").expect("通配事实");
        assert_eq!(wildcard.member, "*");
        assert_eq!(wildcard.type_name, "Helper");
        assert!(static_member("Helper").is_none());
    }
}
