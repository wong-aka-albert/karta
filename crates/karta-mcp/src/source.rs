//! MCP 宿主侧的受控源码读取器。
//!
//! 本文件包含:
//! - [`WorkspaceSourceReader`] —工作区相对路径 → [`karta_analysis::SourceSlice`] 的唯一入口;
//! - [`fnv1a64_hex`] —与 `karta_view` 清单 `FileStamp::hash` 同算法的内容戳。
//!
//! 边界:这里只做"安全读盘 + 语言识别 + 内容戳",不做任何图算法;ICFG 构建在
//! `karta_analysis::build_business_icfg`。安全规则与 `karta-viz-server` 的同名读取器一致
//! (绝对路径/盘符/`..`/符号链接逃逸/超限文件全部拒绝),两个宿主 crate 不互相依赖,
//! 所以各留一份实现。

use std::fs;
use std::path::{Component, Path, PathBuf};

use karta_analysis::{SourceReader, SourceSlice};
use karta_index::IndexOptions;
use karta_model::{KartaError, Language};

/// 单文件 FNV-1a 64 内容戳;必须与 `karta_view` 的清单算法逐字节一致。
pub fn fnv1a64_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// 工作区源码的安全只读实现。
pub struct WorkspaceSourceReader {
    root: PathBuf,
    max_file_bytes: u64,
}

impl WorkspaceSourceReader {
    /// 用显式根与单文件上限构造;根此刻不存在也允许(图可能还没落盘)。
    pub fn new(root: impl Into<PathBuf>, max_file_bytes: u64) -> Self {
        Self {
            root: root.into(),
            max_file_bytes: max_file_bytes.max(1),
        }
    }

    /// 用 [`IndexOptions`] 的默认单文件上限构造。
    pub fn with_defaults(root: impl Into<PathBuf>) -> Self {
        Self::new(root, IndexOptions::default().max_file_bytes)
    }

    /// 工作区根(未规范化)。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 只计算内容戳,供源码过期检测使用。
    pub fn digest(&self, rel_path: &str) -> Option<String> {
        let (_, bytes) = self.load(rel_path).ok().flatten()?;
        Some(fnv1a64_hex(&bytes))
    }

    /// 工作区相对路径 → 绝对路径;任何逃逸/绝对前缀都返回 `None`。
    fn relative(rel_path: &str) -> Option<PathBuf> {
        let normalized = rel_path.trim().replace('\\', "/");
        if normalized.is_empty()
            || normalized.starts_with('/')
            || normalized.as_bytes().get(1) == Some(&b':')
            || Path::new(&normalized).is_absolute()
        {
            return None;
        }
        let mut relative = PathBuf::new();
        for component in Path::new(&normalized).components() {
            match component {
                Component::Normal(part) => relative.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        (!relative.as_os_str().is_empty()).then_some(relative)
    }

    /// 校验并读取字节;工作区外文件报错,缺失/超限文件返回 `Ok(None)`。
    fn load(&self, rel_path: &str) -> karta_model::Result<Option<(String, Vec<u8>)>> {
        let relative = Self::relative(rel_path)
            .ok_or_else(|| KartaError::Unsupported(format!("拒绝不安全的源码路径: {rel_path}")))?;
        let Ok(root) = fs::canonicalize(&self.root) else {
            return Ok(None);
        };
        let canonical = match fs::canonicalize(root.join(&relative)) {
            Ok(path) => path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(KartaError::Io(error)),
        };
        if !canonical.starts_with(&root) {
            return Err(KartaError::Unsupported(format!(
                "源码路径逃逸工作区: {rel_path}"
            )));
        }
        if !canonical.is_file() {
            return Ok(None);
        }
        let metadata = fs::metadata(&canonical)?;
        if metadata.len() > self.max_file_bytes {
            return Ok(None);
        }
        let bytes = fs::read(&canonical)?;
        if bytes.len() as u64 > self.max_file_bytes {
            return Ok(None);
        }
        Ok(Some((relative.to_string_lossy().replace('\\', "/"), bytes)))
    }
}

impl SourceReader for WorkspaceSourceReader {
    fn read_source(&self, rel_path: &str) -> karta_model::Result<Option<SourceSlice>> {
        let Some((path, bytes)) = self.load(rel_path)? else {
            return Ok(None);
        };
        Ok(Some(SourceSlice {
            hash: fnv1a64_hex(&bytes),
            language: Language::from_path(&path).unwrap_or(Language::Other),
            source: String::from_utf8_lossy(&bytes).into_owned(),
            path,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_rejects_escape_and_oversize() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        let source = "pub fn run() {}\n";
        fs::write(dir.path().join("src/a.rs"), source).unwrap();
        let reader = WorkspaceSourceReader::with_defaults(dir.path());
        let slice = reader
            .read_source("src/a.rs")
            .expect("工作区内文件可读")
            .expect("文件存在");
        assert_eq!(slice.path, "src/a.rs");
        assert_eq!(slice.hash, fnv1a64_hex(source.as_bytes()));
        assert_eq!(slice.language, Language::Rust);

        for escape in ["../outside.rs", "/etc/passwd", "C:/Windows/win.ini", ""] {
            assert!(reader.read_source(escape).is_err(), "{escape} 必须被拒绝");
        }
        assert!(matches!(reader.read_source("src/missing.rs"), Ok(None)));
        let tight = WorkspaceSourceReader::new(dir.path(), 4);
        assert!(matches!(tight.read_source("src/a.rs"), Ok(None)));
    }
}
