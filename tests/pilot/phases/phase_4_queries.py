# -*- coding: utf-8 -*-
import time
from typing import List, Dict, Any
from dataclasses import asdict
from orchestrator import PhaseResult

SERVICES = {
    "ingestion": "http://localhost:8888",
}

async def run(phase_num: int = 4) -> PhaseResult:
    """Phase 4: Run Graph-RAG queries (8 queries L1-L4)."""
    t = time.monotonic()
    try:
        from benchmark_graphrag import QUERIES, run_query

        results_list: List[Dict[str, Any]] = []
        errors: List[str] = []
        for q in QUERIES:
            r = await run_query(q, SERVICES["ingestion"])
            rd = asdict(r)
            results_list.append(rd)
            if r.error:
                errors.append(f"{r.query_id}: {r.error}")

        duration = (time.monotonic() - t) * 1000
        avg_ms = (sum(r.get("total_ms", 0) for r in results_list) / len(results_list)
                  if results_list else 0)
        return PhaseResult(
            phase=phase_num, name="Graph-RAG Queries", status="passed" if not errors else "failed",
            duration_ms=duration,
            details={
                "results": results_list,
                "query_count": len(results_list),
                "avg_latency_ms": round(avg_ms, 1),
            },
            errors=errors,
        )
    except Exception as e:
        return PhaseResult(
            phase=phase_num, name="Graph-RAG Queries", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])
