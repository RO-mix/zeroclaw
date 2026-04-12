# Path_B: Gateway WebSocket smoke / multi-turn checks (Path_A = ingestion HTTP).
# Requires: pip install websockets
# Optional: pip install httpx (health + metrics scrape; bundled with pilot Prometheus tooling)
# Env: ZEROCLAW_BASE_URL (default http://127.0.0.1:42617), optional ZEROCLAW_GATEWAY_TOKEN
# Metrics scrape (baseline → WS session → post):
#   ZEROCLAW_PATH_B_SCRAPE_METRICS=1|0 (default 1)
#   ZEROCLAW_METRICS_URL or ZEROCLAW_BASE_URL + /metrics
#   INGESTION_METRICS_URL or INGESTION_BASE_URL + /v1/metrics (default http://127.0.0.1:8888)
#   fetch_ingestion_health: GET INGESTION_BASE_URL/v1/health (from pilot host)
#   fetch_gateway_metrics_text: full GET /metrics body (S6 snapshots)
#   fetch_ingestion_metrics_json: GET INGESTION /v1/metrics JSON
# CI / strict checks:
#   ZEROCLAW_PATH_B_FAIL_WITHOUT_HEALTH=1 — fail phase if GET /health is not 2xx
#   ZEROCLAW_PATH_B_FAIL_WITHOUT_INGESTION_METRICS=1 — fail if ingestion /v1/metrics unreachable

from __future__ import annotations

import argparse
import asyncio
import json
import logging
import os
import sys
import urllib.parse
import uuid
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

_LOG = logging.getLogger(__name__)

try:
    import websockets  # type: ignore
except ImportError:  # pragma: no cover
    websockets = None

try:
    import httpx  # type: ignore
except ImportError:  # pragma: no cover
    httpx = None


def _http_base() -> str:
    return os.environ.get("ZEROCLAW_BASE_URL", "http://127.0.0.1:42617").rstrip("/")


def _ws_connect_kwargs() -> Dict[str, Any]:
    """Avoid keepalive ping timeouts while the server waits on a slow LLM turn."""
    return {
        "max_size": 16 * 1024 * 1024,
        "open_timeout": float(os.environ.get("ZEROCLAW_WS_OPEN_TIMEOUT", "60")),
        "ping_interval": float(os.environ.get("ZEROCLAW_WS_PING_INTERVAL", "20")),
        "ping_timeout": float(os.environ.get("ZEROCLAW_WS_PING_TIMEOUT", "120")),
    }


def _zeroclaw_metrics_url() -> str:
    u = os.environ.get("ZEROCLAW_METRICS_URL", "").strip()
    if u:
        return u
    return f"{_http_base()}/metrics"


def _ingestion_base_url() -> str:
    return os.environ.get("INGESTION_BASE_URL", "http://127.0.0.1:8888").strip().rstrip("/")


def _ingestion_metrics_url() -> str:
    u = os.environ.get("INGESTION_METRICS_URL", "").strip()
    if u:
        return u
    return f"{_ingestion_base_url()}/v1/metrics"


def _env_truthy(name: str, default: bool = False) -> bool:
    v = os.environ.get(name, "").strip().lower()
    if not v:
        return default
    return v in ("1", "true", "yes", "on")


async def fetch_gateway_health() -> Dict[str, Any]:
    """GET {ZEROCLAW_BASE_URL}/health — same listener as gateway API."""
    if httpx is None:
        return {"ok": False, "skipped": True, "reason": "httpx not installed"}
    url = f"{_http_base()}/health"
    try:
        async with httpx.AsyncClient(timeout=15.0) as client:
            r = await client.get(url)
            body_preview = (r.text or "")[:800]
            parsed: Optional[Any] = None
            try:
                parsed = r.json()
            except (json.JSONDecodeError, ValueError):
                pass
            return {
                "ok": 200 <= r.status_code < 300,
                "status_code": r.status_code,
                "url": url,
                "body_preview": body_preview,
                "json": parsed,
            }
    except Exception as e:
        return {"ok": False, "error": str(e), "url": url}


