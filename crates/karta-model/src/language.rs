//! 语言识别枚举:按扩展名、配置 token 与代码标签归类源码文件。

use serde::{Deserialize, Serialize};

/// 支持/预留的语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Rust。
    Rust,
    /// TypeScript(`.ts`/`.tsx`)。
    TypeScript,
    /// JavaScript(`.js`/`.jsx`/`.mjs`/`.cjs`)。
    JavaScript,
    /// Python。
    Python,
    /// Go。
    Go,
    /// C/C++(`.c`/`.h`/`.cc`/`.cpp`/`.cxx`/`.hpp`/`.hh`/`.hxx`)。
    Cpp,
    /// Java。
    Java,
    /// 其他(暂不抽取)。
    Other,
}

impl Language {
    /// 展示/配置用短名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::JavaScript => "javascript",
            Self::Python => "python",
            Self::Go => "go",
            Self::Cpp => "cpp",
            Self::Java => "java",
            Self::Other => "other",
        }
    }

    /// 按扩展名识别;未知扩展名返回 `None`。
    pub fn from_path(path: &str) -> Option<Self> {
        let extension = path.rsplit('.').next()?.to_ascii_lowercase();
        match extension.as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "tsx" => Some(Self::TypeScript),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "py" => Some(Self::Python),
            "go" => Some(Self::Go),
            "c" | "h" | "cc" | "cpp" | "cxx" | "c++" | "hh" | "hpp" | "hxx" => Some(Self::Cpp),
            "java" => Some(Self::Java),
            _ => None,
        }
    }

    /// 认得出是代码、但还没有解析器的扩展名。
    ///
    /// 这些文件会作为**文件节点**进图,并在 `status.coverage` 里以 `extracted: 0` 出现——
    /// "没接入解析器"必须能被看见,否则 `find_symbol` 的空结果会被误读成"代码里没有"。
    pub fn code_tag(path: &str) -> Option<&'static str> {
        let extension = path.rsplit('.').next()?.to_ascii_lowercase();
        Some(match extension.as_str() {
            "php" | "phtml" => "php",
            "cs" | "csx" => "csharp",
            "rb" | "rake" | "gemspec" => "ruby",
            "swift" => "swift",
            "kt" | "kts" => "kotlin",
            "scala" | "sc" => "scala",
            "lua" => "lua",
            "dart" => "dart",
            "vue" => "vue",
            "svelte" => "svelte",
            "ex" | "exs" => "elixir",
            "erl" | "hrl" => "erlang",
            "hs" | "lhs" => "haskell",
            "ml" | "mli" => "ocaml",
            "fs" | "fsi" | "fsx" => "fsharp",
            "r" => "r",
            "jl" => "julia",
            "clj" | "cljs" | "cljc" => "clojure",
            "groovy" | "gradle" => "groovy",
            "pl" | "pm" => "perl",
            "sh" | "bash" | "zsh" => "shell",
            "ps1" | "psm1" => "powershell",
            "sql" => "sql",
            "m" | "mm" => "objc",
            "asm" | "s" => "assembly",
            "zig" => "zig",
            "nim" => "nim",
            "d" => "d",
            "proto" => "protobuf",
            "graphql" | "gql" => "graphql",
            "tf" | "tfvars" => "terraform",
            "vb" => "vbnet",
            "sol" => "solidity",
            "v" => "verilog",
            "sv" | "svh" => "systemverilog",
            "vhd" | "vhdl" => "vhdl",
            "f" | "f90" | "f95" => "fortran",
            "cob" | "cbl" => "cobol",
            "pas" => "pascal",
            "tcl" => "tcl",
            "awk" => "awk",
            "cmake" => "cmake",
            _ => return None,
        })
    }

    /// 宽容解析配置里的语言名。
    pub fn from_token(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "rust" | "rs" => Some(Self::Rust),
            "typescript" | "ts" | "tsx" => Some(Self::TypeScript),
            "javascript" | "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "python" | "py" => Some(Self::Python),
            "go" | "golang" => Some(Self::Go),
            "cpp" | "c++" | "c" => Some(Self::Cpp),
            "java" => Some(Self::Java),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}
