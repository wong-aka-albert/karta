# karta MCP 协议

> 状态：v1（stdio）。本文是工具契约的唯一事实源；实现改动必须同步这里。v1 不提供历史协议适配层。

## 1. 传输与编码

- **stdio**：NDJSON，一行一个 JSON-RPC 2.0 消息；
- stdout 只写协议帧；日志/诊断走 stderr；
- 单行请求上限 8 MiB；
- P2 增加 Streamable HTTP，工具定义不变。

## 2. 生命周期

```
client → initialize
server → {protocolVersion, capabilities:{tools:{},resources:{},extensions:{"io.modelcontextprotocol/ui":{}}}, serverInfo, instructions}
client → notifications/initialized
client → resources/list                 # MCP Apps 客户端可选
server → {resources:[{uri:"ui://karta/micro-view",mimeType:"text/html;profile=mcp-app"}]}
client → tools/list
server → {tools:[...]}
client → tools/call {name, arguments}
server → {content:[{type:"text",text:"..."}], isError:false}
```

- 通知（无 `id`）不响应；
- 未知方法 → JSON-RPC `error`（`-32601`）；
- JSON 解析失败 → `-32700`；
- 工具执行失败 → `result.isError=true`，文本带稳定错误码；
- **可恢复状态不报错**：`NOT_FOUND` / `AMBIGUOUS` / `GRAPH_MISSING` 返回
  `result.isError=false`，文本是 `{status,code,message,next_step}` 引导体（见 §3.2）。

## 3. 公共约定

- 所有查询参数都有上限；服务端会收紧越界值；
- 所有结果带 `file:line`（1 基）；0 表示未知；
- 结果排序稳定：分数/深度 → 文件 → 行 → 名字；
- 歧义符号返回候选列表，不猜；
- `root`（P2 多 workspace）：由宿主注入，必须是 canonical 路径；v0.1 单图，
  传入不一致的 root 会报 `INVALID_ARGUMENT`；
- 错误码：`INVALID_ARGUMENT`、`NOT_FOUND`、`AMBIGUOUS`、`GRAPH_MISSING`、`INTERNAL`。

### 3.1 MCP Apps（SEP-1865，加法能力）

- `resources/read {uri:"ui://karta/micro-view"}` 返回单个 `contents` 项：
  `{uri,mimeType:"text/html;profile=mcp-app",text:"<!doctype html>..."}`。未知 URI 返回
  JSON-RPC `-32602`；资源完全内嵌，不读取磁盘；
- `code_map`、`callers`、`callees`、`impact`、`trace_path` 的 `tools/list` 定义增加
  `_meta:{"ui":{"resourceUri":"ui://karta/micro-view"}}`，其它工具没有此字段；
- 这五个工具的成功结果增加 `structuredContent`：
  `{version:1,kind,title,budget:{maxNodes:20,maxEdges:40},truncated,nodes,edges,recipe}`。
  节点只含 `id/label/kind/file/line/depth/side`，边保留关系、置信度与 `file:line`；
- `content[0].text` 与 `structuredContent` 是当前并列输出面；微视图只消费后者，
  不返回整图。不支持 MCP Apps 的客户端可完全忽略 `structuredContent` 与 `_meta`；
- 微视图 HTML 由 `cd web && npm run build:mcp` 重建。它只通过 postMessage 接收
  `ui/notifications/tool-result`，按钮发送 `ui/open-link` 并携带 ViewRecipe；CSP 禁止联网。

### 3.2 非致命零 `isError` 与响应信封

`NOT_FOUND`（符号未命中）、`AMBIGUOUS`（符号多义）、`GRAPH_MISSING`（工作区尚未建索引）
都是"这次没问到"，不是服务故障。它们返回 `isError: false`，`content[0].text` 是引导体：

```json
{"status":"not_found","code":"NOT_FOUND","message":"未找到符号: x","next_step":"先调用 find_symbol 按短名/文件片段搜索；若目标属于字符串配置或未覆盖语言，请改用 grep/rg。"}
```

`status` 取 `not_found` / `ambiguous` / `graph_missing`。参数非法与内部错误仍是
`isError: true`。

除 `code_map`（纯文本）外，所有成功结果额外带一份诚实度信封：

- `freshness`：`{state:"ready"|"stale"|"missing"|"failed",stale_changed,stale_removed,generation,sync_ms,sync_mode,parsed_files,removed_files,fallback_full_rescan,degraded_reason?}`；
  `state` 为 `stale` 表示索引比源码旧或本次读屏障同步失败，结论要打折扣；
  `generation` 是进程内单调递增的不可变快照代际，`sync_ms` 是本次查询实际等待同步的毫秒数，
  `sync_mode` 回显 `auto/strict/snapshot`；`parsed_files`/`removed_files` 是本次同步重新解析/
  删除的文件数，`fallback_full_rescan` 表示本次是否执行了全量文件发现或全链装配。摘要严格属于
  响应最终读到的那个快照代次；若同步期间后台又发布了新代，服务改用该快照自己的权威摘要，
  绝不把旧代数值改个 generation 混入。`snapshot` 模式返回零值同步摘要。
  `degraded_reason` 非空时说明降级原因，绝不把旧图伪报为 `ready`；
- `blindspot_warning`：零调用方时的静态盲区提示——**不构成"可以安全删除"的证明**；
- `unresolved_in_file`：目标文件里解析不了的引用数（`symbol_context` 用
  `{count,sample}` 形式；`format:"detailed"` 另有 `unresolved_refs` 数组，最多 10 条）。

### 3.3 Sync-on-Read 公共参数

所有工具都接受以下可选参数；它们只控制读取哪一代快照，不改变查询本身的过滤与预算：

| 参数 | 默认 | 语义 |
|---|---|---|
| `sync_mode` | `auto` | `auto`：查询前经过事件脏集、热集与平台围栏组成的读屏障；`strict`：强制全量文件发现与元数据对账，再同步；`snapshot`：明确跳过同步，直接读取当前已发布快照 |
| `changed_files` | `[]` | 调用方刚刚写入的工作区相对路径数组；与监听脏集合并，用于绕过 OS 事件延迟。绝对路径、盘符或含 `..` 的路径会被 MCP 边界拒绝为 `INVALID_ARGUMENT`；`file:` 规范 ID 会正规化为相对路径 |

`changed_files` 是一致性提示，不是过滤器，也不要求调用方先调用 `refresh`。AI Agent 写完文件后可立即在同一轮
`find_symbol` / `callers` / `impact` 等请求中携带这些路径。正常本地监听下通常无需显式传入；Docker、WSL2、
网络文件系统与 Windows 大仓冷文件写入场景可用它消除事件信道的残余盲窗。

`file` / `path` / `scope` / `targets` / `changed_files` 等路径样参数都在 MCP 边界统一校验：
绝对路径、盘符、UNC 与含 `..` 的穿越返回 `INVALID_ARGUMENT`；`file:src/lib.rs` 及
`src/lib.rs::symbol` 会正规化为 `src/lib.rs`，不会绕过读屏障。

查询在读屏障后只克隆一次不可变 `ServiceSnapshot`，同一响应里的图、清单、未解析盲区与 `freshness.generation`
必须来自同一代。并发写入由 singleflight 合并；同步失败时上一代快照仍可用于降级查询，但响应必须带
`freshness.state="stale"` 与 `degraded_reason`。`snapshot` 是调用方显式选择旧快照的逃生口，不代表磁盘已核验。

## 4. 工具

共 **20 个**工具：`find_symbol`、`callers`、`callees`、`trace_path`、`impact`、`symbol_context`、
`architecture`、`entry_flow`、`domain_model`、`query_contracts`、`query_tables`、`query_domain_files`、
`query_architecture_check`、`query_events`、`export_diagram`、`code_map`、`graph_stats`、
`import_cycles`、`status`、`refresh`。
除 `code_map` 返回文本外，其余都是 `content[0].text` 里的 JSON。

`tools/list` 分档（`karta mcp --toolset core|full`，CLI 默认 `core`）：

- `core`（10 个高正交工具）：`find_symbol`、`symbol_context`、`impact`、`trace_path`、
  `code_map`、`query_contracts`、`query_tables`、`query_domain_files`、`query_architecture_check`、`status`；