async def fetch_ingestion_health() -> Dict[str, Any]:
    """GET {INGESTION_BASE_URL}/v1/health from the pilot host (not from inside containers)."""
    if httpx is None:
        return {"ok": False, "skipped": True, "reason": "httpx not installed"}
    base = _ingestion_base_url()
    url = f"{base}/v1/health"
    try:
        async with httpx.AsyncClient(timeout=15.0) as client:
            r = await client.get(url)
            body_preview = (r.text or "")[:800]
            parsed: Optional[Any] = None
            try:
                parsed = r.json()
            except (json.JSONDecodeError, ValueError):
                pass
            return {
                "ok": 200 <= r.status_code < 300,
                "status_code": r.status_code,
                "url": url,
                "body_preview": body_preview,
                "json": parsed,
            }
    except Exception as e:
        return {"ok": False, "error": str(e), "url": url}


async def fetch_gateway_metrics_head() -> Dict[str, Any]:
    """GET Prometheus text from gateway /metrics (soft: failure does not fail Path_B by default)."""
    if httpx is None:
        return {"ok": False, "skipped": True, "reason": "httpx not installed"}
    url = _zeroclaw_metrics_url()
    try:
        async with httpx.AsyncClient(timeout=10.0) as client:
            r = await client.get(url)
            text = r.text or ""
            return {
                "ok": r.status_code == 200,
                "status_code": r.status_code,
                "url": url,
                "body_chars": len(text),
                "note": "Prometheus observer may be disabled; non-200 is recorded, not a hard failure.",
            }
    except Exception as e:
        return {"ok": False, "error": str(e), "url": url}


async def fetch_gateway_metrics_text(*, max_bytes: int = 8_000_000) -> Dict[str, Any]:
    """GET full Prometheus exposition from gateway /metrics (for offline filtering / S6 snapshots)."""
    if httpx is None:
        return {"ok": False, "skipped": True, "reason": "httpx not installed"}
    url = _zeroclaw_metrics_url()
    try:
        async with httpx.AsyncClient(timeout=45.0) as client:
            r = await client.get(url)
            text = r.text or ""
            raw = text.encode("utf-8")
            truncated = len(raw) > max_bytes
            if truncated:
                text = raw[:max_bytes].decode("utf-8", errors="ignore")
            return {
                "ok": r.status_code == 200,
                "status_code": r.status_code,
                "url": url,
                "text": text,
                "chars": len(text),
                "truncated": truncated,
            }
    except Exception as e:
        return {"ok": False, "error": str(e), "url": url}


async def fetch_ingestion_metrics_json() -> Dict[str, Any]:
    """GET Ingestion /v1/metrics (JSON) for S6 / ops snapshots."""
    if httpx is None:
        return {"ok": False, "skipped": True, "reason": "httpx not installed"}
    url = _ingestion_metrics_url()
    try:
        async with httpx.AsyncClient(timeout=20.0) as client:
            r = await client.get(url)
            body: Optional[Any] = None
            try:
                body = r.json()
            except (json.JSONDecodeError, ValueError):
                body = {"raw_preview": (r.text or "")[:1500]}
            return {
                "ok": r.status_code == 200,
                "status_code": r.status_code,
                "url": url,
                "body": body,
            }
    except Exception as e:
        return {"ok": False, "error": str(e), "url": url}


