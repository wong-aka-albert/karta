# karta 外网推广与冷启动落地手册（含首发物料）

> **使用前替换 2 个链接占位符**：`[LIVE_DEMO_URL]`（已部署的 WASM 在线 Demo 地址）、`[YOUTUBE_DEMO_URL]`（3–5 分钟英文演示视频地址）。
> 仓库地址：`https://github.com/wong-aka-albert/karta`（MIT）

---

## 一、核心定位与 3 张差异化王牌

- **对外一句话定位**：**Deterministic local code-architecture graph & guardrails for humans and AI coding agents (Web Workbench + CLI + MCP).**（可验证的本地静态代码架构图与 AI 编程护栏）
- **为什么不卷“代码可视化”而打这 3 张牌**：
  1. **AI Coding Agent 的结构真相层 + 架构门禁**：用本地 Rust 图引擎 + `karta mcp` 替代盲目 `grep`，并用 `karta arch check`（`karta.arch.toml`）在提交前拦住 AI 制造的跨层违规。
  2. **打通非语法跨端断层**：不只画单语言 AST 函数调用，还通过 `karta-artifacts` 把 **HTTP 路由 ↔ 前端调用、SQL 表 ↔ 读写代码、Protobuf/OpenAPI、MCP 工具、消息队列生产/消费** 连成同一张图，直接算跨端爆炸半径。
  3. **可验证精度 + 文档防过期**：每条边标注 `EXTRACTED` / `INFERRED`，`karta verify` 回源码核对精度，`karta export --sync docs/design.md --check` 防止 Markdown 架构图在 CI 里过期。

---

## 二、外网冷启动 6 步执行清单

### Step 0：发行前基建与“去 AI 味”打磨（首发前 3–5 天，必须最先做完）
- **关键点**：
  - [ ] **把主页写好**：重写 `README.md` / `README.zh.md` 首屏（见物料 A），填好 GitHub 仓库 Description、Website（指向 `[LIVE_DEMO_URL]`）和 Topics（`rust` / `tree-sitter` / `mcp` / `code-analysis` / `architecture` / `wasm`），把最抓人的截图和 30s GIF 放第一屏。
  - [ ] **补齐帮助文档与用户手册**：校对 `docs/user-guide.md`（同步最新 10 个视图与「符号关系」合并口径），补一份简洁的英文 Quick Start + 常见问题/排障页（安装、索引、MCP 接入、CI 门禁、已知限制），避免海外用户点进文档只有内部设计计划。
  - [ ] **二进制 Release 包与下载链接**：把 `web/dist` 内嵌进 `karta-cli`，用 `cargo-dist` 发 GitHub Releases 预编译包（macOS arm64/x64、Linux、Windows），提供可复制的下载链接与 `brew` / `curl | sh` / PowerShell 安装命令；在 Release Notes 里附上 checksum 和快速验证命令 `karta index . && karta viz`。
  - [ ] **去 AI 痕迹打磨**：逐段通读 `README`、帮助文档、WASM Demo 页和首发文案——删掉“不仅……而且……”“赋能/闭环/一站式/无缝/革命性”等 AI 腔和机械排比，去掉滥用的 emoji 与多余粗体；把生硬的宣传口吻改成克制、直接的工程师表达，多用真实命令输出、真实报错示例和具体数字说话。
- **注意事项**：
  - **下载链接必须实测可跑**：在干净环境（或无 Rust/Node 的机器/容器）完整走一遍 `下载 → 运行 → 打开浏览器工作台` 和 `karta install` 接入 MCP。
  - **清理历史文档断层**：同步修正 `README.md` / `README.zh.md` / `docs/design.md` 里残留的旧 `karta-core` 模块描述与过期视图数，防止硬核读者一查源码就失去信任。
  - **界面与文案一起去 AI 味**：顺手过一遍工作台首屏空态、图例、Tooltips 和英文文案，去掉机器翻译腔与过长解释性小字。

### Step 1：打通“30 秒在线体验”（首发前 1–2 天）
- **关键点**：
  - [ ] 把 `[LIVE_DEMO_URL]`（WASM Demo）与 GitHub Releases 下载入口在 `README.md` 和主页顶部并排置顶。
  - [ ] 检查 Demo 落地页加载速度、默认快照内容与移动端/窄屏提示。