- `full`：上面全量 20 个（库 API `McpServer::new` 的默认值）。

档位只收敛 `tools/list`；`tools/call` 在任何档位下都能调度全部 20 个工具，
内嵌微视图也走同一调度入口。每个工具定义都带标准只读标记：
`annotations:{readOnlyHint:true,idempotentHint:true,destructiveHint:false,openWorldHint:false}`。

### 4.1 `find_symbol`

按符号名/ID/路径查找定义。知道符号名时优先于 `grep`；找任意文本/注释用 `grep`。

请求：

```json
{
  "name": "find_symbol",
  "arguments": { "query": "run", "kind": "function", "limit": 10 }
}
```

响应（`content[0].text` 是 JSON）：

```json
{
  "hits": [
    {
      "id": "crates/foo/src/lib.rs::run",
      "label": "run",
      "kind": "function",
      "file": "crates/foo/src/lib.rs",
      "line": 3,
      "end_line": 8,
      "signature": "fn run() -> Result<()>",
      "score": 1000
    }
  ]
}
```

- `query` 必填，非空；
- `kind` 可选：`function/method/struct/enum/trait/module/file/...`；
- `limit` 默认 20，上限 100；
- 无命中返回 `{"hits":[]}`。

### 4.2 `callers`

列出一个符号的调用者（反向 `calls`）。

请求：

```json
{
  "name": "callers",
  "arguments": { "symbol": "run", "depth": 2, "limit": 30 }
}
```

响应：

```json
{
  "target": "crates/foo/src/lib.rs::run",
  "sites": [
    {
      "id": "crates/foo/src/main.rs::main",
      "label": "main",
      "kind": "function",
      "node_file": "crates/foo/src/main.rs",
      "node_line": 1,
      "call_file": "crates/foo/src/main.rs",
      "call_line": 5,
      "relation": "calls",
      "confidence": "EXTRACTED",
      "depth": 1
    }
  ]
}
```

- `symbol` 必填；解析不到唯一目标 → `isError=false` + `NOT_FOUND`/`AMBIGUOUS` 引导体（§3.2）；
- `depth` 默认 1，上限 4；
- `limit` 默认 30，上限 200；
- `format`：`concise`（默认）或 `detailed`；`detailed` 给每个 site 补 `end_line`/`language`，
  并附目标文件的 `unresolved_refs`（最多 10 条），全部取自图内字段，不读源码；
- `sites` 生产代码优先：测试文件的调用方排在后面，桶内保持深度/文件/行序。

### 4.3 `callees`

正向 `calls`，参数/响应同 `callers`（`sites` 是被调用者）。

### 4.4 `trace_path`

追踪两个已消歧目标之间的有向简单路径。使用迭代 BFS，最短路径优先；路径内不重复节点，
因此有环图不会死循环。`limit` 限制路径数，内部访问状态上限为 5,000；达到预算时
`truncated=true`。不可达不是错误，而是 `reachable=false` 与空 `paths`。

请求：

```json
{
  "name": "trace_path",
  "arguments": {
    "from": "src/main.rs::main",
    "to": "save_atomic",
    "depth": 4,
    "limit": 20,
    "relations": ["calls", "references"]
  }
}
```

响应（`content[0].text` 是 JSON）：

```json
{
  "from": "src/main.rs::main",
  "to": "src/store.rs::save_atomic",
  "reachable": true,
  "paths": [["src/main.rs::main", "src/store.rs::save_atomic"]],
  "nodes": [
    {
      "id": "src/main.rs::main",
      "label": "main",
      "kind": "function",
      "file": "src/main.rs",
      "line": 1,
      "end_line": 4,
      "language": "rust"
    },
    {
      "id": "src/store.rs::save_atomic",
      "label": "save_atomic",
      "kind": "function",
      "file": "src/store.rs",
      "line": 8,
      "end_line": 12,
      "language": "rust"
    }
  ],
  "edges": [
    {
      "src": "src/main.rs::main",
      "dst": "src/store.rs::save_atomic",
      "relation": "calls",
      "confidence": "INFERRED",
      "file": "src/main.rs",
      "line": 3
    }
  ],
  "truncated": false
}
```

- `from`、`to` 必填，分别经 `resolve_target` 解析；任一端多义都返回原有 `AMBIGUOUS`
  候选列表，绝不按同名猜目标；
- `depth` 默认 4，范围 1–4；`limit` 默认 50，范围 1–200；
- `relations` 缺省为 `["calls"]`，可指定其它关系；空数组等价于缺省；
- `paths` 按跳数、完整节点 ID 序列稳定排序；`nodes` 按 ID 排序；`edges` 按端点、关系、
  位置稳定排序，并保留原始 `confidence` 与 `file:line`；
- `from == to` 时返回一条仅含该节点的零跳路径。

### 4.5 `impact`

评估改动一个或多个目标的波及面。

请求（单目标）：

```json
{
  "name": "impact",
  "arguments": {
    "target": "run",
    "depth": 2,
    "limit": 50,
    "relations": ["calls", "imports", "references", "implements"]
  }
}
```

请求（多目标，agent 改完几个文件后最常用的形态；两个字段可以同时给）：

```json
{
  "name": "impact",
  "arguments": {
    "targets": ["src/link.rs", "src/audit.rs"],
    "depth": 2
  }
}
```

`target` 与 `targets` 至少给一个，否则返回 `INVALID_ARGUMENT`。多目标按**并集**算：
同一条调用点只出现一次，文件计数按节点去重。响应的 `target` 是首个目标，`targets` 是全部目标。

响应：

```json
{
  "target": "crates/foo/src/lib.rs::run",
  "files": [
    { "file": "crates/foo/src/main.rs", "sites": 2 }
  ],
  "sites": [ /* 同 callers 的 CallSite */ ],
  "truncated": false
}
```

- `target` / `targets` 至少给一个；
- `depth` 默认 2，上限 4；
- `limit` 默认 50，上限 500；
- `relations` 可选；缺省走 `calls/imports/references/has_field/implements/inherits/uses`（不含 `contains`，避免单符号沿文件节点误波及无关导入；当目标本身是 `file:` 节点时会自动纳入文件内定义符号作为起点）；
- `hide_tests` 可选（默认 `false`）：过滤结果中的测试代码与测试文件；
- 返回顺序优先排列生产代码，其次再排测试代码；若目标所在文件存在未解析/多义引用，附带 `unresolved_in_targets` 计数；
- `truncated=true` 表示预算截断，建议缩小范围。

- `format`：`concise`（默认）或 `detailed`；`detailed` 给 `sites` 补 `end_line`/`language`
  并附 `unresolved_refs`。`sites` 同样生产代码优先。


### 4.6 `code_map`

紧凑仓库地图（文本，不是 JSON）。

请求：

```json
{ "name": "code_map", "arguments": { "budget": 1200 } }
```

响应文本示例：

```
# Code map (42 files, 310 symbols)

crates/foo — 12 files, 88 symbols
  - run (function) crates/foo/src/lib.rs:120 · degree 14
  - Agent (struct) crates/foo/src/agent.rs:20 · degree 9

src — 5 files, 30 symbols
  - main (function) src/main.rs:1 · degree 3
```

- `budget` 默认 1200，范围 200–8000；
- 分组上限 4–40；每组最多 3 个符号；
- 末尾可能提示“还有更多分组”。

### 4.7 `graph_stats`

请求：`{ "name": "graph_stats", "arguments": {} }`

响应 JSON：

```json
{
  "nodes": 310,
  "edges": 820,
  "files": 42,
  "by_kind": { "file": 42, "function": 180, "struct": 40 },
  "by_relation": { "contains": 260, "calls": 420, "imports": 140 },
  "by_confidence": { "EXTRACTED": 760, "INFERRED": 60 }
}
```

### 4.8 `import_cycles`

检测文件级循环导入（强连通分量）。

请求：`{ "name": "import_cycles", "arguments": { "max": 20 } }`

响应：

```json
{
  "cycles": [
    {
      "node_ids": ["file:src/a.rs", "file:src/b.rs"],
      "files": ["src/a.rs", "src/b.rs"]
    }
  ]
}
```

- `max` 默认 20，上限 200；
- 单节点自环也会返回。

