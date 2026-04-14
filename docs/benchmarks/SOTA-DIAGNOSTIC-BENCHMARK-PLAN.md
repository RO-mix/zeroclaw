# SOTA Diagnostic Benchmark Plan v1.3

> Production-grade E2E benchmark for System A (Graph-RAG Ingestion) and System B (Memory Engine).
> Goal: test every algorithm, tune every constant, fix every weak spot — on real services.

## 0.1 Terms and Network Endpoints

**ZeroClaw Gateway** is the **single HTTP listener** in the ZeroClaw daemon (same process as the agent): REST/WebSocket API, `GET /health`, and `GET /metrics` (Prometheus text when the Prometheus observer is enabled). It is **not** the Ingestion Service, **not** a separate reverse proxy, and **not** Honcho.

| Service | Default base (local Docker stack) | Notes |
|---------|-----------------------------------|--------|
| Ingestion | `http://localhost:8888` | Graph-RAG `/v1/query`, `GET /v1/metrics` (JSON metrics) |
| Grafeo | `http://localhost:7474` | Cypher HTTP |
| Qdrant | `http://localhost:6444` | Collections API |
| Redis | `localhost:6380` | TCP |
| Embedding hub | `localhost:7777` | gRPC/HTTP per stack |
| **ZeroClaw Gateway** | `http://localhost:42617` | Config: `[gateway]` / **`ZEROCLAW_GATEWAY_PORT`** (schema default **42617**) |

**Canonical base URL for pilots and orchestrators:**

`ZEROCLAW_BASE_URL=http://localhost:${ZEROCLAW_GATEWAY_PORT:-42617}`

Use this for `GET /health`, `GET /metrics`, and any HTTP calls that target the daemon (including LLM-as-Judge webhook to the gateway). **`docker-compose.prod.yml`** may also publish **8080:8080**; that is only relevant if the daemon is configured to listen on 8080 — do not assume 8080 when the default port is unchanged.

### Path labels (avoid false positives in reports)

- **Path_A_ingestion** — прямой вызов Ingestion Service: `POST /v1/query` (порт **8888** в типичном compose). Фазы оркестратора **4** и HTTP-пилоты.
- **Path_B_gateway_ws** — агент через ZeroClaw gateway: WebSocket **`/ws/chat`** на **`ZEROCLAW_BASE_URL`** (по умолчанию **42617**). Фаза оркестратора **11** (`tests/pilot/gateway_ws_benchmark.py`); опционально смотреть `tool_call` с именем **`project_knowledge`**.
- **Path_B_two_step** (рекомендуемый протокол агента) — первый вызов Ingestion с **`include_analysis: false`** и без **`pipeline_debug`**, при необходимости второй узкий запрос (тот же `/v1/query` с меньшим `top_k` / уточнённым `query`, либо `POST /v1/chunks` по `chunk_id` из `evidence_chains`). Спецификация: **`docs/architecture/sota-query-paths.md`** (раздел *Two-step agent protocol*). Smoke: **S7** (lean) + **S9** (chunks); опционально **S8** (golden corpus).

## 0. Algorithm Registry (What We're Testing)

### System A — Ingestion Service (Python)

| ID | Algorithm | File | Critical Constants |
|----|-----------|------|--------------------|
| A1 | QueryIntentClassifier — pattern-count scoring | `core/query_intent.py` | 7 intent categories, 49 patterns, `confidence = max/total` |
| A2 | QueryDecomposer — AND/OR tree (regex + LLM) | `core/query_decomposer.py` | `COMPLEXITY_THRESHOLD=80`, 5 regex detectors, `max_keywords=10`, conjunction min=10 chars |
| A3 | TieredExtractor — rule/lightweight/heavy LLM | `core/graph_builder.py` | `<500→RULE`, `<2000→LIGHTWEIGHT`, `>=2000→HEAVY`, truncation=4000 |
| A4 | SchemaGraphBuilder — markdown + merge | `core/schema_graph_builder.py` | `stable_id=md5[:12]`, 15 node types, 18 relation types, confidence 0.70–0.95 |
| A5 | LocalGraphBuilder — ephemeral query graph | `core/local_graph_builder.py` | co-occurrence NER, 14 tech terms, 40 stop words, PageRank top-10, Betweenness top-5, max 20 evidence chains |
| A6 | AgREE Loop — self-reflection | `core/agree_loop.py` | `min_coverage=0.6`, weights `0.30/0.30/0.25/0.15`, `max_cc=2`, `min_bridge_ratio=0.1`, `min_keyword_coverage=0.5`, `min_nodes_for_eval=3` |
| A7 | Pipeline — /v1/query 6-stage | `app.py` | top_k=10, graph seed kw=5, re-retrieve limit=5, response caps: passages=20, evidence=10, seeds=20 |