async def path_b_metrics_begin() -> Tuple[Optional[Any], Dict[str, Any]]:
    """
    First snapshot pair: ZeroClaw /metrics + Ingestion /v1/metrics.
    Returns (collector_or_none, meta) — meta includes baseline counts or error.
    """
    meta: Dict[str, Any] = {"scrape_metrics": True}
    try:
        from prometheus_collector import PrometheusCollector  # type: ignore
    except ImportError as e:
        meta["error"] = f"prometheus_collector unavailable: {e}"
        meta["zeroclaw_scrape_ok"] = False
        meta["ingestion_scrape_ok"] = False
        return None, meta

    collector = PrometheusCollector(
        zeroclaw_url=_zeroclaw_metrics_url(),
        ingestion_url=_ingestion_metrics_url(),
        timeout=float(os.environ.get("ZEROCLAW_PATH_B_METRICS_TIMEOUT", "8")),
    )
    z_snap = await collector.scrape("zeroclaw")
    ing_snap = await collector.scrape("ingestion")
    meta["zeroclaw_scrape_ok"] = z_snap is not None
    meta["ingestion_scrape_ok"] = ing_snap is not None
    bl: Dict[str, Any] = {}
    if collector._snapshots["zeroclaw"]:
        s = collector._snapshots["zeroclaw"][-1]
        bl["zeroclaw_ts"] = s.timestamp
        bl["zeroclaw_metric_count"] = len(s.samples)
    if collector._snapshots["ingestion"]:
        s = collector._snapshots["ingestion"][-1]
        bl["ingestion_ts"] = s.timestamp
        bl["ingestion_metric_count"] = len(s.samples)
    meta["baseline"] = bl
    return collector, meta


async def path_b_metrics_end(collector: Any) -> Dict[str, Any]:
    """Second snapshot pair + per-source deltas (first vs last snapshot)."""
    await collector.scrape("zeroclaw")
    await collector.scrape("ingestion")
    summary: Dict[str, Any] = {"post": {}, "deltas": {}}
    for src in ("zeroclaw", "ingestion"):
        snaps = collector._snapshots.get(src, [])
        if snaps:
            summary["post"][src] = {
                "timestamp": snaps[-1].timestamp,
                "metric_count": len(snaps[-1].samples),
            }
        delta = collector.compute_delta(src)
        if delta:
            summary["deltas"][src] = {
                "before_ts": delta.before_timestamp,
                "after_ts": delta.after_timestamp,
                "duration_s": delta.duration_seconds,
                "changed_metrics": len(delta.deltas),
                "counters_incremented": len(delta.counters),
                "top_counter_deltas": [
                    {
                        "key": d.metric_key,
                        "delta": d.delta,
                        "before": d.before,
                        "after": d.after,
                    }
                    for d in sorted(delta.counters, key=lambda x: -abs(x.delta))[:20]
                ],
            }
        else:
            summary["deltas"][src] = None
    return summary


def gateway_ws_uri(session_id: Optional[str] = None) -> str:
    base = _http_base()
    if base.startswith("https://"):
        ws_base = "wss://" + base[len("https://") :]
    else:
        ws_base = "ws://" + base.replace("http://", "").lstrip("/")
    q: Dict[str, str] = {}
    if session_id:
        q["session_id"] = session_id
    tok = os.environ.get("ZEROCLAW_GATEWAY_TOKEN", "").strip()
    if tok:
        q["token"] = tok
    qs = urllib.parse.urlencode(q) if q else ""
    return f"{ws_base}/ws/chat" + (f"?{qs}" if qs else "")


async def _recv_until_done(
    ws: Any, timeout_s: float
) -> Tuple[List[Dict[str, Any]], Optional[str]]:
    events: List[Dict[str, Any]] = []
    full: Optional[str] = None
    while True:
        raw = await asyncio.wait_for(ws.recv(), timeout=timeout_s)
        msg = json.loads(raw)
        events.append(msg)
        t = msg.get("type")
        if t == "done":
            full = msg.get("full_response")
            break
        if t == "error":
            raise RuntimeError(msg.get("message") or json.dumps(msg))
    return events, full


def _tool_results_summary(
    events: List[Dict[str, Any]], *, preview_len: int = 800
) -> List[Dict[str, Any]]:
    """Collect tool_result payloads for UX / correlation scripts."""
    out: List[Dict[str, Any]] = []
    for e in events:
        if e.get("type") != "tool_result":
            continue
        name = e.get("name")
        raw = e.get("output")
        if isinstance(raw, str):
            s = raw
        else:
            s = json.dumps(raw, default=str)
        preview = s[:preview_len]
        out.append({"name": name, "output_preview": preview})
    return out


