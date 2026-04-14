#!/usr/bin/env python3
"""
Phase S: Smoke Tests for SOTA Diagnostic Benchmark.

Fast sanity checks (~30s total). Run before every PR merge and deploy.

Usage:
    python smoke_tests.py

Optional golden query (namespace ``sota_benchmark``, expects ingested corpus):
    set RUN_GOLDEN_SMOKE=1
    python smoke_tests.py
    # Runs S8 (golden); S1–S7 and S9 always run when services are up.
"""
import asyncio
import os
import sys
import time
from dataclasses import dataclass, field
from typing import Any, Dict, List, Optional

import httpx

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pilot_embedding_hub import apply_host_default_embedding_env

QDRANT_URL = "http://localhost:6444"
GRAFEO_URL = "http://localhost:7474"
INGESTION_URL = "http://localhost:8888"
REDIS_HOST_PORT = "localhost:6380"
EMBEDDING_HOST_PORT = apply_host_default_embedding_env()  # gRPC Inference Hub (host pilots)

INGESTION_API_KEY = "textnet-secret-key"
INGESTION_HEADERS = {"X-API-Key": INGESTION_API_KEY}

TEST_TIMEOUT = 10.0
# Golden Graph-RAG uses a longer Ingestion /v1/query; must exceed asyncio.wait_for wrapper.
GOLDEN_SMOKE_TIMEOUT = 45.0


def _zeroclaw_base_url() -> str:
    """Base URL for ZeroClaw gateway (health, metrics, API)."""
    u = os.environ.get("ZEROCLAW_BASE_URL", "").strip().rstrip("/")
    if u:
        return u
    port = os.environ.get("ZEROCLAW_GATEWAY_PORT", "42617").strip()
    return f"http://localhost:{port}"


@dataclass
class SmokeResult:
    test_id: str
    name: str
    passed: bool
    latency_ms: float = 0.0
    error: Optional[str] = None
    details: Dict[str, Any] = field(default_factory=dict)


async def _tcp_check(host_port: str, timeout: float = 5.0) -> float:
    """Open and immediately close a TCP connection. Returns latency in ms."""
    host, port = host_port.rsplit(":", 1)
    t = time.monotonic()
    _, writer = await asyncio.wait_for(
        asyncio.open_connection(host, int(port)), timeout=timeout,
    )
    latency = (time.monotonic() - t) * 1000
    writer.close()
    await writer.wait_closed()
    return latency


async def s1_service_connectivity() -> SmokeResult:
    """S1: Verify all 5 services respond within 5s."""
    t = time.monotonic()
    checks: Dict[str, Any] = {}
    failures: List[str] = []

    zc = _zeroclaw_base_url()
    async with httpx.AsyncClient(timeout=5.0) as client:
        for name, url in [
            ("qdrant", f"{QDRANT_URL}/collections"),
            ("grafeo", f"{GRAFEO_URL}/"),
            ("ingestion", f"{INGESTION_URL}/v1/health"),
            ("zeroclaw_gateway", f"{zc}/health"),
        ]:
            try:
                t0 = time.monotonic()
                r = await client.get(url)
                lat = (time.monotonic() - t0) * 1000
                ok = r.status_code < 500
                checks[name] = {"status": r.status_code, "latency_ms": round(lat, 1)}
                if not ok:
                    failures.append(f"{name}: HTTP {r.status_code}")
            except Exception as e:
                checks[name] = {"error": str(e)}
                failures.append(f"{name}: {e}")

    for name, hp in [("redis", REDIS_HOST_PORT), ("embedding", EMBEDDING_HOST_PORT)]:
        try:
            lat = await _tcp_check(hp)
            checks[name] = {"latency_ms": round(lat, 1)}
        except Exception as e:
            checks[name] = {"error": str(e)}
            failures.append(f"{name}: {e}")

    latency = (time.monotonic() - t) * 1000
    passed = len(failures) == 0
    return SmokeResult(
        test_id="S1", name="Service Connectivity", passed=passed,
        latency_ms=round(latency, 1),
        error="; ".join(failures) if failures else None,
        details=checks,
    )