### System B — Memory Engine (Rust)

| ID | Algorithm | File | Critical Constants |
|----|-----------|------|--------------------|
| B1 | RetrievalPipeline — 6-stage + RRF | `retrieval.rs` | `fts_early_return=0.85`, `rrf_k=60`, `cache_ttl=300s`, `stage_timeout=500ms`, `graph_rag_hops=2` |
| B2 | RRF / Weighted RRF | `vector.rs`, `librarian.rs` | `k=60`, rank-only (scores ignored) |
| B3 | Hybrid Merge — linear weighted | `vector.rs` | `vector_weight * cosine + keyword_weight * bm25_norm` |
| B4 | MultiplexMemory — 5-layer parallel | `sota_hybrid.rs` | graph=limit/2, fire-and-forget stores, max-score merge |
| B5 | Consolidation — 4-phase LLM | `consolidation.rs` | truncation=4000, supersede threshold core=0.80 facts=0.70, fact_key=6 words |
| B6 | KnowledgeGraph — SQLite FTS5 | `knowledge_graph.rs` | WAL, score=-rank, MAX_SUBGRAPH_DEPTH=100 |
| B7 | Importance scoring | `importance.rs` | Core=0.7, Daily=0.3, Conv=0.2, keyword_boost max=0.2, 10 keywords |
| B8 | Time decay | `decay.rs` | half_life=7 days, Core exempt |
| B9 | Context formation | `agent/loop_.rs` | recall limit=5, decay=7d, filters: autosave, tool_result |

---

## 1. Smoke Tests (Phase S)

> Fast sanity checks (~30s total). Run before every PR merge and deploy.

### S1: Service Connectivity
```
FOR service IN [qdrant, grafeo, ingestion, redis, embedding, zeroclaw_gateway]:
  ASSERT HTTP_GET(health_url) < 5s AND status < 500
  zeroclaw_gateway: GET {ZEROCLAW_BASE_URL}/health
```

Optional soft check: `GET {ZEROCLAW_BASE_URL}/metrics` — expect **200** with Prometheus text when the Prometheus observer is enabled; if disabled, record in the report and do not fail Phase S (align with daemon behavior for `/metrics`).

### S2: Ingestion Round-Trip
```
POST /v1/query {query: "ping", namespace: "smoke", top_k: 1}
ASSERT status == 200
ASSERT response.total_ms < 5000
ASSERT 'sub_questions' IN response
ASSERT 'agree' IN response
```

### S3: Decompose Sanity
```
POST /v1/decompose {query: "What is X?"}
ASSERT tier == "PASSTHROUGH"
ASSERT len(sub_questions) == 1
ASSERT len(keywords) >= 1
```

### S4: Grafeo Write/Read
```
POST /cypher {query: "MERGE (n:Smoke {id:'s1'}) SET n.v='ok' RETURN n.id"}
ASSERT rows[0][0] == 's1'
POST /cypher {query: "MATCH (n:Smoke {id:'s1'}) DELETE n RETURN count(n)"}
ASSERT rows[0][0] == 1
```

### S5: Qdrant Health
```
GET /collections
ASSERT status == 200
```

### S6: Metrics Endpoint
```
GET /v1/metrics
ASSERT status == 200
ASSERT 'latencies' IN response OR 'counters' IN response
```

### S7: Ingestion lean assess (Path B / tool payload hygiene)

Validates the **compact** `/v1/query` shape used for step 1 of the **Path_B_two_step** protocol (`docs/architecture/sota-query-paths.md`): AgREE + ids/scores without optional heavy blocks.