- **注意事项**：
  - WASM Demo 打开的第一帧必须立刻呈现有信息量的分层架构图或预设焦点，不要让访客面对空画布或要求先选本地文件。

### Step 2：录制“1 短 + 1 长”两条核心视频（首发前 1 天）
- **关键点**：
  - [ ] 录一条 **30 秒无配音高清短视频**（给 X 主帖和 README 首屏，见物料 B）。
  - [ ] 录一条 **3–5 分钟英文实测视频**传 YouTube，聚焦 `karta mcp` + `karta.arch.toml` 拦住 AI 改烂架构 + 跨端爆炸半径。
- **注意事项**：
  - 浏览器缩放到 **125%–150%** 录屏，1080p/60fps，确保手机刷 X 时也能看清卡片文字。
  - 剪掉所有敲命令等待和寒暄铺垫，前 3 秒直接上最反直觉的结果画面。

### Step 3：集中首发 Show HN + X + Reddit（首发日：美东周二至周四 08:00–10:00）
- **关键点**：
  - [ ] 首发 **Show HN**（物料 D），把 WASM Live Demo 放最前面。
  - [ ] 同步发 **X 原生视频帖**，链接放首条评论（物料 C）。
  - [ ] 按板块改写切入点，分开发 **`r/rust`**、**`r/ClaudeAI`** / **`r/cursor`**（物料 E）。
- **注意事项**：
  - 首发后 **4 小时内全程在线秒回评论**（HN/Reddit 算法极度依赖前两小时互动密度）。
  - X 主帖**不直接放 GitHub 外链**防限流；严禁跨社区复制同一段通稿，避免使用 *revolutionary / game-changer / 10x* 等浮夸词。

### Step 4：借势放大——英文周刊 + 定向中小 YouTuber（首发后第 2–5 天）
- **关键点**：
  - [ ] 投稿 **This Week in Rust**、**TLDR Dev**、**Console.dev**、**Changelog News**（物料 F）。
  - [ ] 提 PR 进 **Awesome MCP Servers**、`mcp.so`、Smithery、Awesome Rust。
  - [ ] 筛选 10–15 位 5k–50k 订阅的 Rust / AI Coding 垂类 YouTube 博主发 5 行冷邮件（物料 F）。
- **注意事项**：
  - 给博主的邮件**绝不堆功能表**；最有效的方式是用 `karta` 扫对方维护的开源仓或某热门项目，直接附截图 + Demo 链接。

### Step 5：明星仓库“架构解剖”二波传播 + 回流国内（第 2 周起）
- **关键点**：
  - [ ] 用 `karta` 扫 2–3 个知名开源项目，在 X 发 3–4 条连推拆解它们的真实分层、跨端耦合或隐藏环路并适度 `@` 原项目（物料 C）。
  - [ ] 将外网反馈与自举治理案例（`docs/case-studies/`）同步发 V2EX、掘金，并投稿阮一峰《科技爱好者周刊》（物料 G）。
- **注意事项**：
  - 分析别人仓库时保持客观技术探讨语气，多讲结构洞察而非“挑刺”。
  - 在 README 给出 5 行 CI 留存配置（物料 H），把尝鲜流量沉淀为长期 CI 使用与 README 自传播。

---

## 三、可直接使用的首发物料

### 物料 A：`README.md` 英文首屏改写版

```markdown
# karta

**Deterministic local code-architecture graph and guardrails for humans and AI coding agents.**

**[Try the live WASM demo →]([LIVE_DEMO_URL])** · **[Watch 3-min walkthrough]([YOUTUBE_DEMO_URL])** · [中文](README.zh.md)

Most code graph tools stop at single-language function calls—or ask an LLM to guess your architecture. `karta` parses your repository locally with tree-sitter (8 languages) **plus** non-syntax cross-stack artifacts (HTTP routes, client calls, SQL DDL, Protobuf, OpenAPI, MCP tools, message queues) into one verifiable graph.

- **Cross-stack blast radius & DSM**: Expand dependencies from crate/package to file or collapse into a Dependency Structure Matrix with cycle detection. Change a backend endpoint or SQL table and trace every affected frontend call site and writer domain.
- **Verifiable precision (`EXTRACTED` vs `INFERRED`)**: Every edge carries its evidence level and exact `file:line`. Run `karta verify` in CI to audit graph accuracy against source.
- **MCP + Architecture Guardrails for AI agents**: Connect `karta mcp` to Claude Code / Cursor so agents stop grepping blindly, and enforce module boundaries in `karta.arch.toml` (`karta arch check`, SARIF output) before bad abstractions land.
- **Zero-drift docs**: Export Mermaid, D2, or LikeC4 and fail CI when diagrams in Markdown go stale (`karta export --sync docs/design.md --check`).
```