### 4.9 `status`

请求：`{ "name": "status", "arguments": {} }`

响应：

```json
{
  "state": "ready",
  "root": "/abs/path",
  "files": 42,
  "nodes": 310,
  "edges": 820,
  "generated_at_ms": 1795922285082,
  "extractor": "rust",
  "link": {"resolved": 296, "ambiguous": 72, "missing": 307, "pruned_edges": 230},
  "stats": {"files": 19, "parsed": 2, "reused": 17, "removed": 0, "failed": 0},
  "graph_path": ".karta/graph.json",
  "generation": 12,
  "last_sync": {
    "generation": 12,
    "parsed_files": 2,
    "removed_files": 0,
    "sync_ms": 7,
    "fallback_full_rescan": false
  },
  "synchronizer": true,
  "warnings": []
}
```

- `state`：`ready` / `missing` / `failed`；
- `generation` / `last_sync`：本次状态体读到的同一快照代次及最近一次同步摘要；
  `last_sync` 与图、清单、盲区同代，`sync_mode:"snapshot"` 不会把旧查询的摘要冒充成本次耗时；
- `synchronizer`：是否注入了读取屏障；`false` 表示纯静态图（`refresh` 只能做磁盘重载）；
- `coverage`：按语言的抽取覆盖度（`files` / `extracted`）；两者不等的语言表示"有文件
  但没接解析器"，此时空查询结果是**未分析**而不是不存在。没有解析器的语言也会计数
  （按扩展名标 `php`/`csharp`/`ruby`/`sql`/`shell`…，只产文件节点），所以
  "媒体维基有 3188 个 PHP 文件"这件事在 `status` 里看得见；
- 包级语言（Java/Go）会多出 `module` 种类的节点：`dir:pkg/util` 代表一个包，
  `imports` 边指向它，它再用 `contains` 指向包内文件。`impact` / `import_cycles`
  会按需展开回文件；
- `restored_files`：被隐藏项或 `.gitignore` 跳过、但因为被 git 跟踪而救回来的文件数（其余
  排除痕迹见下一条）；
- `pruned_dirs` / `kept_dirs` / `excluded_files`：文件发现的排除痕迹。`pruned_dirs` 是
  按规则整目录剪掉的目录（`build`/`dist`/`vendor` 三个名字会先看产物标记与 git
  跟踪状态再决定），`kept_dirs` 是按证据保留下来的目录，`excluded_files` 是被
  `--exclude`/`.kartaignore` 模式忽略的单个文件数。查询结果偏少时先看这三项：
  它区分"代码里没有"和"根本没扫"；
- `stale`：`{ "changed": N, "removed": M, "sample": [...] }`——索引之后源码变了多少。
  注入同步器的查询已在入口经过 Sync-on-Read，正常 `ready` 响应不应再携带未吸收的源码变化；
  `snapshot` 模式或同步失败时仍可通过 `stale`/`degraded_reason` 看见旧快照边界。
  纯静态图模式才需要重跑 `karta index`，或依赖 `--auto-index`；`mcp` 的原生监听默认开启，
  `--watch` 仅为旧脚本兼容参数；
- 图文件缺失时 server 仍可启动，`state=missing`，查询返回 `NOT_FOUND`；
- 图文件损坏（JSON 坏、悬空边、schema 不兼容）同样启动：`state=failed`，原因在
  `warnings`，查询返回 `[INTERNAL] 图数据非法: ...`（带具体原因，提示重建索引）。

### 空结果的口径提示

`find_symbol` / `callers` / `callees` / `impact` 结果为空时，可能附带：

```json
{ "hits": [], "note": "索引已过期:3 个文件在索引后被修改/新增、0 个已删除;请重跑 `karta index`" }
```

多条时用 `notes` 数组。内容只有两种：索引过期、有语言未接解析器。目的是不把
"未分析"伪装成"不存在"。

`find_symbol` 只按**文件名**命中（结果里全是 `kind: "file"`）时也会带上未接解析器的提示：
命中文件名不等于找到了那个类/函数。

`impact` 的 `limit` 只限制**明细条数**（`sites`）。`files` 仍然是完整聚合——核心类型
动辄上千条入边，按截断后的明细聚合会把影响面低估一两个数量级（实测 bevy 的
`Entity`：24 个文件 vs 实际 467 个）。

`callers` / `callees` / `impact` 的结果被 `limit` 截断时同样带提示：

```json
{ "sites": [ ... ], "note": "结果已到上限 50 条，可能还有更多；加大 limit 再看" }
```

不提示的话，"只有 30 个调用点"就是假结论。

### 参数校验

工具调用按 `inputSchema` 严格校验参数名：传了 schema 里没有的键（例如给 `code_map`
传 `path`）会返回 `[INVALID_ARGUMENT] 未知参数 path；code_map 接受: budget,
changed_files, sync_mode`，而不是静默忽略、返回一份没过滤的结果。
- `link`：链接阶段计数。`resolved` = 落成 `INFERRED` 的引用数；`ambiguous` = 多义被
  丢弃的引用数（想减少就写完整路径或缩小 root）；`missing` = 目标不在图里的引用数
  （标准库/第三方调用居多，正常）；`pruned_edges` = 候选文件不存在而丢弃的边。
- `stats`：上次构建的增量统计。`parsed` 高说明改得多，`reused` 高说明增量生效；
  `failed` > 0 表示有文件读取/解析失败（见 `warnings`）。稳定读失败会保留旧分片并把戳标成
  `racy`；仍在写入且最后字节也解析失败时会丢弃旧分片/旧哈希，避免空分片永久驻留。两者都会通过
  `failed_paths`/`unstable_paths` 延迟回推，下一次查询/索引重试，不会被伪报成“没有变化”。

### 4.10 `refresh`

宿主注入了 `GraphSynchronizer` 时，强制执行一次全量文件发现与元数据对账，在内存中同步并原子发布新快照；
它不是旧版本那种只读 `graph.json` 的磁盘 `reload()`。纯静态图嵌入模式没有同步器，才保留磁盘重载行为。

请求：`{ "name": "refresh", "arguments": { "sync_mode": "strict", "changed_files": ["src/lib.rs"] } }`

响应：同 `status`，并携带当前代际的同步摘要。`refresh` 已做全量对账，因此不需要、也不会单独消费
`changed_files`；普通查询才会把该数组合入热集。`refresh` 即使收到 `sync_mode:"snapshot"` 也不会把强制刷新
降级成空操作。

### 4.11 `symbol_context`

单次调用获取目标符号的定义坐标、签名、作用域、双向多关系上下文（`calls`/`references`/`has_field`/`implements`/`inherits` 等）以及所在文件的未解析/多义引用盲区提示，减少串行检索轮次。

请求：

```json
{
  "name": "symbol_context",
  "arguments": {
    "symbol": "crates/karta-mcp/src/tools.rs::call",
    "hops_in": 1,
    "hops_out": 1,
    "relations": ["calls", "references", "implements", "inherits"],
    "hide_tests": false,
    "limit": 40
  }
}
```

响应（紧凑 JSON）：

```json
{
  "target": {
    "id": "crates/karta-mcp/src/tools.rs::call",
    "label": "call",
    "kind": "function",
    "file": "crates/karta-mcp/src/tools.rs",
    "line": 201,
    "end_line": 217,
    "signature": "pub fn call(service: &GraphService, name: &str, args: &Value) -> Result<Value, ToolError>",
    "in_degree": 3,
    "out_degree": 15
  },
  "inbound": [
    {
      "id": "crates/karta-mcp/src/server.rs::handle",
      "label": "handle",
      "kind": "function",
      "file": "crates/karta-mcp/src/server.rs",
      "line": 80,
      "depth": 1,
      "relation": "calls",
      "confidence": "EXTRACTED",
      "call_file": "crates/karta-mcp/src/server.rs",
      "call_line": 92
    }
  ],
  "outbound": [],
  "unresolved_in_file": {
    "count": 2,
    "sample": [{ "name": "parse", "relation": "calls", "line": 42 }]
  },
  "truncated": false
}
```

- `format`：`concise`（默认）或 `detailed`；`detailed` 给 `inbound`/`outbound` 补
  `end_line`/`language`，并附目标文件的 `unresolved_refs`（最多 10 条）；