```
POST /v1/query {
  "query": "What is ZeroClaw?",
  "namespace": "smoke",
  "top_k": 5,
  "max_agree_iterations": 2,
  "include_analysis": false,
  "include_pipeline_debug": false
}
ASSERT status == 200
ASSERT 'sub_questions' IN response
ASSERT 'agree' IN response
ASSERT 'passages' IN response
ASSERT top-level key 'analysis' IS ABSENT
ASSERT top-level key 'pipeline_debug' IS ABSENT
FOR EACH p IN response.passages:
  ASSERT 'text' NOT IN p   # passages must remain id/score metadata only (see sota-query-paths.md)
```

**Soft metric (report only, do not fail Phase S):** record `len(json.dumps(response))` once per environment as a baseline for Path B truncation tuning (`ZEROCLAW_PROJECT_QUERY_MAX_OUTPUT_CHARS`).

**Follow-up (Phase D / pilots, not Phase S):** second HTTP call — same `namespace`, refined `query` from `agree.refined_sub_questions` or user task, `top_k <= 3`; assert new `chunk_id`s merge sensibly with step 1. Automate in `tests/pilot/` or gateway WS harness when stable.

**Pilot:** `tests/pilot/smoke_tests.py` → `s7_ingestion_lean_assess`.

### S8: Golden Graph-RAG (optional)

Requires ingested corpus in namespace `sota_benchmark`. Enable with **`RUN_GOLDEN_SMOKE=1`**.

```
POST /v1/query { "query": "<L1 benchmark question>", "namespace": "sota_benchmark", "top_k": 5, "include_analysis": true }
ASSERT status == 200
ASSERT len(passages) >= 1
```

**Pilot:** `tests/pilot/smoke_tests.py` → `s8_golden_graph_rag_query` (skipped unless `RUN_GOLDEN_SMOKE`).

### S9: Chunks endpoint contract (Path B step 2)

Validates **`POST /v1/chunks`** for `project_knowledge` action **`query_ingestion_chunks`**. Unknown ids may return **`found: 0`** (no corpus required).

```
POST /v1/chunks { "chunk_ids": ["__smoke_no_such_chunk_id__"], "namespace": "default" }
ASSERT status == 200
ASSERT 'chunks' IN response
ASSERT response.requested == 1
```

**Pilot:** `tests/pilot/smoke_tests.py` → `s9_ingestion_chunks_contract`.

---

## 2. Algorithm Diagnostic Benchmarks (Phase D)

> Per-algorithm tests with parameter sweeps. Each test measures correctness + latency.

### D1: QueryIntentClassifier Accuracy

**Test matrix** (30 queries):
| Query | Expected Intent | Expected Strategy | Min Confidence |
|-------|----------------|-------------------|---------------|
| "Кто такой Иванов?" | ENTITY_LOOKUP | graph_primary | 0.5 |
| "Сравни X и Y" | COMPARISON | graph_weighted | 0.5 |
| "What is the timeline of events?" | TIMELINE | graph_primary | 0.4 |
| "Give me a brief overview" | SUMMARY | vector_expand | 0.4 |
| "random gibberish asdf" | EXPLORATORY | graph_weighted | — |
| ... (25 more covering all 7 intents) | | | |

**Metrics**: accuracy (intent match), confidence distribution, false-positive rate per intent.

**Known weak spot to validate**: EXPLORATORY always gets confidence=1.0 — test that low-signal queries don't get misleadingly high confidence.

### D2: QueryDecomposer Correctness + Complexity Detection

**Test matrix** (40 queries, 5 regex classes + passthrough + LLM):

| # | Query | Expected Tier | Expected Subs | Expected is_complex |
|---|-------|--------------|---------------|---------------------|
| 1 | "What is X?" (30 chars) | PASSTHROUGH | 1 | false |
| 2 | "Compare X and Y" | DETERMINISTIC | 3 (X?, Y?, original) | true |
| 3 | "How does X connect to Y" | DETERMINISTIC | 3 | true |
| 4 | "What happens if X fails?" | DETERMINISTIC | 2 | true |
| 5 | "List A and B and C" | DETERMINISTIC | 3 | false |
| 6 | "Which X has the most Y?" | DETERMINISTIC | >=1 | true |
| 7 | 100-char complex question | DETERMINISTIC | >=2 | true |
| 8–40 | Edge cases: empty, unicode, 500-char, nested conjunctions, short parts <10 chars | | | |

**Parameter sweep**:
- Vary `COMPLEXITY_THRESHOLD` from 40 to 160 by 20: measure is_complex accuracy
- Vary conjunction min length from 5 to 20: measure split quality

