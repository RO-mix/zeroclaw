# AGENTS.md — ZeroClaw

Cross-tool agent instructions for any AI coding assistant working on this repository.

## Commands

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Full pre-PR validation (recommended):

```bash
./dev/ci.sh all
```

Docs-only changes: run markdown lint and link-integrity checks. If touching bootstrap scripts: `bash -n install.sh`.

Docker stack (`docker-compose.prod.yml`): to **restart or redeploy** after code or image changes, use **`make down`**, then **`make build`** when the image must be rebuilt, then **`make up`**. Prefer this cycle over ad-hoc `cargo run`, `kill-port`, or running the host binary when the intended runtime is the containerized stack. See [`docs/ops/MAKE_USAGE.md`](docs/ops/MAKE_USAGE.md).

**Docker / Gemini host directory (optional):** `docker-compose.prod.yml` bind-mounts a host path into `/zeroclaw-data/.gemini` (default `${HOME}/.gemini`, overridable via `GEMINI_HOST_CREDENTIALS` in `.env`; see `.env.example`). That exists so the **in-container Gemini provider** and the **`@google/gemini-cli` package** (installed in `Dockerfile.prod`) can reuse **Gemini CLI OAuth** files from the host (`oauth_creds.json`, etc.). It is **not** required for ZeroClaw as a whole: if you do not use the `gemini` provider or Gemini CLI inside the container, you do not need meaningful data in that mount—point it at an empty host directory, drop the bind in a **local** `docker-compose.override.yml`, or adjust compose on your fork. Other providers (API keys in env or workspace config) are unaffected.

**Faster local iteration:** Prefer host `cargo check` / `cargo clippy` / `cargo test` with the same `--features` you ship; Docker builds reuse BuildKit cache mounts for dependencies—avoid `docker compose build --no-cache` unless you suspect a bad cache.

**Persistent agent-installed packages:** The container uses named Docker volumes (`zeroclaw_apt_state`, `zeroclaw_pip`, `zeroclaw_npm`, etc.) to preserve packages installed by the agent at runtime (`apt install`, `pip install`, `npm install -g`). On first start, `docker-entrypoint.sh` initializes these volumes from the image snapshot. Packages survive container restarts and image rebuilds. To reset to image defaults: `docker volume rm zeroclaw_apt_state zeroclaw_apt_cache zeroclaw_apt_lists zeroclaw_pip zeroclaw_npm zeroclaw_local_bin`. Note: if the base image Python/Node version changes, delete the corresponding volumes to avoid conflicts.

## Project Snapshot

ZeroClaw is a Rust-first autonomous agent runtime optimized for performance, efficiency, stability, extensibility, sustainability, and security.

Core architecture is trait-driven and modular. Extend by implementing traits and registering in factory modules.

Key extension points:

- `src/providers/traits.rs` (`Provider`)
- `src/channels/traits.rs` (`Channel`)
- `src/tools/traits.rs` (`Tool`)
- `src/memory/traits.rs` (`Memory`)
- `src/observability/traits.rs` (`Observer`)
- `src/runtime/traits.rs` (`RuntimeAdapter`)
- `src/peripherals/traits.rs` (`Peripheral`) — hardware boards (STM32, RPi GPIO)

## Repository Map

- `src/main.rs` — CLI entrypoint and command routing
- `src/lib.rs` — module exports and shared command enums
- `src/config/` — schema + config loading/merging
- `src/agent/` — orchestration loop
- `src/gateway/` — webhook/gateway server
- `src/security/` — policy, pairing, secret store
- `src/memory/` — markdown/sqlite memory backends + embeddings/vector merge
- `src/providers/` — model providers and resilient wrapper
- `src/channels/` — Telegram/Discord/Slack/etc channels
- `src/tools/` — tool execution surface (shell, file, memory, browser)
- `src/peripherals/` — hardware peripherals (STM32, RPi GPIO)
- `src/runtime/` — runtime adapters (currently native)
- `docs/` — topic-based documentation (setup-guides, reference, ops, security, hardware, contributing, maintainers)
- `.github/` — CI, templates, automation workflows

## Risk Tiers

- **Low risk**: docs/chore/tests-only changes
- **Medium risk**: most `src/**` behavior changes without boundary/security impact
- **High risk**: `src/security/**`, `src/runtime/**`, `src/gateway/**`, `src/tools/**`, `.github/workflows/**`, access-control boundaries

When uncertain, classify as higher risk.

## Workflow

1. **Read before write** — inspect existing module, factory wiring, and adjacent tests before editing.
2. **One concern per PR** — avoid mixed feature+refactor+infra patches.
3. **Implement minimal patch** — no speculative abstractions, no config keys without a concrete use case.
4. **Validate by risk tier** — docs-only: lightweight checks. Code changes: full relevant checks.
5. **Document impact** — update PR notes for behavior, risk, side effects, and rollback.
6. **Queue hygiene** — stacked PR: declare `Depends on #...`. Replacing old PR: declare `Supersedes #...`.

Branch/commit/PR rules:
- Work from a non-`master` branch. Open a PR to `master`; do not push directly.
- Use conventional commit titles. Prefer small PRs (`size: XS/S/M`).
- Follow `.github/pull_request_template.md` fully.
- Never commit secrets, personal data, or real identity information (see `@docs/contributing/pr-discipline.md`).

## Anti-Patterns

- Do not add heavy dependencies for minor convenience.
- Do not silently weaken security policy or access constraints.
- Do not add speculative config/feature flags "just in case".
- Do not mix massive formatting-only changes with functional changes.
- Do not modify unrelated modules "while here".
- Do not bypass failing checks without explicit explanation.
- Do not hide behavior-changing side effects in refactor commits.
- Do not include personal identity or sensitive information in test data, examples, docs, or commits.