---

### 物料 B：30 秒 X (Twitter) 爆点短视频分镜脚本

- **画面规格**：1920×1080，60fps，深色主题，浏览器缩放 125%–150%，关闭无关系统通知与书签栏，纯画面 + 极简大字字幕（无语音）。

| 时间 | 画面内容 | 屏幕大字字幕（英文） |
| :--- | :--- | :--- |
| **0–3s** | 直接展示分层架构图高亮跨端边，鼠标点击一条后端接口/数据表，右侧源码与受影响节点瞬间高亮 | `AI agents love breaking architecture. Stop letting them grep blindly.` |
| **3–10s** | 切到「接口契约 / 数据模型」视图，展示前端请求直连后端 Handler、或多域共写同一张表告警 | `Cross-stack graph: HTTP · SQL · Protobuf · Events — 100% local` |
| **10–17s** | 切到「DSM 矩阵」，高亮循环依赖红框与 MFAS 橙色拆环标记，点击格展开精确 `file:line` 源码证据 | `Every edge is labeled EXTRACTED or INFERRED — backed by file:line` |
| **17–24s** | 切到「符号关系（邻域 ↔ 路径）」或终端跑 `karta arch check` 输出 0 violations + `karta mcp` 接入示意 | `Give Claude Code / Cursor an exact graph via MCP + arch check in CI` |
| **24–30s** | 切回浏览器 WASM Demo 页面顺滑缩放一下，定格显示项目名与命令 `karta index . && karta viz` | `Open source (MIT) · Written in Rust · Try the live WASM demo ↓` |

---

### 物料 C：X (Twitter) 英文首发主帖 + 首评 + 解剖连推模板

#### 1. 首发主帖（附 30 秒原生视频，**不放外链**）
```text
I got tired of AI coding agents grepping blindly through large repos and quietly breaking module boundaries.

So I built karta — a 100% local Rust code-architecture graph (Web Workbench + CLI + MCP) that connects:
• 8 languages via tree-sitter
• HTTP routes ↔ frontend call sites
• SQL tables ↔ readers/writers
• Protobuf, OpenAPI, MCP & message queues

Every edge is labeled EXTRACTED or INFERRED with exact file:line evidence — pure static analysis, zero LLMs.

Live WASM demo & GitHub link in the reply ↓
```

#### 2. 首条回复（放链接，顺手带安装命令）
```text
Try it right in your browser (WASM demo parsing karta itself):
[LIVE_DEMO_URL]

GitHub (MIT):
https://github.com/wong-aka-albert/karta

Run locally on your own repo:
karta index . && karta viz
# or plug into Claude Code / Cursor:
karta mcp
```

#### 3. 明星仓库解剖连推模板（第 2 周用）
```text
[1/4] I ran my local Rust architecture graph (karta) on @[TARGET_REPO] to see its real dependency layers and cross-boundary flows.

Here are 3 interesting structural things that popped out in ~10 seconds (interactive WASM snapshot below) 🧵

[2/4] Layered architecture & DSM:
[配分层架构或 DSM 截图 + 一句客观结构观察，例如分层清晰度或某处隐藏环路]

[3/4] Highest-degree hub in Symbol Relations (Neighborhood view):
[配符号关系邻域截图，点出核心枢纽的扇入/扇出形态]

[4/4] Zero LLMs involved — pure tree-sitter + static artifact linking, every edge backed by file:line.
Explore the interactive snapshot yourself: [LIVE_DEMO_URL]
Repo: https://github.com/wong-aka-albert/karta
```

---

### 物料 D：Hacker News (`Show HN`) 英文首发帖

- **Title**：`Show HN: Karta – Local code-architecture graph and MCP guardrails in Rust`
- **URL**：直接填 `[LIVE_DEMO_URL]`（让 HN 读者点标题直接进可玩 Demo；或填 GitHub 仓库并在首段放 Demo）
- **作者首条评论（发帖后 1 分钟内发出）**：

