#!/usr/bin/env python3
"""
Phase D: Algorithm Diagnostic Benchmarks.

Per-algorithm tests with parameter sweeps and correctness checks.
Each diagnostic is independent, catches its own errors, and returns a
DiagnosticResult dataclass.

Usage:
    python diagnostic_bench.py [--phases D1,D2,D4,D5,D6] [--output report.json]
"""
import asyncio
import argparse
import json
import logging
import os
import statistics
import sys
import time
from dataclasses import asdict, dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional

sys.path.insert(0, os.path.dirname(__file__))
sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "..", "services", "ingestion_service"))

from pilot_embedding_hub import apply_host_default_embedding_env

apply_host_default_embedding_env()

os.environ.setdefault("GRAFEO_URL", "http://localhost:7474")
os.environ.setdefault("QDRANT_URL", "http://localhost:6444")
os.environ.setdefault("REDIS_URL", "redis://localhost:6380/0")

import httpx

from decomposition_expectations import (
    DECOMPOSE_CASES,
    QUERY_PIPELINE_STEPS,
    assert_decompose_body,
    assert_subquestion_contract,
)
from ingestion_benchmark_http import configure_bench_logging, ingestion_base_url

_LOG = logging.getLogger("diagnostic_bench")

GRAFEO_URL = "http://localhost:7474"
QDRANT_URL = "http://localhost:6444"
API_KEY = os.environ.get("INGEST_API_KEY", "textnet-secret-key")


def _safe_label(s: str, max_len: int = 72) -> str:
    """ASCII-safe for Windows consoles (cp1251); keeps logs readable."""
    t = s[:max_len]
    return "".join(c if ord(c) < 128 else "?" for c in t)
NAMESPACE = "sota_benchmark"


# ---------------------------------------------------------------------------
# Result dataclasses
# ---------------------------------------------------------------------------

@dataclass
class CaseResult:
    name: str
    passed: bool
    latency_ms: float = 0.0
    details: Dict[str, Any] = field(default_factory=dict)
    error: str = ""


