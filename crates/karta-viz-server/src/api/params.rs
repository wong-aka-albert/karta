//! API 共享查询参数、错误响应与路径边界。

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use karta_analysis::resolve_target;
use karta_model::filter::FilterOptions;
use karta_model::{Provenance, Relation};

use crate::bridge::{ApiError, Bridge, VizSnapshot};

/// 查询串里的非空字符串参数。
pub(super) fn non_empty(query: &Query, key: &str) -> Option<String> {
    query
        .get(key)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

#[derive(Default)]
pub(super) struct Query(BTreeMap<String, Vec<String>>);

impl Query {
    pub(super) fn parse(raw: &str) -> Result<Self, ApiError> {
        let mut values = BTreeMap::new();
        for pair in raw.split('&').filter(|pair| !pair.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let key = percent_decode(key)?;
            let value = percent_decode(value)?;
            values.entry(key).or_insert_with(Vec::new).push(value);
        }
        Ok(Self(values))
    }

    pub(super) fn get(&self, key: &str) -> Option<&str> {
        self.0
            .get(key)
            .and_then(|values| values.last())
            .map(String::as_str)
    }

    pub(super) fn required(&self, key: &str) -> Result<&str, ApiError> {
        self.get(key)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ApiError::new(400, format!("缺少参数 {key}")))
    }

    pub(super) fn usize(&self, key: &str, default: usize) -> Result<usize, ApiError> {
        self.get(key)
            .filter(|value| !value.is_empty())
            .map(|value| {
                value
                    .parse::<usize>()
                    .map_err(|_| ApiError::new(400, format!("{key} 必须是非负整数")))
            })
            .unwrap_or(Ok(default))
    }

    pub(super) fn flag(&self, key: &str) -> bool {
        self.get(key)
            .is_some_and(|value| matches!(value, "1" | "true" | "yes" | "on"))
    }

    pub(super) fn flag_or(&self, key: &str, default: bool) -> bool {
        self.get(key).map_or(default, |_| self.flag(key))
    }

    pub(super) fn relations(&self, default: Vec<Relation>) -> Vec<Relation> {
        let Some(raw) = self.get("relations") else {
            return default;
        };
        let relations: Vec<Relation> = raw
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(Relation::from_token)
            .collect();
        if relations.is_empty() {
            default
        } else {
            relations
        }
    }
}

impl Bridge {
    pub(super) fn resolve(&self, snapshot: &VizSnapshot, value: &str) -> Result<String, ApiError> {
        resolve_target(&snapshot.graph, value)
            .map_err(|error| ApiError::new(400, error.to_string()))
    }
}

pub(super) fn filters(
    query: &Query,
    mut defaults: FilterOptions,
) -> Result<FilterOptions, ApiError> {
    if query.get("hide_tests").is_some() {
        defaults.hide_tests = query.flag("hide_tests");
    }
    if query.get("extracted_only").is_some() {
        defaults.extracted_only = query.flag("extracted_only");
    }
    if query.get("include_type_only").is_some() {
        defaults.include_type_only = query.flag("include_type_only");
    }
    if query.get("include_build_dev").is_some() {
        defaults.include_build_dev = query.flag("include_build_dev");
    }
    if let Some(raw) = query.get("min_provenance") {
        defaults.min_provenance = Some(match raw {
            "exact_compiler" => Provenance::ExactCompiler,
            "contract_anchored" => Provenance::ContractAnchored,
            "static_normalized" => Provenance::StaticNormalized,
            "heuristic_ast" => Provenance::HeuristicAst,
            "speculative" => Provenance::Speculative,
            _ => {
                return Err(ApiError::new(
                    400,
                    "min_provenance 仅支持 exact_compiler/contract_anchored/static_normalized/heuristic_ast/speculative",
                ));
            }
        });
    }
    defaults.relations = query.relations(defaults.relations);
    Ok(defaults)
}

pub(super) fn safe_relative(file: &str) -> Result<PathBuf, ApiError> {
    if file.is_empty()
        || file.starts_with('/')
        || Path::new(file).is_absolute()
        || file.as_bytes().get(1) == Some(&b':')
    {
        return Err(ApiError::new(403, "路径必须是工作区内的相对路径"));
    }
    let mut relative = PathBuf::new();
    for component in Path::new(file).components() {
        match component {
            Component::Normal(part) => relative.push(part),
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(ApiError::new(403, "路径包含逃逸或绝对前缀"));
            }
        }
    }
    Ok(relative)
}

pub(super) fn percent_decode(value: &str) -> Result<String, ApiError> {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                output.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = |byte| (byte as char).to_digit(16);
                let Some(high) = hex(bytes[index + 1]) else {
                    return Err(ApiError::new(400, "URL 百分号编码无效"));
                };
                let Some(low) = hex(bytes[index + 2]) else {
                    return Err(ApiError::new(400, "URL 百分号编码无效"));
                };
                output.push(((high << 4) | low) as u8);
                index += 3;
            }
            b'%' => return Err(ApiError::new(400, "URL 百分号编码无效")),
            byte => {
                output.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(output).map_err(|_| ApiError::new(400, "URL 编码不是 UTF-8"))
}
