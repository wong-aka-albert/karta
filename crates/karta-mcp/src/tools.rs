//! MCP 工具契约入口与调度。
//!
//! 本文件只保留契约层,重实现与单元测试在子目录:
//! - [`definitions`] —`tools/list` 返回的工具 schema(19 个);
//! - [`call`] —按工具名分发(分发臂里的裸函数名是契约提取器的 `handled_by` 来源,
//!   所以必须留在本文件且不能写成 `query::xxx(...)`);
//! - [`ToolError`] —工具级错误(以 `isError: true` 返回,不是协议错误);
//! - 18 个一行委托的薄入口函数(`query::*` / `views::*`);
//! - 共享基础设施:`hints`(空结果口径)、`add_notes`、`graph`、`resolve`、
//!   `json_text` / `ui_json_text`、参数读取(`required_str` / `optional_usize` /
//!   `optional_text` / `strict_text_argument` / `argument_tokens` / `split_tokens`)、
//!   `check_root`、`normalize_path`。
//!
//! 子模块分工:
//! - `query` —查询/状态类 10 个工具(find_symbol、callers/callees、trace_path、impact、
//!   symbol_context、code_map、graph_stats、import_cycles、status、refresh);
//! - `views` —视图/治理/导出类 8 个工具(architecture、entry_flow、domain_model、
//!   query_contracts、query_tables、query_architecture_check、query_events、export_diagram)
//!   与只读装配辅助;
//! - `tests` —单元测试(仅 `cfg(test)`)。
//!
//! 工具面只暴露"任务级"查询(找符号、谁调用、影响面、仓库地图),不暴露整张图;
//! 所有结果带 `file:line`,并受 `limit`/`budget` 约束。

mod query;
mod views;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use karta_core::{Graph, Node, NodeKind, ResolveError, resolve_target};
use serde_json::{Value, json};

use crate::micro;
use crate::protocol;
use crate::service::GraphService;

/// 工具级错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError {
    /// 稳定错误码(给调用方分支,不看 message)。
    pub code: String,
    /// 人类可读错误。
    pub message: String,
}

impl ToolError {
    fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: "INVALID_ARGUMENT".into(),
            message: message.into(),
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self {
            code: "NOT_FOUND".into(),
            message: message.into(),
        }
    }

    fn ambiguous(message: impl Into<String>) -> Self {
        Self {
            code: "AMBIGUOUS".into(),
            message: message.into(),
        }
    }

    fn internal(error: impl std::fmt::Display) -> Self {
        Self {
            code: "INTERNAL".into(),
            message: error.to_string(),
        }
    }

    /// 工作区尚未建索引:`NotFound` 不是故障,要给下一步动作而不是 `isError: true`。
    fn graph_missing(message: impl Into<String>) -> Self {
        Self {
            code: "GRAPH_MISSING".into(),
            message: message.into(),
        }
    }

    /// 业务层可恢复状态(未建索引 / 未命中 / 符号歧义)不应以 `isError: true` 触发宿主弃用。
    pub fn is_recoverable(&self) -> bool {
        matches!(
            self.code.as_str(),
            "NOT_FOUND" | "AMBIGUOUS" | "GRAPH_MISSING"
        )
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "[{}] {}", self.code, self.message)
    }
}

