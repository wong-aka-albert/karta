//! `karta.arch.toml` 解析与查找(仅 `fs` 特性,不进 WASM 依赖树)。
//!
//! 本文件包含:
//! - [`parse_arch_spec`] —TOML 文本 → [`ArchSpec`],统一归一化并做结构校验;
//! - [`load_arch_spec`] —从磁盘读取并解析(错误带路径上下文);
//! - [`find_arch_spec`] —在工作区根查找规则文件,不存在返回 `None`(零配置不是错误);
//! - [`preview_arch_patch`] —无损局部补丁预览,按 [`ArchPatchMode`] 区分全量覆盖与人工增量;
//! - [`apply_arch_patch_atomic`] —If-Match 校验 + 同目录临时文件原子替换。
//!
//! `toml` 只在本模块使用:核心的聚类/反射/导出算法完全不依赖它,
//! `karta-viz-web` 以 `default-features = false` 编译,因此 WASM 包体里没有 TOML。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use toml_edit::{Array, DocumentMut, Item, Table};

use crate::domain::domain_engine::mdl::{ArchPatchMode, ArchPatchPlan};
use crate::domain::shared::arch_spec::{
    ARCH_SPEC_FILE, ARCH_SPEC_VERSION, ArchDomainKind, ArchSpec,
};
use karta_model::error::{KartaError, Result};

/// 解析一份 `karta.arch.toml` 文本。
///
/// 口径:
/// - TOML 语法错误、字段类型错误 → [`KartaError::Config`];
/// - 关系 token 统一小写并去重排序(同一份配置总是产生逐字节一致的输出);
/// - 结构性问题(版本/重复 id/未知模块/未知关系)一次性全部报出,不静默忽略。
pub fn parse_arch_spec(text: &str) -> Result<ArchSpec> {
    let value: toml::Value = toml::from_str(text)
        .map_err(|error| KartaError::Config(format!("{ARCH_SPEC_FILE} 解析失败: {error}")))?;
    let version = value.get("version").and_then(toml::Value::as_integer);
    if version != Some(i64::from(ARCH_SPEC_VERSION)) {
        return Err(KartaError::Config(format!(
            "{ARCH_SPEC_FILE} 需要显式 version = {ARCH_SPEC_VERSION}；v1 [[modules]]/[[allow]] 不再兼容，请迁移为 [domains.<id>] + allowed_dependencies"
        )));
    }
    let mut spec: ArchSpec = toml::from_str(text)
        .map_err(|error| KartaError::Config(format!("{ARCH_SPEC_FILE} 解析失败: {error}")))?;
    // TOML 表是映射；声明顺序必须从原始表头恢复，不能泄漏 BTreeMap 的键排序。
    let order = domain_declaration_order(text);
    spec.domains.sort_by(|left, right| {
        let left_order = order
            .iter()
            .position(|id| id == &left.id)
            .unwrap_or(usize::MAX);
        let right_order = order
            .iter()
            .position(|id| id == &right.id)
            .unwrap_or(usize::MAX);
        left_order
            .cmp(&right_order)
            .then_with(|| left.id.cmp(&right.id))
    });
    spec.normalize();
    spec.rebuild_allow_rules();
    let problems = spec.validate();
    if !problems.is_empty() {
        return Err(KartaError::Config(format!(
            "{ARCH_SPEC_FILE} 配置无效: {}",
            problems.join("; ")
        )));
    }
    Ok(spec)
}

/// 轻量扫描 `[domains.<id>]` 表头，仅用于恢复声明优先级。
fn domain_declaration_order(text: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("[[") || !line.starts_with('[') || !line.ends_with(']') {
            continue;
        }
        let header = line[1..line.len() - 1].trim();
        let Some(raw_id) = header.strip_prefix("domains.") else {
            continue;
        };
        let id = raw_id.trim();
        if id.is_empty() || (!id.starts_with('"') && !id.starts_with('\'') && id.contains('.')) {
            continue;
        }
        let id = if id.len() >= 2
            && ((id.starts_with('"') && id.ends_with('"'))
                || (id.starts_with('\'') && id.ends_with('\'')))
        {
            id[1..id.len() - 1].replace("\\\"", "\"")
        } else {
            id.to_string()
        };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// 读取并解析规则文件。
pub fn load_arch_spec(path: &Path) -> Result<ArchSpec> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| KartaError::Config(format!("读取 {} 失败: {error}", path.display())))?;
    parse_arch_spec(&text)
}

/// 在工作区根查找 `karta.arch.toml`;不存在返回 `None`。
pub fn find_arch_spec(root: &Path) -> Option<PathBuf> {
    let candidate = root.join(ARCH_SPEC_FILE);
    candidate.is_file().then_some(candidate)
}

/// 只读 Diff 预览；`sha256` 是应用时必须回传的原文 ETag。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArchDiffPreview {
    /// Unified Diff 文本。
    pub diff: String,
    /// 完整新 TOML。
    pub next_toml: String,
    /// 原文 SHA-256；新文件为 `new`。
    pub sha256: String,
    /// 实际应用的纯数据补丁。
    pub patch: ArchPatchPlan,
}