- 零 `inbound` 时结果会带 `blindspot_warning`（§3.2），别把它当成"没有调用方"的定论。


### 4.12 `architecture`

返回物理包树或逻辑业务域树上的分层拓扑。节点带 `unit_kind`、拓扑层与 Martin 不稳定性；聚合边带 `unique_file_pairs`、`raw_ref_count`、六通道计数、来源精度与 MFAS 标记。`cycle_report=true` 时附双层 SCC 归因和极小拆环边集。同时传入 `src` 与 `dst` 时返回唯一的 Package → FilePair → CallSite 无损证据树。

请求（总览模式）：

```json
{
  "name": "architecture",
  "arguments": {
    "expanded": [],
    "hide_tests": true,
    "include_type_only": false,
    "tree_mode": "physical",
    "cycle_report": true,
    "reduce": false,
    "limit": 50
  }
}
```

请求（模块耦合下钻模式）：

```json
{
  "name": "architecture",
  "arguments": {
    "src": "crates/karta-mcp",
    "dst": "crates/karta-view",
    "limit": 50
  }
}
```

总览响应摘要：

```json
{
  "groups": [{"id":"group:crates/karta-cli","path":"crates/karta-cli","topo_layer":0,"has_cycle":false}],
  "edges": [{
    "src":"group:crates/karta-cli", "dst":"group:crates/karta-view",
    "raw_ref_count":12, "unique_file_pairs":4,
    "channel_counts":{"code":11,"type_only":0,"manifest":1,"http_rpc":0,"event":0,"shared_table":0},
    "max_provenance":"exact_compiler", "mfas_break_recommended":false
  }],
  "tree_mode":"physical",
  "metrics":{"ccd":24,"acd":2.4,"nccd":0.24},
  "scc_attributions":[],
  "mfas_edges":[],
  "isolated_groups":[],
  "truncated":false
}
```

下钻响应（`limit` 上限 200，`src/dst` 必须成对）：

```json
{
  "src":"crates/karta-mcp",
  "dst":"crates/karta-view",
  "total":1,
  "truncated":false,
  "packages":[{
    "id":"crates/karta-mcp → crates/karta-view",
    "src_package":"crates/karta-mcp",
    "dst_package":"crates/karta-view",
    "file_pairs":[{
      "src_file":"crates/karta-mcp/src/tools.rs",
      "dst_file":"crates/karta-view/src/arch/arch.rs",
      "callsites":[{
        "edge_id":17,"src":"crates/karta-mcp/src/tools.rs::architecture_tool",
        "dst":"crates/karta-view/src/arch/arch.rs::architecture_view",
        "relation":"calls","confidence":"INFERRED",
        "file":"crates/karta-mcp/src/tools.rs","line":42,
        "scope":"production","provenance":"static_normalized"
      }]
    }]
  }]
}
```

### 4.13 `entry_flow`

展开业务入口的请求生命周期，返回与 Web 工作台同源的 `BusinessFlowView` 投影。
入口先经与 `trace_path` 相同的 `resolve_target` 消歧，可以是 HTTP/RPC/MCP 端点、
事件通道或函数/方法；类型（struct/enum 等）不能作为入口。

无 `entry` 时不随机选根，按 `EntryKind` 置顶（HTTP → RPC → MCP → 事件通道 → 处理器 →
`main` → 公共入口）返回最多 15 个候选：

```json
{
  "analysis_mode": "degraded_summary_only",
  "candidates": [{
    "id": "endpoint:http:GET:/api/orders", "label": "/api/orders", "kind": "api_endpoint",
    "entry_kind": "http_endpoint", "file": "crates/api/src/routes.rs", "line": 3,
    "group": "crates/api", "reachable_groups": 3, "out_degree": 1
  }],
  "hints": ["传入 candidates[].id 作为 entry 可展开业务流；HTTP/RPC/MCP 端点与事件通道按 EntryKind 置顶。"]
}
```

指定入口、默认 `mode=decision_tree`（低 Token：缩进决策树 + 紧凑终态矩阵）：

```json
{
  "analysis_mode": "full_icfg",
  "entry": { "id": "endpoint:http:GET:/api/orders", "label": "/api/orders",
             "kind": "api_endpoint", "entry_kind": "http_endpoint",
             "file": "crates/api/src/routes.rs", "line": 3 },
  "decision_tree": "GET /api/orders\n  handle [/api/orders]\n    load\n    200 OK\n",
  "outcome_matrix": [{
    "status": 404, "label": "404 Not Found", "early_exit": true,
    "guards": "order.is_none()", "reads": ["orders"], "writes": [],
    "effects": ["db_read:orders:committed"],
    "anchor": { "node_id": "crates/api/src/handler.rs::handle#2", "label": "order.is_none()", "hops": 1 }
  }],
  "truncated": false,
  "truncate_reason": null,
  "upgrade_hint": null,
  "source_stale_warning": null,
  "hints": []
}
```

- 参数：`mode=decision_tree`（默认）`|outcome_matrix`（只给终态矩阵）`|side_effects`
  （只给副作用切片）`|full_json`（完整 `BusinessFlowView`）；`entry` 可选；
  `include_callers=true`（端点入口串联前端 `calls_endpoint` 发起函数）；
  `expanded=["<fn ID>"]` 强制展开默认折叠的纯工具函数；`lane_granularity=group|file`、
  `max_depth=4`（1–8）、`max_steps=60`（10–200）、`hide_tests=true`、
  `collapse_same_lane=false`、`collapse_fanout_over=25`。MCP 固定 `max_nodes=80`、`max_visited=5000`；
- `decision_tree` 字段是**缩进文本**（`[guard]` 标守卫、`→ 状态码` 标早退、`↩ 节点` 标汇合），
  不含坐标与完整节点 JSON；`outcome_matrix` 每行最多 6 个守卫项/读写/副作用，
  完整数据只在 `mode=full_json` 返回；
- `analysis_mode`：`full_icfg`（宿主注入了 CFG 降级器且源码可读）、`cached_snapshot`
  （命中 `karta index --flow-snapshots` 的预构快照）、`degraded_summary_only`（无 CFG/快照，
  仅管道 + 副作用摘要；`upgrade_hint` 说明如何升级）；
- `source_stale_warning` 非空表示 ICFG 涉及的源文件在索引后被改动（与清单内容戳不一致），
  结论可能已过期，需重跑 `karta index`；
- `full_json` 的 `FlowEffect` 以 `status`/`consistency_risk` 表示提交、回滚与不可逆风险；
  声明式事务可携带 `rollback_for`/`no_rollback_for`/`checked_exception_commits`/
  `auto_commit_on_return`，节点可携带 `exception_type`。ICFG 节点与每条 Outcome 路径使用同一套
  事务栈语义逐路径重放：`REQUIRES_NEW` 在内层出口独立结算，`NOT_SUPPORTED` 挂起外层，
  活动性只看最近的非挂起帧；无活动事务时 `SUPPORTS` 按非事务运行，有活动事务时 `NESTED`
  使用保存点。加入式事务传播 rollback-only，`NEVER`/`MANDATORY` 违例进入告警；兄弟分支不共享事务栈。
  同一函数内进入 catch/finally 不视为离开事务作用域，只有真实跨函数返回或路径终态才结算；
  finally 前的早退不能直接接回调用方。多态调用的 `callsite → gateway` 是普通 `Next`，只有
  `gateway → callee` 是 `Call`，避免双压调用栈。预算边界只报告截断并保留副作用切片，
  不作为 HTTP 200 终态；即使网关恰好占满预算，也必须保留真实入口或回退为明确摘要。
- 截断时 `truncate_reason` 为 `max_depth/max_steps/max_nodes/max_visited`；不返回整图；
- `content[0].text` 为单行紧凑 JSON（决策树文本在 JSON 字符串里，实际不含换行符）。
  本工具不增加 MCP Apps `structuredContent`。

### 4.14 `domain_model`

返回字段组合与类型契约投影，而非底层符号全图。`has_field` 是拥有方到字段/变体类型；
`implements`/`inherits` 保留原关系；`include_signature_refs=true` 才展示普通 `references`。
同位置字段不会同时写 `has_field` 和 `references`。