## SOTA Hybrid Memory Development (MANDATORY)

If you are modifying the memory subsystem, you MUST read `docs/architecture/sota-hybrid-memory.md` first.
1. **Branch:** All memory development happens on `feature/sota-memory`. Never commit to `main`.
2. **Minimal Core Touch:** Place heavy logic in isolated files (`src/memory/honcho.rs`, `src/memory/grafeo.rs`, `src/memory/sota_hybrid.rs`) and ONLY touch core files (`src/memory/mod.rs`, `src/config/schema.rs`) for the absolute bare minimum wiring. This ensures safe rebasing when upstream ZeroClaw updates.

## Query pipeline / Graph-RAG migration (feature/sota-memory)

When working on **ingestion query path**, **decomposition**, or **Graph-RAG** (Rust + Python ingestion + agent `project_knowledge` tool):

- **Living contract (canonical, git-tracked):** `docs/architecture/query-pipeline-agent-contract.md` — read first; **update it in the same PR** when contracts or code paths change.
- **Path B (mandatory doc sync):** Any change to **Path B** — the on-demand agent path from the **`project_knowledge`** tool through HTTP/gRPC to ingestion (`query_ingestion_graph_rag` / `/v1/query` / future RPC) — **must** update `docs/architecture/query-pipeline-agent-contract.md` (tables *Implemented contracts* and *Drift / exceptions*). Also update `docs/architecture/sota-query-paths.md` and, if the observable agent memory/loader story changes, `docs/architecture/diagrams/agent-loop-sota-hybrid-dataflow.md` (see §3.10–3.11 in `.cursor/plans/grafeo-layers-bridges-ingest-sota.plan.md`). Same PR as the code change.
- **Full roadmap (ingestion / decompose / gRPC):** `.cursor/plans/Rust query decomposition-53fa7d95.plan.md` (phases 0–10, risks).
- **Operational Grafeo layers / bridges / ingest boundary (agent graph):** `.cursor/plans/grafeo-layers-bridges-ingest-sota.plan.md` and `docs/architecture/adr-005-grafeo-layers-bridges-trust-ingest.md` — complements the roadmap above; **§3.11** aligns with `query-pipeline-agent-contract.md`.
- **Invariants (short):** decompose LLM only via **`Provider` + `[[model_routes]]`** (e.g. `hint:decompose`); **gRPC** as the primary inter-service transport (extend `ingestion_grpc_url` / `src/ingest/client.rs`); **one** canonical `ingestion.proto` — no drift between `proto/` and `services/ingestion_service/protos/`; gateway changes stay **thin** (`src/query/…`, tonic `add_service` or sidecar); **gRPC metadata** mirrors `X-API-Key` / `X-Request-ID`.
- **Architecture context:** `docs/architecture/sota-hybrid-memory.md`, `docs/architecture/sota-query-paths.md`.

## Linked References

- `@docs/contributing/change-playbooks.md` — adding providers, channels, tools, peripherals; security/gateway changes; architecture boundaries
- `@docs/contributing/pr-discipline.md` — privacy rules, superseded-PR attribution/templates, handoff template
- `@docs/contributing/docs-contract.md` — docs system contract, i18n rules, locale parity

## Learned User Preferences

- Often discusses technical work in Russian; respond in Russian when the user writes in Russian.
- When asking to save a plan for later, expects durable artifacts in the workspace (commonly under `.cursor/plans/`).
- Wants surprise LLM spend investigated by tracing background subsystems (for example heartbeat, cron, dreaming) and by distinguishing OpenRouter model slugs from direct provider configuration.
- When choosing global defaults for OpenRouter, prefers `deepseek/deepseek-v3.2` over Claude-family slug defaults for routine routing unless stated otherwise.
- When documentation and code disagree, treat the code as the source of truth and update the documentation to match.
- When authoring Mermaid in Markdown (for example architecture diagrams under `docs/architecture`), prefer quoted node labels and avoid raw dots, slashes, and fragile `subgraph`-to-node edges so VS Code/Cursor preview renders reliably.
- When discussing graph-backed memory, treats planner or execution graphs, conversational semantic graphs, and project-shaped graphs from ingestion as separable bases (often three distinct stores per workspace) rather than one undifferentiated graph.
- When both stability or CI hardening and major roadmap work (for example Stage C query decomposition) matter, prefers finishing the stability track first, then the next phase—still one concern per PR, not parallel mixed tracks.
- When executing linked multi-phase plans or roadmaps, prefers progressing through the listed phases and sub-tasks in order without skipping intermediate items unless the scope is explicitly narrowed.
- When validating failures, release readiness, or “live” test health, expects the assistant to actually run the relevant `cargo`/CI commands in the session and report concrete outcomes—not only suggest commands for the user to run.
- For hybrid-SOTA and `agent_loop` architecture analysis, prefers layered views—C4-style context/containers, data-flow (DFD), and sequence/event-style flows—grounded in both `docs/architecture` and the real code paths, not documentation alone.

## Learned Workspace Facts

- Companion services (e.g. Honcho, embedding) may be developed in sibling directories outside this repository; exact paths vary by machine.
- For hybrid SOTA and Grafeo-related validation, prefers exercising the real gateway dialog flow (API) and observing backend graph behavior rather than relying on graph-only unit tests in isolation.
- A full local `cargo test` run on Windows can diverge from Linux CI (`./dev/ci.sh`); when failures look environment-specific, treat CI as authoritative for merge readiness.