/// 原子写回结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApplyArchResult {
    /// 新文本 SHA-256。
    pub sha256: String,
    /// UTF-8 字节数。
    pub bytes: usize,
    /// 写入后立即复验的 v2 配置。
    pub spec: ArchSpec,
}

/// 只更新补丁涉及的域与键，保留其它文本、注释、空行和键序。
///
/// 写回语义由 [`ArchPatchPlan::mode`] 决定：
/// - [`ArchPatchMode::Replace`]（缺省）：给出的数组字段整体覆盖现有规则；
/// - [`ArchPatchMode::Incremental`]：`pinned_files` 与目标域原 pin 合并去重并稳定排序，
///   同一批被改派文件同时从所有其它域的 `pinned_files` 中移除，因此声明序在前的旧域不会
///   继续抢占归属。其余字段（`include_globs` / `exclude_globs` / `locked` 等）仍是
///   “出现即覆盖”，人工补丁不会顺手改动用户没看过的 glob。
pub fn preview_arch_patch(
    current_toml: Option<&str>,
    patch: &ArchPatchPlan,
) -> Result<ArchDiffPreview> {
    let current =
        current_toml.unwrap_or("# karta.arch.toml v2\nversion = 2\nmode = \"allowlist\"\n");
    let mut document = DocumentMut::from_str(current)
        .map_err(|error| KartaError::Config(format!("无损 TOML 解析失败: {error}")))?;
    if !document.contains_key("version") {
        document["version"] = toml_edit::value(i64::from(ARCH_SPEC_VERSION));
    }
    if !document.contains_key("mode") {
        document["mode"] = toml_edit::value("allowlist");
    }
    if !patch.domains.is_empty() {
        if !document.contains_key("domains") {
            document["domains"] = Item::Table(Table::new());
        }
        let domains = document["domains"]
            .as_table_mut()
            .ok_or_else(|| KartaError::Config("根键 domains 必须是表".to_string()))?;
        // 先补齐补丁涉及但尚不存在的域，后面的增量合并才不会漏掉新目标域。
        for domain_patch in &patch.domains {
            if !domains.contains_key(&domain_patch.id) {
                domains.insert(&domain_patch.id, Item::Table(Table::new()));
            }
        }
        // 增量语义：先从所有域（包括交换改派时的目标域）摘掉本批文件，再并入各自的新目标。
        // 旧域（哪怕声明序在前）若仍持有 pin，`ArchSpec::domain_of` 会继续命中它，改派等于没写。
        if patch.mode == ArchPatchMode::Incremental {
            let moved = moved_pins(patch);
            for (id, item) in domains.iter_mut() {
                let Some(table) = item.as_table_mut() else {
                    continue;
                };
                let existing = array_of(table, "pinned_files")?;
                let next = match patch
                    .domain(id.get())
                    .and_then(|entry| entry.pinned_files.as_deref())
                {
                    Some(added) => merge_pins(&remove_pins(&existing, &moved), added),
                    None => remove_pins(&existing, &moved),
                };
                // 只在真的变了时重写该键，尽量把 Unified Diff 收敛到被改动的域。
                if next != existing {
                    set_array(table, "pinned_files", Some(&next));
                }
            }
        }
        for domain_patch in &patch.domains {
            let domain = domains
                .get_mut(&domain_patch.id)
                .and_then(Item::as_table_mut)
                .ok_or_else(|| {
                    KartaError::Config(format!("domains.{} 必须是表", domain_patch.id))
                })?;
            if let Some(label) = &domain_patch.label {
                domain["label"] = toml_edit::value(label.as_str());
            }
            if let Some(kind) = domain_patch.kind {
                domain["kind"] = toml_edit::value(match kind {
                    ArchDomainKind::Closed => "closed",
                    ArchDomainKind::Open => "open",
                });
            }
            if let Some(locked) = domain_patch.locked {
                domain["locked"] = toml_edit::value(locked);
            }
            set_array(domain, "include_globs", domain_patch.include_globs.as_ref());
            set_array(domain, "exclude_globs", domain_patch.exclude_globs.as_ref());
            // 增量模式的 pinned_files 已在上一步合并；这里整表覆写会重新丢掉历史 pin。
            if patch.mode == ArchPatchMode::Replace {
                set_array(domain, "pinned_files", domain_patch.pinned_files.as_ref());
            }
            set_array(
                domain,
                "exported_api_globs",
                domain_patch.exported_api_globs.as_ref(),
            );
        }
    }
    let next_toml = document.to_string();
    // 写预览也执行完整 v2 结构校验，绝不把非法草案交给 PUT。
    parse_arch_spec(&next_toml)?;
    let sha256 = current_toml.map_or_else(|| "new".to_string(), |text| sha256_hex(text.as_bytes()));
    let diff = unified_diff(current, &next_toml);
    Ok(ArchDiffPreview {
        diff,
        next_toml,
        sha256,
        patch: patch.clone(),
    })
}

