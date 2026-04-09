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

## Linked References

- `@docs/contributing/change-playbooks.md` — adding providers, channels, tools, peripherals; security/gateway changes; architecture boundaries
- `@docs/contributing/pr-discipline.md` — privacy rules, superseded-PR attribution/templates, handoff template
- `@docs/contributing/docs-contract.md` — docs system contract, i18n rules, locale parity