async def run_path_b_session(
    *,
    turn1: str,
    turn2: str,
    timeout_per_turn: float = 180.0,
    include_tool_results: bool = False,
) -> Dict[str, Any]:
    """Connect to /ws/chat, run two user turns, collect events."""
    if websockets is None:
        raise RuntimeError("websockets package not installed (pip install websockets)")

    sid = str(uuid.uuid4())
    uri = gateway_ws_uri(session_id=sid)
    path_tag = "Path_B_gateway_ws"

    async with websockets.connect(uri, **_ws_connect_kwargs()) as ws:  # type: ignore
        first = json.loads(await asyncio.wait_for(ws.recv(), timeout=30.0))
        if first.get("type") != "session_start":
            raise RuntimeError(f"expected session_start, got: {first}")

        await ws.send(json.dumps({"type": "message", "content": turn1}))
        ev1, resp1 = await _recv_until_done(ws, timeout_per_turn)

        await ws.send(json.dumps({"type": "message", "content": turn2}))
        ev2, resp2 = await _recv_until_done(ws, timeout_per_turn)

    def _tool_names(events: List[Dict[str, Any]]) -> List[str]:
        names: List[str] = []
        for e in events:
            if e.get("type") != "tool_call":
                continue
            n = e.get("name")
            if isinstance(n, str):
                names.append(n)
        return names

    tools_turn1 = _tool_names(ev1)
    tools_turn2 = _tool_names(ev2)
    saw_project_knowledge = "project_knowledge" in tools_turn1 or "project_knowledge" in tools_turn2

    out: Dict[str, Any] = {
        "path_tag": path_tag,
        "session_id": sid,
        "gateway_ws_uri_host": uri.split("?")[0],
        "turn1_tool_calls": tools_turn1,
        "turn2_tool_calls": tools_turn2,
        "saw_project_knowledge": saw_project_knowledge,
        "turn1_response_preview": (resp1 or "")[:500],
        "turn2_response_preview": (resp2 or "")[:500],
        "event_counts": {"turn1": len(ev1), "turn2": len(ev2)},
    }
    if include_tool_results:
        out["turn1_tool_results"] = _tool_results_summary(ev1)
        out["turn2_tool_results"] = _tool_results_summary(ev2)
    return out


@dataclass
class PathBResult:
    ok: bool
    skipped: bool
    reason: str
    details: Dict[str, Any] = field(default_factory=dict)


def path_b_result_to_dict(r: PathBResult) -> Dict[str, Any]:
    """JSON-serializable report dict."""
    return {"ok": r.ok, "skipped": r.skipped, "reason": r.reason, "details": r.details}