/// pin 的比较口径：统一 `\` → `/`，与 [`crate::domain::shared::arch_spec::ArchDomain::pins`] 保持一致。
fn normalize_pin(file: &str) -> String {
    file.replace('\\', "/")
}

/// 增量补丁里出现的全部被改派文件（归一化去重）。
fn moved_pins(patch: &ArchPatchPlan) -> BTreeSet<String> {
    patch
        .domains
        .iter()
        .filter_map(|domain| domain.pinned_files.as_deref())
        .flatten()
        .map(|file| normalize_pin(file))
        .collect()
}

/// 读取域内现有的字符串数组；键缺失视为空数组，类型不对直接报配置错误。
fn array_of(table: &Table, key: &str) -> Result<Vec<String>> {
    let Some(item) = table.get(key) else {
        return Ok(Vec::new());
    };
    let Some(array) = item.as_array() else {
        return Err(KartaError::Config(format!("{key} 必须是字符串数组")));
    };
    array
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| KartaError::Config(format!("{key} 必须是字符串数组")))
        })
        .collect()
}

/// 合并目标域原 pin 与本次新增 pin：按归一化路径去重后稳定排序。
///
/// 排序用 [`String`] 的字节序，因此同一组输入在任何平台、任何输入顺序下得到相同结果。
fn merge_pins(existing: &[String], added: &[String]) -> Vec<String> {
    let mut merged = BTreeMap::<String, String>::new();
    for pin in existing.iter().chain(added) {
        merged
            .entry(normalize_pin(pin))
            .or_insert_with(|| pin.clone());
    }
    let mut list: Vec<String> = merged.into_values().collect();
    list.sort();
    list
}

/// 从 pin 列表中移除被改派文件；保留原有顺序，让无关域的文本逐字节不变。
fn remove_pins(existing: &[String], removed: &BTreeSet<String>) -> Vec<String> {
    existing
        .iter()
        .filter(|pin| !removed.contains(&normalize_pin(pin)))
        .cloned()
        .collect()
}

fn set_array(table: &mut Table, key: &str, values: Option<&Vec<String>>) {
    let Some(values) = values else {
        return;
    };
    let mut array = Array::new();
    for value in values {
        array.push(value.as_str());
    }
    table[key] = toml_edit::value(array);
}

/// 进程内临时文件序号：并发写回不再共用同一个 `.<pid>.tmp` 名字。
static TEMPORARY_SEQUENCE: AtomicU64 = AtomicU64::new(0);
/// 临时文件名的最大重试次数；给历史残留留足余量，避免一次异常退出永久阻塞写回。
const MAX_TEMPORARY_ATTEMPTS: u64 = 64;

/// 同目录临时文件名 `.<file_name>.<pid>.<seq>.tmp`。
fn temporary_name(file_name: &str, sequence: u64) -> String {
    format!(".{file_name}.{}.{sequence}.tmp", std::process::id())
}

