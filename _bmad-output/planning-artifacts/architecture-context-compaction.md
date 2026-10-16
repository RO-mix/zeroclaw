---
status: draft
created: 2026-10-16
source: карта агент-лупа (agent-23, 2026-10-16) + docs/demiurge/AGENT_LOOP.md §10
---

# Architecture: Context Compaction with Narrative Summary

## Current State (verified, file:line)

- Trim engine: `crates/zeroclaw-runtime/src/agent/turn/history_trim.rs`
  - `trim_to_recent_turns*` (`:126/:135`), `drop_oldest_whole_turn` (`:364`),
    static breadcrumb insertion (`:385`).
- Trim triggers:
  - Pre-dispatch heuristic: `surface_oversized_dispatch_if_needed` (`turn/mod.rs:2019-2216`), emits `TurnEvent::HistoryTrimmed` (`:2136`).
  - Terminal enforcement on reported tokens: `enforce_reported_budget` (`:933`, `:2774`).
  - Overflow recovery: `try_recover_context_overflow` (`turn/context_recovery.rs`).
  - Count caps: `max_history_messages` → `trim_to_recent_turn_count` (`history_trim.rs:230`).
- Dead config: `context_compression` inert since #8196 (`zeroclaw-config/src/schema.rs:23518-23560`, warning-only validation).
- Session persistence: sqlite `SessionBackend` (`zeroclaw-infra/src/session_backend.rs:74`) + in-memory cache + crumb sidecar, reconciled post-turn (`orchestrator/mod.rs:4050+`). Compaction output must survive this resync.
- Cost: `CostTracker` sqlite ledger (`agent/cost.rs:641`), enforced per call (`provider_call.rs:211`).
- Trace: `record!` from `zeroclaw-log` → `runtime-trace.jsonl`.

## Target Design

### New module

`crates/zeroclaw-runtime/src/agent/turn/compaction.rs`:

- `summarize_span(span: &[ChatMessage], provider, budget) -> Result<ChatMessage>`
  — single LLM call with a fixed summarization system prompt (first-person narrative:
  done / established / in-progress / unknown).
- `select_compaction_span(history, budget) -> Range` — oldest-first whole turns,
  **skipping turns containing user messages** (kept verbatim) and any system prefix.
- `compact_history(history, ctx) -> CompactionOutcome` — pure-ish over the transcript
  buffer: replaces span with one summary `ChatMessage` carrying metadata marker
  (`zc-compaction-summary: true` in an internal field / role pair).

### Integration points (minimal diff surface)

1. `turn/mod.rs` pre-dispatch trim (`:2019`): if `context_compression.enabled` → attempt
   `compact_history` before falling back to `drop_oldest_whole_turn`.
2. `enforce_reported_budget` / overflow recovery: same entry, shared helper
   `maybe_compact_before_trim`.
3. Config schema (`zeroclaw-config`): revive `context_compression` fields (implement
   `enabled`, `trigger_tokens`, `summary_max_output_tokens`, `summary_provider`);
   delete or hard-reject previously inert fields; update validation to real errors on
   misuse.
4. Persistence: summary message is a regular transcript entry → flows through existing
   `rewrite_messages`/resync unchanged.
5. Events: reuse `TurnEvent::HistoryTrimmed` with extended payload
   (`mode: "summary" | "breadcrumb"`, sizes) — no new event type needed for MVP.

### Invariants

- I1: system prompt bytes never enter compaction input.
- I2: user turns never enter compaction span.
- I3: disabled config ⇒ code path byte-identical to current behavior (feature-gated).
- I4: summary failure ⇒ breadcrumb fallback, turn continues.
- I5: compaction is recorded in CostTracker under scope `context_compaction`.

## Risks

- R1: summary LLM call itself can fail mid-trim → mitigated by I4.
- R2: non-deterministic summaries complicate tests → tests assert structure/exemptions/fallback, not prose.
- R3: upstream may prefer removing dead config instead → PR presents both options; implementation is behind the existing flag either way.
