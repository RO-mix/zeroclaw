#!/usr/bin/env python3
"""
Real API E2E — живые вызовы Ingestion (Path A) и опционально Gateway WebSocket (Path B).

Это не unit-тесты и не ASGI-стабы: нужны поднятые сервисы, API key и (для полного RAG)
заранее залитый корпус в Qdrant/Grafeo (namespace по умолчанию ``sota_benchmark``).

Quick (по умолчанию) — несколько осмысленных POST на Ingestion:
  GET /v1/health → POST /v1/decompose → POST /v1/query → при наличии id — POST /v1/chunks

Full — делегирует в ``diagnostic_bench.py`` фазы **D2_API** и **D6** (жёсткие проверки).

Judge — делегирует в ``ingestion_llm_judge_run.py``: полная матрица **D6** через ``/v1/query`` + чанки,
оценка качества retrieval через **LLM** (``POST /webhook`` на ZeroClaw), без assert по pipeline.

Path B — делегирует в ``gateway_ws_benchmark.py`` (нужен работающий zeroclaw + LLM + токен при pairing).

Примеры::

    cd tests/pilot
    set INGEST_API_KEY=textnet-secret-key
    py -3 real_api_run.py
    py -3 real_api_run.py --mode full --output ..\\..\\zeroclaw_data\\benchmarks\\real_api_full.json
    py -3 real_api_run.py --mode judge --output ..\\..\\zeroclaw_data\\benchmarks\\ingestion_judge.json
    py -3 real_api_run.py --path-b --path-b-json-out path_b_report.json

Env:
    INGESTION_BASE_URL — приоритет над INGESTION_URL (default http://127.0.0.1:8888)
    INGEST_API_KEY
    REAL_API_NAMESPACE — default ``sota_benchmark``
    REAL_API_SKIP_PATH_B — ``1`` пропускает шаг Path B даже с ``--path-b``
    Для ``--mode judge``: ``ZEROCLAW_BASE_URL`` или ``GATEWAY_URL`` (default http://127.0.0.1:42617);
    при pairing на gateway — ``ZEROCLAW_GATEWAY_TOKEN`` или ``GATEWAY_BEARER_TOKEN``.
"""
from __future__ import annotations

import argparse
import asyncio
import json
import os
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

import httpx

# Ensure pilot_embedding_hub / diagnostic imports work when run as script
sys.path.insert(0, str(Path(__file__).resolve().parent))

from ingestion_benchmark_http import ingestion_api_key, ingestion_headers


def _ingestion_base() -> str:
    return (
        os.environ.get("INGESTION_BASE_URL", "").strip()
        or os.environ.get("INGESTION_URL", "").strip()
        or "http://127.0.0.1:8888"
    ).rstrip("/")


def _namespace() -> str:
    return os.environ.get("REAL_API_NAMESPACE", "sota_benchmark").strip() or "sota_benchmark"


async def _health(client: httpx.AsyncClient, base: str) -> Tuple[bool, str]:
    try:
        r = await client.get(f"{base}/v1/health", timeout=15.0)
        if r.status_code >= 500:
            return False, f"health HTTP {r.status_code}"
        return True, f"ok status={r.status_code}"
    except Exception as e:
        return False, str(e)


async def _decompose(
    client: httpx.AsyncClient, base: str, query: str
) -> Tuple[bool, str, Dict[str, Any]]:
    r = await client.post(
        f"{base}/v1/decompose",
        headers=ingestion_headers(),
        json={"query": query},
        timeout=60.0,
    )
    if r.status_code != 200:
        return False, f"decompose HTTP {r.status_code}: {r.text[:300]}", {}
    data = r.json()
    ok = bool(data.get("sub_questions")) and bool(data.get("keywords"))
    return ok, "ok" if ok else "missing sub_questions or keywords", data


async def _query(
    client: httpx.AsyncClient,
    base: str,
    *,
    query: str,
    namespace: str,
    lean: bool,
) -> Tuple[bool, str, Dict[str, Any]]:
    body: Dict[str, Any] = {
        "query": query,
        "namespace": namespace,
        "top_k": 10,
        "max_agree_iterations": 3,
        "include_analysis": not lean,
        "include_pipeline_debug": False,
    }
    t0 = time.monotonic()
    r = await client.post(
        f"{base}/v1/query",
        headers=ingestion_headers(),
        json=body,
        timeout=120.0,
    )
    elapsed = (time.monotonic() - t0) * 1000
    if r.status_code != 200:
        return False, f"query HTTP {r.status_code}: {r.text[:400]}", {}
    data = r.json()
    failures: List[str] = []
    if "agree" not in data:
        failures.append("no agree")
    if "passages" not in data:
        failures.append("no passages")
    if lean:
        if "analysis" in data:
            failures.append("unexpected analysis in lean query")
    pl = data.get("pipeline_log") or []
    if not pl:
        failures.append("empty pipeline_log")
    msg = "; ".join(failures) if failures else f"ok ({elapsed:.0f}ms)"
    return len(failures) == 0, msg, data