**Metrics**: tier accuracy, sub-question count correctness, keyword extraction recall, tree cost validity (AND=sum, OR=min).

**Known weak spots**:
- Multi-hop regex captures only `\w+` — test with multi-word entities
- Comparison regex clips at 30 chars — test with long entity names
- Conjunction drops parts <10 chars — test "A and B" where B is 8 chars

### D3: SchemaGraphBuilder Entity/Relation Extraction

**Test document**: `sota-hybrid-memory.md` (our architecture doc — known ground truth).

**Ground truth annotation** (manually curated subset):
| Entity | Type | Expected |
|--------|------|----------|
| MultiplexMemory | Component | YES |
| SqliteMemory | Component | YES |
| Qdrant | Technology | YES |
| Grafeo | Technology | YES |
| PageRank | Algorithm | YES |
| RRF | Algorithm | YES |
| BFS | Algorithm | YES |

**Metrics**:
- Entity Precision@K (what fraction of extracted entities are correct)
- Entity Recall (what fraction of ground-truth entities are found)
- Relation Precision/Recall
- stable_id collision count (should be 0 for <100 entities)
- Confidence distribution per extraction tier

**Known weak spots**:
- `stable_id` md5[:12] collision — compute actual collision probability for our entity set
- Heading hierarchy breaks on skipped levels — test doc with `#` then `###`
- Markdown list items: test nested lists

### D4: LocalGraphBuilder Co-occurrence + Grafeo Algorithms

**Setup**: Ingest 20 chunks from `sota-hybrid-memory.md` into Grafeo.

**Tests**:
1. **Entity extraction quality**: For 5 known passages, verify extracted entities vs manual annotations
2. **Co-occurrence edge correctness**: Two entities in same passage must have edge; entities in different passages must NOT have edge (unless bridge)
3. **Bridge detection**: Verify entity "MultiplexMemory" (appears in >2 chunks) is detected as bridge
4. **Grafeo BFS**: Seed from "MultiplexMemory", 1-hop → verify known neighbors
5. **Grafeo BFS**: Seed from "MultiplexMemory", 2-hop → verify transitive reach
6. **Evidence chain count**: Verify chains <= 20 cap
7. **Namespace cleanup**: After cleanup, MATCH (n {namespace:...}) returns 0

**Metrics per algorithm call**:
| Algorithm | Measure | Target |
|-----------|---------|--------|
| `local_graph_build` | latency p95 | <100ms for 20 passages |
| `grafeo_pagerank` | latency p95, top-10 node stability | <10ms, top-3 stable across runs |
| `grafeo_louvain` | latency p95, community count | <10ms |
| `grafeo_connected_components` | correctness (count matches expected) | <5ms |
| `grafeo_betweenness` | top-5 bridge stability | <10ms |
| Evidence chain builder | count, chunk_id linkage correctness | — |

**Known weak spots**:
- Capitalized-phrase extractor creates false positives at sentence start
- N+E individual Cypher calls (no batching) — measure total round-trip overhead
- PageRank/Louvain availability depends on Grafeo version

### D5: AgREE Loop Verdict Accuracy

**Test matrix** (15 cases with known expected verdicts):

| Case | Nodes | CCs | Communities | Bridges | Expected Verdict | Expected Coverage Range |
|------|-------|-----|-------------|---------|-----------------|------------------------|
| perfect_graph | 15 | 1 | [{all 15}] | [{e1,[c1,c2]}] | SUFFICIENT | 0.85–1.0 |
| disconnected | 12 | 6 | [] | [] | GAPS_FOUND | 0.0–0.40 |
| partial_kw | 10 | 1 | [{A,B}] | [] | GAPS_FOUND | 0.40–0.65 |
| all_keywords_covered | 8 | 2 | [{kw1,kw2},{kw3}] | [{kw1,c1}] | SUFFICIENT | 0.60–0.80 |
| empty_graph | 0 | 0 | [] | [] | SUFFICIENT | 1.0 (auto-pass) |
| just_below_threshold | 5 | 3 | [{A}] | [] | GAPS_FOUND | 0.55–0.62 |
| ... | | | | | | |