```json
{
  "scope": "crates/core",
  "total_type_count": 42,
  "truncated": true,
  "fallback": false,
  "nodes": [{
    "id": "crates/core/src/order.rs::Order", "label": "Order", "kind": "struct", "role": "entity",
    "file": "crates/core/src/order.rs", "line": 10, "end_line": 30,
    "group": "crates/core", "method_count": 2, "methods": ["validate"],
    "field_out_count": 1, "impl_count": 0, "in_degree": 2, "out_degree": 1,
    "is_external_to_scope": false
  }],
  "edges": [{
    "src": "crates/core/src/order.rs::Order", "dst": "crates/core/src/item.rs::Item",
    "kind": "has_field", "count": 1, "confidence": "INFERRED",
    "sample_file": "crates/core/src/order.rs", "sample_line": 12
  }],
  "isolated_count": 3,
  "hints": []
}
```

- `scope` 是顶层分组路径；未传表示全仓核心类型。`limit=50`，范围 10–150；
- 默认 `hide_tests/hide_isolated/hide_scaffolding=true`，`include_signature_refs=false`；
- 角色 `entity/port/adapter/state_enum/alias` 只是视图启发式，不写回图；
- 旧图完全没有 `has_field` 时自动用类型间 `references` 降级，`fallback=true` 并在 `hints` 提示重索引；
- 聚合边的 `sample_file/sample_line` 指向一条真实证据；所有节点带定义 `file:line`。

### 4.15 `query_contracts`

查询接口契约与跨端通信：HTTP/RPC/MCP 端点、健康态、调用方与处理方。事实来自图的
`calls_endpoint`（客户端 → 端点）与 `handled_by`（端点 → 处理方）两条边；端点/处理方
都带可核实的 `file:line`。

请求：

```json
{
  "name": "query_contracts",
  "arguments": {
    "path_prefix": "/api/",
    "limit": 40,
    "hide_tests": true
  }
}
```

响应（`content[0].text` 是**单行紧凑 JSON**）：

```json
{
  "summary": {
    "total_endpoints": 4,
    "connected_count": 1,
    "dangling_client_count": 1,
    "orphan_server_count": 2
  },
  "endpoints": [
    {
      "id": "endpoint:http:GET:/api/view/arch",
      "protocol": "http",
      "label": "GET /api/view/arch",
      "health": "connected",
      "file": "crates/karta-viz-server/src/api.rs",
      "line": 10,
      "caller_count": 1,
      "handler_count": 1,
      "callers": [
        {
          "id": "web/src/api/client.ts::HttpBridgeClient::arch",
          "label": "arch",
          "kind": "method",
          "file": "web/src/api/client.ts",
          "line": 30
        }
      ],
      "handlers": [
        {
          "id": "crates/karta-viz-server/src/api.rs::Bridge::api",
          "label": "api",
          "kind": "method",
          "file": "crates/karta-viz-server/src/api.rs",
          "line": 12
        }
      ]
    }
  ],
  "truncated": false,
  "hints": []
}
```

参数：

| 参数 | 默认 | 说明 |
|---|---|---|
| `protocol` | 全部 | `http`/`rpc`/`mcp`；字符串或字符串数组（也接受 `"http,mcp"` 这种逗号串）；其它值 → `INVALID_ARGUMENT` |
| `health` | 全部 | `connected`/`dangling_client`/`orphan_server`；同样支持单值或数组 |
| `path_prefix` | — | 端点路径或展示名前缀（如 `/api/`） |
| `scope` | — | 调用方/处理方**或端点定义**所在文件与顶层分组前缀（如 `web`、`crates/karta-mcp`） |
| `limit` | 40 | 端点数；收紧到 10–200 |
| `hide_tests` | `true` | 过滤测试代码 |

字段与口径：

- `summary`/端点是**过滤后、限量前**的健康汇总口径，所以 `summary.total_endpoints` 可能
  大于 `endpoints` 长度（此时 `truncated=true`）；
- 端点按协议（`http`→`rpc`→`mcp`）→ 路径 → ID 稳定排序，截断时先丢什么完全可复现；
- `health`：有调用方且有处理方 = `connected`；只有调用方 = `dangling_client`（含链接阶段
  物化的 `unresolved_endpoint` 占位节点，表示路由改名/删除后的残留调用）；没有任何站内调用方
  = `orphan_server`（端点定义与处理方仍然保留，可能是外部消费端）；
- `endpoints[].file/line` 是**端点定义**位置；MCP 输出不再单独给 `path`/`method`/`signature`
  （`label` 已含 `GET /api/...`，完整字段见核心 `ContractsView` 卡片）；RPC/MCP 端点本来
  也没有 HTTP 方法；
- `callers[].file/line` 与 `handlers[].file/line` 分别是**调用发生处**与**处理方定义处**，
  `kind` 是节点种类（`function`/`method`/`file`…）；
- `caller_count`/`handler_count` 是去重后的完整数量；`callers`/`handlers` 每侧最多列 12 条
  （超出时 `truncated=true` 并在 `hints` 说明）；
- 不匹配任何端点时返回 `summary` 全 0 + 明确 `hints`（提示确认索引含路由/HTTP 客户端/
  `.proto`/MCP 注册，或放宽过滤），不是错误；
- 本工具**不**返回 `structuredContent` 与 `_meta.ui`：契约图是 Web 视图，MCP Apps 微视图
  仍只覆盖 `code_map`/`callers`/`callees`/`impact`/`trace_path`（§3.1）。

### 4.16 `query_tables`

查询数据表读写所有权与局部外键邻域。事实来自 `reads_table`/`writes_table`/`foreign_key`
三条边；表定义来自 `.sql` DDL/迁移、Diesel `table!`、Prisma `model`、SQLAlchemy
`__tablename__`，代码里有读写但仓库没有定义的会以**隐式表**（占位节点）出现。

请求（全仓所有权清单）：

```json
{
  "name": "query_tables",
  "arguments": { "shared_writes_only": true, "limit": 40 }
}
```

请求（单表完整所有权 + 1 跳外键邻域）：

```json
{
  "name": "query_tables",
  "arguments": { "table": "orders" }
}
```

响应（`content[0].text` 是**单行紧凑 JSON**；示例为 `table: "orders"` 的单表查询，
不传 `table` 时形状相同、`tables` 里是所有命中的表）：

```json
{
  "summary": { "total_tables": 1, "shared_write_count": 1, "implicit_count": 0 },
  "tables": [
    {
      "id": "table:orders",
      "label": "orders",
      "ownership_status": "shared_write",
      "writer_groups": ["crates/billing", "crates/orders"],
      "readers": [
        {
          "id": "crates/report/src/lib.rs::load_orders",
          "label": "load_orders",
          "kind": "function",
          "file": "crates/report/src/lib.rs",
          "line": 42
        }
      ],
      "writers": [
        {
          "id": "crates/orders/src/store.rs::OrderStore::save",
          "label": "save",
          "kind": "method",
          "file": "crates/orders/src/store.rs",
          "line": 88
        },
        {
          "id": "crates/billing/src/invoice.rs::persist",
          "label": "persist",
          "kind": "function",
          "file": "crates/billing/src/invoice.rs",
          "line": 31
        }
      ],
      "foreign_keys": [
        {
          "id": "table:users",
          "label": "users",
          "direction": "parent",
          "file": "db/migrations/001_init.sql",
          "line": 10,
          "via_file": "db/migrations/001_init.sql",
          "via_line": 7
        },
        {
          "id": "table:order_items",
          "label": "order_items",
          "direction": "child",
          "file": "db/migrations/001_init.sql",
          "line": 20,
          "via_file": "db/migrations/001_init.sql",
          "via_line": 24
        }
      ],
      "file": "db/migrations/001_init.sql",
      "line": 15
    }
  ],
  "truncated": false,
  "hints": []
}
```

参数：

| 参数 | 默认 | 说明 |
|---|---|---|
| `table` | — | 单表查询：`table:orders` 或裸表名 `orders`（大小写/引号等价，内部归一后比较）；附带 1 跳外键邻域 |
| `scope` | — | 表定义**或读/写方**所在文件与顶层分组前缀 |
| `shared_writes_only` | `false` | 只看被 2 个及以上顶层业务分组共写的表（隐式表同时共写也算） |
| `limit` | 40 | 表数；收紧到 10–200 |
| `hide_tests` | `true` | 过滤测试代码 |