```text
Hi HN, I built karta to solve two recurring problems when working on non-trivial repositories: understanding how a codebase is actually wired across stack boundaries, and keeping AI coding agents from drifting past module boundaries.

Live WASM demo (parsing karta's own Rust + TypeScript repo): [LIVE_DEMO_URL]
GitHub (MIT): https://github.com/wong-aka-albert/karta

What makes it different from typical AST call-graph tools:

1. Cross-stack non-syntax linking (`karta-artifacts`): Beyond tree-sitter parsing for 8 languages (Rust, TS/JS, Python, Go, Java, C/C++), karta extracts HTTP routes & client calls, SQL DDL/migrations, Protobuf, OpenAPI, MCP registrations, and MQ topics, joining them into the same graph. Changing a backend endpoint or table traces back to frontend callers and co-writing domains.
2. Explicit evidence grading: Every edge is marked `EXTRACTED` (direct syntax) or `INFERRED` (unique name/import match only). `karta verify` checks edges back against source and reports precision ratios for CI.
3. One graph for humans, CI, and agents:
   - Browser workbench (`karta viz`): layered architecture, DSM with cycle detection, entry execution flows, contracts/data-model/events, and symbol neighborhood/path queries.
   - CI guardrails (`karta arch check`): declarative allowlists in `karta.arch.toml` with SARIF output, plus `karta export --sync doc.md --check` to catch stale Mermaid/D2/LikeC4 diagrams.
   - MCP server (`karta mcp`): exposes the exact same structural queries to Claude Code / Cursor over stdio.

Honest limitations:
- `INFERRED` edges can still be noisy on dynamic languages (run `karta verify` before gating CI).
- Runtime-constructed URLs, dynamic SQL, and dynamic MQ topics are intentionally not parsed.
- Single-repository only for now (no cross-repo federation yet).

Happy to answer any questions about the graph model, tree-sitter extraction, or ELK/WASM frontend architecture.
```

---

### 物料 E：Reddit 分板块英文帖

#### 1. `r/rust`（突出 Rust 工程质量、tree-sitter + WASM + 自举 0 违规）
- **Title**：`I built karta: a local Rust + tree-sitter + WASM code-architecture graph, DSM, and MCP server (with live demo)`
- **Body**：
```markdown
I've been building **karta**, a local static code-graph engine in Rust (MIT) that parses 8 languages via tree-sitter plus cross-stack artifacts (HTTP routes, SQL DDL, Protobuf, OpenAPI, MQ topics) and serves both an interactive React/ELK workbench (via HTTP or WASM) and an MCP server.

- **Live WASM demo (karta indexing itself)**: [LIVE_DEMO_URL]
- **Repo**: https://github.com/wong-aka-albert/karta

A few Rust-specific design details I'm proud of:
- Core analysis and view projections compile to WASM (`karta-viz-web`) with zero filesystem I/O when default features are off.
- Language extractors (`karta-rust`, `karta-js`, `karta-python`, `karta-go`, `karta-java`, `karta-cpp`) are strictly isolated crates sharing only a thin `karta-treesitter` base.
- The repo dogfoods itself in CI: `karta index .`, `karta verify` (100% location precision), `karta arch check` (0 violations against `karta.arch.toml`), and `karta export --sync docs/design.md --check`.

Would love feedback on the Rust extractor edge cases or crate layering!
```

#### 2. `r/ClaudeAI` & `r/cursor`（突出省 Token、防 AI 改烂架构、跨端影响面）
- **Title**：`Stop letting Claude Code / Cursor grep blindly: I built a local MCP code-architecture graph + boundary guardrail (MIT)`
- **Body**：
```markdown
When using Claude Code / Cursor on medium-to-large repos, two things kept biting me:
1. Agents burn tons of tokens grepping around and still miss cross-stack call sites (e.g., changing a backend API or SQL table and forgetting the frontend caller).
2. Over a few sessions, agents quietly introduce circular dependencies and cross-layer imports.

I built **karta** (100% local, Rust, MIT) to give agents deterministic structural context via MCP (`karta mcp`) and enforce declarative architecture rules via `karta.arch.toml` (`karta arch check`).

- **Live WASM demo**: [LIVE_DEMO_URL]
- **3-min walkthrough**: [YOUTUBE_DEMO_URL]
- **GitHub**: https://github.com/wong-aka-albert/karta

Unlike LLM-generated repo summaries, every edge is statically parsed with tree-sitter + HTTP/SQL/Protobuf/Event extractors and graded `EXTRACTED` vs `INFERRED` with exact `file:line`. You can run `karta install` to wire up the MCP config and architecture check hook.
```