async def s2_ingestion_round_trip() -> SmokeResult:
    """S2: POST /v1/query — verify 200, sub_questions, agree, total_ms < 5000."""
    t = time.monotonic()
    try:
        async with httpx.AsyncClient(timeout=TEST_TIMEOUT, headers=INGESTION_HEADERS) as client:
            r = await client.post(
                f"{INGESTION_URL}/v1/query",
                json={"query": "ping", "namespace": "smoke", "top_k": 1},
            )
        latency = (time.monotonic() - t) * 1000

        if r.status_code != 200:
            return SmokeResult(
                test_id="S2", name="Ingestion Round-Trip", passed=False,
                latency_ms=round(latency, 1),
                error=f"HTTP {r.status_code}: {r.text[:200]}",
            )

        data = r.json()
        failures: List[str] = []
        if "sub_questions" not in data:
            failures.append("missing 'sub_questions'")
        if "agree" not in data:
            failures.append("missing 'agree'")
        total_ms = data.get("total_ms", latency)
        if total_ms > 5000:
            failures.append(f"total_ms={total_ms} > 5000")

        return SmokeResult(
            test_id="S2", name="Ingestion Round-Trip",
            passed=len(failures) == 0,
            latency_ms=round(latency, 1),
            error="; ".join(failures) if failures else None,
            details={"total_ms": total_ms, "keys": list(data.keys())},
        )
    except Exception as e:
        return SmokeResult(
            test_id="S2", name="Ingestion Round-Trip", passed=False,
            latency_ms=round((time.monotonic() - t) * 1000, 1),
            error=str(e),
        )


async def s3_decompose_sanity() -> SmokeResult:
    """S3: POST /v1/decompose — verify tier=PASSTHROUGH, 1 sub-question, keywords non-empty."""
    t = time.monotonic()
    try:
        async with httpx.AsyncClient(timeout=TEST_TIMEOUT, headers=INGESTION_HEADERS) as client:
            r = await client.post(
                f"{INGESTION_URL}/v1/decompose",
                json={"query": "What is MultiplexMemory?"},
            )
        latency = (time.monotonic() - t) * 1000

        if r.status_code != 200:
            return SmokeResult(
                test_id="S3", name="Decompose Sanity", passed=False,
                latency_ms=round(latency, 1),
                error=f"HTTP {r.status_code}: {r.text[:200]}",
            )

        data = r.json()
        failures: List[str] = []
        tier = data.get("tier", "")
        if tier != "PASSTHROUGH":
            failures.append(f"tier={tier!r}, expected 'PASSTHROUGH'")

        subs = data.get("sub_questions", [])
        if len(subs) != 1:
            failures.append(f"sub_questions count={len(subs)}, expected 1")

        keywords = data.get("keywords", [])
        if not keywords:
            failures.append("keywords is empty")

        return SmokeResult(
            test_id="S3", name="Decompose Sanity",
            passed=len(failures) == 0,
            latency_ms=round(latency, 1),
            error="; ".join(failures) if failures else None,
            details={"tier": tier, "sub_questions": len(subs), "keywords": keywords},
        )
    except Exception as e:
        return SmokeResult(
            test_id="S3", name="Decompose Sanity", passed=False,
            latency_ms=round((time.monotonic() - t) * 1000, 1),
            error=str(e),
        )


