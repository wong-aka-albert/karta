//! C/C++ 内建与标准库名字表。
//!
//! 这张表只回答一个问题:「这个名字是不是语言/标准库自带的」。
//! 真正决定是否丢掉一条类型关系的,是**定义感知**的过滤——本文件若真的声明了同名
//! 类型,内建名照样要发射(见 [`karta_analysis::FragmentBuilder::emit_type_relation`])。
//!
//! 边界:纯数据表 + 一次线性查找,不碰 AST、不认识节点种类。

/// C/C++ 里不该占度数的名字。
///
/// 口径与拆分前 `karta-langs::specs::CPP_BUILTINS` 逐条一致;增删会改变图谱度数,
/// 必须当成语义变更来评审。
const CPP_BUILTINS: &[&str] = &[
    "std",
    "size_t",
    "ssize_t",
    "int",
    "char",
    "bool",
    "void",
    "float",
    "double",
    "long",
    "short",
    "unsigned",
    "signed",
    "auto",
    "const",
    "wchar_t",
    "char8_t",
    "char16_t",
    "char32_t",
    "uint8_t",
    "uint16_t",
    "uint32_t",
    "uint64_t",
    "int8_t",
    "int16_t",
    "int32_t",
    "int64_t",
    "nullptr_t",
    "string",
    "vector",
    "map",
    "set",
    "unordered_map",
    "unordered_set",
    "pair",
    "tuple",
    "unique_ptr",
    "shared_ptr",
    "weak_ptr",
    "optional",
    "variant",
    "function",
    "thread",
    "mutex",
    "atomic",
    "string_view",
    "span",
    "array",
    "deque",
    "list",
    "forward_list",
    "multimap",
    "multiset",
];

/// 是否是 C/C++ 内建/标准库名字。
pub(crate) fn is_builtin(name: &str) -> bool {
    CPP_BUILTINS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_builtins_are_recognized() {
        for name in ["std", "size_t", "int", "string", "vector", "unique_ptr"] {
            assert!(is_builtin(name), "{name} 应算内建");
        }
        for name in ["Engine", "Item", "unordered"] {
            assert!(!is_builtin(name), "{name} 不该算内建");
        }
    }
}