---

### 物料 F：海外中小 YouTuber 5 行冷邮件 + 英文周刊投稿

#### 1. 给 5k–50k 订阅 YouTuber 的冷邮件（严格控制在 5 行内）
- **Subject**：`Ran a local Rust code-graph on [THEIR_REPO / POPULAR_REPO] — live WASM link inside`
- **Body**：
```text
Hi [Name],

I enjoy your videos on [Rust / Claude Code / software architecture]. I just open-sourced **karta** — a 100% local Rust code-architecture graph + MCP guardrail that links tree-sitter ASTs with HTTP endpoints, SQL tables, and events.

I ran it on [their repo or a repo they recently covered] and hosted an interactive WASM snapshot you can click around in 10 seconds (no install): [LIVE_DEMO_URL]

Here's a 30s preview of the cross-stack blast radius & DSM cycle view: [VIDEO_OR_GIF_LINK] (Repo: https://github.com/wong-aka-albert/karta).

If you ever cover local dev tools or MCP workflows for large codebases, happy to help with a custom snapshot or walkthrough.
```

#### 2. 英文周刊投稿摘要（This Week in Rust / TLDR Dev / Console.dev）
```text
karta (MIT) — Local Rust code-architecture graph, cross-stack impact analyzer, and MCP guardrail. Parses 8 languages via tree-sitter plus HTTP routes, SQL DDL, Protobuf, OpenAPI, and message queues into a single graph with EXTRACTED/INFERRED evidence grading, DSM cycle detection, `karta.arch.toml` CI checks (SARIF), and Markdown diagram drift checks. Live WASM demo: [LIVE_DEMO_URL] | Repo: https://github.com/wong-aka-albert/karta
```

---

### 物料 G：中文回流首发帖（V2EX 分享创造 / 阮一峰周刊）

- **标题**：`开源了一个本地 Rust 代码架构图与 AI 编程护栏工具 karta（带在线 WASM Demo + MCP）`
- **正文**：
```markdown
做了个开源工具 **karta**（Rust + tree-sitter + React/ELK，MIT 协议），解决两个日常写大项目时的痛点：
1. 接手陌生仓库或改公共代码时，看不清跨端依赖（改一个后端接口或 SQL 表，到底波及了哪些前端调用和业务域）；
2. 用 Claude Code / Cursor 改代码时，AI 靠 grep 盲摸不仅费 Token，还很容易悄悄引入跨层依赖和循环引用。

**在线免安装 WASM Demo（解析 karta 自身仓库）**：[LIVE_DEMO_URL]
**GitHub**：https://github.com/wong-aka-albert/karta

核心特点：
- **100% 本地确定性静态分析**：tree-sitter 支持 Rust / TS / JS / Python / Go / Java / C / C++，并且把 HTTP 路由与前端调用、SQL 建表读写、Protobuf / OpenAPI、消息队列连成同一张图。
- **每条边带证据等级**：`EXTRACTED`（语法直出）和 `INFERRED`（唯一匹配推断）分开标，支持 `karta verify` 回源码核对精度。
- **一套图三用**：浏览器工作台（分层架构、DSM 矩阵与拆环、业务执行流、接口契约、数据模型、符号关系邻域/路径）、CI 架构门禁（`karta.arch.toml` + SARIF + Markdown 图防过期校验）、以及给 AI 助手用的 `karta mcp`。

也诚实列了限制：动态拼接的 URL/SQL/topic 不解析，目前仅支持单仓。欢迎试用 Demo 并拍砖！
```

---

### 物料 H：5 行 GitHub Action CI 留存模板（放进 README）

```yaml
- name: Verify architecture & diagram freshness
  run: |
    karta index .
    karta verify --min-precision 0.99
    karta arch check --fail-on-unmapped
    karta export --sync docs/design.md --check
```