async def run_path_b_benchmark(
    *,
    json_out: Optional[str] = None,
    fail_without_health: bool = False,
    fail_without_ingestion_metrics: bool = False,
) -> PathBResult:
    """Gateway WS Path_B: health + metrics (optional) + WS session + heuristics."""
    details_root: Dict[str, Any] = {"path_tag": "Path_B_gateway_ws"}

    if os.environ.get("ZEROCLAW_SKIP_GATEWAY_WS", "").strip() in ("1", "true", "yes"):
        return PathBResult(
            ok=True,
            skipped=True,
            reason="ZEROCLAW_SKIP_GATEWAY_WS set",
            details=details_root,
        )

    if websockets is None:
        return PathBResult(
            ok=True,
            skipped=True,
            reason="websockets not installed",
            details={**details_root, "hint": "pip install websockets"},
        )

    fail_without_health = fail_without_health or _env_truthy(
        "ZEROCLAW_PATH_B_FAIL_WITHOUT_HEALTH", False
    )
    fail_without_ingestion_metrics = fail_without_ingestion_metrics or _env_truthy(
        "ZEROCLAW_PATH_B_FAIL_WITHOUT_INGESTION_METRICS", False
    )
    scrape_metrics = _env_truthy("ZEROCLAW_PATH_B_SCRAPE_METRICS", True)

    gateway_health = await fetch_gateway_health()
    details_root["gateway_health"] = gateway_health
    if fail_without_health and not gateway_health.get("ok"):
        return PathBResult(
            ok=False,
            skipped=False,
            reason="gateway /health check failed (ZEROCLAW_PATH_B_FAIL_WITHOUT_HEALTH)",
            details=details_root,
        )

    gateway_metrics_head = await fetch_gateway_metrics_head()
    details_root["gateway_metrics"] = gateway_metrics_head

    metrics_collector: Optional[Any] = None
    metrics_meta: Dict[str, Any] = {"scrape_metrics": scrape_metrics}
    if scrape_metrics:
        metrics_collector, metrics_meta = await path_b_metrics_begin()
        details_root["metrics"] = metrics_meta
        if fail_without_ingestion_metrics and not metrics_meta.get("ingestion_scrape_ok"):
            return PathBResult(
                ok=False,
                skipped=False,
                reason="ingestion /v1/metrics unreachable (ZEROCLAW_PATH_B_FAIL_WITHOUT_INGESTION_METRICS)",
                details=details_root,
            )
    else:
        details_root["metrics"] = {"scrape_metrics": False, "reason": "ZEROCLAW_PATH_B_SCRAPE_METRICS=0"}

    codeword = f"bench_ws_{uuid.uuid4().hex[:8]}"
    turn1 = (
        f"Remember this exact codeword for the benchmark: {codeword}. "
        "Reply with OK only."
    )
    turn2 = (
        "Use the project_knowledge tool (action query_ingestion_graph_rag) to answer: "
        "What is MultiplexMemory in this codebase? One short sentence. "
        f"Then state the codeword you were asked to remember ({codeword})."
    )

    try:
        d = await run_path_b_session(turn1=turn1, turn2=turn2)
    except Exception as e:
        return PathBResult(
            ok=False,
            skipped=False,
            reason=str(e),
            details={**details_root, "error": str(e)},
        )

    if metrics_collector is not None:
        try:
            end_summary = await path_b_metrics_end(metrics_collector)
            details_root["metrics"]["after_session"] = end_summary
        except Exception as e:
            details_root["metrics"]["after_session_error"] = str(e)

    memory_hit = codeword.lower() in (d.get("turn2_response_preview") or "").lower()
    d["memory_codeword_recalled"] = memory_hit
    d["note"] = (
        "saw_project_knowledge is best-effort; failure does not fail phase if WS + turns succeed."
    )
    details_root.update(d)

    ok = True
    report = PathBResult(ok=ok, skipped=False, reason="completed", details=details_root)

    if json_out:
        p = Path(json_out)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps(path_b_result_to_dict(report), indent=2, default=str), encoding="utf-8")

    return report


async def _cli_main() -> None:
    parser = argparse.ArgumentParser(
        description="Path_B: ZeroClaw gateway WebSocket benchmark with optional metrics scrape.",
    )
    parser.add_argument(
        "--json-out",
        type=str,
        default=os.environ.get("ZEROCLAW_PATH_B_JSON_OUT", "").strip() or None,
        help="Write JSON report to this path (or set ZEROCLAW_PATH_B_JSON_OUT).",
    )
    parser.add_argument(
        "--print-json",
        action="store_true",
        help="Print JSON report to stdout.",
    )
    parser.add_argument(
        "--fail-without-health",
        action="store_true",
        help="Exit with failure if GET /health is not successful (also: ZEROCLAW_PATH_B_FAIL_WITHOUT_HEALTH=1).",
    )
    parser.add_argument(
        "--fail-without-ingestion-metrics",
        action="store_true",
        help="Exit if Ingestion /v1/metrics baseline scrape fails (also env).",
    )
    args = parser.parse_args()
    logging.basicConfig(level=logging.INFO, format="%(levelname)s %(message)s")

    r = await run_path_b_benchmark(
        json_out=args.json_out,
        fail_without_health=args.fail_without_health,
        fail_without_ingestion_metrics=args.fail_without_ingestion_metrics,
    )
    payload = path_b_result_to_dict(r)
    if args.print_json or not args.json_out:
        print(json.dumps(payload, indent=2, default=str))

    if r.skipped:
        sys.exit(0)
    sys.exit(0 if r.ok else 1)


if __name__ == "__main__":
    asyncio.run(_cli_main())
