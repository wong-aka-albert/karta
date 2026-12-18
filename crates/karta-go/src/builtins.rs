//! Go 预声明标识符与标准库名字表。
//!
//! 这些名字是语言内建的,**不是**本仓定义的类型:类型引用位置出现它们时不该占度数
//! (否则每个 `int`/`error` 字段都会变成一条 `has_field` 噪音)。只有当本文件自己
//! 声明了同名类型时,才按定义处理——该判定由
//! [`karta_analysis::FragmentBuilder::emit_type_relation`] 用「本地定义感知」完成,
//! 本表只提供布尔判断。

/// Go 内建/标准库名字。
///
/// 表内容与拆分前逐项一致(不含 `uintptr`/`iota`):这张表直接决定
/// [`karta_analysis::FragmentBuilder::emit_type_relation`] 是否跳过某个类型引用,
/// 增删一条都会改变产出,属于需要单独评审的行为变更。
const GO_BUILTINS: &[&str] = &[
    // 预声明类型
    "string",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "float32",
    "float64",
    "complex64",
    "complex128",
    "byte",
    "rune",
    "bool",
    "error",
    "any",
    // 预声明常量
    "nil",
    "true",
    "false",
    // 内建函数
    "make",
    "new",
    "len",
    "cap",
    "append",
    "copy",
    "delete",
    "panic",
    "recover",
    "print",
    "println",
    "close",
    "complex",
    "real",
    "imag",
    "min",
    "max",
    "clear",
];

/// 是否是 Go 内建/标准库名字。
pub(crate) fn is_builtin_type(name: &str) -> bool {
    GO_BUILTINS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_cover_predeclared_names_only() {
        assert!(is_builtin_type("int"));
        assert!(is_builtin_type("error"));
        assert!(is_builtin_type("append"));
        assert!(!is_builtin_type("Cache"));
        assert!(!is_builtin_type("Duration"));
    }
}