字段与口径：

- `ownership_status` 优先级从严到宽：`implicit_only`（代码有读写、仓库无 DDL/ORM）>
  `shared_write`（≥2 个顶层分组写入）> `single_owner`（恰好 1 个）> `read_only`（没有写入方；
  `读 0` 表示连读都没有，即「只有 DDL、业务还没用上」）；
- 隐式表同时被多域共写时，`ownership_status` 取 `implicit_only`，但 `writer_groups` 仍列全
  写入分组、`shared_write_count` 也照常计数——两条结论都不丢；
- `readers`/`writers` 的 `file:line` 是**读/写发生处**（同一定义多处读写时取最靠前的一条）；
  `kind` 是节点种类；
- `tables[].file/line` 是表的**定义处**（隐式表取占位物化的引用位置）；`id` 是规范 ID
  `table:<name>`；
- `foreign_keys[].direction` 永远相对**本表**：`parent` 表示本表（子表）引用它，
  `child` 表示它（子表）引用本表；`file/line` 是**对端表**的定义位置，`via_file/via_line`
  是外键定义（`REFERENCES` 或 `@relation` 所在行）的位置。传了 `table` 时邻域按 1 跳双向展开，
  所以父表与子表都会出现；
- `via_line` 对 Prisma 取的是父表物理定义行（`@@map`/`model` 行），不是 `@relation` 字段行
  ——这是刻意的保守口径（保证目标名一定出现在该行上）；
- `readers`/`writers` 每侧最多 12 条、`foreign_keys` 最多 12 条（超出时 `truncated=true`
  并在 `hints` 说明）；
- `summary` 固定只给 `total_tables`/`shared_write_count`/`implicit_count`（`single_owner`、
  `read_only`、`foreign_key_count` 只在核心投影里，不重复塞进紧凑输出）；
- 传了 `table` 但表不在索引里：返回空 `tables` + `hints`（说明不在索引里并列出可选表），
  **绝不**换成另一张表；
- 索引里完全没有表时返回全 0 + 说明支持的数据源（`.sql`/Diesel/Prisma/SQLAlchemy/嵌入式 SQL），
  不是错误；本工具同样不返回 `structuredContent`。

### 4.17 `query_domain_files`

读取与图 1 逻辑树、图 2 工作台完全相同的文件级领域事实，不返回整图。无 `domain` 时返回
业务域摘要、V-measure/DoS/DoF、低置信与泄露计数；传 `domain` 时返回该域文件、四边界角色、
置信度/margin、五信号 Provenance、封装泄露证据与推荐读入口。

请求：

```json
{
  "name": "query_domain_files",
  "arguments": { "domain": "order", "include_roles": true, "include_shared": false, "limit": 40 }
}
```

响应（节选）：

```json
{
  "domain": {"id":"order","label":"Order","file_count":2},
  "files": [{
    "file":"src/order/api.rs","line":12,"loc":80,"domain_id":"order",
    "confidence":0.96,"margin":0.82,"provenance_tier":"anchor_direct",
    "boundary_role":"entrypoint","secondary_roles":[],
    "signals":[{"kind":"anchor","contribution":0.35,"evidence":["http:/api/order"]}],
    "encapsulation_leak":false,"leak_evidence":[]
  }],
  "recommended_entries":[{"file":"src/order/api.rs","line":12,"role":"entrypoint"}],
  "metrics":{"v_measure":0.91,"homogeneity":0.93,"completeness":0.89,"mean_dos":0.08,"mean_dof":0.94,"directory_purity":0.95},
  "truncated":false,"warnings":[]
}
```

- `include_roles` 默认 `true`；关闭时省略角色与次角色字段，保留定位、置信度与信号；
- `include_shared` 默认 `false`；开启后无域请求增加四类 Dock 摘要，也允许 `domain` 传
  `shared_kernel` / `shared_contract` / `infra` / `unassigned`；
- `limit` 默认 40，夹到 1–500；`truncated` 按限量前数量计算；未知域返回可恢复 `NOT_FOUND`。

### 4.18 `query_architecture_check`

架构治理的工具入口，两种模式共用一次调用：

- `mode: "reflexion"`（默认）——读取工作区根的 **Schema v2** `karta.arch.toml`（仅 `[domains.<id>]`、
  `allowed_dependencies`、`[[forbid]]`，不兼容 v1），只做一次轻量规则求值，把跨逻辑域依赖归入四态：
  `convergent`（一致）/ `divergent`（违规越界，带 `reason` 与调用处）/ `absent`（规则允许但
  代码里没有）/ `unmapped`（未归档文件）；返回 `summary`、`modules`、`divergences`、`absent`、
  `unmapped`、`truncated`、`hints`。零配置想先发现业务域用 `query_domain_files`；
- `mode: "proposed"` ——**动笔前**的拟议依赖预检：`from`/`to` 传模块 ID 或工作区相对路径
  （可选 `relation`），返回 `verdict`（`allowed` / `denied_by_forbid` / `denied_by_allowlist` /
  `same_module` / `unmapped_endpoint`）、`reason`、`creates_module_cycle`、
  `allowed_targets`（起点当前可依赖的模块）与 `suggested_bridges`（最多 3 个合法中转模块）。
  未配置规则文件时返回 `configured:false` 且 `isError:false`，提示先跑 `karta arch init`。

`mode: "proposed"` 请求：

```json
{
  "name": "query_architecture_check",
  "arguments": { "mode": "proposed", "from": "web", "to": "core", "relation": "calls" }
}
```

响应（节选）：

```json
{
  "mode": "proposed",
  "configured": true,
  "config_path": "karta.arch.toml",
  "verdict": "denied_by_forbid",
  "from_module": "web",
  "to_module": "core",
  "relation": "calls",
  "creates_module_cycle": true,
  "reason": "前端不得直接调用核心",
  "allowed_targets": ["bridge"],
  "suggested_bridges": ["bridge"],
  "freshness": {
    "state": "ready",
    "stale_changed": 0,
    "stale_removed": 0,
    "generation": 12,
    "sync_mode": "auto",
    "sync_ms": 7,
    "parsed_files": 1,
    "removed_files": 0,
    "fallback_full_rescan": false
  }
}
```

请求（四态反射）：


```json
{ "name": "query_architecture_check", "arguments": { "mode": "reflexion", "violations_only": true } }
```

响应（节选）：

```json
{
  "mode": "reflexion",
  "configured": true,
  "config_path": "karta.arch.toml",
  "summary": {
    "module_count": 10, "file_count": 124, "mapped_files": 124, "unmapped_files": 0,
    "convergent_count": 12, "divergent_count": 0, "forbidden_count": 0, "absent_count": 2,
    "allow_rules": 16, "forbid_rules": 6
  },
  "divergences": [
    {
      "from": "model", "to": "web", "reason": "model 位于依赖链最底层，不得依赖上层 crate/宿主", "ref_count": 3,
      "relations": { "calls": 3 },
      "evidence": [{ "file": "crates/karta-model/src/lib.rs", "line": 42, "relation": "calls" }]
    }
  ],
  "absent": [{ "from": "cli", "to": "artifacts", "relations": [] }],
  "unmapped": [{ "file": "docs/tool.rs", "group": "docs", "link_count": 3 }],
  "truncated": false,
  "hints": []
}
```

参数：

| 参数 | 默认 | 说明 |
|---|---|---|
| `mode` | `reflexion` | `reflexion` / `proposed`；其它值（含已删除的 `cluster`）→ `INVALID_ARGUMENT` |
| `scope` | — | 反射模式：模块 ID 或文件路径前缀 |
| `violations_only` | `false` | 反射模式：只返回违规边（`absent` 也随之清空） |
| `hide_tests` | `true` | 过滤测试代码 |
| `limit` | 60 | 反射边预算（1–500），展示截断前优先保留 `divergent` |

字段与口径：

- 缺少 `karta.arch.toml` 时返回 `configured:false` + 可操作 `hints`
  （先跑 `karta arch init` 或改用 `query_domain_files`），不是错误；坏 TOML 返回
  `INVALID_ARGUMENT` 并带解析问题；