/// `tools/list` 的 result 里的 `tools` 数组。
pub fn definitions() -> Value {
    let mut definitions = json!([
        {
            "name": "find_symbol",
            "description": "按符号名/ID/文件路径查找定义。知道符号名时优先于 grep;找任意文本/注释用 grep。返回 JSON {hits:[{id,label,kind,file,line,end_line,signature,score}]}。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "符号名、节点 ID 或路径片段" },
                    "kind": { "type": "string", "description": "可选:function/method/struct/enum/trait/module/file 等" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 }
                },
                "required": ["query"]
            }
        },
        {
            "name": "callers",
            "description": "列出一个符号的直接/间接调用者(反向 calls 边)。每项带 node_file:node_line 与 call_file:call_line。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": { "type": "string", "description": "符号名、节点 ID 或路径" },
                    "depth": { "type": "integer", "minimum": 1, "maximum": 4, "default": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 30 },
                    "format": {
                        "type": "string",
                        "enum": ["concise", "detailed"],
                        "default": "concise",
                        "description": "输出粒度：concise 为紧凑摘要（默认），detailed 额外附带节点 end_line、language 及文件内未解析引用（最多 10 条）"
                    }
                },
                "required": ["symbol"]
            }
        },
        {
            "name": "callees",
            "description": "列出一个符号调用了谁(正向 calls 边)。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": { "type": "string", "description": "符号名、节点 ID 或路径" },
                    "depth": { "type": "integer", "minimum": 1, "maximum": 4, "default": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 30 },
                    "format": {
                        "type": "string",
                        "enum": ["concise", "detailed"],
                        "default": "concise",
                        "description": "输出粒度：concise 为紧凑摘要（默认），detailed 额外附带节点 end_line、language 及文件内未解析引用（最多 10 条）"
                    }
                },
                "required": ["symbol"]
            }
        },
        {
            "name": "trace_path",
            "description": "追踪起点到终点的有向简单路径，最短路径优先；返回预算化路径子图，每条边保留 confidence 与 file:line。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from": { "type": "string", "description": "起点符号名、节点 ID 或文件路径" },
                    "to": { "type": "string", "description": "终点符号名、节点 ID 或文件路径" },
                    "depth": { "type": "integer", "minimum": 1, "maximum": 4, "default": 4 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50 },
                    "relations": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选:只走这些关系；缺省为 calls"
                    }
                },
                "required": ["from", "to"]
            }
        },
        {
            "name": "impact",
            "description": "评估改动一个或多个目标的波及面:沿 calls/imports/references/has_field/implements/inherits/uses/contains 反向遍历,返回受影响文件与节点。改过几个文件时把路径一次传进 targets,比逐个调用再合并更准也更快。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "符号名、节点 ID 或文件路径(单个目标)" },
                    "targets": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "多个目标(比如这次改过的文件);与 target 二选一,都给则合并"
                    },
                    "depth": { "type": "integer", "minimum": 1, "maximum": 4, "default": 2 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 50 },
                    "relations": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选:只走这些关系(calls/imports/references/has_field/implements/inherits/uses)"
                    },
                    "hide_tests": {
                        "type": "boolean",
                        "default": false,
                        "description": "可选:是否从结果中过滤测试代码"
                    },
                    "format": {
                        "type": "string",
                        "enum": ["concise", "detailed"],
                        "default": "concise",
                        "description": "输出粒度：concise 为紧凑摘要（默认），detailed 额外附带节点 end_line、language 及文件内未解析引用（最多 10 条）"
                    }
                },
                "required": []
            }
        },
        {
            "name": "symbol_context",
            "description": "单次调用获取符号的定义位置、签名、作用域、双向多关系上下文(calls/references/has_field/implements/inherits)与本文件未解析盲区提示。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": { "type": "string", "description": "符号名、节点 ID 或路径" },
                    "hops_in": { "type": "integer", "minimum": 0, "maximum": 2, "default": 1 },
                    "hops_out": { "type": "integer", "minimum": 0, "maximum": 2, "default": 1 },
                    "relations": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选:过滤边关系(calls/references/has_field/implements/inherits/imports/uses)"
                    },
                    "hide_tests": { "type": "boolean", "default": false, "description": "可选:是否隐藏测试邻域" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 40 },
                    "format": {
                        "type": "string",
                        "enum": ["concise", "detailed"],
                        "default": "concise",
                        "description": "输出粒度：concise 为紧凑摘要（默认），detailed 额外附带节点 end_line、language 及文件内未解析引用（最多 10 条）"
                    }
                },
                "required": ["symbol"]
            }
        },
        {
            "name": "architecture",
            "description": "返回模块/crate 分层拓扑(topo_layer、跨组聚合边、循环反馈边与孤立组)；同时传入 src 与 dst 时下钻两模块之间的精确引用证据。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "expanded": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选:展开指定分组路径到内部文件"
                    },
                    "src": { "type": "string", "description": "可选:与 dst 成对传入，查看两模块/文件间的精确贡献引用" },
                    "dst": { "type": "string", "description": "可选:目标模块/文件路径" },
                    "hide_tests": { "type": "boolean", "default": true },
                    "include_type_only": { "type": "boolean", "default": false, "description": "是否纳入纯类型依赖" },
                    "tree_mode": { "type": "string", "enum": ["physical", "logical_domain"], "default": "physical", "description": "物理包树或逻辑业务域树" },
                    "cycle_report": { "type": "boolean", "default": false, "description": "附带双层 SCC 归因与 MFAS 拆环报告" },
                    "reduce": { "type": "boolean", "default": false, "description": "传递约简，折叠跨层冗余边" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50 }
                }
            }
        },
        {
            "name": "code_map",
            "description": "紧凑的仓库地图:按 crate/顶层目录分组,列文件数、符号数与最相关符号(按度数)。任务开始时用来定位。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "budget": { "type": "integer", "minimum": 200, "maximum": 8000, "default": 1200,
                                "description": "近似 token 预算;越大分组/符号越多" }
                }
            }
        },
        {
            "name": "graph_stats",
            "description": "图统计:节点/边/文件数,按种类、关系、置信度分组。",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "import_cycles",
            "description": "检测文件级循环导入(强连通分量)。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "max": { "type": "integer", "minimum": 1, "maximum": 200, "default": 20 }
                }
            }
        },
        {
            "name": "status",
            "description": "索引状态:ready/missing、文件/节点/边数、生成时间、警告。",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "refresh",
            "description": "从磁盘重新加载图文件(重新 index 后调用)。",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "entry_flow",
            "description": "展开业务入口的请求生命周期:HTTP/RPC/MCP 端点、事件通道或函数/方法皆可。无 entry 时按 EntryKind 置顶返回最多 15 个确定性候选(端点/事件在前)。默认 mode=decision_tree 只回低 Token 缩进决策树 + 紧凑 outcome_matrix(状态码/守卫/读写/副作用),不倒整张节点 JSON;mode=side_effects 只回副作用切片,mode=full_json 才给完整 BusinessFlowView。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entry": { "type": "string", "description": "可选:任意函数/方法、HTTP/RPC/MCP 端点或事件通道的名字、完整 ID 或路径；缺省只列入口候选" },
                    "mode": {
                        "type": "string",
                        "enum": ["decision_tree", "outcome_matrix", "side_effects", "full_json"],
                        "default": "decision_tree",
                        "description": "输出形态：decision_tree(默认，缩进决策树+终态矩阵)/outcome_matrix(只给终态矩阵)/side_effects(只给副作用切片)/full_json(完整视图)"
                    },
                    "include_callers": { "type": "boolean", "default": true, "description": "端点入口是否串联前端 calls_endpoint 发起函数(含请求/响应拦截器)" },
                    "expanded": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选:强制展开的纯工具函数 ID(默认按摘要折叠)"
                    },
                    "lane_granularity": { "type": "string", "enum": ["group", "file"], "default": "group" },
                    "max_depth": { "type": "integer", "minimum": 1, "maximum": 8, "default": 4 },
                    "max_steps": { "type": "integer", "minimum": 10, "maximum": 200, "default": 60 },
                    "hide_tests": { "type": "boolean", "default": true },
                    "collapse_same_lane": { "type": "boolean", "default": false, "description": "折叠不含跨泳道后代的纯同泳道包装" },
                    "collapse_fanout_over": { "type": "integer", "minimum": 0, "maximum": 10000, "default": 25, "description": "高入度公共工具停展阈值；0 关闭" }
                }
            }
        },
        {
            "name": "domain_model",
            "description": "返回预算化领域类型视图：字段组合 has_field、实现 implements、继承 inherits 与可选签名引用；支持顶层分组作用域和脚手架/孤立类型降噪，不返回整图。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string", "description": "可选:顶层分组路径，如 crates/karta-core" },
                    "limit": { "type": "integer", "minimum": 10, "maximum": 150, "default": 50 },
                    "hide_tests": { "type": "boolean", "default": true },
                    "hide_isolated": { "type": "boolean", "default": true },
                    "hide_scaffolding": { "type": "boolean", "default": true },
                    "include_signature_refs": { "type": "boolean", "default": false, "description": "是否展示低优先级 references 签名边" }
                }
            }
        },
        {
            "name": "query_contracts",
            "description": "查询接口契约与跨端通信：HTTP/RPC/MCP 端点及健康态(已联通/悬空调用/无站内调用)、调用方与处理方 file:line；端点与每侧参与方都有预算上限，不返回整图。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "protocol": {
                        "oneOf": [
                            { "type": "string", "enum": ["http", "rpc", "mcp"] },
                            { "type": "array", "items": { "type": "string", "enum": ["http", "rpc", "mcp"] } }
                        ],
                        "description": "可选:协议过滤；单值或数组，缺省表示全部"
                    },
                    "health": {
                        "oneOf": [
                            { "type": "string", "enum": ["connected", "dangling_client", "orphan_server"] },
                            { "type": "array", "items": { "type": "string", "enum": ["connected", "dangling_client", "orphan_server"] } }
                        ],
                        "description": "可选:健康态过滤；单值或数组，缺省表示全部"
                    },
                    "path_prefix": { "type": "string", "description": "可选:路径或端点名前缀，如 /api/" },
                    "scope": { "type": "string", "description": "可选:调用方/处理方或端点定义所在文件与顶层分组前缀" },
                    "limit": { "type": "integer", "minimum": 10, "maximum": 200, "default": 40 },
                    "hide_tests": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "query_tables",
            "description": "查询数据表读写所有权与局部外键邻域：按顶层业务分组判定单域持有/多域共写/只读/隐式表(代码有读写但无 DDL)，每张表列出读/写方与外键的 file:line(readers/writers 的 file:line 是读/写发生处)；传 table 得到该表完整所有权 + 1 跳外键邻域。参与方与外键都有预算上限，不返回整图。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "table": { "type": "string", "description": "可选:单表查询(table:orders 或 orders)，附带 1 跳外键邻域" },
                    "scope": { "type": "string", "description": "可选:表定义或读/写方所在文件与顶层分组前缀" },
                    "shared_writes_only": { "type": "boolean", "default": false, "description": "可选:只看被 2 个及以上顶层分组共写的表" },
                    "limit": { "type": "integer", "minimum": 10, "maximum": 200, "default": 40 },
                    "hide_tests": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "query_domain_files",
            "description": "查询图 2 业务领域文件。传 domain 返回该域预算化文件列表、四边界角色、置信度、五信号 Provenance、封装泄露与推荐读入口；不传 domain 返回全域摘要、V-measure/DoS/DoF 和低置信统计。include_shared=true 时才展开 SharedKernel/SharedContract/Infra/Unassigned。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "domain": { "type": "string", "description": "可选:业务域 ID；include_shared=true 时也接受 dock ID" },
                    "include_roles": { "type": "boolean", "default": true },
                    "include_shared": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 40 }
                },
                "required": []
            }
        },
        {
            "name": "query_architecture_check",
            "description": "架构红线与业务域聚类。mode=cluster 返回确定性加权 Leiden 业务域(内聚度/耦合边/物理目录错位候选与真实 file:line 证据);mode=reflexion 读取工作区 karta.arch.toml,按 allowlist/denylist 规则做四态校验(一致/违规/缺失/未归档),每条违规带原因与调用处;mode=proposed 是动笔前的拟议依赖预检:判定是否违背规则、是否会在模块级成环,并推荐最多 3 个合法中转模块。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["cluster", "reflexion", "proposed"], "default": "cluster" },
                    "from": { "type": "string", "description": "mode=proposed 必填：起点模块 ID 或工作区相对路径" },
                    "to": { "type": "string", "description": "mode=proposed 必填：终点模块 ID 或工作区相对路径" },
                    "relation": { "type": "string", "description": "mode=proposed 可选：拟议关系（imports/calls/calls_endpoint/writes_table 等规范短名）" },
                    "resolution": { "type": "number", "minimum": 0.4, "maximum": 2.5, "default": 1.0, "description": "可选:聚类分辨率 γ,越大越细粒度" },
                    "scope": { "type": "string", "description": "可选:reflexion 的模块 ID 或文件路径前缀" },
                    "violations_only": { "type": "boolean", "default": false, "description": "可选:reflexion 只返回违规边" },
                    "hide_isolated": { "type": "boolean", "default": true },
                    "min_cluster_size": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 2 },
                    "hide_tests": { "type": "boolean", "default": true },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 60 }
                }
            }
        },
        {
            "name": "query_events",
            "description": "查询异步事件流：发布方 → 事件通道 → 消费方的三段投影，按通道给出健康态(connected/unconsumed/orphan_consumer)、协议家族(kafka/amqp/nats/redis/bus)与发布/消费计数，每条边带发布处/订阅处的 file:line。支持按协议家族、健康态、topic 前缀与文件/分组作用域过滤；参与方与通道都有预算上限，不返回整图。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "broker": { "type": "string", "description": "可选:kafka/amqp/nats/redis/bus，也接受逗号串或数组" },
                    "health": { "type": "string", "description": "可选:connected/unconsumed/orphan_consumer，也接受逗号串或数组" },
                    "topic_prefix": { "type": "string", "description": "可选:topic 前缀，如 order." },
                    "scope": { "type": "string", "description": "可选:发布方/消费方或通道定义所在文件与顶层分组前缀" },
                    "limit": { "type": "integer", "minimum": 10, "maximum": 200, "default": 100 },
                    "hide_tests": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "export_diagram",
            "description": "把任一视图导出成工程图 DSL(Mermaid / D2 / LikeC4),供 agent 在写设计文档、PR 总结时直接粘贴。视图口径与工作台完全一致(复用同一份投影,不重新过滤/排序),出口预算 ≤300 节点/≤800 边,超限在首行注释标 TRUNCATED。只读纯文本,不写磁盘。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "view": {
                        "type": "string",
                        "enum": ["architecture", "flow", "domain", "butterfly", "path", "dsm", "treemap", "contracts", "data_model", "reflexion", "events"],
                        "description": "要导出的视图(11 个之一)"
                    },
                    "format": { "type": "string", "enum": ["mermaid", "d2", "likec4"], "default": "mermaid" },
                    "focus": { "type": "string", "description": "可选:执行流入口 / 蝴蝶流焦点 / 路径起点" },
                    "to": { "type": "string", "description": "可选:路径终点(仅 path)" },
                    "scope": { "type": "string", "description": "可选:领域模型/数据模型作用域前缀" },
                    "mode": { "type": "string", "enum": ["ownership", "erd"], "description": "可选:数据模型模式" },
                    "reduce": { "type": "boolean", "description": "可选:架构图折叠无关目录" },
                    "expand": { "type": "string", "description": "可选:架构图展开的容器,逗号分隔" },
                    "topic_prefix": { "type": "string", "description": "可选:事件 topic 前缀" },
                    "depth": { "type": "integer", "minimum": 1, "maximum": 8 },
                    "hops_in": { "type": "integer", "minimum": 1, "maximum": 3 },
                    "hops_out": { "type": "integer", "minimum": 1, "maximum": 3 },
                    "max_nodes": { "type": "integer", "minimum": 1, "maximum": 300, "default": 300 },
                    "max_edges": { "type": "integer", "minimum": 1, "maximum": 800, "default": 800 },
                    "title": { "type": "string", "description": "可选:图标题" }
                },
                "required": ["view"]
            }
        }
    ]);
    for tool in definitions.as_array_mut().into_iter().flatten() {
        let name = tool["name"].as_str().unwrap_or_default();
        let ui_tool = micro::UI_TOOLS.contains(&name);
        if let Some(object) = tool.as_object_mut() {
            if ui_tool {
                object.insert("_meta".into(), micro::definition_meta());
            }
            // 20 个工具都不写工作区源码:`refresh` 只把磁盘图文件重载进内存,
            // 所以统一标只读 + 幂等 + 非破坏 + 不开外部世界。
            object.insert(
                "annotations".into(),
                json!({
                    "readOnlyHint": true,
                    "idempotentHint": true,
                    "destructiveHint": false,
                    "openWorldHint": false
                }),
            );
        }
    }
    definitions
}