async def _chunks(
    client: httpx.AsyncClient, base: str, namespace: str, chunk_ids: List[str]
) -> Tuple[bool, str, Dict[str, Any]]:
    r = await client.post(
        f"{base}/v1/chunks",
        headers=ingestion_headers(),
        json={"chunk_ids": chunk_ids, "namespace": namespace},
        timeout=60.0,
    )
    if r.status_code != 200:
        return False, f"chunks HTTP {r.status_code}: {r.text[:300]}", {}
    data = r.json()
    ok = "chunks" in data and data.get("requested") == len(chunk_ids)
    return ok, "ok" if ok else "bad chunks response shape", data


def _chunk_ids_from_query(data: Dict[str, Any], limit: int = 5) -> List[str]:
    out: List[str] = []
    for p in data.get("passages") or []:
        if isinstance(p, dict):
            cid = p.get("chunk_id")
            if cid and cid not in out:
                out.append(str(cid))
        if len(out) >= limit:
            break
    if out:
        return out
    for chain in data.get("evidence_chains") or []:
        for block in chain if isinstance(chain, list) else []:
            if not isinstance(block, dict):
                continue
            for cid in block.get("chunk_ids") or []:
                s = str(cid)
                if s not in out:
                    out.append(s)
            if len(out) >= limit:
                return out
    return out


async def run_quick(
    *,
    require_passages: bool,
    namespace: str,
) -> int:
    base = _ingestion_base()
    print(f"Real API quick | Ingestion base: {base!r} namespace: {namespace!r}")

    async with httpx.AsyncClient() as client:
        ok, msg = await _health(client, base)
        print(f"  [health] {'PASS' if ok else 'FAIL'} - {msg}")
        if not ok:
            return 1

        dq = "What is MultiplexMemory and how does it relate to Qdrant in the hybrid stack?"
        ok, msg, dec = await _decompose(client, base, dq)
        print(
            f"  [decompose] {'PASS' if ok else 'FAIL'} - {msg} "
            f"(tier={dec.get('tier')!r}, subs={len(dec.get('sub_questions') or [])})"
        )
        if not ok:
            return 1

        # Lean query (Path_B_two_step step 1 style)
        ok, msg, lean_data = await _query(
            client, base, query=dq, namespace=namespace, lean=True
        )
        print(f"  [query lean] {'PASS' if ok else 'FAIL'} - {msg}")
        if not ok:
            return 1

        n_pass = len(lean_data.get("passages") or [])
        if require_passages and n_pass < 1:
            print(
                f"  [corpus] FAIL - passages={n_pass} (ingest into namespace {namespace!r} first, "
                f"e.g. pilot ingest / sota_benchmark phase 2)"
            )
            return 2

        # Full analysis query (same text, richer response)
        ok, msg, full_data = await _query(
            client, base, query=dq, namespace=namespace, lean=False
        )
        agree = (full_data.get("agree") or {}).get("verdict", "")
        print(
            f"  [query full] {'PASS' if ok else 'FAIL'} - {msg} agree={agree!r} "
            f"passages={len(full_data.get('passages') or [])}"
        )
        if not ok:
            return 1

        ids = _chunk_ids_from_query(full_data, limit=5)
        if ids:
            ok_c, msg_c, ch = await _chunks(client, base, namespace, ids[:3])
            found = ch.get("found", 0)
            print(
                f"  [chunks] {'PASS' if ok_c else 'FAIL'} - {msg_c} "
                f"requested={len(ids[:3])} found={found}"
            )
            if not ok_c:
                return 1
        else:
            print("  [chunks] SKIP — no chunk_ids in query response")

    print("Real API quick: all executed steps passed.")
    return 0


