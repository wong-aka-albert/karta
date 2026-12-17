//! 通用路径展示、时间戳与 JSON 原子写工具。
//!
//! 这里是最底层的宿主 I/O 工具，不依赖图文件、清单、共变或任何视图模块。
//! [`now_ms`] 与 [`display_path`] 始终可用；[`write_json_atomic`] 仅在 `fs` 特性下编译，
//! 供图文件、索引清单与架构基线等落盘场景共用同一套原子替换与瞬态错误重试语义。

#[cfg(feature = "fs")]
use std::fs;
#[cfg(feature = "fs")]
use std::io::Write;
use std::path::Path;
#[cfg(feature = "fs")]
use std::path::PathBuf;
#[cfg(feature = "fs")]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(feature = "fs")]
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(feature = "fs")]
use serde::Serialize;

#[cfg(feature = "fs")]
use crate::error::{KartaError, Result};

/// 当前毫秒时间戳。
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// 跨平台路径展示:去掉 Windows 的 `\\?\` 前缀,统一用 `/`。
pub fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\")
        .unwrap_or(&text)
        .replace('\\', "/")
}

/// 原子写的短锁重试序列(毫秒)。
///
/// Windows 上并发读写/杀毒扫描会让文件短暂被占用,一次失败不代表真失败;
/// 5 → 15 → 35 ms 的退避足以跨过 NTFS 的 15.6 ms 刷新周期。
#[cfg(feature = "fs")]
const WRITE_BACKOFF_MS: [u64; 3] = [5, 15, 35];

/// 临时文件序号:同进程内并发写同一目标也绝不撞名。
#[cfg(feature = "fs")]
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 是否为"稍后重试就能过去"的瞬态错误。
///
/// Windows 上并发读写与杀毒软件扫描会让文件短暂被占用:5 = `ERROR_ACCESS_DENIED`、
/// 32 = `ERROR_SHARING_VIOLATION`、33 = `ERROR_LOCK_VIOLATION`。其它平台的 errno 5 是
/// `EIO`,绝不能当瞬态重试。
#[cfg(feature = "fs")]
pub(crate) fn is_transient_io(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(5) | Some(32) | Some(33)) {
        return true;
    }
    matches!(error.kind(), std::io::ErrorKind::Interrupted)
}

/// 同目录临时文件路径:`.{目标文件名}.{pid}.{seq}.tmp`。
///
/// 与目标同目录保证 `rename` 落在同一卷上(跨卷 rename 不是原子替换);以 `.` 开头、
/// 以 `.tmp` 结尾的名字会被扫描与监听的 `.tmp` 规则过滤,不会被当成源码或索引产物。
#[cfg(feature = "fs")]
fn tmp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "karta.json".to_string());
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = format!(".{name}.{}.{seq}.tmp", std::process::id());
    match path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => parent.join(file_name),
        None => PathBuf::from(file_name),
    }
}

/// 用 `WRITE_BACKOFF_MS` 退避重试瞬态错误;非瞬态错误立即返回。
#[cfg(feature = "fs")]
fn retry_transient<T>(mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut attempt = 0usize;
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(error) => {
                if !is_transient_io(&error) || attempt >= WRITE_BACKOFF_MS.len() {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_millis(WRITE_BACKOFF_MS[attempt]));
                attempt += 1;
            }
        }
    }
}

/// 通用 JSON 原子写:同目录临时文件 + 一次 `rename` 覆盖目标。
///
/// - 临时文件名 `.{目标文件名}.{pid}.{seq}.tmp`(全局 `AtomicU64` 递增,并发写不撞名);
/// - 写临时文件与替换目标遇短锁错误按 5/15/35 ms 退避重试;
/// - 首选直接 `rename` 覆盖,绝不先删目标制造"文件不存在"的空窗;只有目标被长期占用、
///   `rename` 反复失败时才退一步"旧文件改名成同目录备份 → 安装新文件 → 删备份",
///   该分支同样重试,安装失败会还原备份,并清理临时文件。
#[cfg(feature = "fs")]
pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(value)?;
    let tmp = tmp_path(path);
    let written = retry_transient(|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(&json)?;
        file.sync_all()
    });
    if let Err(error) = written {
        let _ = fs::remove_file(&tmp);
        return Err(KartaError::Io(error));
    }
    // 首选:同目录 rename 覆盖旧文件(Windows 的 MoveFileEx 也带替换语义),没有空窗。
    match retry_transient(|| fs::rename(&tmp, path)) {
        Ok(()) => Ok(()),
        Err(error) if is_transient_io(&error) && path.exists() => {
            // 兼容分支:目标被别的进程长期占用(无删除共享)时,`rename` 覆盖会一直失败。
            // 这里**不删**旧文件,而是把它改名成同目录备份再安装新文件:整个过程不丢数据,
            // 安装失败就原样还原。步骤本身仍带重试,失败必清临时文件。
            let backup = tmp_path(path);
            let replaced = retry_transient(|| {
                match fs::rename(path, &backup) {
                    Ok(()) => {}
                    Err(move_error) if move_error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(move_error) => return Err(move_error),
                }
                match fs::rename(&tmp, path) {
                    Ok(()) => {
                        let _ = fs::remove_file(&backup);
                        Ok(())
                    }
                    Err(install_error) => {
                        // 还原旧文件;还原也失败时备份仍留在同目录,数据可人工找回。
                        let _ = fs::rename(&backup, path);
                        Err(install_error)
                    }
                }
            });
            match replaced {
                Ok(()) => Ok(()),
                Err(replace_error) => {
                    let _ = fs::remove_file(&tmp);
                    Err(KartaError::Io(replace_error))
                }
            }
        }
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            Err(KartaError::Io(error))
        }
    }
}