**Parameter sweep**:
- Vary `min_coverage_score` from 0.4 to 0.8 by 0.1
- Vary coverage weights (cc/kw/sq/bridge) — measure verdict stability
- Vary `max_cc_components` from 1 to 5 — identify optimal for our domain
- Vary `min_nodes_for_eval` from 1 to 10 — test auto-pass boundary

**Metrics**: verdict accuracy vs expected, coverage score distribution, refinement quality (are generated sub-questions useful?).

**Known weak spots**:
- `min_nodes_for_eval=3` auto-passes sparse graphs — test with 1, 2, 3 nodes + real queries
- Keyword substring matching: "api" matches "mapping" — verify false positive rate
- Coverage < 0.6 + no gaps = SUFFICIENT — is this permissive logic correct?

### D6: Pipeline /v1/query End-to-End

**Pre-condition**: `sota-hybrid-memory.md` ingested to Grafeo (162 entities, 45 relations).

**Test matrix** (20 queries, 4 difficulty levels):

| Level | Query | Expected graph_seeds>0 | Expected entity hits | Expected agree_verdict |
|-------|-------|----------------------|---------------------|----------------------|
| L1 | "What is MultiplexMemory?" | YES (>2) | >=3 | SUFFICIENT |
| L1 | "What database does Qdrant use for vectors?" | YES | >=1 | SUFFICIENT |
| L2 | "Compare SQLite and Qdrant backends" | YES (>3) | >=2 | SUFFICIENT |
| L2 | "How does BFS differ from PageRank in the graph stage?" | YES | >=2 | SUFFICIENT |
| L3 | "Trace data from ingestion through entity extraction to graph-seeded retrieval" | YES (>5) | >=3 | SUFFICIENT or GAPS |
| L3 | "How does AgREE use connected components and bridges to detect gaps?" | YES (>3) | >=3 | SUFFICIENT |
| L4 | "Design a test scenario exercising all 5 memory layers" | YES | >=4 | ANY |
| L4 | "If Grafeo is down, which pipeline stages degrade?" | YES | >=2 | SUFFICIENT |
| ... (12 more) | | | | |

**Metrics per query**:
- `pipeline_total` latency (ms)
- `pipeline_graph_seeds` latency (this is the bottleneck — 302ms p50 from last run)
- `graph_seed_count` — how many entities found via keyword regex
- `passage_count` — how many vector passages returned
- `expected_entity_hits / expected_entity_total` — recall of known entities
- `agree_verdict` and `agree_coverage_score`
- `decompose_tier` and `sub_question_count`

**Latency targets**:
| Stage | p50 Target | p95 Target |
|-------|-----------|-----------|
| decompose | <1ms | <5ms |
| vector_search | <10ms | <50ms |
| graph_seeds | <100ms | <500ms |
| local_graph | <20ms | <50ms |
| agree | <1ms | <5ms |
| **total** | <200ms | <800ms |

### D7: Retrieval Pipeline (Rust) RRF Quality

**Test**: Run same queries through Rust RetrievalPipeline with `stages=["fts","vector","graph"]`.

**Metrics**:
- RRF output ranking vs single-stage ranking — is fusion improving relevance?
- FTS early-return threshold (0.85): how often does it trigger? Is it correct?
- Graph stage contribution: does adding `graph` stage improve entity recall?
- `graph_rag` stage: seed count, BFS expansion count, BFS score discount (0.8x) effect

**Parameter sweep for RRF**:
- `rrf_k` from 10 to 120 by 10 — measure nDCG at each k
- `fts_early_return_score` from 0.5 to 1.0 by 0.1 — measure cache hit rate vs recall

**Known weak spot**: FTS and vector both call `Memory.recall()` — they produce the same results and artificially boost entries through RRF. Test by comparing 2-stage (fts+graph) vs 3-stage (fts+vector+graph).

### D8: MultiplexMemory Consistency

**Tests**:
1. Store 10 entries → immediate recall → verify all found
2. Store to primary → check Qdrant/Grafeo/Honcho within 1s (fire-and-forget lag)
3. Recall with limit=5 → verify score-based ranking correctness
4. `hybrid_recall()` → verify importance-based ranking correctness
5. Content dedup: store 2 entries with same content, different keys → verify only 1 returned

**Known weak spot**: Fire-and-forget stores — measure lag between primary write and secondary availability.

### D9: Consolidation Quality

