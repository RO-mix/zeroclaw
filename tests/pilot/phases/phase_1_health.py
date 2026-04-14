# -*- coding: utf-8 -*-
import asyncio
import time
import httpx
from typing import List
from orchestrator import ServiceHealth, PhaseResult

SERVICES = {
    "qdrant": "http://localhost:6444",
    "grafeo": "http://localhost:7474",
    "embedding": "localhost:7777",
    "ingestion": "http://localhost:8888",
    "gateway": "http://localhost:3000",
    "redis": "localhost:6379",
}

async def _check_tcp(host_port: str) -> bool:
    try:
        host, port = host_port.rsplit(":", 1)
        host = host.replace("http://", "").replace("https://", "")
        _, writer = await asyncio.wait_for(
            asyncio.open_connection(host, int(port)), timeout=3.0)
        writer.close()
        await writer.wait_closed()
        return True
    except Exception:
        return False

async def check_service_health() -> List[ServiceHealth]:
    results: List[ServiceHealth] = []
    async with httpx.AsyncClient(timeout=5.0) as client:
        for name, url in SERVICES.items():
            if name in ("redis", "embedding"):
                available = await _check_tcp(url)
                results.append(ServiceHealth(name=name, url=url, available=available))
                continue
            try:
                t = time.monotonic()
                health_url = {
                    "qdrant": f"{url}/collections",
                    "grafeo": f"{url}/",
                    "ingestion": f"{url}/health",
                    "gateway": f"{url}/health",
                }.get(name, f"{url}/")
                r = await client.get(health_url)
                latency = (time.monotonic() - t) * 1000
                results.append(ServiceHealth(
                    name=name, url=url,
                    available=r.status_code < 500,
                    latency_ms=latency,
                ))
            except Exception as e:
                results.append(ServiceHealth(
                    name=name, url=url, available=False, error=str(e)))
    return results

async def run(phase_num: int = 1) -> PhaseResult:
    t = time.monotonic()
    try:
        health = await check_service_health()
        duration = (time.monotonic() - t) * 1000
        all_ok = all(s.available for s in health)
        errors = [f"{s.name}: {s.error or 'unavailable'}" for s in health if not s.available]
        return PhaseResult(
            phase=phase_num, name="Service Health Check",
            status="passed" if all_ok else "failed",
            duration_ms=duration,
            details={"services": [s.__dict__ if hasattr(s, "__dict__") else s for s in health]},
            errors=errors,
        )
    except Exception as e:
        return PhaseResult(
            phase=phase_num, name="Service Health Check", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])
