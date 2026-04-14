# -*- coding: utf-8 -*-
import time
from typing import Any
from orchestrator import PhaseResult

async def run(collector: Any, phase_num: int = 3) -> PhaseResult:
    """Phase 3: Scrape Prometheus baseline."""
    t = time.monotonic()
    try:
        snapshots = await collector.scrape_all()
        duration = (time.monotonic() - t) * 1000
        captured = {k: v is not None for k, v in snapshots.items()}
        return PhaseResult(
            phase=phase_num, name="Prometheus Baseline Scrape", status="passed",
            duration_ms=duration,
            details={"sources_captured": captured},
        )
    except Exception as e:
        return PhaseResult(
            phase=phase_num, name="Prometheus Baseline Scrape", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])
