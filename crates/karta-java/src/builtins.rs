//! Java 标准库/JDK 名字过滤表。
//!
//! 这些名字几乎出现在每个 Java 文件里(`List`/`Optional`/`String`),但它们不是
//! 本仓库定义的实体,连成边只会制造噪音。过滤是**定义感知**的:同名类型在本文件
//! 里被定义时不过滤,这一判断由 [`karta_analysis::FragmentBuilder::emit_type_relation`]
//! 完成,本表只回答"这个名字是不是 JDK 常见的"。

/// JDK 常见类型名。
///
/// 表里只放"引用了也不该在本仓找定义"的名字:`java.lang` 基础类型容器、集合框架、
/// 异常、并发与时间 API、注解。用户工程里同名的类型由定义感知过滤兜住。
pub(crate) const JAVA_BUILTINS: &[&str] = &[
    "String",
    "Object",
    "Integer",
    "Long",
    "Double",
    "Float",
    "Boolean",
    "Byte",
    "Short",
    "Character",
    "List",
    "ArrayList",
    "LinkedList",
    "Map",
    "HashMap",
    "LinkedHashMap",
    "TreeMap",
    "Set",
    "HashSet",
    "LinkedHashSet",
    "TreeSet",
    "Collection",
    "Collections",
    "Arrays",
    "Optional",
    "Stream",
    "Collectors",
    "Iterator",
    "Iterable",
    "Comparator",
    "StringBuilder",
    "StringBuffer",
    "Exception",
    "RuntimeException",
    "IllegalArgumentException",
    "IllegalStateException",
    "NullPointerException",
    "IOException",
    "UncheckedIOException",
    "Thread",
    "Runnable",
    "Math",
    "System",
    "Objects",
    "Override",
    "SuppressWarnings",
    "Deprecated",
    "FunctionalInterface",
    "BigDecimal",
    "BigInteger",
    "LocalDate",
    "LocalDateTime",
    "Instant",
    "Duration",
    "Pattern",
    "Matcher",
    "Path",
    "Paths",
    "Files",
    "UUID",
];

/// 是否是 JDK 常见名字(逐字比较,大小写敏感)。
pub(crate) fn is_builtin(name: &str) -> bool {
    JAVA_BUILTINS.contains(&name)
}