**Test**: Feed 10 realistic conversation turns, inspect:
1. History entries created (should be 10)
2. Core facts extracted per turn (count + quality)
3. Entity extraction (count + type distribution)
4. Supersession: store conflicting fact → verify old fact deleted
5. `fact_content_key` collision: "User prefers dark mode on desktop" vs "User prefers dark mode on mobile" — verify separate keys

**Metrics**: fact extraction rate, supersession accuracy (true positives vs false positives), entity type distribution.

### D10: Context Formation Quality

**Test**: Given known memory content, verify `build_context()`:
1. Returns top-5 by score after decay
2. Filters autosave keys correctly
3. Filters `<tool_result` content correctly
4. Time decay reduces old entries (7d half-life verified)
5. Formatted output matches `[Memory context]...[/Memory context]`

---

## 3. Integration Scenarios (Phase I)

> Multi-component tests that exercise real system interactions.

### I1: Full RAG Cycle (Ingest → Query → Validate)
```
1. Ingest sota-hybrid-memory.md (local extraction + Grafeo + Qdrant)
2. Query: "What are the 5 memory layers?"
3. Validate: response contains MultiplexMemory, SQLite, Qdrant, Grafeo, Honcho
4. Validate: graph_seeds > 0
5. Validate: pipeline_total < 1000ms
6. Cleanup: delete namespace
```

### I2: AgREE Re-Retrieve Loop
```
1. Ingest small doc with 2 disconnected topics
2. Query spanning both topics (should trigger GAPS_FOUND)
3. Validate: agree_verdict == GAPS_FOUND on first iteration
4. Validate: refined_sub_questions generated
5. Validate: coverage_score increases after re-retrieve
6. Validate: final verdict == SUFFICIENT or MAX_ITERATIONS
```

### I3: Graph Seed → Chunk Resolution
```
1. Ingest doc with known entity-chunk mapping
2. Query with entity keyword
3. Validate: graph_seeds contain expected entity IDs
4. Validate: entity source_chunk_ids point to valid Qdrant chunks
5. Fetch chunks by ID → validate text matches
```

### I4: Degradation Graceful (Grafeo Down)
```
1. Stop Grafeo container
2. Run query → validate: pipeline completes, graph stages return empty, no crash
3. Validate: vector_search stage still returns results
4. Validate: agree evaluates with empty graph → SUFFICIENT (auto-pass)
5. Restart Grafeo
```

### I5: Degradation Graceful (Qdrant Down)
```
1. Stop Qdrant
2. Run query → validate: pipeline handles failure gracefully
3. Validate: graph_seeds from Grafeo still work (if data exists)
4. Restart Qdrant
```

### I6: Multi-Turn Memory Accumulation (System B)
```
1. Turn 1: "My name is Alice" → consolidation stores fact
2. Turn 2: "I live in Berlin" → consolidation stores fact
3. Turn 3: "What do you know about me?" → recall should return both facts
4. Validate: build_context() includes both facts
5. Turn 4: "Actually I moved to London" → supersession should delete Berlin fact
6. Turn 5: "Where do I live?" → should return London, NOT Berlin
```

### I7: Cross-System Bridge (System A ↔ System B)
```
1. Ingest document via System A → entities in Grafeo
2. Agent conversation references same entities
3. Consolidation (System B) extracts entities → stores in graph category
4. New query: System B recall includes both System A Grafeo entities AND System B consolidated entities
```

---

## 4. Stress & Performance (Phase P)

### P1: Throughput Under Load
```
Concurrent queries: 1, 5, 10, 20
Measure: p50, p95, p99 latency per concurrency level
Measure: error rate at each level
Measure: Grafeo/Qdrant connection pool exhaustion threshold
```

### P2: Large Document Ingestion
```
Documents: 1KB, 10KB, 100KB, 500KB
Measure: extraction time, entity count, chunk count
Measure: Grafeo write throughput (entities/sec)
Measure: Qdrant upsert throughput (vectors/sec)
```

### P3: Graph Scale
```
Entity counts: 100, 500, 1000, 5000
Measure: BFS 1-hop latency, 2-hop latency, 3-hop latency
Measure: PageRank/Louvain execution time
Measure: graph_seeds lookup latency
```

### P4: Memory Recall at Scale
```
Memory entries: 100, 1000, 5000, 10000
Measure: recall latency by query complexity
Measure: FTS5 search performance
Measure: Qdrant cosine search performance
```