async def s4_grafeo_write_read_delete() -> SmokeResult:
    """S4: Create node via Cypher, read it back, delete it, verify deletion."""
    t = time.monotonic()
    try:
        async with httpx.AsyncClient(timeout=TEST_TIMEOUT) as client:
            # Write
            r_write = await client.post(
                f"{GRAFEO_URL}/cypher",
                json={"query": "MERGE (n:Smoke {id:'s1'}) SET n.v='ok' RETURN n.id"},
            )
            if r_write.status_code != 200:
                return SmokeResult(
                    test_id="S4", name="Grafeo Write/Read/Delete", passed=False,
                    latency_ms=round((time.monotonic() - t) * 1000, 1),
                    error=f"Write failed: HTTP {r_write.status_code}",
                )
            write_data = r_write.json()
            rows = write_data.get("rows", [])
            if not rows or rows[0][0] != "s1":
                return SmokeResult(
                    test_id="S4", name="Grafeo Write/Read/Delete", passed=False,
                    latency_ms=round((time.monotonic() - t) * 1000, 1),
                    error=f"Write returned unexpected rows: {rows}",
                )

            # Read back
            r_read = await client.post(
                f"{GRAFEO_URL}/cypher",
                json={"query": "MATCH (n:Smoke {id:'s1'}) RETURN n.id, n.v"},
            )
            read_data = r_read.json()
            read_rows = read_data.get("rows", [])
            if not read_rows or read_rows[0][0] != "s1":
                return SmokeResult(
                    test_id="S4", name="Grafeo Write/Read/Delete", passed=False,
                    latency_ms=round((time.monotonic() - t) * 1000, 1),
                    error=f"Read-back failed: {read_rows}",
                )

            # Delete
            r_del = await client.post(
                f"{GRAFEO_URL}/cypher",
                json={"query": "MATCH (n:Smoke {id:'s1'}) DELETE n RETURN count(n)"},
            )
            del_data = r_del.json()
            del_rows = del_data.get("rows", [])
            if not del_rows or del_rows[0][0] != 1:
                return SmokeResult(
                    test_id="S4", name="Grafeo Write/Read/Delete", passed=False,
                    latency_ms=round((time.monotonic() - t) * 1000, 1),
                    error=f"Delete returned unexpected count: {del_rows}",
                )

            # Verify deletion
            r_verify = await client.post(
                f"{GRAFEO_URL}/cypher",
                json={"query": "MATCH (n:Smoke {id:'s1'}) RETURN count(n)"},
            )
            verify_rows = r_verify.json().get("rows", [])
            remaining = verify_rows[0][0] if verify_rows else -1
            if remaining != 0:
                return SmokeResult(
                    test_id="S4", name="Grafeo Write/Read/Delete", passed=False,
                    latency_ms=round((time.monotonic() - t) * 1000, 1),
                    error=f"Node still exists after delete: count={remaining}",
                )

        latency = (time.monotonic() - t) * 1000
        return SmokeResult(
            test_id="S4", name="Grafeo Write/Read/Delete", passed=True,
            latency_ms=round(latency, 1),
            details={"write_rows": rows, "read_rows": read_rows},
        )
    except Exception as e:
        return SmokeResult(
            test_id="S4", name="Grafeo Write/Read/Delete", passed=False,
            latency_ms=round((time.monotonic() - t) * 1000, 1),
            error=str(e),
        )


async def s5_qdrant_health() -> SmokeResult:
    """S5: GET /collections — verify 200."""
    t = time.monotonic()
    try:
        async with httpx.AsyncClient(timeout=TEST_TIMEOUT) as client:
            r = await client.get(f"{QDRANT_URL}/collections")
        latency = (time.monotonic() - t) * 1000

        passed = r.status_code == 200
        return SmokeResult(
            test_id="S5", name="Qdrant Health", passed=passed,
            latency_ms=round(latency, 1),
            error=None if passed else f"HTTP {r.status_code}",
            details={"status": r.status_code},
        )
    except Exception as e:
        return SmokeResult(
            test_id="S5", name="Qdrant Health", passed=False,
            latency_ms=round((time.monotonic() - t) * 1000, 1),
            error=str(e),
        )


async def s6_metrics_endpoint() -> SmokeResult:
    """S6: GET /v1/metrics — verify 200, verify latencies or counters present."""
    t = time.monotonic()
    try:
        async with httpx.AsyncClient(timeout=TEST_TIMEOUT) as client:
            r = await client.get(f"{INGESTION_URL}/v1/metrics")
        latency = (time.monotonic() - t) * 1000

        if r.status_code != 200:
            return SmokeResult(
                test_id="S6", name="Metrics Endpoint", passed=False,
                latency_ms=round(latency, 1),
                error=f"HTTP {r.status_code}",
            )

        try:
            data = r.json()
        except Exception:
            data = {"raw": r.text[:500]}

        has_latencies = "latencies" in data if isinstance(data, dict) else False
        has_counters = "counters" in data if isinstance(data, dict) else False

        passed = has_latencies or has_counters
        return SmokeResult(
            test_id="S6", name="Metrics Endpoint", passed=passed,
            latency_ms=round(latency, 1),
            error=None if passed else "response missing 'latencies' and 'counters'",
            details={"keys": list(data.keys()) if isinstance(data, dict) else []},
        )
    except Exception as e:
        return SmokeResult(
            test_id="S6", name="Metrics Endpoint", passed=False,
            latency_ms=round((time.monotonic() - t) * 1000, 1),
            error=str(e),
        )