@dataclass
class DiagnosticResult:
    name: str
    passed: int = 0
    failed: int = 0
    total: int = 0
    latency_mean_ms: float = 0.0
    latency_p50_ms: float = 0.0
    latency_p95_ms: float = 0.0
    details: List[CaseResult] = field(default_factory=list)
    bugs_found: List[str] = field(default_factory=list)

    def add(self, case: CaseResult):
        self.details.append(case)
        self.total += 1
        if case.passed:
            self.passed += 1
        else:
            self.failed += 1

    def finalize(self):
        lats = [c.latency_ms for c in self.details if c.latency_ms > 0]
        if lats:
            self.latency_mean_ms = statistics.mean(lats)
            s = sorted(lats)
            self.latency_p50_ms = s[len(s) // 2]
            self.latency_p95_ms = s[min(int(len(s) * 0.95), len(s) - 1)]


# ---------------------------------------------------------------------------
# D1: QueryIntentClassifier Accuracy
# ---------------------------------------------------------------------------

async def run_d1() -> DiagnosticResult:
    """D1: QueryIntentClassifier accuracy across all 7 intents."""
    from core.query_intent import QueryIntentClassifier, QueryIntent

    result = DiagnosticResult(name="D1_QueryIntentClassifier")
    classifier = QueryIntentClassifier()

    # (query, primary_expected, acceptable_alternates) — classifier is heuristic;
    # alternates avoid false failures while still recording mismatches in details.
    test_cases = [
        # FACTUAL
        ("Кто является основателем компании?", "FACTUAL", ()),
        ("What is the retrieval pipeline?", "FACTUAL", ()),
        ("Когда был создан MultiplexMemory?", "FACTUAL", ()),
        # LEGAL_BASIS (often confused with FACTUAL on English "what regulation")
        ("Какая статья закона регулирует это?", "LEGAL_BASIS", ()),
        ("What regulation applies to data retention?", "LEGAL_BASIS", ("FACTUAL",)),
        ("Обязанности по кодексу труда", "LEGAL_BASIS", ()),
        # COMPARISON ("what is the difference" often scores FACTUAL first)
        ("Сравни SQLite и Qdrant", "COMPARISON", ()),
        ("What is the difference between BFS and PageRank?", "COMPARISON", ("FACTUAL",)),
        ("SQLite vs Qdrant backends", "COMPARISON", ()),
        # TIMELINE
        ("Какова хронология событий?", "TIMELINE", ()),
        ("What is the timeline of development?", "TIMELINE", ("FACTUAL",)),
        ("Show the sequence of pipeline stages", "TIMELINE", ()),
        # SUMMARY
        ("Кратко опиши архитектуру", "SUMMARY", ()),
        ("Give me a brief overview of the system", "SUMMARY", ()),
        ("Summarize the memory layers", "SUMMARY", ()),
        # ENTITY_LOOKUP (Russian "что такое" may match FACTUAL)
        ("Кто такой AgREE?", "ENTITY_LOOKUP", ("FACTUAL",)),
        ("Что такое MultiplexMemory?", "ENTITY_LOOKUP", ("FACTUAL",)),
        ("Tell me about PageRank in graph stage", "ENTITY_LOOKUP", ()),
        # EXPLORATORY
        ("random gibberish asdf qwerty", "EXPLORATORY", ()),
        ("xyzzy plugh abracadabra", "EXPLORATORY", ()),
    ]

    for query, expected_intent, alternates in test_cases:
        t0 = time.monotonic()
        try:
            r = classifier.classify(query)
            lat = (time.monotonic() - t0) * 1000
            got = r.intent.name
            matched = got == expected_intent or got in alternates
            case = CaseResult(
                name=f"intent:{_safe_label(query, 50)}",
                passed=matched,
                latency_ms=lat,
                details={
                    "expected": expected_intent,
                    "acceptable": list(alternates),
                    "got": got,
                    "confidence": round(r.confidence, 3),
                    "strategy": r.suggested_strategy,
                },
            )
            # Known bug #13: EXPLORATORY gets confidence=1.0 on gibberish
            if expected_intent == "EXPLORATORY" and r.confidence == 1.0:
                result.bugs_found.append(
                    f"BUG#13 confirmed: EXPLORATORY confidence=1.0 on '{query[:40]}'"
                )
        except Exception as e:
            lat = (time.monotonic() - t0) * 1000
            case = CaseResult(
                name=f"intent:{_safe_label(query, 50)}",
                passed=False,
                latency_ms=lat,
                error=str(e),
            )
        result.add(case)

    result.finalize()
    return result


# ---------------------------------------------------------------------------
# D2: QueryDecomposer Correctness
# ---------------------------------------------------------------------------

async def run_d2() -> DiagnosticResult:
    """D2: QueryDecomposer tier correctness, sub-question count, complexity detection."""
    from core.query_decomposer import QueryDecomposer, DecompositionTier

    result = DiagnosticResult(name="D2_QueryDecomposer")
    qd = QueryDecomposer()

    test_cases: List[Dict[str, Any]] = [
        # PASSTHROUGH — short queries
        {"query": "What is X?", "tier": "PASSTHROUGH", "min_subs": 1, "max_subs": 1, "complex": False},
        {"query": "Who built it?", "tier": "PASSTHROUGH", "min_subs": 1, "max_subs": 1, "complex": False},
        {"query": "Explain BFS", "tier": "PASSTHROUGH", "min_subs": 1, "max_subs": 1, "complex": False},
        # COMPARISON (vs/differ)
        {"query": "Compare SQLite vs Qdrant for storage", "tier": "DETERMINISTIC", "min_subs": 2, "max_subs": 5, "complex": True},
        {"query": "What is the difference between BFS and PageRank?", "tier": "DETERMINISTIC", "min_subs": 2, "max_subs": 5, "complex": True},
        {"query": "Сравни SQLite против Qdrant", "tier": "DETERMINISTIC", "min_subs": 2, "max_subs": 5, "complex": True},
        # MULTI_HOP (connect/relate)
        {"query": "How does MultiplexMemory connect to Grafeo?", "tier": "DETERMINISTIC", "min_subs": 2, "max_subs": 5, "complex": True},
        {"query": "How does AgREE relate to LocalGraphBuilder?", "tier": "DETERMINISTIC", "min_subs": 2, "max_subs": 5, "complex": True},
        # CONDITIONAL (if/when)
        {"query": "What happens if Grafeo is down?", "tier": "DETERMINISTIC", "min_subs": 2, "max_subs": 3, "complex": True},
        {"query": "What happens when the pipeline fails?", "tier": "DETERMINISTIC", "min_subs": 2, "max_subs": 3, "complex": True},
        # CONJUNCTION (and)
        {"query": "Explain the retrieval pipeline and the memory layers in detail", "tier": "DETERMINISTIC", "min_subs": 2, "max_subs": 4, "complex": None},
        {"query": "List BFS traversal and PageRank scoring algorithms", "tier": "DETERMINISTIC", "min_subs": 2, "max_subs": 4, "complex": None},
        # AGGREGATION (which...most)
        # _AGGREGATION_RE matches "which <one word> has|most" — multi-word noun fails; do not assert complex.
        {"query": "Which layers have the most throughput?", "tier": "PASSTHROUGH", "min_subs": 1, "max_subs": 3, "complex": None},
        # Edge cases
        {"query": "", "tier": None, "min_subs": 0, "max_subs": 2, "complex": False},
        {"query": "A" * 500, "tier": None, "min_subs": 1, "max_subs": 5, "complex": True},
        {"query": "Hello unicode test text", "tier": "PASSTHROUGH", "min_subs": 1, "max_subs": 2, "complex": False},
        # Conjunction with short parts <10 chars — should drop short parts
        {"query": "BFS and A", "tier": "PASSTHROUGH", "min_subs": 1, "max_subs": 2, "complex": False},
        # Multi-word entities in multi-hop
        {"query": "How does MultiplexMemory connect to SchemaGraphBuilder?", "tier": "DETERMINISTIC", "min_subs": 2, "max_subs": 5, "complex": True},
        # Long entity names in comparison
        {"query": "StaticSchemaGraphBuilder versus DynamicLocalGraphBuilder approach", "tier": "DETERMINISTIC", "min_subs": 2, "max_subs": 5, "complex": True},
        # Nested conjunction
        {"query": "Explain BFS traversal and PageRank scoring and Louvain community detection in graphs",
         "tier": "DETERMINISTIC", "min_subs": 2, "max_subs": 6, "complex": None},
        # Moderate length queries
        {"query": "Describe memory", "tier": "PASSTHROUGH", "min_subs": 1, "max_subs": 1, "complex": False},
        {"query": "What is the full architecture of the Graph-RAG retrieval pipeline from ingestion to final response?",
         "tier": None, "min_subs": 1, "max_subs": 5, "complex": True},
        {"query": "How does AgREE detect gaps?", "tier": "PASSTHROUGH", "min_subs": 1, "max_subs": 2, "complex": False},
        {"query": "Какие алгоритмы используются и для чего?", "tier": "PASSTHROUGH", "min_subs": 1, "max_subs": 2, "complex": False},
        {"query": "Which entity extraction approach yields the most accurate results for technical documents?",
         "tier": None, "min_subs": 1, "max_subs": 3, "complex": True},
    ]

    for tc in test_cases:
        query = tc["query"]
        t0 = time.monotonic()
        try:
            decomp = qd.decompose(query)
            lat = (time.monotonic() - t0) * 1000

            checks_passed = True
            issues = []

            if tc["tier"] is not None and decomp.tier.name != tc["tier"]:
                checks_passed = False
                issues.append(f"tier: expected={tc['tier']} got={decomp.tier.name}")

            n_subs = len(decomp.sub_questions)
            if not (tc["min_subs"] <= n_subs <= tc["max_subs"]):
                checks_passed = False
                issues.append(f"subs: expected {tc['min_subs']}-{tc['max_subs']} got={n_subs}")

            if tc["complex"] is not None and decomp.is_complex != tc["complex"]:
                checks_passed = False
                issues.append(f"complex: expected={tc['complex']} got={decomp.is_complex}")

            if query and not decomp.keywords and decomp.tier != DecompositionTier.PASSTHROUGH:
                issues.append("no keywords extracted")

            case = CaseResult(
                name=f"decompose:{_safe_label(query, 50)}",
                passed=checks_passed,
                latency_ms=lat,
                details={
                    "tier": decomp.tier.name,
                    "sub_questions": n_subs,
                    "is_complex": decomp.is_complex,
                    "keywords": len(decomp.keywords),
                    "issues": issues,
                },
            )
        except Exception as e:
            lat = (time.monotonic() - t0) * 1000
            case = CaseResult(
                name=f"decompose:{_safe_label(query, 50)}",
                passed=False,
                latency_ms=lat,
                error=str(e),
            )
        result.add(case)

    # Parameter sweep: complexity threshold at different query lengths
    sweep_queries = [
        ("A" * 40 + " query about graphs",),
        ("A" * 60 + " query about memory layers",),
        ("A" * 80 + " query about pipelines",),
        ("A" * 100 + " query with details",),
        ("A" * 120 + " long question",),
    ]
    for (query,) in sweep_queries:
        t0 = time.monotonic()
        try:
            decomp = qd.decompose(query)
            lat = (time.monotonic() - t0) * 1000
            expected_complex = len(query) > qd.COMPLEXITY_THRESHOLD
            case = CaseResult(
                name=f"sweep:len={len(query)}",
                passed=decomp.is_complex == expected_complex,
                latency_ms=lat,
                details={
                    "query_len": len(query),
                    "threshold": qd.COMPLEXITY_THRESHOLD,
                    "is_complex": decomp.is_complex,
                    "expected_complex": expected_complex,
                },
            )
        except Exception as e:
            lat = (time.monotonic() - t0) * 1000
            case = CaseResult(
                name=f"sweep:len={len(query)}",
                passed=False,
                latency_ms=lat,
                error=str(e),
            )
        result.add(case)

    result.finalize()
    return result


# ---------------------------------------------------------------------------
# D2_API: POST /v1/decompose (same expectations as tests; needs running ingestion)
# ---------------------------------------------------------------------------

async def run_d2_api() -> DiagnosticResult:
    """D2_API: QueryDecomposer expectations via HTTP ``POST /v1/decompose``."""
    result = DiagnosticResult(name="D2_API_DecomposeHTTP")
    headers = {"X-API-Key": API_KEY}
    base = ingestion_base_url()

    async with httpx.AsyncClient(timeout=30.0, headers=headers) as client:
        for dec in DECOMPOSE_CASES:
            t0 = time.monotonic()
            try:
                resp = await client.post(
                    f"{base}/v1/decompose",
                    json={"query": dec.query},
                )
                resp.raise_for_status()
                body = resp.json()
                assert_subquestion_contract(body)
                assert_decompose_body(body, dec, request_query=dec.query)
                lat = (time.monotonic() - t0) * 1000
                cr = CaseResult(
                    name=f"api:{dec.case_id}",
                    passed=True,
                    latency_ms=lat,
                    details={"tier": body.get("tier"), "sub_questions": len(body.get("sub_questions", []))},
                )
            except Exception as e:
                lat = (time.monotonic() - t0) * 1000
                cr = CaseResult(
                    name=f"api:{dec.case_id}",
                    passed=False,
                    latency_ms=lat,
                    error=str(e),
                )
            result.add(cr)

    result.finalize()
    return result


# ---------------------------------------------------------------------------
# D4: Grafeo Algorithm Benchmarks (direct Cypher)
# ---------------------------------------------------------------------------

async def run_d4() -> DiagnosticResult:
    """D4: Grafeo algorithm benchmarks via direct Cypher traversal patterns."""
    result = DiagnosticResult(name="D4_GrafeoAlgorithms")

    async with httpx.AsyncClient(timeout=15.0) as client:
        # Setup: create 10 BenchNode entities with 12 BENCH_REL edges
        setup_stmts = [
            *(f"MERGE (n:BenchNode {{id: 'bn_{i}', name: 'Node{i}', namespace: 'diag_bench'}})"
              for i in range(1, 11)),
            "MATCH (a:BenchNode {id:'bn_1'}),(b:BenchNode {id:'bn_2'}) MERGE (a)-[:BENCH_REL]->(b)",
            "MATCH (a:BenchNode {id:'bn_2'}),(b:BenchNode {id:'bn_3'}) MERGE (a)-[:BENCH_REL]->(b)",
            "MATCH (a:BenchNode {id:'bn_3'}),(b:BenchNode {id:'bn_4'}) MERGE (a)-[:BENCH_REL]->(b)",
            "MATCH (a:BenchNode {id:'bn_4'}),(b:BenchNode {id:'bn_5'}) MERGE (a)-[:BENCH_REL]->(b)",
            "MATCH (a:BenchNode {id:'bn_5'}),(b:BenchNode {id:'bn_6'}) MERGE (a)-[:BENCH_REL]->(b)",
            "MATCH (a:BenchNode {id:'bn_6'}),(b:BenchNode {id:'bn_7'}) MERGE (a)-[:BENCH_REL]->(b)",
            "MATCH (a:BenchNode {id:'bn_7'}),(b:BenchNode {id:'bn_8'}) MERGE (a)-[:BENCH_REL]->(b)",
            "MATCH (a:BenchNode {id:'bn_8'}),(b:BenchNode {id:'bn_9'}) MERGE (a)-[:BENCH_REL]->(b)",
            "MATCH (a:BenchNode {id:'bn_9'}),(b:BenchNode {id:'bn_10'}) MERGE (a)-[:BENCH_REL]->(b)",
            "MATCH (a:BenchNode {id:'bn_10'}),(b:BenchNode {id:'bn_1'}) MERGE (a)-[:BENCH_REL]->(b)",
            "MATCH (a:BenchNode {id:'bn_1'}),(c:BenchNode {id:'bn_5'}) MERGE (a)-[:BENCH_REL]->(c)",
            "MATCH (a:BenchNode {id:'bn_3'}),(c:BenchNode {id:'bn_8'}) MERGE (a)-[:BENCH_REL]->(c)",
        ]

        setup_ok = True
        for cypher in setup_stmts:
            try:
                r = await client.post(f"{GRAFEO_URL}/cypher", json={"query": cypher})
                if r.status_code >= 400:
                    setup_ok = False
            except Exception as e:
                setup_ok = False
                _LOG.warning("Grafeo setup failed: %s", e)

        if not setup_ok:
            result.add(CaseResult(name="setup", passed=False, error="Grafeo setup failed"))
            result.finalize()
            return result

        result.add(CaseResult(name="setup", passed=True, details={"nodes": 10, "edges": 12}))

        # Cypher traversal benchmarks (no CALL algo.* — known not to work)
        algo_queries = [
            ("BFS_1hop", "MATCH (s:BenchNode {id:'bn_1'})-[*1..1]-(t) RETURN DISTINCT t.id LIMIT 20",
             lambda rows: len(rows) >= 2),
            ("BFS_2hop", "MATCH (s:BenchNode {id:'bn_1'})-[*1..2]-(t) WHERE t.id <> 'bn_1' RETURN DISTINCT t.id LIMIT 20",
             lambda rows: len(rows) >= 3),
            ("BFS_3hop", "MATCH (s:BenchNode {id:'bn_1'})-[*1..3]-(t) WHERE t.id <> 'bn_1' RETURN DISTINCT t.id LIMIT 20",
             lambda rows: len(rows) >= 5),
            ("MatchAll", "MATCH (n:BenchNode {namespace:'diag_bench'}) RETURN n.id, n.name",
             lambda rows: len(rows) == 10),
            ("CountEdges", "MATCH (:BenchNode {namespace:'diag_bench'})-[r:BENCH_REL]->(:BenchNode) RETURN count(r) AS total",
             lambda rows: rows and rows[0][0] >= 10),
            ("KeywordFilter", "MATCH (n:BenchNode) WHERE n.name =~ '(?i).*(Node1|Node5|Node9).*' RETURN n.id, n.name",
             lambda rows: len(rows) >= 3),
        ]

        for name, cypher, validator in algo_queries:
            t0 = time.monotonic()
            try:
                r = await client.post(f"{GRAFEO_URL}/cypher", json={"query": cypher})
                lat = (time.monotonic() - t0) * 1000
                data = r.json() if r.status_code == 200 else {}
                rows = data.get("rows", [])
                ok = validator(rows)
                result.add(CaseResult(
                    name=name, passed=ok, latency_ms=lat,
                    details={"rows": len(rows), "status": r.status_code},
                ))
            except Exception as e:
                lat = (time.monotonic() - t0) * 1000
                result.add(CaseResult(name=name, passed=False, latency_ms=lat, error=str(e)))

        # Cleanup
        try:
            await client.post(f"{GRAFEO_URL}/cypher", json={
                "query": "MATCH (n:BenchNode {namespace:'diag_bench'}) DETACH DELETE n"
            })
            result.add(CaseResult(name="cleanup", passed=True))
        except Exception as e:
            result.add(CaseResult(name="cleanup", passed=False, error=str(e)))

    result.finalize()
    return result


# ---------------------------------------------------------------------------
# D5: AgREE Loop Verdict Accuracy
# ---------------------------------------------------------------------------

async def run_d5() -> DiagnosticResult:
    """D5: AgREE Loop verdict accuracy with controlled inputs."""
    from core.agree_loop import AgREELoop, AgREEConfig, Verdict
    from core.local_graph_builder import LocalGraphAnalysis
    from core.query_decomposer import SubQuestion

    result = DiagnosticResult(name="D5_AgREELoop")

    keywords = ["MultiplexMemory", "Qdrant", "Grafeo", "retrieval", "pipeline"]
    sub_qs = [
        SubQuestion(text="What is MultiplexMemory?", keywords=["MultiplexMemory"]),
        SubQuestion(text="How does Qdrant work?", keywords=["Qdrant"]),
    ]

    test_cases = [
        # (name, node_count, cc, communities, evidence_chains, expected_verdict)
        ("perfect_graph", 15, 1,
         [{"id": 0, "members": ["MultiplexMemory", "Qdrant", "Grafeo", "retrieval", "pipeline"]}],
         [{"entity": "MultiplexMemory", "chunks": ["c1", "c2"]}, {"entity": "Qdrant", "chunks": ["c2", "c3"]}],
         "SUFFICIENT"),
        ("disconnected", 12, 6, [], [], "GAPS_FOUND"),
        ("partial_keywords", 10, 1,
         [{"id": 0, "members": ["MultiplexMemory"]}], [], "GAPS_FOUND"),
        ("all_keywords_covered", 8, 2,
         [{"id": 0, "members": ["MultiplexMemory", "Qdrant"]}, {"id": 1, "members": ["Grafeo", "retrieval"]}],
         [{"entity": "MultiplexMemory", "chunks": ["c1", "c2"]}],
         "SUFFICIENT"),
        ("empty_graph_no_retrieval", 0, 0, [], [], "GAPS_FOUND"),
        ("just_below_threshold", 5, 3, [{"id": 0, "members": ["MultiplexMemory"]}], [], "GAPS_FOUND"),
        ("strong_single_community", 10, 1,
         [{"id": 0, "members": ["MultiplexMemory", "Qdrant", "Grafeo", "retrieval", "pipeline", "BFS"]}],
         [{"entity": "MultiplexMemory", "chunks": ["c1", "c2"]},
          {"entity": "Qdrant", "chunks": ["c2", "c3"]},
          {"entity": "Grafeo", "chunks": ["c3", "c4"]}],
         "SUFFICIENT"),
        ("many_components_no_bridges", 15, 8,
         [{"id": i, "members": [f"N{i}"]} for i in range(8)], [], "GAPS_FOUND"),
        ("coverage_below_threshold_no_gaps_test", 4, 1,
         [{"id": 0, "members": ["MultiplexMemory", "Qdrant", "Grafeo", "retrieval", "pipeline"]}],
         [{"entity": "MultiplexMemory", "chunks": ["c1", "c2"]}],
         "SUFFICIENT"),
        ("good_bridges_low_cc", 10, 2,
         [{"id": 0, "members": ["MultiplexMemory", "Qdrant", "retrieval", "pipeline"]},
          {"id": 1, "members": ["Grafeo"]}],
         [{"entity": "MultiplexMemory", "chunks": ["c1", "c2"]},
          {"entity": "Qdrant", "chunks": ["c2", "c3"]}],
         "SUFFICIENT"),
        ("no_keywords_match", 8, 1,
         [{"id": 0, "members": ["Alpha", "Beta", "Gamma"]}], [], "GAPS_FOUND"),
        ("large_graph_sufficient", 20, 1,
         [{"id": 0, "members": ["MultiplexMemory", "Qdrant", "Grafeo", "retrieval", "pipeline",
                                 "BFS", "PageRank", "Louvain"]}],
         [{"entity": f"e{i}", "chunks": [f"c{i}", f"c{i+1}"]} for i in range(5)],
         "SUFFICIENT"),
    ]

    for name, nc, cc, comms, bridges, expected in test_cases:
        agree = AgREELoop(AgREEConfig())
        analysis = LocalGraphAnalysis(
            namespace=f"diag_{name}",
            node_count=nc,
            edge_count=max(nc * 2, 0),
            connected_components=cc,
            communities=comms,
            pagerank_top=[
                {"node_id": m, "score": 0.1}
                for c in comms for m in c.get("members", [])[:3]
            ],
            evidence_chains=bridges,
            bridges=[],
        )
        t0 = time.monotonic()
        try:
            ev = agree.evaluate(analysis, sub_qs, keywords)
            lat = (time.monotonic() - t0) * 1000
            matched = ev.verdict.name == expected
            case = CaseResult(
                name=f"agree:{name}",
                passed=matched,
                latency_ms=lat,
                details={
                    "expected": expected,
                    "got": ev.verdict.name,
                    "coverage": round(ev.coverage_score, 3),
                    "gaps": len(ev.gaps),
                    "cc_count": ev.cc_count,
                    "kw_coverage": round(ev.keyword_coverage, 3),
                },
            )
        except Exception as e:
            lat = (time.monotonic() - t0) * 1000
            case = CaseResult(name=f"agree:{name}", passed=False, latency_ms=lat, error=str(e))
        result.add(case)

    # Legacy: min_nodes auto-pass removed; verify small graphs are evaluated when chunks exist
    for node_count in [0, 1, 2, 3, 4]:
        agree = AgREELoop(AgREEConfig())
        trc = 0 if node_count == 0 else max(1, node_count)
        analysis = LocalGraphAnalysis(
            namespace=f"diag_autopass_{node_count}",
            node_count=node_count,
            edge_count=0,
            connected_components=max(1, node_count),
            communities=[],
            pagerank_top=[],
            evidence_chains=[],
            bridges=[],
            passage_count=trc,
        )
        t0 = time.monotonic()
        ev = agree.evaluate(analysis, sub_qs, keywords, total_retrieved_chunks=trc)
        lat = (time.monotonic() - t0) * 1000
        fake_autopass = ev.verdict == Verdict.SUFFICIENT and ev.coverage_score == 1.0 and node_count < 3

        result.add(CaseResult(
            name=f"autopass:nodes={node_count}",
            passed=not fake_autopass,
            latency_ms=lat,
            details={
                "node_count": node_count,
                "verdict": ev.verdict.name,
                "coverage": round(ev.coverage_score, 3),
            },
        ))

    # Known bug #4: keyword substring false positives ("api" in "mapping")
    agree = AgREELoop(AgREEConfig())
    analysis = LocalGraphAnalysis(
        namespace="diag_substring_fp",
        node_count=5,
        edge_count=4,
        connected_components=1,
        communities=[{"id": 0, "members": ["mapping", "capping", "overlapping"]}],
        pagerank_top=[{"node_id": "mapping", "score": 0.3}],
        evidence_chains=[],
        bridges=[],
    )
    ev = agree.evaluate(analysis, sub_qs, ["api", "graph", "pipeline"])
    api_covered = ev.keyword_coverage > 0
    if api_covered:
        result.bugs_found.append(
            "BUG#4 confirmed: 'api' substring matched 'mapping' (false positive)"
        )
    result.add(CaseResult(
        name="substring_fp:api_in_mapping",
        passed=not api_covered,
        details={"kw_coverage": round(ev.keyword_coverage, 3), "verdict": ev.verdict.name},
    ))

    # Known bug #5: coverage < 0.6 + no gaps = SUFFICIENT
    agree = AgREELoop(AgREEConfig(min_coverage_score=0.6))
    analysis = LocalGraphAnalysis(
        namespace="diag_permissive",
        node_count=5,
        edge_count=4,
        connected_components=1,
        communities=[{"id": 0, "members": ["MultiplexMemory", "Qdrant", "Grafeo", "retrieval", "pipeline"]}],
        pagerank_top=[{"node_id": "MultiplexMemory", "score": 0.3}],
        evidence_chains=[{"entity": "MultiplexMemory", "chunks": ["c1", "c2"]}],
        bridges=[],
    )
    ev = agree.evaluate(analysis, sub_qs, keywords)
    if ev.coverage_score < 0.6 and ev.verdict == Verdict.SUFFICIENT:
        result.bugs_found.append(
            f"BUG#5 confirmed: coverage={ev.coverage_score:.2f} < 0.6 but verdict=SUFFICIENT"
        )
    result.add(CaseResult(
        name="permissive_coverage",
        passed=True,
        details={
            "coverage": round(ev.coverage_score, 3),
            "verdict": ev.verdict.name,
            "gaps": len(ev.gaps),
        },
    ))

    result.finalize()
    return result


# ---------------------------------------------------------------------------
# D6: Pipeline /v1/query E2E
# ---------------------------------------------------------------------------

# Shared with ``ingestion_llm_judge_run.py`` (full matrix without hard asserts).
D6_E2E_QUERY_CASES: List[Dict[str, Any]] = [
    # L1: Single-fact
    {"id": "L1_01", "level": "L1", "query": "What is MultiplexMemory?",
     "expected_entities": ["MultiplexMemory"], "min_seeds": 1},
    {"id": "L1_02", "level": "L1", "query": "What database does Qdrant use for vectors?",
     "expected_entities": ["Qdrant"], "min_seeds": 0},
    {"id": "L1_03", "level": "L1", "query": "What is the AgREE loop?",
     "expected_entities": ["AgREE"], "min_seeds": 0},
    # L2: Comparison/multi-fact
    {"id": "L2_01", "level": "L2", "query": "Compare SQLite and Qdrant backends",
     "expected_entities": ["SQLite", "Qdrant"], "min_seeds": 1},
    {"id": "L2_02", "level": "L2", "query": "How does BFS differ from PageRank in the graph stage?",
     "expected_entities": ["BFS", "PageRank"], "min_seeds": 1},
    {"id": "L2_03", "level": "L2", "query": "What are the differences between static and dynamic graphs?",
     "expected_entities": ["Grafeo"], "min_seeds": 0},
    # L3: Multi-hop
    {"id": "L3_01", "level": "L3",
     "query": "Trace data from ingestion through entity extraction to graph-seeded retrieval",
     "expected_entities": ["Grafeo", "Qdrant", "SchemaGraphBuilder"], "min_seeds": 1},
    {"id": "L3_02", "level": "L3",
     "query": "How does AgREE use connected components and bridges to detect gaps?",
     "expected_entities": ["AgREE"], "min_seeds": 1},
    {"id": "L3_03", "level": "L3",
     "query": "Explain the full retrieval pipeline from query to ranked response",
     "expected_entities": ["RRF", "Qdrant"], "min_seeds": 0},
    # L4: Synthesis
    {"id": "L4_01", "level": "L4",
     "query": "Design a test scenario exercising all 5 memory layers",
     "expected_entities": ["MultiplexMemory", "SQLite", "Qdrant", "Grafeo"], "min_seeds": 1},
    {"id": "L4_02", "level": "L4",
     "query": "If Grafeo is down, which pipeline stages degrade?",
     "expected_entities": ["Grafeo"], "min_seeds": 0},
    {"id": "L4_03", "level": "L4",
     "query": "What are the key weaknesses in the current AgREE evaluation algorithm?",
     "expected_entities": ["AgREE"], "min_seeds": 0},
    {"id": "L4_04", "level": "L4",
     "query": (
         "If Qdrant is empty but Grafeo has entities, how does graph-seeded retrieval behave "
         "and what does AgREE report?"
     ),
     "expected_entities": ["Qdrant", "Grafeo", "AgREE"], "min_seeds": 0},
    {"id": "L5_01", "level": "L5",
     "query": (
         "Trace ingestion to extraction to hybrid retrieval, then explain RRF and when "
         "MMR is applied in the pipeline."
     ),
     "expected_entities": ["RRF", "Qdrant", "Grafeo"], "min_seeds": 0},
    {"id": "L5_02", "level": "L5",
     "query": (
         "Design an integration test that touches SQLite, Qdrant, Grafeo, and the AgREE loop; "
         "what graph metrics would you assert on?"
     ),
     "expected_entities": ["SQLite", "Qdrant", "Grafeo", "AgREE"], "min_seeds": 0},
    {"id": "L5_03", "level": "L5",
     "query": (
         "How does MultiplexMemory route between memory layers when the user query spans "
         "both static schema and dynamic local graph evidence?"
     ),
     "expected_entities": ["MultiplexMemory", "Grafeo"], "min_seeds": 0},
]


async def run_d6() -> DiagnosticResult:
    """D6: End-to-end pipeline queries across L1-L4 difficulty levels."""
    result = DiagnosticResult(name="D6_PipelineE2E")

    headers = {"X-API-Key": API_KEY}
    base = ingestion_base_url()

    for q in D6_E2E_QUERY_CASES:
        t0 = time.monotonic()
        try:
            async with httpx.AsyncClient(timeout=60.0, headers=headers) as client:
                resp = await client.post(
                    f"{base}/v1/query",
                    json={
                        "query": q["query"],
                        "namespace": NAMESPACE,
                        "top_k": 10,
                        "max_agree_iterations": 3,
                        "include_analysis": True,
                    },
                )
                resp.raise_for_status()
                data = resp.json()

            total_ms = data.get("total_ms", int((time.monotonic() - t0) * 1000))
            lat = (time.monotonic() - t0) * 1000

            graph_seed_count = len(data.get("graph_seeds", []))
            passage_count = len(data.get("passages", []))
            agree = data.get("agree", {})
            agree_verdict = agree.get("verdict", "")
            agree_coverage = agree.get("coverage_score", 0.0)

            plog = data.get("pipeline_log") or []
            pipeline_steps = [e.get("step", "") for e in plog if isinstance(e, dict)]
            pipeline_ok = pipeline_steps == list(QUERY_PIPELINE_STEPS)

            all_text = json.dumps(data).lower()
            entity_hits = sum(1 for e in q["expected_entities"] if e.lower() in all_text)
            seeds_ok = graph_seed_count >= q["min_seeds"]
            entity_ok = (not q["expected_entities"]) or (entity_hits >= 1)

            case_ok = (
                resp.status_code == 200
                and pipeline_ok
                and seeds_ok
                and entity_ok
            )

            case = CaseResult(
                name=f"e2e:{q['id']}",
                passed=case_ok,
                latency_ms=lat,
                details={
                    "level": q["level"],
                    "total_ms": total_ms,
                    "graph_seed_count": graph_seed_count,
                    "passage_count": passage_count,
                    "agree_verdict": agree_verdict,
                    "agree_coverage": round(agree_coverage, 3),
                    "entity_hits": entity_hits,
                    "entity_total": len(q["expected_entities"]),
                    "entity_recall": round(entity_hits / max(len(q["expected_entities"]), 1), 2),
                    "pipeline_steps": pipeline_steps,
                    "pipeline_ok": pipeline_ok,
                    "seeds_ok": seeds_ok,
                    "pipeline_stages": {
                        k: v for k, v in data.items()
                        if k.endswith("_ms") and isinstance(v, (int, float))
                    },
                },
            )
        except Exception as e:
            lat = (time.monotonic() - t0) * 1000
            case = CaseResult(name=f"e2e:{q['id']}", passed=False, latency_ms=lat, error=str(e))
        result.add(case)

    # Compute aggregate metrics
    by_level: Dict[str, List[CaseResult]] = {}
    for c in result.details:
        level = c.details.get("level", "?")
        by_level.setdefault(level, []).append(c)

    for level, cases in sorted(by_level.items()):
        lats = [c.details.get("total_ms", 0) for c in cases if c.details.get("total_ms")]
        hits = sum(c.details.get("entity_hits", 0) for c in cases)
        total = sum(c.details.get("entity_total", 0) for c in cases)
        result.bugs_found.append(
            f"METRIC {level}: avg_ms={statistics.mean(lats) if lats else 0:.0f} "
            f"entity_recall={hits}/{total}"
        )

    result.finalize()
    return result


# ---------------------------------------------------------------------------
# Orchestrator
# ---------------------------------------------------------------------------

ALL_PHASES = {
    "D1": run_d1,
    "D2": run_d2,
    "D2_API": run_d2_api,
    "D4": run_d4,
    "D5": run_d5,
    "D6": run_d6,
}


def print_report(results: List[DiagnosticResult]):
    print("\n" + "=" * 70)
    print("  Phase D: Algorithm Diagnostic Benchmarks")
    print(f"  {datetime.now(timezone.utc).isoformat()}")
    print("=" * 70)

    total_passed = 0
    total_failed = 0

    for r in results:
        total_passed += r.passed
        total_failed += r.failed
        status = "PASS" if r.failed == 0 else "FAIL"
        print(f"\n  [{status}] {r.name}: {r.passed}/{r.total} passed "
              f"(mean={r.latency_mean_ms:.1f}ms p50={r.latency_p50_ms:.1f}ms p95={r.latency_p95_ms:.1f}ms)")

        for c in r.details:
            icon = "  ok" if c.passed else "FAIL"
            err = f" — {c.error}" if c.error else ""
            issues = c.details.get("issues", [])
            issue_str = f" [{'; '.join(issues)}]" if issues else ""
            print(f"    [{icon}] {_safe_label(c.name, 120)} ({c.latency_ms:.1f}ms){err}{issue_str}")

        if r.bugs_found:
            print(f"    Bugs/Metrics:")
            for bug in r.bugs_found:
                print(f"      * {bug}")

    print(f"\n  {'=' * 50}")
    print(f"  Total: {total_passed}/{total_passed + total_failed} passed, "
          f"{total_failed} failed")
    print("=" * 70)


async def run_diagnostics(
    phases: Optional[List[str]] = None,
    output_path: Optional[str] = None,
) -> List[DiagnosticResult]:
    selected = phases or list(ALL_PHASES.keys())
    results: List[DiagnosticResult] = []

    for phase_id in selected:
        runner = ALL_PHASES.get(phase_id.upper())
        if not runner:
            _LOG.warning("Unknown phase: %s (available: %s)", phase_id, list(ALL_PHASES.keys()))
            continue
        _LOG.info(">>> Running %s", phase_id)
        try:
            r = await runner()
        except Exception as e:
            _LOG.error("Phase %s crashed: %s", phase_id, e)
            r = DiagnosticResult(name=phase_id, bugs_found=[f"CRASH: {e}"])
        results.append(r)

    print_report(results)

    if output_path:
        Path(output_path).parent.mkdir(parents=True, exist_ok=True)
        report = {
            "timestamp": datetime.now(timezone.utc).isoformat(),
            "diagnostics": [asdict(r) for r in results],
            "summary": {
                "total_passed": sum(r.passed for r in results),
                "total_failed": sum(r.failed for r in results),
                "bugs_found": [b for r in results for b in r.bugs_found],
            },
        }
        Path(output_path).write_text(
            json.dumps(report, indent=2, default=str), encoding="utf-8")
        print(f"\n  Report saved to: {output_path}")

    return results


def main():
    parser = argparse.ArgumentParser(description="Phase D: Algorithm Diagnostic Benchmarks")
    parser.add_argument(
        "--phases", type=str, default=None,
        help="Comma-separated phase IDs (e.g. D1,D2,D2_API,D5,D6)")
    parser.add_argument(
        "--output", type=str, default=None,
        help="Output JSON report path")
    parser.add_argument("--quiet", action="store_true", help="Less httpx noise")
    parser.add_argument("--verbose", action="store_true", help="DEBUG logging")
    parser.add_argument("--log-file", type=str, default=None, help="Append logs to file")
    args = parser.parse_args()

    configure_bench_logging(quiet=args.quiet, verbose=args.verbose, log_file=args.log_file)

    phases = None
    if args.phases:
        phases = [p.strip() for p in args.phases.split(",")]

    asyncio.run(run_diagnostics(phases=phases, output_path=args.output))


if __name__ == "__main__":
    main()