---

## 5. LLM-as-Judge Quality (Phase J)

Multi-turn scripts and judge HTTP calls MUST target the **ZeroClaw Gateway** base URL: **`GATEWAY_URL`**, or **`ZEROCLAW_BASE_URL`**, or default **`http://localhost:42617`** (port from **`ZEROCLAW_GATEWAY_PORT`**). Do not use ad-hoc ports (e.g. 3000) unless that port is explicitly configured for the daemon in your environment.

### J1: Response Relevance Scoring

For each query in D6 test matrix:
```
LLM_JUDGE(
    query=original_query,
    context=retrieved_passages,
    response=formatted_response,
    criteria=[relevance, completeness, precision, hallucination_free],
    scale=1-5
)
```

**Target**: avg relevance >= 3.5, avg hallucination_free >= 4.0

### J2: Context Quality Scoring

For each query, evaluate the formed context:
```
LLM_JUDGE(
    query=original_query,
    context_block=build_context_output,
    criteria=[
        "coverage: does context contain info needed to answer?",
        "noise: is there irrelevant info diluting the context?",
        "ordering: is most relevant info first?",
        "redundancy: is there duplicate information?"
    ]
)
```

### J3: Multi-Turn Dialogue Scoring

5 scenarios, 4-6 turns each:
1. **Knowledge accumulation**: store facts → recall → verify memory
2. **Contradiction resolution**: conflicting facts → verify supersession
3. **Graph-RAG activation**: ingest doc → query → verify RAG context used
4. **Degradation awareness**: service down → verify graceful response
5. **Cross-session memory**: facts from session A accessible in session B

---

## 6. Observability Requirements

Every benchmark phase MUST produce:

### Prometheus Metrics (two sources)

- **Ingestion Service:** `GET http://localhost:8888/v1/metrics` (JSON / structured metrics from the Python pipeline).
- **ZeroClaw daemon:** `GET {ZEROCLAW_BASE_URL}/metrics` — Prometheus text exposition on the **same** listener as the gateway API; default scrape URL **`http://localhost:42617/metrics`** when `ZEROCLAW_GATEWAY_PORT` is unset.

Collect:

- All pipeline stage latencies (count, avg, p50, p95, max)
- All algorithm call latencies
- All counters (decompose_total, agree_iterations, pipeline_queries, `zeroclaw_*`, etc.)
- Deltas between pre/post benchmark runs (per source)

### Structured Logs
- Every pipeline stage logs entry/exit with duration
- Every Grafeo Cypher call logs query + row count + duration
- Every AgREE evaluation logs verdict + coverage + gaps
- Every consolidation phase logs what was stored

### JSON Report
```json
{
    "timestamp": "...",
    "total_duration_ms": ...,
    "smoke_tests": { "passed": N, "failed": N, "details": [...] },
    "algorithm_diagnostics": {
        "A1_intent": { "accuracy": 0.87, "latency_p50_ms": 0.1, ... },
        "A2_decomposer": { "tier_accuracy": 0.95, "latency_p50_ms": 0.3, ... },
        ...
    },
    "integration_scenarios": { "passed": N, "failed": N, "details": [...] },
    "performance": { "p50_ms": ..., "p95_ms": ..., "throughput_qps": ... },
    "quality_scores": { "relevance_avg": ..., "context_quality_avg": ... },
    "constant_tuning": {
        "rrf_k_optimal": 60,
        "fts_early_return_optimal": 0.85,
        "agree_min_coverage_optimal": 0.6,
        ...
    },
    "bugs_found": [...],
    "recommendations": [...]
}
```

---

## 7. Known Bugs to Validate

From code review, these bugs MUST be confirmed or disproved by benchmarks:

| # | Bug | Severity | Test |
|---|-----|----------|------|
| 1 | FTS+vector stages produce identical results → double-boost in RRF | HIGH | D7: compare 2-stage vs 3-stage nDCG |
| 2 | Graph seeds collected but not injected into passage list | HIGH | D6: verify graph_seeds appear in passages |
| 3 | `min_nodes_for_eval=3` auto-passes insufficient graphs | MEDIUM | D5: test with 1,2,3 nodes |
| 4 | Keyword substring match: "api" matches "mapping" | MEDIUM | D5: test with deliberately ambiguous keywords |
| 5 | Coverage < 0.6 + no gaps = SUFFICIENT (permissive) | MEDIUM | D5: construct case with coverage=0.4, no gaps |
| 6 | `weighted_final_score()` defined but unused | LOW | D7: verify ranking uses raw scores only |
| 7 | Fire-and-forget stores: secondary lag | MEDIUM | D8: measure write-read lag |
| 8 | `fact_content_key` 6-word collision | MEDIUM | D9: test with similar-prefix facts |
| 9 | Integer division in GraphMetrics (sub-ms → 0) | LOW | Verify in Prometheus output |
| 10 | Cypher injection in graph stage (no quote escaping) | HIGH | Security: inject `'` in query keyword |
| 11 | Pipeline has no overall timeout | HIGH | P1: verify stuck query handling |
| 12 | AgREE re-retrieve silently swallows exceptions | MEDIUM | I4: test error propagation |
| 13 | `EXPLORATORY` intent gets confidence=1.0 | LOW | D1: verify with gibberish queries |
| 14 | Sparse vectors not wired (dead code) | INFO | Code audit confirmed |

---

## 8. Execution Order

```
Phase S → Smoke Tests                    (~30s)
Phase D → Algorithm Diagnostics          (~5 min)
Phase I → Integration Scenarios          (~3 min)
Phase P → Performance/Stress             (~5 min)
Phase J → LLM-as-Judge Quality           (~10 min, optional)
Report → JSON + Console                  (~1s)
```

**Total estimated runtime**: ~15 minutes without LLM-judge, ~25 minutes with.

**Environment (recommended for pilots):** set **`ZEROCLAW_BASE_URL`** or **`ZEROCLAW_GATEWAY_PORT`** so Phase S gateway checks, Prometheus scrapes, and Phase J judge calls agree with the running daemon. **`ZEROCLAW_METRICS_URL`** may override the full scrape URL for ZeroClaw in `prometheus_collector.py`.

---

## 9. Implementation Files

| File | Purpose |
|------|---------|
| `tests/pilot/smoke_tests.py` | Phase S: smoke tests |
| `tests/pilot/diagnostic_bench.py` | Phase D: per-algorithm diagnostics |
| `tests/pilot/integration_scenarios.py` | Phase I: cross-component scenarios |
| `tests/pilot/perf_bench.py` | Phase P: stress + performance |
| `tests/pilot/quality_judge.py` | Phase J: LLM-as-Judge scoring |
| `tests/pilot/benchmark_runner.py` | Master orchestrator |
| `tests/pilot/ground_truth.py` | Annotated ground truth for D3/D6 |

---

## 10. Success Criteria

| Metric | Threshold | Action if Failed |
|--------|-----------|-----------------|
| Smoke tests | 100% pass | Block deploy |
| Intent classifier accuracy | >= 85% | Tune patterns |
| Decomposer tier accuracy | >= 90% | Tune regexes + threshold |
| Entity extraction recall | >= 70% | Improve extraction tiers |
| AgREE verdict accuracy | >= 80% | Tune weights + thresholds |
| Pipeline p95 latency | < 800ms | Profile bottleneck |
| Graph seed recall | >= 50% entities found | Improve keyword matching |
| Context quality (LLM judge) | >= 3.5/5 | Tune retrieval params |
| Response relevance (LLM judge) | >= 3.5/5 | Tune context formation |
| Known bugs confirmed | 0 HIGH bugs remaining | Fix before merge |

---

## Changelog

| Version | Summary |
|---------|---------|
| **v1.3** | Phase **S8** (optional golden, was pilot S7) and **S9** (chunks contract); `tests/pilot/smoke_tests.py` implements S7–S9 with golden timeout fix. |
| **v1.2** | Path label **Path_B_two_step**; Phase **S7** lean `/v1/query` (no `analysis` / `pipeline_debug`, passages without `text`); cross-ref `docs/architecture/sota-query-paths.md`. |
| **v1.1** | ZeroClaw Gateway terminology; default port **42617**; `ZEROCLAW_BASE_URL` / `ZEROCLAW_GATEWAY_PORT`; Phase S includes gateway health; Observability splits Ingestion vs ZeroClaw metrics URLs; Phase J documents gateway base URL. |
| v1.0 | Initial diagnostic benchmark plan |