async def s7_ingestion_lean_assess() -> SmokeResult:
    """S7: Lean /v1/query (Path_B_two_step step 1) — see SOTA-DIAGNOSTIC-BENCHMARK-PLAN v1.2."""
    t = time.monotonic()
    try:
        async with httpx.AsyncClient(timeout=TEST_TIMEOUT, headers=INGESTION_HEADERS) as client:
            r = await client.post(
                f"{INGESTION_URL}/v1/query",
                json={
                    "query": "What is ZeroClaw?",
                    "namespace": "smoke",
                    "top_k": 5,
                    "max_agree_iterations": 2,
                    "include_analysis": False,
                    "include_pipeline_debug": False,
                },
            )
        latency = (time.monotonic() - t) * 1000

        if r.status_code != 200:
            return SmokeResult(
                test_id="S7", name="Ingestion Lean Assess", passed=False,
                latency_ms=round(latency, 1),
                error=f"HTTP {r.status_code}: {r.text[:200]}",
            )

        data = r.json()
        failures: List[str] = []
        for key in ("sub_questions", "agree", "passages"):
            if key not in data:
                failures.append(f"missing '{key}'")
        if "analysis" in data:
            failures.append("unexpected top-level 'analysis' when include_analysis=false")
        if "pipeline_debug" in data:
            failures.append("unexpected top-level 'pipeline_debug' when include_pipeline_debug=false")

        for i, p in enumerate(data.get("passages") or []):
            if not isinstance(p, dict):
                failures.append(f"passages[{i}] is not an object")
                continue
            if "text" in p:
                failures.append(f"passages[{i}] must not contain 'text' (metadata-only list)")

        soft_size = len(r.text)
        return SmokeResult(
            test_id="S7", name="Ingestion Lean Assess",
            passed=len(failures) == 0,
            latency_ms=round(latency, 1),
            error="; ".join(failures) if failures else None,
            details={
                "response_json_chars": soft_size,
                "passage_count": len(data.get("passages") or []),
                "agree_verdict": (data.get("agree") or {}).get("verdict"),
            },
        )
    except Exception as e:
        return SmokeResult(
            test_id="S7", name="Ingestion Lean Assess", passed=False,
            latency_ms=round((time.monotonic() - t) * 1000, 1),
            error=str(e),
        )


async def s8_golden_graph_rag_query() -> SmokeResult:
    """S8 (optional): /v1/query on namespace sota_benchmark — expects >=1 passage if corpus ingested.

    Set RUN_GOLDEN_SMOKE=1 to enable. Requires prior ingest (phase 2) and INGESTION_API_KEY.
    """
    if os.environ.get("RUN_GOLDEN_SMOKE", "").strip().lower() not in ("1", "true", "yes"):
        return SmokeResult(
            test_id="S8", name="Golden Graph-RAG Query (skipped)", passed=True,
            latency_ms=0.0, details={"skipped": True},
        )

    t = time.monotonic()
    try:
        async with httpx.AsyncClient(timeout=30.0, headers=INGESTION_HEADERS) as client:
            r = await client.post(
                f"{INGESTION_URL}/v1/query",
                json={
                    "query": "What backend types does MultiplexMemory support?",
                    "namespace": "sota_benchmark",
                    "top_k": 5,
                    "include_analysis": True,
                },
            )
        latency = (time.monotonic() - t) * 1000
        if r.status_code != 200:
            return SmokeResult(
                test_id="S8", name="Golden Graph-RAG Query", passed=False,
                latency_ms=round(latency, 1),
                error=f"HTTP {r.status_code}: {r.text[:200]}",
            )
        data = r.json()
        passages = data.get("passages") or []
        pl = data.get("pipeline_log") or []
        vec_errs = None
        for step in pl:
            if step.get("step") == "vector_search":
                vec_errs = step.get("errors")
        ok = len(passages) >= 1
        return SmokeResult(
            test_id="S8", name="Golden Graph-RAG Query",
            passed=ok,
            latency_ms=round(latency, 1),
            error=None if ok else "no passages (run ingest_benchmark / phase 2 first?)",
            details={
                "passage_count": len(passages),
                "agree": (data.get("agree") or {}).get("verdict"),
                "vector_search_errors": vec_errs,
            },
        )
    except Exception as e:
        return SmokeResult(
            test_id="S8", name="Golden Graph-RAG Query", passed=False,
            latency_ms=round((time.monotonic() - t) * 1000, 1),
            error=str(e),
        )