/// 首轮精简核心面暴露的 10 个高正交工具名。
pub const CORE_TOOLS: [&str; 10] = [
    "find_symbol",
    "symbol_context",
    "impact",
    "trace_path",
    "code_map",
    "query_contracts",
    "query_tables",
    "query_domain_files",
    "query_architecture_check",
    "status",
];

/// MCP `tools/list` 暴露的工具档位。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Toolset {
    /// 首轮精简核心面(10 个高正交工具,控 Schema token 预算)。
    Core,
    /// 全量 20 个工具(默认库行为,兼容历史客户端)。
    #[default]
    Full,
}

/// 按档位返回 `tools/list` 的工具数组;顺序始终跟随 [`definitions`] 的声明顺序。
///
/// 档位只收敛 `tools/list`,不限制 `tools/call`:旧 Prompt 与内嵌微视图仍可调度全部工具。
pub fn definitions_for(toolset: Toolset) -> Value {
    let all = definitions();
    match toolset {
        Toolset::Full => all,
        Toolset::Core => Value::Array(
            all.as_array()
                .map(|tools| {
                    tools
                        .iter()
                        .filter(|tool| {
                            tool["name"]
                                .as_str()
                                .is_some_and(|name| CORE_TOOLS.contains(&name))
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
        ),
    }
}

/// `tools/call` 的统一响应包装:可恢复状态转 `isError: false` 并给出下一步动作。
///
/// 未建索引 / 符号未命中 / 符号多义都是"这次没问到",不是服务坏了。用
/// `isError: true` 回它们会让 agent 判定工具不可用而整体放弃,所以这里换成
/// `status` + `code` + `next_step` 的引导体。
pub fn call_response(service: &GraphService, name: &str, args: &Value) -> Value {
    match call(service, name, args) {
        Ok(value) => value,
        Err(error) if error.is_recoverable() => {
            let (status, next_step) = match error.code.as_str() {
                "NOT_FOUND" => (
                    "not_found",
                    "先调用 find_symbol 按短名/文件片段搜索;若目标属于字符串配置或未覆盖语言,请改用 grep/rg。",
                ),
                "AMBIGUOUS" => (
                    "ambiguous",
                    "从 message 列出的候选中复制完整节点 ID(`<file>::<scope>::<name>`),重新调用本工具。",
                ),
                _ => (
                    "graph_missing",
                    "工作区尚未生成图索引:在终端执行 `karta index .` 后重试(当前可先用 grep/read 继续)。",
                ),
            };
            let payload = json!({
                "status": status,
                "code": &error.code,
                "message": &error.message,
                "next_step": next_step,
            });
            match serde_json::to_string(&payload) {
                Ok(text) => protocol::text_result(text, false),
                Err(_) => protocol::text_result(error.to_string(), false),
            }
        }
        Err(error) => protocol::text_result(error.to_string(), true),
    }
}

/// 查询入口的轻量脏检间隔:每 3 秒最多扫一次 size+mtime,不读源码内容。
const STALE_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(3);

/// 调度一次工具调用。
pub fn call(service: &GraphService, name: &str, args: &Value) -> Result<Value, ToolError> {
    // `refresh` 自己会重载图,不用在它前面再扫一遍。
    if name != "refresh" {
        service.refresh_stale_if_older_than(STALE_CHECK_INTERVAL);
    }
    check_arguments(name, args)?;
    check_root(service, args)?;
    match name {
        "find_symbol" => find_symbol(service, args),
        "callers" => walk_tool(service, args, WalkDirection::Callers),
        "callees" => walk_tool(service, args, WalkDirection::Callees),
        "trace_path" => trace_path_tool(service, args),
        "impact" => impact_tool(service, args),
        "symbol_context" => symbol_context_tool(service, args),
        "architecture" => architecture_tool(service, args),
        "code_map" => code_map_tool(service, args),
        "graph_stats" => graph_stats_tool(service),
        "import_cycles" => import_cycles_tool(service, args),
        "status" => status_tool(service),
        "refresh" => refresh_tool(service),
        "entry_flow" => entry_flow_tool(service, args),
        "domain_model" => domain_model_tool(service, args),
        "query_contracts" => query_contracts_tool(service, args),
        "query_tables" => query_tables_tool(service, args),
        "query_domain_files" => query_domain_files_tool(service, args),
        "query_architecture_check" => query_architecture_check_tool(service, args),
        "query_events" => query_events_tool(service, args),
        "export_diagram" => export_diagram_tool(service, args),
        _ => Err(ToolError::invalid(format!("未知工具: {name}"))),
    }
}

/// 参数名必须是真的:`code_map` 传了 `path` 却只接受 `budget` 时,静默忽略会让
/// 调用方(尤其 agent)以为过滤生效了,拿到的是全量结果还以为是对的。
fn check_arguments(name: &str, args: &Value) -> Result<(), ToolError> {
    let Some(provided) = args.as_object() else {
        return Ok(());
    };
    let definitions = definitions();
    let Some(tool) = definitions
        .as_array()
        .and_then(|all| all.iter().find(|tool| tool["name"] == name))
    else {
        return Ok(());
    };
    let Some(allowed) = tool["inputSchema"]["properties"].as_object() else {
        return Ok(());
    };
    let mut unknown: Vec<&str> = provided
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed.contains_key(*key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    let mut accepted: Vec<&str> = allowed.keys().map(String::as_str).collect();
    accepted.sort_unstable();
    Err(ToolError::invalid(format!(
        "未知参数 {};{name} 接受: {}",
        unknown.join(", "),
        if accepted.is_empty() {
            "无参数".to_string()
        } else {
            accepted.join(", ")
        }
    )))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WalkDirection {
    Callers,
    Callees,
}

/// 工具响应的粒度。
///
/// `Concise` 是默认紧凑摘要(单行、省 token);`Detailed` 追加节点定义范围
/// (`end_line` / `language`)与目标文件内的未解析引用,**仍然只读图内字段与
/// `GraphService` 已持有的清单,不读磁盘源码**。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ResponseFormat {
    /// 紧凑摘要。
    #[default]
    Concise,
    /// 附带定义范围与文件内未解析引用。
    Detailed,
}

/// 解析可选的 `format` 参数;未知取值直接报参数错误(静默回落会让调用方以为拿到了明细)。
pub(super) fn parse_format(args: &Value) -> Result<ResponseFormat, ToolError> {
    match strict_text_argument(args, "format")?.as_deref() {
        None | Some("concise") => Ok(ResponseFormat::Concise),
        Some("detailed") => Ok(ResponseFormat::Detailed),
        Some(other) => Err(ToolError::invalid(format!(
            "format 仅支持 concise 或 detailed;收到 {other}"
        ))),
    }
}

/// [`attach_envelope`] 的调用侧事实:工具自己知道"零调用方"与目标文件/语言,
/// 信封只负责把它们翻译成统一的诚实度字段。
pub(super) struct EnvelopeContext<'a> {
    /// 本次结果是"没找到调用方"这类可能被误读成"可以安全删除"的结论。
    pub zero_callers: bool,
    /// 目标节点所在文件(用于汇报该文件内的未解析引用数)。
    pub target_file: Option<&'a str>,
    /// 目标节点语言(用于只汇报该语言的覆盖率缺口)。
    pub target_lang: Option<&'a str>,
}

/// 给工具结果挂上 `freshness` 新鲜度、静态盲区警示与未解析引用计数。
///
/// 只追加缺失字段:已有同名字段(例如 `symbol_context` 自己的
/// `unresolved_in_file{count,sample}`)不会被覆盖;已有 `note`/`notes` 也只在
/// 后面并入新提示,不替换业务原文。
pub(super) fn attach_envelope(
    service: &GraphService,
    result: &mut Value,
    ctx: EnvelopeContext<'_>,
) {
    let status = service.status();
    let stale = status.index.stale.as_ref();
    let stale_changed = stale.map_or(0, |report| report.changed);
    let stale_removed = stale.map_or(0, |report| report.removed);
    let state = if stale.is_some_and(|report| report.is_stale()) {
        "stale"
    } else {
        match status.index.state {
            karta_core::IndexState::Ready => "ready",
            karta_core::IndexState::Missing => "missing",
            karta_core::IndexState::Failed => "failed",
        }
    };
    if let Some(object) = result.as_object_mut() {
        object.insert(
            "freshness".into(),
            json!({
                "state": state,
                "stale_changed": stale_changed,
                "stale_removed": stale_removed,
            }),
        );
        if ctx.zero_callers {
            object.insert(
                "blindspot_warning".into(),
                Value::String(
                    "静态分析未找到调用方，但不构成可安全删除的充分证明；动态分发、宏展开、反射、字符串调用或未覆盖语言请辅以 grep 核验。"
                        .into(),
                ),
            );
        }
        if let Some(file) = ctx.target_file.filter(|file| !file.is_empty()) {
            let unresolved = service.unresolved_in_file(file).len();
            if unresolved > 0 && !object.contains_key("unresolved_in_file") {
                object.insert("unresolved_in_file".into(), json!(unresolved));
            }
        }
    }
    // 「索引已过期」任何时刻都给;但「某语言有文件没抽取符号」只在**空结果**或
    // **目标语言明确**时才相关——否则一条非空查询也会被无关语言的覆盖率缺口污染
    // (本仓有一个 `.sh` 文件,就会往每次调用里塞一句 `shell 0/1`)。
    let coverage_relevant = ctx.zero_callers || ctx.target_lang.is_some();
    let extra_notes: Vec<String> = hints(service, false, ctx.target_lang)
        .into_iter()
        .filter(|note| coverage_relevant || note.contains("索引已过期"))
        .collect();
    append_notes(result, &extra_notes);
}

/// 视图/治理类工具的统一出口:先挂信封再序列化成单行 JSON。
///
/// 视图工具的返回体本来就是整块 `json!({...})`,统一走这里可以保证
/// 8 个视图工具都带同一份 `freshness`,不会漏掉某条早退分支。
pub(super) fn json_enveloped(service: &GraphService, mut payload: Value) -> Value {
    attach_envelope(
        service,
        &mut payload,
        EnvelopeContext {
            zero_callers: false,
            target_file: None,
            target_lang: None,
        },
    );
    json_text(payload)
}

/// 目标文件内的未解析/多义引用样本(`detailed` 模式用;只读清单,不读源码)。
pub(super) fn unresolved_sample(service: &GraphService, file: &str, max: usize) -> Vec<Value> {
    if file.is_empty() {
        return Vec::new();
    }
    service
        .unresolved_in_file(file)
        .iter()
        .take(max)
        .map(|item| {
            json!({
                "name": item.name,
                "relation": item.relation,
                "line": item.line,
            })
        })
        .collect()
}

/// 把提示并进结果:保留已有 `note`/`notes` 原文顺序,按出现顺序去重。
fn append_notes(result: &mut Value, extra: &[String]) {
    if extra.is_empty() {
        return;
    }
    let Some(object) = result.as_object_mut() else {
        return;
    };
    let mut merged: Vec<String> = Vec::new();
    match object.get("note") {
        Some(Value::String(only)) => merged.push(only.clone()),
        Some(_) => {}
        None => {}
    }
    if let Some(Value::Array(notes)) = object.get("notes") {
        for note in notes {
            if let Some(text) = note.as_str() {
                merged.push(text.to_string());
            }
        }
    }
    for note in extra {
        merged.push(note.clone());
    }
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    merged.retain(|note| seen.insert(note.clone()));
    object.remove("note");
    object.remove("notes");
    match merged.len() {
        0 => {}
        1 => {
            object.insert("note".into(), Value::String(merged.remove(0)));
        }
        _ => {
            object.insert(
                "notes".into(),
                Value::Array(merged.into_iter().map(Value::String).collect()),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 契约入口:18 个薄委托函数。
//
// 契约提取器(`karta-artifacts::mcp`)按「同一文件的 `inputSchema` + 工具名注册表 +
// 分发臂」的交集识别工具端点,并把 `handled_by` 指到分发臂右侧的裸函数名;
// `crates/karta-mcp/tests/contracts_registration.rs` 会核对分发臂行里含该函数名。
// 因此委托必须留在本文件,实现体在 `query.rs` / `views.rs`。
// 注意:本文件里的注释不要写出注册表键与工具名字面量的组合,自举测试会把它当注册条目。
// ---------------------------------------------------------------------------

/// `find_symbol` 契约入口。
fn find_symbol(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    query::find_symbol(service, args)
}

/// `callers` / `callees` 共用的契约入口。
fn walk_tool(
    service: &GraphService,
    args: &Value,
    direction: WalkDirection,
) -> Result<Value, ToolError> {
    query::walk(service, args, direction)
}

/// `trace_path` 契约入口。
fn trace_path_tool(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    query::trace_path(service, args)
}

/// `impact` 契约入口。
fn impact_tool(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    query::impact(service, args)
}

/// `symbol_context` 契约入口。
fn symbol_context_tool(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    query::symbol_context(service, args)
}

/// `code_map` 契约入口。
fn code_map_tool(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    query::code_map(service, args)
}

/// `graph_stats` 契约入口。
fn graph_stats_tool(service: &GraphService) -> Result<Value, ToolError> {
    query::graph_stats(service)
}

/// `import_cycles` 契约入口。
fn import_cycles_tool(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    query::import_cycles(service, args)
}

/// `status` 契约入口。
fn status_tool(service: &GraphService) -> Result<Value, ToolError> {
    query::status(service)
}

/// `refresh` 契约入口。
fn refresh_tool(service: &GraphService) -> Result<Value, ToolError> {
    query::refresh(service)
}

/// `architecture` 契约入口。
fn architecture_tool(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    views::architecture(service, args)
}

/// `entry_flow` 契约入口。
fn entry_flow_tool(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    views::entry_flow(service, args)
}

/// `domain_model` 契约入口。
fn domain_model_tool(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    views::domain_model(service, args)
}

/// `query_contracts` 契约入口。
fn query_contracts_tool(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    views::query_contracts(service, args)
}

/// `query_tables` 契约入口。
fn query_tables_tool(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    views::query_tables(service, args)
}

/// `query_domain_files` 契约入口。
fn query_domain_files_tool(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    views::query_domain_files(service, args)
}

/// `query_architecture_check` 契约入口。
fn query_architecture_check_tool(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    views::query_architecture_check(service, args)
}

/// `query_events` 契约入口。
fn query_events_tool(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    views::query_events(service, args)
}

/// `export_diagram` 契约入口。
fn export_diagram_tool(service: &GraphService, args: &Value) -> Result<Value, ToolError> {
    views::export_diagram(service, args)
}

/// 空结果时附带的口径提示:索引过期 / 相关语言未被抽取。
///
/// 传入 `target_lang` 时只汇报该目标自身的未覆盖语言，避免查已抽取的 TS/Rust 时误报无关的 shell 覆盖率。
pub(super) fn hints(
    service: &GraphService,
    file_only: bool,
    target_lang: Option<&str>,
) -> Vec<String> {
    let status = service.status();
    let mut notes = Vec::new();
    if let Some(stale) = status.index.stale.as_ref()
        && stale.is_stale()
    {
        notes.push(format!(
            "索引已过期:{} 个文件在索引后被修改/新增、{} 个已删除;请重跑 `karta index`",
            stale.changed, stale.removed
        ));
    }
    let uncovered: Vec<String> = status
        .index
        .coverage
        .iter()
        .filter(|(language, coverage)| {
            coverage.extracted < coverage.files
                && target_lang.is_none_or(|expected| expected == language.as_str())
        })
        .map(|(language, coverage)| format!("{language} {}/{}", coverage.extracted, coverage.files))
        .collect();
    if !uncovered.is_empty() {
        notes.push(if file_only {
            format!(
                "命中的是文件名:这些语言没有解析器,类/函数级信息不可用({})",
                uncovered.join(", ")
            )
        } else {
            format!(
                "这些语言有文件但没抽取符号(未接入解析器),空结果不代表代码里没有: {}",
                uncovered.join(", ")
            )
        });
    }
    notes
}

/// 常规(非空)结果该带的提示:只保留「索引已过期」。
///
/// 语言覆盖率缺口只对"空结果/目标语言明确"有意义,否则每次非空查询都会被
/// 无关语言的 `shell 0/1` 污染(见 [`attach_envelope`])。
pub(super) fn stale_hints(service: &GraphService) -> Vec<String> {
    hints(service, false, None)
        .into_iter()
        .filter(|note| note.contains("索引已过期"))
        .collect()
}

/// 把提示拼进结果:单条用 `note`,多条用 `notes`。
pub(super) fn add_notes(result: &mut Value, notes: &[String]) {
    if let Some(object) = result.as_object_mut() {
        match notes {
            [] => {}
            [only] => {
                object.insert("note".into(), Value::String(only.clone()));
            }
            many => {
                object.insert(
                    "notes".into(),
                    Value::Array(
                        many.iter()
                            .map(|note| Value::String(note.clone()))
                            .collect(),
                    ),
                );
            }
        }
    }
}

/// 读取「单值或字符串数组」参数;缺省为空。
pub(super) fn argument_tokens(args: &Value, key: &str) -> Result<Vec<String>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(token)) => Ok(split_tokens(token)),
        Some(Value::Array(values)) => {
            let mut tokens = Vec::new();
            for value in values {
                let token = value
                    .as_str()
                    .ok_or_else(|| ToolError::invalid(format!("{key} 数组元素必须是字符串")))?;
                tokens.extend(split_tokens(token));
            }
            Ok(tokens)
        }
        Some(_) => Err(ToolError::invalid(format!(
            "{key} 必须是字符串或字符串数组"
        ))),
    }
}

/// 逗号分隔兼容:`protocol: "http,mcp"` 与 `["http","mcp"]` 等价。
pub(super) fn split_tokens(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect()
}

pub(super) fn optional_text(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// 可选字符串参数:类型不对直接报参数错误(静默忽略会让调用方以为过滤生效了)。
pub(super) fn strict_text_argument(args: &Value, key: &str) -> Result<Option<String>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
        }
        Some(_) => Err(ToolError::invalid(format!("{key} 必须是字符串"))),
    }
}

pub(super) fn graph(service: &GraphService) -> Result<Arc<Graph>, ToolError> {
    service.graph().map_err(|error| match &error {
        // 未建索引是常态入口(agent 第一次调用还没 index),要可恢复而不是内部错误。
        karta_core::KartaError::NotFound(_) => ToolError::graph_missing(error.to_string()),
        _ => ToolError::internal(&error),
    })
}

pub(super) fn resolve(graph: &Graph, value: &str) -> Result<String, ToolError> {
    resolve_target(graph, value).map_err(|error| {
        let mut message = error.to_string();
        match error {
            ResolveError::NotFound { .. } => {
                if let Some((file_hint, _)) = value.split_once("::") {
                    let file_hint = file_hint.trim();
                    let mut candidates: Vec<&Node> = graph
                        .nodes()
                        .filter(|node| {
                            node.kind != NodeKind::File
                                && (node.file == file_hint
                                    || node.file.ends_with(&format!("/{file_hint}")))
                        })
                        .collect();
                    if !candidates.is_empty() {
                        candidates.sort_by(|left, right| {
                            left.is_test_heuristic()
                                .cmp(&right.is_test_heuristic())
                                .then_with(|| left.kind.rank().cmp(&right.kind.rank()))
                                .then_with(|| left.line.cmp(&right.line))
                                .then_with(|| left.label.cmp(&right.label))
                        });
                        let names: Vec<&str> = candidates
                            .into_iter()
                            .take(6)
                            .map(|node| node.label.as_str())
                            .collect();
                        message.push_str(&format!("；该文件可用符号: {}", names.join(", ")));
                    }
                }
                ToolError::not_found(message)
            }
            ResolveError::Ambiguous { .. } => ToolError::ambiguous(message),
        }
    })
}

pub(super) fn json_text(value: Value) -> Value {
    let text = serde_json::to_string(&value).unwrap_or_else(|_| "{}".into());
    protocol::text_result(text, false)
}

pub(super) fn ui_json_text(name: &str, args: &Value, graph: &Graph, value: &Value) -> Value {
    let text = serde_json::to_string(value).unwrap_or_else(|_| "{}".into());
    micro::attach_text(name, args, graph, value, text)
}

pub(super) fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ToolError::invalid(format!("缺少参数 {key}(非空字符串)")))
}

pub(super) fn optional_usize(args: &Value, key: &str, default: usize) -> usize {
    args.get(key)
        .and_then(Value::as_u64)
        .map(|value| value as usize)
        .unwrap_or(default)
}

fn check_root(service: &GraphService, args: &Value) -> Result<(), ToolError> {
    let Some(root) = args.get("root").and_then(Value::as_str) else {
        return Ok(());
    };
    let expected = service.root();
    if expected.is_empty() {
        return Ok(());
    }
    if normalize_path(root) != normalize_path(&expected) {
        return Err(ToolError::invalid(format!(
            "本 server 只服务 {expected};收到 root={root}。多 workspace 在 P2 支持。"
        )));
    }
    Ok(())
}

pub(super) fn normalize_path(path: &str) -> String {
    let mut value = path.replace('\\', "/");
    while value.ends_with('/') {
        value.pop();
    }
    if cfg!(windows) {
        value.to_lowercase()
    } else {
        value
    }
}
