# -*- coding: utf-8 -*-
import time
from typing import Any, Dict
from dataclasses import asdict
from orchestrator import PhaseResult

async def run(collector: Any, phase_num: int = 7) -> PhaseResult:
    """Phase 7: Scrape Prometheus post-benchmark and compute deltas."""
    t = time.monotonic()
    try:
        await collector.scrape_all()

        deltas: Dict[str, Any] = {}
        for source in ("zeroclaw", "ingestion"):
            delta = collector.compute_delta(source)
            if delta:
                deltas[source] = {
                    "duration_s": delta.duration_seconds,
                    "changed_metrics": len(delta.deltas),
                    "counters_incremented": len(delta.counters),
                    "deltas": [asdict(d) for d in delta.deltas[:50]],
                }

        duration = (time.monotonic() - t) * 1000
        return PhaseResult(
            phase=phase_num, name="Prometheus Post-Benchmark", status="passed",
            duration_ms=duration,
            details={"deltas": deltas},
        )
    except Exception as e:
        return PhaseResult(
            phase=phase_num, name="Prometheus Post-Benchmark", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])