async def s9_ingestion_chunks_contract() -> SmokeResult:
    """S9: POST /v1/chunks — contract for Path_B_two_step step 2 (may return found=0 without corpus)."""
    t = time.monotonic()
    try:
        async with httpx.AsyncClient(timeout=TEST_TIMEOUT, headers=INGESTION_HEADERS) as client:
            r = await client.post(
                f"{INGESTION_URL}/v1/chunks",
                json={
                    "chunk_ids": ["__smoke_no_such_chunk_id__"],
                    "namespace": "default",
                },
            )
        latency = (time.monotonic() - t) * 1000

        if r.status_code != 200:
            return SmokeResult(
                test_id="S9", name="Ingestion Chunks Contract", passed=False,
                latency_ms=round(latency, 1),
                error=f"HTTP {r.status_code}: {r.text[:200]}",
            )

        data = r.json()
        failures: List[str] = []
        if "chunks" not in data:
            failures.append("missing 'chunks'")
        if data.get("requested") != 1:
            failures.append(f"requested={data.get('requested')!r}, expected 1")
        if "found" not in data:
            failures.append("missing 'found'")
        # Empty collection / unknown id is OK (found may be 0).
        return SmokeResult(
            test_id="S9", name="Ingestion Chunks Contract",
            passed=len(failures) == 0,
            latency_ms=round(latency, 1),
            error="; ".join(failures) if failures else None,
            details={"found": data.get("found"), "requested": data.get("requested")},
        )
    except Exception as e:
        return SmokeResult(
            test_id="S9", name="Ingestion Chunks Contract", passed=False,
            latency_ms=round((time.monotonic() - t) * 1000, 1),
            error=str(e),
        )


def _all_smoke_tests():
    return [
        s1_service_connectivity,
        s2_ingestion_round_trip,
        s3_decompose_sanity,
        s4_grafeo_write_read_delete,
        s5_qdrant_health,
        s6_metrics_endpoint,
        s7_ingestion_lean_assess,
        s8_golden_graph_rag_query,
        s9_ingestion_chunks_contract,
    ]


def _wait_timeout_for(test_fn) -> float:
    if test_fn.__name__ == "s8_golden_graph_rag_query" and os.environ.get(
        "RUN_GOLDEN_SMOKE", ""
    ).strip().lower() in ("1", "true", "yes"):
        return GOLDEN_SMOKE_TIMEOUT
    return TEST_TIMEOUT


def _status_icon(passed: bool) -> str:
    return "[PASS]" if passed else "[FAIL]"


async def run_smoke_tests() -> List[SmokeResult]:
    """Run all smoke tests and return structured results.

    Suitable for standalone use or integration with the benchmark runner.
    """
    results: List[SmokeResult] = []
    t_total = time.monotonic()

    for test_fn in _all_smoke_tests():
        try:
            result = await asyncio.wait_for(
                test_fn(), timeout=_wait_timeout_for(test_fn),
            )
        except asyncio.TimeoutError:
            result = SmokeResult(
                test_id=test_fn.__name__.split("_")[0].upper(),
                name=test_fn.__doc__.split(":")[0].strip() if test_fn.__doc__ else test_fn.__name__,
                passed=False,
                latency_ms=TEST_TIMEOUT * 1000,
                error="timeout",
            )
        except Exception as e:
            result = SmokeResult(
                test_id=test_fn.__name__.split("_")[0].upper(),
                name=test_fn.__name__,
                passed=False, error=str(e),
            )

        results.append(result)
        print(f"  {_status_icon(result.passed)}  {result.test_id}: {result.name}"
              f"  ({result.latency_ms:.0f}ms)"
              f"{'  -- ' + result.error if result.error else ''}")

    total_ms = (time.monotonic() - t_total) * 1000
    passed = sum(1 for r in results if r.passed)
    failed = len(results) - passed

    print()
    print("=" * 60)
    print(f"  Smoke Tests: {passed} passed, {failed} failed"
          f"  ({total_ms:.0f}ms total)")
    print("=" * 60)

    return results


if __name__ == "__main__":
    asyncio.run(run_smoke_tests())
