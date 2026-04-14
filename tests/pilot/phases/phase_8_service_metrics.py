# -*- coding: utf-8 -*-
import time
import httpx
from orchestrator import PhaseResult

SERVICES = {
    "ingestion": "http://localhost:8888",
}

async def run(phase_num: int = 8) -> PhaseResult:
    """Phase 8: Collect /v1/metrics from ingestion service."""
    t = time.monotonic()
    try:
        async with httpx.AsyncClient(timeout=10.0) as client:
            r = await client.get(f"{SERVICES['ingestion']}/v1/metrics")
            r.raise_for_status()
            metrics = r.json() if "json" in r.headers.get("content-type", "") else {"raw": r.text}

        duration = (time.monotonic() - t) * 1000
        return PhaseResult(
            phase=phase_num, name="Ingestion Service Metrics", status="passed",
            duration_ms=duration,
            details={"metrics": metrics},
        )
    except Exception as e:
        return PhaseResult(
            phase=phase_num, name="Ingestion Service Metrics", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])
