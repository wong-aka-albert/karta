# karta

**English** · [中文](README.zh.md)

[![CI](https://github.com/wong-aka-albert/karta/actions/workflows/ci.yml/badge.svg)](https://github.com/wong-aka-albert/karta/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](./LICENSE)

karta is a tool for reading code. It reads a repository into a graph and then answers
questions about the structure of that repository.

![The layered architecture view in the karta workbench](docs/assets/ui-architecture.png)

> The graph above is karta parsing its own repository.

## What problem it solves

karta lets you read an unfamiliar repository and understand how it is structured and how
its business logic works.

It does this in three ways.

1. **It shows the structure with a layered architecture view and a dependency matrix, and
   computes blast radius from it.** Dependencies expand from crate to directory to file,
   or collapse into one matrix, which answers how many layers the repository has, what
   depends on what, and whether there are cycles. Given one change, karta lists every
   position it reaches, and it works across stack boundaries: a backend endpoint maps
   back to its frontend call sites, and a table maps back to the code that reads and
   writes it as well as to its child tables.

2. **It connects the business flow with an entry flow view, a contracts view and a data
   model view.** The graph shows which middleware, guards and early returns a single HTTP
   request passes through on its way from entry point to database, which tables it reads
   or writes, and which messages it emits. HTTP routes, SQL DDL, protobuf and message
   queues are not part of source syntax, so karta parses them separately and joins them
   into the same graph; this is how a frontend call is matched to its backend handler,
   and how one table shows up as written by several business domains at once.

3. **It labels how each relationship was obtained.** Relationships seen directly in the
   syntax tree are marked `EXTRACTED`; relationships inferred from names or imports are
   marked `INFERRED`, and an inferred edge is created only when the match is unique. So
   every line in the graph shows how far it can be trusted, and `karta verify` takes the
   edges back to source and reports the ratios.

## What it covers

| Category | Contents |
|---|---|
| Languages | Rust, JavaScript, TypeScript, Python, Go, Java, C and C++, all parsed with tree-sitter |
| Non-syntax structure | HTTP routes and client calls, SQL DDL and migrations, protobuf, OpenAPI documents, MCP tool registrations, message queue producers and consumers |
| Queries | Symbols by name or path, call chains, blast radius, a repo map grouped by crate or directory, file-level import cycles |
| Architecture constraints | An allowlist in `karta.arch.toml` declares which crates may depend on which; results are reported as consistent, violation, missing or unclassified, with SARIF output |
| Export | Mermaid, D2 and LikeC4 diagram formats; checks whether documentation fences in Markdown are stale |

Indexing is incremental by file timestamp by default and parsing runs in parallel.
`karta-artifacts` parses the non-syntax structure separately and produces `endpoint:`,
`table:` and `event:` nodes plus seven cross-stack relations; the full list is in
[docs/design.md](docs/design.md). Export is limited to 300 nodes or 800 edges, and output
that exceeds the limits is marked `TRUNCATED` on its first line.

## Build and run

```bash
git clone https://github.com/wong-aka-albert/karta.git && cd karta
cargo build --release -p karta-cli      # produces target/release/karta

karta index .                           # writes the graph to .karta/graph.json
karta viz --port 5173                   # opens the browser workbench
```

The browser workbench has to be built separately:

```bash
cd web && pnpm install && pnpm build
# optional: rebuild the WASM part, requires a nightly toolchain and rust-src
pnpm build:wasm
```

## Commands

| Command | Description |
|---|---|
| `karta index [path]` | Build the graph and index manifest; writes `.karta/graph.json`. `--full` forces a full rebuild |
| `karta query` / `callers` / `callees` / `impact` | Symbols, call chains, blast radius |
| `karta code-map` / `import-cycles` / `stats` / `status` | Repo map, import cycles, statistics, index status |
| `karta verify [--min-precision 0.99]` | Edge precision audit, suitable for CI |
| `karta arch check` / `init` / `spec` | Architecture check, clustering draft, ArchSpec |
| `karta export --view … --format …` | Export to Mermaid, D2 or LikeC4 |
| `karta export --sync doc.md --check` | Check whether documentation fences are stale |
| `karta viz [--port 5173]` | Open the browser workbench |
| `karta mcp` | Start the MCP server over stdio |
| `karta install` / `uninstall` | Write the MCP configuration and the architecture check hook into host config |

## Three ways to use it

**The browser workbench.** `karta viz` listens on `127.0.0.1` only and opens the views
described above in read-only mode. This is the main way the tool is used.

**The command line.** It suits scripts and CI, and it suits the case where you have one
specific question and want the answer in a terminal.

**MCP.** `karta mcp` starts a stdio server that offers the same graph as MCP tools, so
an AI coding assistant can read exact structural information before it edits code. The
tool contracts live in [docs/protocol.md](docs/protocol.md), which is the single source
of truth.

## Known limitations

- `INFERRED` edges can be wrong on dynamic languages. Run `karta verify` to see the
  current precision before using them as a CI gate.
- URLs built at runtime, SQL generated at runtime and runtime topics are not parsed at
  all. 48 UI event names are deliberately not collected.
- Only a single repository is supported. Joint topology across multiple repositories is
  not implemented.
- `karta verify` currently sets a threshold on location precision only. Identity
  explainability is reported but does not affect the exit code.
- The browser workbench has to be built separately; `cargo build` does not produce it.

## How the code is organized

| Layer | Crates | Dependencies |
|---|---|---|
| Engine | `karta-core`, including the `FragmentBuilder` constraint layer | Depends on no other crate; performs no disk I/O when default features are off |
| Syntax primitives | `karta-treesitter` | Depends on `karta-core` and `tree-sitter`; carries no language grammar itself |
| Parsers and artifacts | `karta-rust`, `karta-js`, `karta-python`, `karta-go`, `karta-java`, `karta-cpp`, `karta-artifacts` | All depend on `karta-core`; the six language crates do not depend on each other and share only `karta-treesitter` |
| Host integration | `karta-mcp`, `karta-viz-server`, `karta-viz-web` | Depend on `karta-core`; `karta-viz-web` depends on core only and never crosses the WASM boundary |
| Entry point | `karta-cli` | Depends on all of the above and assembles language parsers through Cargo features |
| Interface | `web`, React and ELK | Reads data through either the HTTP or the WASM bridge |

The direction of dependencies is checked by `karta.arch.toml`. This repository is its own
test case: `karta index`, then `karta verify` (100% location precision), then
`karta arch check` (0 violations), then `karta export --sync docs/design.md --check`.

## Documentation

| Document | Contents |
|---|---|
| [docs/design.md](docs/design.md) | Design: graph model, parsing, linking, queries, and the definition of each view |
| [docs/protocol.md](docs/protocol.md) | MCP protocol, the single source of truth for tool contracts |
| [docs/viz-upgrade-plan.md](docs/viz-upgrade-plan.md) | Plan for the workbench and visualization upgrade |
| [docs/large-repo-viz-plan.md](docs/large-repo-viz-plan.md) | Large-repo visualization: progressive expansion and the full DSM |
| [docs/business-views-phase1-plan.md](docs/business-views-phase1-plan.md), [phase2](docs/business-views-phase2-plan.md), [phase3](docs/business-views-phase3-plan.md) | Cross-boundary business views, in three phases |
| [docs/ui-redesign-plan.md](docs/ui-redesign-plan.md) | Workbench interface de-noising and troubleshooting path rebuild |
| [docs/lang-extractors-split-plan.md](docs/lang-extractors-split-plan.md) | Splitting language parsers and thinning the base layer |
| [docs/agent-guardrails-plan.md](docs/agent-guardrails-plan.md) | MCP tool surface, architecture guardrails and engineering delivery |

## License

MIT