def run_full(output: Optional[Path]) -> int:
    """Subprocess diagnostic_bench.py D2_API + D6."""
    pilot_dir = Path(__file__).resolve().parent
    bench = pilot_dir / "diagnostic_bench.py"
    if not bench.is_file():
        print(f"FAIL: missing {bench}")
        return 1
    cmd = [
        sys.executable,
        str(bench),
        "--phases",
        "D2_API,D6",
    ]
    if output:
        cmd.extend(["--output", str(output)])
    print("Running:", " ".join(cmd))
    env = os.environ.copy()
    env.setdefault("INGESTION_URL", _ingestion_base())
    r = subprocess.run(cmd, cwd=str(pilot_dir), env=env)
    return r.returncode


def run_judge(
    output: Optional[Path],
    max_queries: int,
    no_judge: bool,
    judge_concurrency: int,
    namespace: str,
) -> int:
    """D6 matrix + optional LLM judge (ingestion_llm_judge_run.py)."""
    pilot_dir = Path(__file__).resolve().parent
    script = pilot_dir / "ingestion_llm_judge_run.py"
    if not script.is_file():
        print(f"FAIL: missing {script}")
        return 1
    cmd = [sys.executable, str(script), "--namespace", namespace]
    if output:
        cmd.extend(["--output", str(output)])
    if max_queries > 0:
        cmd.extend(["--max-queries", str(max_queries)])
    if no_judge:
        cmd.append("--no-judge")
    if judge_concurrency != 1:
        cmd.extend(["--judge-concurrency", str(judge_concurrency)])
    print("Running:", " ".join(cmd))
    return subprocess.run(cmd, cwd=str(pilot_dir), env=os.environ.copy()).returncode


def run_path_b(json_out: Optional[Path]) -> int:
    pilot_dir = Path(__file__).resolve().parent
    gw = pilot_dir / "gateway_ws_benchmark.py"
    if not gw.is_file():
        print(f"FAIL: missing {gw}")
        return 1
    cmd = [sys.executable, str(gw)]
    if json_out:
        cmd.extend(["--json-out", str(json_out)])
    print("Running Path B:", " ".join(cmd))
    r = subprocess.run(cmd, cwd=str(pilot_dir), env=os.environ.copy())
    return r.returncode


def main() -> int:
    p = argparse.ArgumentParser(description="Real API E2E (Ingestion HTTP + optional Path B).")
    p.add_argument(
        "--mode",
        choices=("quick", "full", "judge"),
        default="quick",
        help="quick | full (hard diagnostic D2_API+D6) | judge (D6 + LLM-as-judge, no hard asserts)",
    )
    p.add_argument("--namespace", default="", help="override REAL_API_NAMESPACE")
    p.add_argument(
        "--no-require-passages",
        action="store_true",
        help="do not fail quick mode when corpus returns 0 passages",
    )
    p.add_argument(
        "--output", type=Path, help="report JSON for --mode full or judge",
    )
    p.add_argument(
        "--max-queries",
        type=int,
        default=0,
        help="for --mode judge: limit D6 cases (0 = all)",
    )
    p.add_argument(
        "--collect-only",
        action="store_true",
        help="for --mode judge: run Ingestion+chunks only, skip LLM webhook",
    )
    p.add_argument(
        "--judge-concurrency",
        type=int,
        default=1,
        help="for --mode judge: parallel webhook calls (default 1)",
    )
    p.add_argument("--path-b", action="store_true", help="run gateway_ws_benchmark after Path A")
    p.add_argument("--path-b-json-out", type=Path, help="JSON report for Path B")
    args = p.parse_args()

    if not os.environ.get("INGEST_API_KEY", "").strip():
        print("FAIL: set INGEST_API_KEY in the environment (real API runs do not use implicit defaults).")
        return 1

    ns = args.namespace.strip() or _namespace()

    if args.mode == "full":
        code = run_full(args.output)
    elif args.mode == "judge":
        code = run_judge(
            args.output,
            args.max_queries,
            args.collect_only,
            args.judge_concurrency,
            ns,
        )
    else:
        code = asyncio.run(
            run_quick(require_passages=not args.no_require_passages, namespace=ns)
        )

    if code != 0:
        return code

    skip_b = os.environ.get("REAL_API_SKIP_PATH_B", "").strip().lower() in (
        "1",
        "true",
        "yes",
    )
    if args.path_b and not skip_b:
        return run_path_b(args.path_b_json_out)
    if args.path_b and skip_b:
        print("Path B skipped (REAL_API_SKIP_PATH_B=1)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