/// 用 `create_new` 抢占一个同目录临时文件；名字被历史残留占用时换下一个序号重试。
///
/// `create_new` 既不跟随预置的临时文件也不跟随符号链接，因此绝不会覆盖别人的文件；重试用尽
/// 仍冲突时给出可读的配置错误（提示清理残留），而不是把一次 I/O 冲突涨成 500。
fn create_temporary(directory: &Path, file_name: &str) -> Result<(PathBuf, std::fs::File)> {
    for _ in 0..MAX_TEMPORARY_ATTEMPTS {
        let sequence = TEMPORARY_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let candidate = directory.join(temporary_name(file_name, sequence));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(KartaError::Config(format!(
        "创建 {file_name} 临时文件失败：同目录已残留过多 .{file_name}.*.tmp，请先清理"
    )))
}

/// If-Match 校验 + 同目录临时文件原子替换。
///
/// 目标父目录会先解析成规范路径再读、写、替换：父目录是符号链接时只落到它真实指向的目录，
/// 不会借 `..` 或符号链接把写入带出调用方指定的位置；`karta.arch.toml` 自身是符号链接时
/// 直接拒绝。临时文件名带进程内递增序号，历史残留只会消耗一个序号而不会永久阻塞写回。
pub fn apply_arch_patch_atomic(
    spec_path: &Path,
    expected_sha256: &str,
    patch: &ArchPatchPlan,
) -> Result<ApplyArchResult> {
    if spec_path.file_name().and_then(|name| name.to_str()) != Some(ARCH_SPEC_FILE) {
        return Err(KartaError::Config(format!("只允许写回 {ARCH_SPEC_FILE}")));
    }
    let parent = spec_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let parent = std::fs::canonicalize(parent)?;
    if !parent.is_dir() {
        return Err(KartaError::Config(format!(
            "{} 的父路径不是目录",
            spec_path.display()
        )));
    }
    // 固定文件名 + 规范父目录：写入位置只可能落在解析后的父目录里。
    let spec_path = parent.join(ARCH_SPEC_FILE);
    if std::fs::symlink_metadata(&spec_path).is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        return Err(KartaError::Config(
            "拒绝通过符号链接写回架构配置".to_string(),
        ));
    }
    let current = match std::fs::read_to_string(&spec_path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let actual = current
        .as_deref()
        .map_or_else(|| "new".to_string(), |text| sha256_hex(text.as_bytes()));
    let expected = expected_sha256
        .trim()
        .trim_start_matches("W/")
        .trim_matches('"');
    if actual != expected {
        return Err(KartaError::PreconditionFailed(format!(
            "If-Match={expected}，当前文件 SHA-256={actual}"
        )));
    }
    let preview = preview_arch_patch(current.as_deref(), patch)?;
    let spec = parse_arch_spec(&preview.next_toml)?;
    let (temporary, mut temporary_file) = create_temporary(&parent, ARCH_SPEC_FILE)?;
    if let Err(error) = std::io::Write::write_all(&mut temporary_file, preview.next_toml.as_bytes())
    {
        drop(temporary_file);
        let _ = std::fs::remove_file(&temporary);
        return Err(error.into());
    }
    drop(temporary_file);
    if let Err(error) = std::fs::rename(&temporary, &spec_path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(error.into());
    }
    Ok(ApplyArchResult {
        sha256: sha256_hex(preview.next_toml.as_bytes()),
        bytes: preview.next_toml.len(),
        spec,
    })
}

/// 合法 Unified Diff：保留共同前后文，中间替换段可包含多个修改。
fn unified_diff(before: &str, after: &str) -> String {
    if before == after {
        return String::new();
    }
    let old = before.lines().collect::<Vec<_>>();
    let new = after.lines().collect::<Vec<_>>();
    let mut prefix = 0usize;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < old.len().saturating_sub(prefix)
        && suffix < new.len().saturating_sub(prefix)
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let context = 3usize;
    let old_start = prefix.saturating_sub(context);
    let new_start = old_start;
    let old_end = (old.len() - suffix + context).min(old.len());
    let new_end = (new.len() - suffix + context).min(new.len());
    let mut output = format!(
        "--- a/{ARCH_SPEC_FILE}\n+++ b/{ARCH_SPEC_FILE}\n@@ -{},{} +{},{} @@\n",
        old_start + 1,
        old_end - old_start,
        new_start + 1,
        new_end - new_start,
    );
    for line in &old[old_start..prefix] {
        output.push_str(&format!(" {line}\n"));
    }
    for line in &old[prefix..old.len() - suffix] {
        output.push_str(&format!("-{line}\n"));
    }
    for line in &new[prefix..new.len() - suffix] {
        output.push_str(&format!("+{line}\n"));
    }
    for line in &old[old.len() - suffix..old_end] {
        output.push_str(&format!(" {line}\n"));
    }
    output
}

/// FIPS 180-4 SHA-256，避免为 ETag 引入加密 crate。
pub fn sha256_hex(bytes: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut data = bytes.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bit_len.to_be_bytes());
    let mut h = [
        0x6a09e667u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
    ];
    let (chunks, _) = data.as_chunks::<64>();
    for chunk in chunks {
        let mut w = [0u32; 64];
        for (index, word) in w.iter_mut().take(16).enumerate() {
            let offset = index * 4;
            *word = u32::from_be_bytes([
                chunk[offset],
                chunk[offset + 1],
                chunk[offset + 2],
                chunk[offset + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choice = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(choice)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(majority);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, value) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(value);
        }
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::domain::domain_engine::mdl::{ArchPatchMode, DomainAssignment};
    use crate::domain::domain_engine::{
        ArchDomainPatch, ArchPatchPlan, compress_full_assignments, human_patch,
    };
    use crate::domain::shared::arch_spec::{AllowedDepSpec, ArchDomainKind};
    use karta_model::graph::Relation;

    const VALID: &str = r#"
version = 2
mode = "allowlist"

[domains.core]
label = "核心"
include_globs = ["crates/core/**"]
exclude_globs = ["**/tests/**"]

[domains.web]
include_globs = ["web/src/**"]
allowed_dependencies = [{ target = "core", relations = ["Imports", "Calls"] }]
"#;

    #[test]
    fn parses_v2_defaults_and_normalizes_relations() {
        let spec = parse_arch_spec(VALID).expect("合法配置");
        assert_eq!(spec.domains.len(), 2);
        assert_eq!(spec.allow.len(), 1);
        assert_eq!(spec.allow[0].relations, vec!["calls", "imports"]);
        assert_eq!(spec.discovery.struct_weight, 0.55);
        assert_eq!(spec.discovery.lexical_weight, 0.25);
        assert_eq!(spec.discovery.cochange_weight, 0.20);
        assert_eq!(spec.discovery.cochange_half_life_days, 180);
        assert_eq!(spec.discovery.sarf_beta, 1.0);
        assert_eq!(spec.discovery.ppr_alpha, 0.25);
        assert_eq!(spec.discovery.leiden_gamma, 0.05);
        assert_eq!(
            spec.domain_of("web/src/App.tsx").map(|m| m.id.as_str()),
            Some("web")
        );
        assert!(spec.domain_of("crates/core/tests/it.rs").is_none());
        assert!(spec.allows_file_dependency(
            "web",
            "core",
            "crates/core/src/lib.rs",
            Relation::Calls
        ));
    }

    #[test]
    fn rejects_v1_with_migration_message() {
        let error = parse_arch_spec("version = 1\n[[modules]]\nid='core'\n").expect_err("拒绝 v1");
        assert!(error.to_string().contains("不再兼容"));
        assert!(error.to_string().contains("domains"));
    }

    #[test]
    fn parses_api_shorthand_and_enforces_exported_files() {
        let spec = parse_arch_spec(
            r#"
version = 2
[domains.order]
include_globs = ["order/**"]
exported_api_globs = ["order/api/**"]
[domains.billing]
include_globs = ["billing/**"]
allowed_dependencies = ["order::api"]
"#,
        )
        .expect("API 简写");
        let billing = spec.domain("billing").expect("billing");
        assert!(matches!(
            billing.allowed_dependencies.first(),
            Some(AllowedDepSpec::Name(name)) if name == "order::api"
        ));
        assert!(spec.allows_file_dependency(
            "billing",
            "order",
            "order/api/client.rs",
            Relation::Calls
        ));
        assert!(!spec.allows_file_dependency(
            "billing",
            "order",
            "order/internal/store.rs",
            Relation::Calls
        ));
    }

    #[test]
    fn preserves_declaration_order_and_gives_pins_priority() {
        let spec = parse_arch_spec(
            r#"
version = 2
[domains.zeta]
include_globs = ["src/**"]
exclude_globs = ["src/special.rs"]
pinned_files = ["src/special.rs"]
[domains.alpha]
include_globs = ["src/**"]
pinned_files = ["src/special.rs"]
kind = "open"
"#,
        )
        .expect("重叠配置");
        assert_eq!(spec.domains[0].id, "zeta");
        assert_eq!(spec.domains[1].id, "alpha");
        assert_eq!(
            spec.domain("alpha").map(|domain| domain.kind),
            Some(ArchDomainKind::Open)
        );
        assert_eq!(
            spec.domain_of("src/lib.rs")
                .map(|domain| domain.id.as_str()),
            Some("zeta")
        );
        assert_eq!(
            spec.domain_of("src/special.rs")
                .map(|domain| domain.id.as_str()),
            Some("zeta")
        );
    }

    #[test]
    fn rejects_unknown_target_and_relation() {
        let broken = r#"
version = 2
[domains.core]
include_globs = ["crates/core/**"]
allowed_dependencies = [{ target = "ghost", relations = ["teleport"] }]
"#;
        let error = parse_arch_spec(broken).expect_err("应失败");
        let message = error.to_string();
        assert!(message.contains("ghost"), "{message}");
        assert!(message.contains("teleport"), "{message}");
    }

    #[test]
    fn rejects_duplicate_ids_in_json_model() {
        let mut spec = parse_arch_spec(VALID).expect("合法配置");
        let duplicate = spec.domains[0].clone();
        spec.domains.push(duplicate);
        assert!(
            spec.validate()
                .iter()
                .any(|problem| problem.contains("重复"))
        );
    }

    #[test]
    fn rejects_syntax_errors_without_panicking() {
        let error = parse_arch_spec("version = [").expect_err("语法错误");
        assert!(error.to_string().contains("解析失败"));
    }

    #[test]
    fn bootstrap_v2_spec_preserves_all_allowances() {
        let spec =
            parse_arch_spec(include_str!("../../../../karta.arch.toml")).expect("本仓 v2 配置");
        assert_eq!(
            spec.domains.len(),
            31,
            "18 个仓级领域 + core/parsers 两个纯容器 + 11 个前端域（契约/异步事件已并入统一 flow）"
        );
        assert_eq!(
            spec.allow.len(),
            73,
            "统一 Flow 移除契约/异步事件独立域及过期授权后，数据模型/业务流程等仍保留 api/state/layout/shell 真实授权"
        );
        // 旧 ReflexionView 删除后业务域视图不再运行时依赖 api，不再保留过期授权。
        assert!(
            !spec.allows_dependency("web_domains", "web_api", Relation::ManifestDep),
            "web_domains 不得重新授权已无运行时依赖的 web_api"
        );
        // 6 个语言解析器恢复原有四层白名单：禁止依赖 view，且各自只允许 model/index/analysis/treesitter。
        for parser in ["rust", "js", "python", "go", "java", "cpp"] {
            assert!(
                !spec.allows_dependency(parser, "view", Relation::ManifestDep),
                "{parser} 不得被授权依赖 view"
            );
            assert!(
                !spec.allows_dependency(parser, "core", Relation::ManifestDep),
                "{parser} 不得直接依赖纯分组容器 core"
            );
            for target in ["model", "index", "analysis", "treesitter"] {
                assert!(
                    spec.allows_dependency(parser, target, Relation::ManifestDep),
                    "{parser} 应保留对 {target} 的原始授权"
                );
            }
        }
        assert!(!spec.allows_file_dependency(
            "mcp",
            "artifacts",
            "crates/karta-artifacts/src/lib.rs",
            Relation::ManifestDep,
        ));
        assert!(spec.allows_file_dependency(
            "artifacts",
            "index",
            "crates/karta-index/src/lib.rs",
            Relation::HasField,
        ));
        assert!(spec.allows_file_dependency(
            "cli",
            "rust",
            "crates/karta-rust/src/lib.rs",
            Relation::ManifestDep,
        ));
        assert!(!spec.allows_file_dependency(
            "index",
            "analysis",
            "crates/karta-analysis/src/query.rs",
            Relation::Calls,
        ));
    }

    #[test]
    fn sha256_and_lossless_preview_match_standard_and_preserve_comments() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let current = r#"# 顶部中文注释
version = 2
mode = "allowlist"

# core 的键序不能变
[domains.core]
label = "核心"
include_globs = ["core/**"]

# web 注释
[domains.web]
include_globs = ["web/**"]
"#;
        let patch = ArchPatchPlan {
            domains: vec![ArchDomainPatch {
                id: "web".into(),
                pinned_files: Some(vec!["web/src/special.rs".into()]),
                locked: Some(true),
                ..ArchDomainPatch::default()
            }],
            ..ArchPatchPlan::default()
        };
        let preview = preview_arch_patch(Some(current), &patch).expect("预览");
        assert!(preview.next_toml.contains("# 顶部中文注释"));
        assert!(preview.next_toml.contains(
            "# core 的键序不能变\n[domains.core]\nlabel = \"核心\"\ninclude_globs = [\"core/**\"]"
        ));
        assert!(preview.next_toml.contains("# web 注释"));
        assert!(preview.diff.contains("--- a/karta.arch.toml"));
        assert!(preview.diff.contains("+pinned_files"));
        assert_eq!(preview.sha256, sha256_hex(current.as_bytes()));
        parse_arch_spec(&preview.next_toml).expect("新配置合法");
    }

    #[test]
    fn atomic_apply_enforces_etag_and_reloads_spec() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join(ARCH_SPEC_FILE);
        std::fs::write(&path, VALID).expect("写配置");
        let patch = ArchPatchPlan {
            domains: vec![ArchDomainPatch {
                id: "web".into(),
                pinned_files: Some(vec!["web/src/App.tsx".into()]),
                ..ArchDomainPatch::default()
            }],
            ..ArchPatchPlan::default()
        };
        let conflict = apply_arch_patch_atomic(&path, "stale", &patch).expect_err("旧 ETag");
        assert!(matches!(conflict, KartaError::PreconditionFailed(_)));
        let etag = sha256_hex(VALID.as_bytes());
        let applied = apply_arch_patch_atomic(&path, &etag, &patch).expect("原子写回");
        assert_eq!(
            applied.bytes,
            std::fs::metadata(&path).expect("元数据").len() as usize
        );
        assert_eq!(applied.spec.domains.len(), 2);
        assert!(
            applied
                .spec
                .domain("web")
                .is_some_and(|domain| domain.pins("web/src/App.tsx"))
        );
        assert_eq!(
            applied.sha256,
            sha256_hex(std::fs::read(&path).expect("读回").as_slice())
        );
    }

    #[test]
    fn missing_spec_is_not_an_error() {
        let directory = tempfile::tempdir().expect("临时目录");
        assert!(find_arch_spec(directory.path()).is_none());
    }

    /// 增量改派夹具：`order` 声明在**前**且持有历史 pin，`billing` 另有一条无关 pin。
    const INCREMENTAL: &str = r#"
version = 2
mode = "allowlist"

# 先声明的域持有历史 pin，增量改派必须能把它摘掉
[domains.order]
include_globs = ["src/order/**"]
pinned_files = ["src/order/keep.rs", "src/order/legacy.rs"]

[domains.billing]
pinned_files = ["src/billing/old.rs"]

[domains.user]
include_globs = ["src/user/**"]
"#;

    fn assignment(file: &str, target: &str) -> DomainAssignment {
        DomainAssignment {
            file: file.to_string(),
            target: target.to_string(),
            locked: None,
        }
    }

    #[test]
    fn incremental_patch_merges_target_pins_and_removes_the_moved_file_elsewhere() {
        let patch = human_patch(&[assignment("src/order/legacy.rs", "billing")]);
        assert_eq!(patch.mode, ArchPatchMode::Incremental);
        let preview = preview_arch_patch(Some(INCREMENTAL), &patch).expect("增量预览");
        let spec = parse_arch_spec(&preview.next_toml).expect("新配置合法");

        // 目标域：历史 pin 与新 pin 合并、去重、稳定排序。
        assert_eq!(
            spec.domain("billing").expect("billing").pinned_files,
            ["src/billing/old.rs", "src/order/legacy.rs"]
        );
        // 旧域：历史 pin 保留，只摘掉被改派文件。
        assert_eq!(
            spec.domain("order").expect("order").pinned_files,
            ["src/order/keep.rs"]
        );
        // 声明序在前也拦不住改派：`domain_of` 先按跨域 pin 命中 billing。
        assert_eq!(
            spec.domain_of("src/order/legacy.rs")
                .map(|domain| domain.id.as_str()),
            Some("billing")
        );
        assert_eq!(
            spec.domain_of("src/order/keep.rs")
                .map(|domain| domain.id.as_str()),
            Some("order"),
            "未被改派的历史 pin 必须继续生效"
        );
        // 无关域的文本逐字节保留；目标域也不会凭空长出一条 glob。
        assert!(
            preview
                .next_toml
                .contains("[domains.user]\ninclude_globs = [\"src/user/**\"]")
        );
        assert!(
            spec.domain("billing")
                .expect("billing")
                .include_globs
                .is_empty()
        );
    }

    #[test]
    fn incremental_patch_removes_the_moved_file_from_every_other_domain() {
        let current = r#"
version = 2
mode = "allowlist"

[domains.alpha]
pinned_files = ["src/alpha/keep.rs", "src/shared/legacy.rs"]

[domains.beta]
pinned_files = ["src/beta/keep.rs", "src/shared/legacy.rs"]

[domains.gamma]
include_globs = ["src/gamma/**"]
"#;
        let patch = human_patch(&[assignment("src/shared/legacy.rs", "gamma")]);
        let preview = preview_arch_patch(Some(current), &patch).expect("增量预览");
        let spec = parse_arch_spec(&preview.next_toml).expect("合法");
        // 同一文件的每一处旧 pin 都必须摘掉，不能只处理第一个命中的域。
        assert_eq!(
            spec.domain("alpha").expect("alpha").pinned_files,
            ["src/alpha/keep.rs"]
        );
        assert_eq!(
            spec.domain("beta").expect("beta").pinned_files,
            ["src/beta/keep.rs"]
        );
        assert_eq!(
            spec.domain("gamma").expect("gamma").pinned_files,
            ["src/shared/legacy.rs"]
        );
        assert_eq!(
            spec.domain_of("src/shared/legacy.rs")
                .map(|domain| domain.id.as_str()),
            Some("gamma")
        );
    }

    #[test]
    fn incremental_patch_supports_swapping_two_files_between_domains() {
        let patch = human_patch(&[
            assignment("src/order/legacy.rs", "billing"),
            assignment("src/billing/old.rs", "order"),
        ]);
        let preview = preview_arch_patch(Some(INCREMENTAL), &patch).expect("交换改派预览");
        let spec = parse_arch_spec(&preview.next_toml).expect("合法");
        assert_eq!(
            spec.domain("order").expect("order").pinned_files,
            ["src/billing/old.rs", "src/order/keep.rs"]
        );
        assert_eq!(
            spec.domain("billing").expect("billing").pinned_files,
            ["src/order/legacy.rs"]
        );
        assert_eq!(
            spec.domain_of("src/order/legacy.rs")
                .map(|domain| domain.id.as_str()),
            Some("billing")
        );
        assert_eq!(
            spec.domain_of("src/billing/old.rs")
                .map(|domain| domain.id.as_str()),
            Some("order")
        );
    }

    #[test]
    fn incremental_patch_is_a_no_op_for_an_unmoved_file() {
        // 文件已经在目标域且其它域没有 pin：合并结果与原文一致，不该产生多余 diff。
        let current = "version = 2\n[domains.billing]\npinned_files = [\"src/billing/old.rs\"]\n";
        let patch = human_patch(&[assignment("src/billing/old.rs", "billing")]);
        let preview = preview_arch_patch(Some(current), &patch).expect("增量预览");
        let spec = parse_arch_spec(&preview.next_toml).expect("合法");
        assert_eq!(
            spec.domain("billing").expect("billing").pinned_files,
            ["src/billing/old.rs"]
        );
    }

    #[test]
    fn replace_mode_overwrites_pinned_files_instead_of_merging() {
        // 旧客户端（或手写补丁）不带 `mode`：保持“出现即覆盖”的历史语义。
        let patch: ArchPatchPlan = serde_json::from_str(
            r#"{"domains":[{"id":"order","pinned_files":["src/order/fresh.rs"]}]}"#,
        )
        .expect("旧客户端补丁");
        assert_eq!(patch.mode, ArchPatchMode::Replace);
        let preview = preview_arch_patch(Some(INCREMENTAL), &patch).expect("预览");
        let spec = parse_arch_spec(&preview.next_toml).expect("合法");
        assert_eq!(
            spec.domain("order").expect("order").pinned_files,
            ["src/order/fresh.rs"],
            "全量替换语义不合并历史 pin"
        );
        assert_eq!(
            spec.domain("billing").expect("billing").pinned_files,
            ["src/billing/old.rs"],
            "全量替换语义不会顺手到其它域摘 pin"
        );
    }

    #[test]
    fn full_compression_patch_clears_stale_globs_and_pins() {
        let current = r#"
version = 2
mode = "allowlist"

# 历史残留规则必须被全量压缩覆盖
[domains.order]
include_globs = ["legacy/**"]
exclude_globs = ["src/order/old_*.rs"]
pinned_files = ["src/order/stale.rs"]
"#;
        let patch = compress_full_assignments(&[
            assignment("src/order/a.rs", "order"),
            assignment("src/order/b.rs", "order"),
        ]);
        assert_eq!(patch.mode, ArchPatchMode::Replace);
        let preview = preview_arch_patch(Some(current), &patch).expect("全量预览");
        let spec = parse_arch_spec(&preview.next_toml).expect("合法");
        let order = spec.domain("order").expect("order");
        // 两个文件 100% 同域 ⇒ 折叠成一条 `src/order/**`，旧 glob 与旧 pin 一律清空。
        assert_eq!(order.include_globs, ["src/order/**"]);
        assert!(order.exclude_globs.is_empty(), "旧 exclude 必须被覆盖");
        assert!(order.pinned_files.is_empty(), "旧 pin 必须被覆盖");
    }

    #[test]
    fn temporary_files_are_unique_and_carry_pid_and_sequence() {
        let directory = tempfile::tempdir().expect("临时目录");
        let (first, first_file) =
            create_temporary(directory.path(), ARCH_SPEC_FILE).expect("第一个临时文件");
        let (second, second_file) =
            create_temporary(directory.path(), ARCH_SPEC_FILE).expect("第二个临时文件");
        drop((first_file, second_file));
        assert_ne!(first, second, "同名临时文件会让并发写回互相踩踏");
        for path in [&first, &second] {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .expect("文件名");
            assert!(
                name.starts_with(&format!(".{ARCH_SPEC_FILE}.{}.", std::process::id())),
                "{name}"
            );
            assert!(name.ends_with(".tmp"), "{name}");
        }
    }

    #[test]
    fn residual_temporary_files_do_not_block_atomic_apply() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join(ARCH_SPEC_FILE);
        std::fs::write(&path, VALID).expect("写配置");
        // 模拟异常退出留下的临时文件：占用接下来的一连串序号。
        let start = TEMPORARY_SEQUENCE.load(Ordering::Relaxed);
        for offset in 0..32 {
            let stale = directory
                .path()
                .join(temporary_name(ARCH_SPEC_FILE, start + offset));
            std::fs::write(stale, "stale").expect("残留临时文件");
        }
        let patch = ArchPatchPlan {
            domains: vec![ArchDomainPatch {
                id: "web".into(),
                pinned_files: Some(vec!["web/src/App.tsx".into()]),
                ..ArchDomainPatch::default()
            }],
            ..ArchPatchPlan::default()
        };
        let etag = sha256_hex(VALID.as_bytes());
        let applied =
            apply_arch_patch_atomic(&path, &etag, &patch).expect("残留临时文件不该永久阻塞写回");
        assert_eq!(
            applied.sha256,
            sha256_hex(std::fs::read(&path).expect("读回").as_slice())
        );
        // 写回自己的临时文件已被 rename 换成正式文件，只剩模拟的历史残留。
        let leftovers = std::fs::read_dir(directory.path())
            .expect("列目录")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 32, "写回不得新增残留临时文件");
    }

    #[test]
    fn apply_resolves_dot_segments_inside_the_stated_parent() {
        let directory = tempfile::tempdir().expect("临时目录");
        std::fs::create_dir_all(directory.path().join("nested")).expect("子目录");
        let escaped = directory
            .path()
            .join("nested")
            .join("..")
            .join(ARCH_SPEC_FILE);
        let patch = ArchPatchPlan {
            domains: vec![ArchDomainPatch {
                id: "web".into(),
                pinned_files: Some(vec!["web/src/App.tsx".into()]),
                ..ArchDomainPatch::default()
            }],
            ..ArchPatchPlan::default()
        };
        // 缺文件 ⇒ 期望 `new`；`nested/..` 规范成父目录后写入同一份 `karta.arch.toml`。
        let applied = apply_arch_patch_atomic(&escaped, "new", &patch).expect("原子创建");
        assert!(applied.spec.domain("web").is_some());
        assert!(directory.path().join(ARCH_SPEC_FILE).is_file());
        assert!(
            !directory
                .path()
                .join("nested")
                .join(ARCH_SPEC_FILE)
                .exists()
        );
    }
}