- `mode=reflexion` 只调用一次轻量规则求值；`summary` 是「过滤后、限量前」口径；`divergences`
  每条形如 `src → dst` 的聚合边，证据最多 10 条 `file:line`；
- 领域归属指标、封装泄露与低置信文件由 `query_domain_files` 单独返回，不再夹带在规则反射里。

### 4.19 `query_events`

异步事件流的三段投影:发布方 → 事件通道 → 消费方。事实来自 `publishes_event`
(生产者 → 通道)与 `subscribes_event`(通道 → 消费者)两条边;通道身份是规范 ID
`event:<broker>:<topic>`,`<broker>` 只允许 `kafka`/`amqp`/`nats`/`redis`/`bus`。

请求(全部通道):

```json
{ "name": "query_events", "arguments": { "limit": 100 } }
```

响应(`content[0].text` 是**单行紧凑 JSON**,节选):

```json
{
  "summary": {
    "total_channels": 2, "connected_count": 1, "unconsumed_count": 0,
    "orphan_consumer_count": 1, "publisher_count": 1, "consumer_count": 2
  },
  "channels": [
    {
      "id": "event:kafka:order.created", "broker": "kafka", "topic": "order.created",
      "label": "kafka:order.created", "health": "connected",
      "file": "docs/asyncapi.json", "line": 5, "signature": "publish",
      "publisher_count": 1, "consumer_count": 1
    }
  ],
  "publishers": [{ "id": "src/publish.rs::send_order", "label": "send_order", "kind": "function", "file": "src/publish.rs", "line": 11 }],
  "consumers": [{ "id": "web/consume.ts::wire", "label": "wire", "kind": "function", "file": "web/consume.ts", "line": 3 }],
  "edges": [
    { "from": "src/publish.rs::send_order", "to": "event:kafka:order.created", "relation": "publishes_event", "confidence": "INFERRED", "file": "src/publish.rs", "line": 12 }
  ],
  "truncated": false,
  "hints": []
}
```

参数:

| 参数 | 默认 | 说明 |
|---|---|---|
| `broker` | 全部 | `kafka`/`amqp`/`nats`/`redis`/`bus`;单值、逗号串或数组 |
| `health` | 全部 | `connected`/`unconsumed`/`orphan_consumer`;同样支持单值或数组 |
| `topic_prefix` | — | topic 或展示名前缀(如 `order.`) |
| `scope` | — | 发布方/消费方或通道定义所在文件与顶层分组前缀 |
| `limit` | 100 | 通道数,收紧到 10–200 |
| `hide_tests` | `true` | 过滤测试代码 |

字段与口径:

- `summary`/`channels` 是**过滤后、限量前**口径,所以 `summary.total_channels` 可能大于
  `channels` 长度(此时 `truncated=true`);排序是 broker(`kafka`→`amqp`→`nats`→`redis`→
  `bus`)→ topic → ID,截断时先丢什么完全可复现;
- `health`:两侧都有真实边 = `connected`;只有发布方 = `unconsumed`(缺订阅者/事件已废弃);
  只有消费方 = `orphan_consumer`(外部上游或遗留死订阅)。**两侧都没有真实边的通道不进结果**,
  数量写进 `hints`,不伪造状态;
- `signature` 为 `unresolved_event` 表示这是链接阶段物化的占位通道(代码里有发布/订阅,
  仓库里没有 AsyncAPI 定义);AsyncAPI 声明的通道保留 `publish`/`subscribe` 方向;
- `edges` 每条都带发布处/订阅处的 `file:line`;跨语言(Kafka Rust ↔ TS、AMQP Python ↔ Go 等)
  按归一化 topic 精确汇合,不做名字相似度猜测;
- 没有任何事件来源时返回全 0 + 说明支持的来源(AsyncAPI JSON、Kafka、RabbitMQ、NATS、
  Redis Pub/Sub、显式事件总线),不是错误;本工具同样不返回 `structuredContent`。

### 4.20 `export_diagram`

把任一视图导出成工程图 DSL，供 agent 写设计文档 / PR 总结时直接粘贴。视图口径与工作台
完全一致：导出器只消费**已算好的视图投影**，不重新过滤、不重排、不补边。

请求：

```json
{ "name": "export_diagram", "arguments": { "view": "events", "format": "mermaid" } }
```

响应（`content[0].text` 是单行紧凑 JSON）：

```json
{
  "format": "mermaid",
  "view": "events",
  "dsl": "%% karta export · view=events format=mermaid title=异步事件流
flowchart LR
  subgraph g0[\"发布方模块\"]
 ...",
  "truncated": false,
  "node_count": 6,
  "edge_count": 3,
  "hints": []
}
```

参数：

| 参数 | 默认 | 说明 |
|---|---|---|
| `view` | 必填 | `architecture`/`flow`/`domain`/`butterfly`/`path`/`dsm`/`treemap`/`contracts`/`data_model`/`reflexion`/`events` |
| `format` | `mermaid` | `mermaid` / `d2` / `likec4` |
| `focus` | — | 执行流入口 / 蝴蝶流焦点 / 路径起点 |
| `to` | — | 路径终点（仅 `path`） |
| `scope` | — | 领域模型 / 数据模型 / 反射 / 事件的作用域前缀 |
| `mode` | `ownership` | 数据模型模式：`ownership` / `erd` |
| `reduce` | `false` | 架构图折叠无关目录 |
| `expand` | — | 架构图展开的容器，逗号分隔 |
| `topic_prefix` | — | 事件 topic 前缀 |
| `depth` | 4 | 执行流 / 路径深度（1..=8） |
| `hops_in` / `hops_out` | 2 | 蝴蝶流跳数（1..=3） |
| `max_nodes` / `max_edges` | 300 / 800 | 出口预算；收紧到 1..=300 / 1..=800 |
| `title` | 视图名 | 图标题 |

字段与口径：

- `dsl` 以注释头开始，且注释符按目标格式走（Mermaid `%%`、D2 `#`、LikeC4 `//`），可直接落盘成
  `.mmd`/`.d2`/`.c4`；超预算时头部追加同前缀的 `TRUNCATED: showing N / M nodes, …`，同时
  `truncated=true`；
- 节点 ID 按视图 Vec 顺序确定性分配（`n0`、`n1`…），同一图两次导出逐字节一致；
- 标签统一转义：`"`→`'`、`<`→`‹`、`>`→`›`、`{}`→`()`、`;`→`,`、`#`→`♯`、`|`→`¦`，
  长度上限 80 字符——标签永远进不了 DSL 的结构边界；
- 模式与视图对应：`architecture`/`reflexion`/`contracts`/`events`/`dsm`/`treemap`/`butterfly`/
  `path` → `flowchart`，`flow` → `sequenceDiagram`，`domain` → `classDiagram`，
  `data_model` → `erDiagram`（D2 / LikeC4 各自映射形状与 `specification/model/views` 结构）；
- `reflexion` 需要工作区有 `karta.arch.toml`，否则返回 `INVALID_ARGUMENT` 并提示
  `karta arch init`——不返回空图；本工具同样不返回 `structuredContent`。

## 5. 本地 Bridge 的领域与受控回写接口

Bridge 只绑定 `127.0.0.1`，默认只读。`karta viz --allow-write` 只开放固定工作区根
`karta.arch.toml` 的局部写回，不接受任意写路径，也不改变 MCP 工具的只读属性。

| 方法与路径 | 响应 / 说明 |
|---|---|
| `GET /api/view/domains` | `DomainGovernanceView`：业务域、四角色文件、Dock、审计队列、五信号、反射叠加与对齐指标 |
| `GET /api/view/alignment` | `DomainAlignmentView`：物理组 ↔ 逻辑域 Ribbon 与当前作用域内的 V-measure/DoS/DoF；可选 `?scope=web/src` 按目录逐级下钻（左列变为下一级 `directory` / `file` 节点，响应回显规范化 `scope`）；Ribbon 携带按真实直属父目录纯度计算的 `misplaced_file_count` |
| `GET /api/view/treemap?mode=physical|logical` | 双视角 Treemap；文件叶子携带领域、置信度、熵、共变热点和角色 |
| `GET /api/arch/draft` | 纯内存生成 `{content,modules,format:"toml"}`；仅接受 `hide_tests`（默认 `true`）/`max_modules`（默认 40）/`max_rules`（默认 400），默认值同源自 `ArchInitOptions::default()`，不写盘 |
| `GET /api/arch/spec` | `{toml,spec,sha256,writable}`；只接受 ArchSpec v2 |
| `POST /api/arch/spec/preview-diff` | 请求 `{assignments:[{file,target,locked?}]}`；只读返回 `{diff,next_toml,sha256,patch}`，不写盘 |
| `PUT /api/arch/spec` | 同一 assignments 请求体 + `If-Match`；成功返回 `{sha256,bytes,spec}` 并立即刷新运行时配置 |