#[cfg(all(test, feature = "fs"))]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn atomic_write_temp_names_are_unique_and_same_directory() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join(".karta/graph.json");
        fs::create_dir_all(dir.path().join(".karta")).unwrap();
        let mut names = std::collections::BTreeSet::new();
        for _ in 0..64 {
            let tmp = tmp_path(&target);
            assert_eq!(
                tmp.parent(),
                target.parent(),
                "临时文件必须与目标同目录(跨卷 rename 不原子)"
            );
            let name = tmp.file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.starts_with(".graph.json."), "{name}");
            assert!(name.ends_with(".tmp"), "{name}");
            assert!(
                name.contains(&format!(".{}.", std::process::id())),
                "临时名要带进程号: {name}"
            );
            assert!(names.insert(name), "并发写的临时文件名撞了");
        }
    }

    /// 并发原子替换窗口里的瞬态"读被拒绝"退避档位(毫秒)。
    ///
    /// 2026-12 复审在 Windows 实测复现:写线程 `Delete`/`Rename` 覆盖目标文件期间,
    /// 读线程会拿到 `5`(`ERROR_ACCESS_DENIED`)、`32`(`ERROR_SHARING_VIOLATION`)或
    /// `33`(`ERROR_LOCK_VIOLATION`)。这几种结论是"这一轮没读到",不是"读到了半截内容";
    /// 替换窗口是亚毫秒级,累计 63 ms 的退避足够跨过去。
    const TRANSIENT_READ_BACKOFF_MS: [u64; 6] = [1, 2, 4, 8, 16, 32];

    /// 是否是原子替换窗口里的瞬态读拒绝(`NotFound` 单独按"还没写出来"处理)。
    ///
    /// 只在 Windows 上成立:其它平台的 errno 5/32/33 分别是 `EIO`/`EPIPE`/`EDOM`,
    /// 当成"稍后重试就过去"会把真实缺陷藏起来(与 [`is_transient_io`] 同一纪律)。
    fn is_transient_replace_denial(error: &std::io::Error) -> bool {
        cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33))
    }

    /// 读目标文件;瞬态拒绝按 [`TRANSIENT_READ_BACKOFF_MS`] 短退避重试。
    ///
    /// 只放行"读被拒绝"这一种结论:**读到字节之后必须整份解析**——半截 JSON 仍然
    /// 是本测试要抓的真实缺陷,绝不能被重试掩盖。
    fn read_settled(target: &Path) -> std::io::Result<String> {
        let mut attempt = 0usize;
        loop {
            match fs::read_to_string(target) {
                Ok(text) => return Ok(text),
                Err(error)
                    if is_transient_replace_denial(&error)
                        && attempt < TRANSIENT_READ_BACKOFF_MS.len() =>
                {
                    std::thread::sleep(Duration::from_millis(TRANSIENT_READ_BACKOFF_MS[attempt]));
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    #[test]
    fn concurrent_atomic_writes_never_expose_partial_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".karta/graph.json");
        let target = path.as_path();
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let mut seen = 0usize;
                // 至少读到一次完整内容再退出,避免写线程太快导致"没读到"。
                while !stop.load(Ordering::Relaxed) || seen == 0 {
                    match read_settled(target) {
                        Ok(text) => {
                            let value: Value =
                                serde_json::from_str(&text).expect("读线程不能读到半成品");
                            let writer = value["writer"].as_u64().expect("writer 字段");
                            assert!(writer < 4, "只应读到某个写线程的完整载荷");
                            seen += 1;
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => panic!("读取失败: {error}"),
                    }
                    std::thread::yield_now();
                }
                seen
            });
            let writers: Vec<_> = (0..4u64)
                .map(|writer| {
                    scope.spawn(move || {
                        for round in 0..25u64 {
                            // 载荷长度随 writer/round 变化:半写时 JSON 一定解析失败。
                            let value = json!({
                                "writer": writer,
                                "round": round,
                                "pad": "x".repeat((writer * 97 + round) as usize),
                            });
                            write_json_atomic(target, &value).expect("并发原子写必须成功");
                        }
                    })
                })
                .collect();
            for handle in writers {
                handle.join().expect("写线程");
            }
            stop.store(true, Ordering::Relaxed);
            let seen = reader.join().expect("读线程");
            assert!(seen > 0, "读线程必须至少读到一份完整载荷");
        });

        // 收尾:目录里不能留下任何临时文件,目标本身必须是完整 JSON。
        let leftovers: Vec<String> = fs::read_dir(dir.path().join(".karta"))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "残留临时文件: {leftovers:?}");
        let final_value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap())
            .expect("最终内容必须是完整 JSON");
        assert!(final_value["writer"].as_u64().unwrap_or(4) < 4);
    }
}
