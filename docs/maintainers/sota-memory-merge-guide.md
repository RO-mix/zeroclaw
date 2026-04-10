# SOTA Memory Branch Merge Guide

Guide for merging changes from `master` into `feature/sota-memory` branch.

## Branch Overview

The `feature/sota-memory` branch adds SOTA (State-of-the-Art) hybrid memory capabilities:
- Honcho v3 cognitive memory integration
- Grafeo graph memory integration
- HuggingFace Feature Extraction embeddings provider

## File Classification

### Isolated Files (Safe to Merge)

These files exist only in `feature/sota-memory` and won't conflict:

```
src/memory/honcho.rs          # Honcho v3 client
src/memory/grafeo.rs          # Grafeo graph client
src/memory/sota_hybrid.rs     # SOTA hybrid memory backend
docs/architecture/sota-hybrid-memory.md
```

### Files with Minimal Changes (Review Required)

These files have small additions that need careful merging:

| File | Changes | Merge Strategy |
|------|---------|----------------|
| `src/memory/mod.rs` | Added imports, `sota_hybrid` backend wiring | Accept master, re-add imports |
| `src/memory/embeddings.rs` | Added `HuggingFaceEmbedding` provider | Accept master, re-add provider |
| `src/config/schema.rs` | Added Honcho/Grafeo config fields | Accept master, re-add fields |
| `src/daemon/mod.rs` | Changed `create_memory` to `create_memory_with_storage_and_routes` | Keep our change |
| `src/cron/scheduler.rs` | Changed `create_memory` to `create_memory_with_storage_and_routes` | Keep our change |
| `src/commands/self_test.rs` | Changed `create_memory` to `create_memory_with_storage_and_routes` | Keep our change |

## Merge Procedure

### 1. Fetch Latest Master

```bash
git fetch origin master
```

### 2. Create Backup Branch

```bash
git checkout feature/sota-memory
git checkout -b feature/sota-memory-backup
git checkout feature/sota-memory
```

### 3. Merge Master

```bash
git merge origin/master
```

### 4. Resolve Conflicts

For each conflicting file:

#### `src/memory/embeddings.rs`

Keep the `HuggingFaceEmbedding` struct and its factory entry:

```rust
// Keep this struct
pub struct HuggingFaceEmbedding { ... }

// Keep this in create_embedding_provider()
"huggingface" => {
    let key = api_key.unwrap_or("");
    Box::new(HuggingFaceEmbedding::new(key, model, dims))
}
```

#### `src/memory/mod.rs`

Keep the `sota_hybrid` import and backend match arm:

```rust
// Keep import
pub mod sota_hybrid;

// Keep in create_memory_with_storage_and_routes()
"sota_hybrid" | "sota-hybrid" => { ... }
```

#### `src/config/schema.rs`

Keep Honcho and Grafeo config structs:

```rust
// Keep these structs
pub struct HonchoConfig { ... }
pub struct GrafeoConfig { ... }

// Keep these fields in MemoryConfig
pub honcho: HonchoConfig,
pub grafeo: GrafeoConfig,
```

#### `src/daemon/mod.rs`, `src/cron/scheduler.rs`, `src/commands/self_test.rs`

Keep `create_memory_with_storage_and_routes` calls instead of `create_memory`.

### 5. Verify Build

```bash
cargo check
cargo clippy --all-targets -- -D warnings
cargo test
```

### 6. Test Memory

```bash
# Start daemon
make up

# Check logs for errors
docker logs zeroclaw-daemon 2>&1 | grep -i "embed\|honcho\|grafeo\|error"
```

## Key Principles

1. **Minimize core file changes** — Heavy logic stays in isolated files
2. **Prefer additive changes** — Add new code rather than modifying existing
3. **Test after merge** — Always run full test suite after resolving conflicts
4. **Document conflicts** — Update this guide if new conflict patterns emerge

## Troubleshooting

### "Unknown embedding route hint" Warning

Ensure `embedding_routes` is passed to `create_memory_with_storage_and_routes()` in all call sites.

### HuggingFace 401 Unauthorized

Check that `api_key` is set in `[[embedding_routes]]` config and the token is valid.

### Honcho Connection Refused

Verify `honcho-api-1` container is running and accessible at the configured URL.
