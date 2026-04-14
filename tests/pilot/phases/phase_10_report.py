# -*- coding: utf-8 -*-
import time
import logging
from typing import Any
from orchestrator import PhaseResult

_LOG = logging.getLogger("sota_benchmark")

async def run(report: Any, phase_num: int = 10) -> PhaseResult:
    """Phase 10: Generate unified report."""
    t = time.monotonic()
    try:
        phase_statuses = {p.phase: p.status for p in report.phases}
        _LOG.info("Phase 10: report generated — %s", phase_statuses)
        duration = (time.monotonic() - t) * 1000
        return PhaseResult(
            phase=phase_num, name="Report Generation", status="passed",
            duration_ms=duration,
            details={"phase_statuses": phase_statuses},
        )
    except Exception as e:
        return PhaseResult(
            phase=phase_num, name="Report Generation", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])
