# SOTA Memory Pilot Test Analysis Report

**Date:** 2026-04-12  
**Version:** ZeroClaw 0.6.9  
**Configuration:** 3T-CAM (Honcho disabled)

## Executive Summary

| Metric | Value | Target | Status |
|--------|-------|--------|--------|
| **Pass Rate** | 70% (7/10) | > 90% | ⚠️ Below target |
| **Avg Latency** | 28.4s | < 5s | ❌ Far above target |
| **Knowledge Update** | Partial | 100% | ⚠️ Works for location, fails for pets |
| **Structured CRUD** | Partial | 100% | ⚠️ UPDATE works but leaks history |

## Test Results by Scenario

### S1: Knowledge Updates

| Test | Expected | Actual | Status |
|------|----------|--------|--------|
| Store initial facts (Яндекс, Москва) | Stored | ✅ Stored | PASS |
| Store pets (Барсик) | Stored | ✅ Stored | PASS |
| Update work (Google, Лондон) | Updated | ✅ Updated | PASS |
| Add pet (Пиксель) | Added | ✅ Added | PASS |
| **Recall location** | Лондон, Google | ✅ Лондон, Google | **PASS** |
| **Recall pets** | Барсик, Пиксель | ❌ Not found | **FAIL** |

**Analysis:** Location facts are correctly updated and recalled. Pet facts are stored but not retrieved - likely due to missing vector embeddings or incorrect category.

### S11: Structured Memory CRUD

| Test | Expected | Actual | Status |
|------|----------|--------|--------|
| ADD (Neovim) | Stored | ✅ Stored | PASS |
| READ (Neovim) | Neovim | ✅ Neovim | PASS |
| UPDATE (Helix) | Updated | ✅ Updated | PASS |
| **READ after UPDATE** | Helix only | ⚠️ Helix + Neovim history | **PARTIAL** |

**Analysis:** UPDATE operation works but doesn't fully replace old value - system mentions history of previous editor.

## Database State Analysis

### SQLite (brain.db)

```
Total entries: 110+
Categories:
  - core: 47 (system facts, project info)
  - conversation: 40 (user messages)
  - daily: 21 (scheduled tasks)
  - secrets: 2
```

**Issues:**
- User facts (Алексей, питомцы) stored as `conversation` not `core`
- No structured fact extraction from conversations
- No deduplication of repeated facts

### Qdrant (Vector Store)

```
Collections:
  - project_test_e2e: 0 points
  - sota_e2e_test: 5 points
  - zeroclaw_memories: MISSING
```

**Critical Issue:** Main memory collection `zeroclaw_memories` does not exist. Vector search is not being used for user data.

### Grafeo (Knowledge Graph)

```
Nodes: 63 total
  - Component/ZeroClaw: 10
  - Backend/ZeroClaw: 4
  - Document: 3
  - Provider/ZeroClaw: 2
  - System/ZeroClaw: 1

Relationships: 20
  - HAS_COMPONENT, USES, USES_BACKEND, IMPLEMENTED_BY
```

**Issues:**
- Contains only ZeroClaw architecture, no user data
- No entities for "Алексей", "Барсик", "Пиксель", "Google", etc.
- Entity extraction from conversations not working

## Root Cause Analysis

### 1. Vector Store Not Initialized
The `zeroclaw_memories` collection is missing from Qdrant. This means:
- No vector embeddings for user conversations
- Hybrid search (FTS + vector) falls back to FTS only
- Semantic similarity search unavailable

**Fix:** Ensure `create_memory` initializes Qdrant collection on startup.

### 2. Entity Extraction Not Running
User facts are not being extracted to Grafeo:
- Conversations stored as raw text
- No NER/entity extraction pipeline
- Knowledge graph contains only static architecture

**Fix:** Enable entity extraction in `consolidate_turn` or add dedicated extraction pipeline.

### 3. Fact Categorization
User facts stored as `conversation` instead of `core`:
- Recall queries search `core` category
- User preferences not found

**Fix:** Implement fact extraction that promotes important facts to `core` category.

### 4. High Latency
Average 28.4s per query is unacceptable:
- Skills loading takes 5-10s
- LLM calls take 10-20s
- No caching of common patterns

**Fix:** 
- Lazy load skills
- Implement response caching
- Use smaller models for simple queries

## Recommendations

### Immediate (P0)
1. Create `zeroclaw_memories` collection in Qdrant on startup
2. Enable vector embeddings for conversation storage
3. Fix skill loading performance

### Short-term (P1)
1. Implement entity extraction from conversations
2. Add fact promotion from `conversation` to `core`
3. Implement UPDATE semantics that replace old values

### Medium-term (P2)
1. Add Reranker integration (gRPC to Inference Hub)
2. Implement Router for query classification
3. Add dreaming/consolidation cycle

## Metrics for Next Run

| Metric | Current | Target |
|--------|---------|--------|
| Pass Rate | 70% | > 90% |
| Avg Latency | 28.4s | < 5s |
| Vector Store Points | 5 | > 100 |
| Graph User Entities | 0 | > 10 |
| Knowledge Update Accuracy | 50% | 100% |

## Files Modified

- `.zeroclaw/config.toml` - Added SOTA pipeline config
- `docs/benchmarks/BENCHMARKS.md` - Created benchmark spec
- `tests/pilot/pilot_runner.py` - Created pilot test runner
- `tests/pilot/test_rerank_grpc.py` - Created rerank test

## Next Steps

1. Fix Qdrant collection initialization
2. Run pilot tests again
3. Implement entity extraction
4. Add Reranker to pipeline
5. Re-run full benchmark suite