`domains` / `alignment` 与其它视图一样消费 `hide_tests`、`extracted_only` 查询参数，Bridge 与 WASM 的过滤口径一致；`domains` 同时下发内嵌的规则反射，其 `summary` 与同图、同规则、同 `(hide_tests, extracted_only)` 的 `karta arch check --format json` 一致。CLI 校验默认隐藏测试且只排除推断边的口径不变，可用 `--include-tests`、`--extracted-only` 显式切换；规则求值无损全量，展示预算只裁规则详情列表并优先保留违规。
邻域模式的 `GET /api/view/butterfly` 与 WASM `butterfly(target, options_json)` 共用 `ButterflyView`：`edges` 在原始 `src/dst/relation/confidence/file:line` 外附带 `src_side/dst_side`，前端与导出都以 `(side,id)` 定位三栏卡片，不再按裸 ID 猜端点。`limit` 与 `max_visited` 仍是两侧合计预算，双侧启用时入向取 `ceil(total/2)`、出向取 `floor(total/2)`，单侧 0 跳时另一侧获得全部预算；候选按 `EXTRACTED`、全图度数、稳定证据顺序入选。工作台配方允许 `(hops_in,hops_out)=(0,1)` 或 `(1,0)`，非法 `(0,0)` 归一化为 `(0,1)`；Type / Trait 镜头包含 `type_alias`。
路径视图的 `GET /api/view/path` 与 WASM `path` 默认 `depth=0`（不限跳数），仅受 `limit` 与 `max_visited` 安全预算约束；旧 URL 的 1..=3 仍表示显式上限，旧 UI 默认 / 最大值 4 及非法更大值迁移为 0，避免历史配方继续隐形限深。MCP `trace_path` 工具的既有 1..=4 跳参数契约不变。触及访问预算且未找到路径时，UI 必须报告“预算内尚未找到”，不能伪报确定不可达。
路径端点的 `GET /api/symbol-tree[?path=<dir-or-file>]` 与 WASM `symbol_tree(path)` 共用 core `symbol_tree`：缺省 `path` 返回仓库根的直接子目录 / 根文件，目录路径只返回直接子项，文件路径返回该文件内全部真实符号。响应 `{path,entries}` 中 `entries` 是 `entry_kind=directory|file|symbol` 的 tagged enum；目录带递归 `file_count/symbol_count`，文件带 `symbol_count`，符号保留原始 `id/label/kind/file/line/end_line/signature`。目录与文件按路径稳定排序，符号按行、名称、ID 稳定排序；不应用架构图连通性或展开过滤，孤立目录同样可选，前端逐层按需加载而非一次接收整仓符号。
`alignment` 的作用域口径在 Bridge 走 `?scope=<path>`，在 WASM 走 options JSON 顶层可选 `scope` 字段（如 `{"filters":{…},"scope":"web/src"}`）；缺省/空串为全局 `group_of` 顶层分组，指定作用域后只看该路径前缀内文件，并按作用域内列联表重算指标。错放按文件真实直属父目录（`parent_dir`）纯度逐文件判定：同一物理目录混入非主域的少数派文件才计入 Ribbon 的 `misplaced_file_count`，并令 `is_misplaced = misplaced_file_count > 0`；`sample_files` 优先给出错放文件，干净的多级子目录不会被上层容器连坐。
`karta.arch.toml` 的 `[domains.<id>]` 支持可选 `parent = "<域ID>"`（version 仍为 2，表名/ID 不变），父域声明可为纯分组容器；治理投影的 `DomainGovernanceDomain` 透出可选 `parent`（无父域时省略）。`alignment` 全局视角按 `parent` 链把右列折叠到顶层根域，指定 `scope` 下钻时右列保留叶子域；错放判定使用同一投影域口径，因此全局折叠隐藏内部子域混放，下钻后在叶子层暴露。Bridge 的 `GET /api/view/domains` 与 `GET /api/view/alignment` 共用领域引擎增量缓存：同一图代、配置与参数下仅切换 `scope` 只重算 Alluvial 分组，不再重复领域发现全量计算；作用域切换期间前端在画布上显示加载遮罩与目标作用域。`alignment` 的交互口径为单击节点/流带选中并检视，双击左侧可下钻目录或点击画布头「下钻 … ↘」进入下一级，错放明细展示在右侧检视器的同名第二主标签中。
预览结果中的 `patch.mode` 为 `incremental`：本批改派文件会先从所有域的旧 `pinned_files` 摘除，再与各自目标域的历史 pin 合并、去重并稳定排序；交换两个文件的归属也不会残留双向旧 pin。直接构造补丁时可省略 `mode`，缺省 `replace` 保持“出现的数组整表覆盖”语义，供 MDL 全量分配草案使用。

PUT 状态码固定：`403` 未显式 `--allow-write`；`428` 缺少 `If-Match`；`412` 原文 SHA-256
已变化（调用方必须重新 GET/预览）；`400` 请求、TOML 或 v2 结构非法；`200` 已完成保真局部
编辑、完整结构复验与同目录原子替换。`If-Match` 接受裸 SHA-256、双引号或 `W/` 前缀，
但写入仍执行强内容相等比较。Bridge 在同一互斥临界区内完成 If-Match 校验、原子替换与缓存刷新；
临时文件使用 `.<file>.<pid>.<sequence>.tmp` 独占创建，历史残留不会阻塞后续写回。预览/离线下载绝不表示已写盘。

WASM 对应纯内存接口是 `domains`、`alignment`、可选 spec 的 `treemap`、`preview_mdl_patch`、
`recomputeDomainIncremental` 与 `arch_draft(options_json)`；不加载 `toml`/`toml_edit`，
TOML 草案只由 `arch_draft` 生成文本、Diff 由 TypeScript 生成。工作台「业务领域与治理」只保留
`业务域边界`（`domain_governance`）、`Treemap`、`物理-逻辑 Alluvial`（`alignment`）三个形态，
规则详情随 `/api/view/domains` 一次下发，不再有独立的聚类或反射页面/端点。
领域引擎在 Worker 内复用三通道亲和与 PPR 状态，正常 pin 改派只执行至多三跳 ACL 局部传播及受影响文件重投影；
图、过滤参数、非 pin 配置结构或解锁语义变化会使缓存失效并明确回退全量计算。

## 6. 错误示例

工具错误（`result.isError=true`）：

```json
{
  "content": [
    {
      "type": "text",
      "text": "[AMBIGUOUS] 符号 run 有 2 个候选:\n- run (function) src/a.rs:3\n- run (function) src/b.rs:7"
    }
  ],
  "isError": true
}
```

协议错误：

```json
{
  "jsonrpc": "2.0",
  "id": 7,
  "error": { "code": -32601, "message": "未知方法: nope" }
}
```

## 7. v1 协议边界

- MCP 握手声明 `2025-06-18`，karta 工具契约以本文 v1 为准；
- 工具名、参数和响应只使用本文当前定义，不提供历史迁移或旧字段映射；
- 图文件 `schema` 与协议版本独立；`schema != 3` 时 `status` 报 `failed`/加载错误，
  不返回半份结果，索引侧只能全量重建；
- `--toolset core` 只压缩 `tools/list` 的首轮上下文，`--toolset full` 展示全部 20 个；
  两档的 `tools/call` 使用同一当前协议；
- 成功结果的 `freshness` / `blindspot_warning` / `unresolved_in_file` 是诚实度信息；
  判断工具是否执行失败必须同时读 `isError` 与 `code/status`。