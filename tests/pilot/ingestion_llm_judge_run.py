#!/usr/bin/env python3
"""
Full D6 matrix over live Ingestion HTTP, scored by LLM-as-judge (no hard asserts).

1. For each case in ``diagnostic_bench.D6_E2E_QUERY_CASES``: ``POST /v1/query`` (same body as D6).
2. Fetches chunk text via ``POST /v1/chunks`` (like ``human_judge_path_a.py``).
3. Sends a judge prompt to ZeroClaw **POST /webhook**; the daemon runs the configured
   provider and returns a reply; we parse a JSON object with scores from that reply.

Requires:
  - Running Ingestion + Qdrant + corpus in namespace (default ``sota_benchmark``).
  - ``INGEST_API_KEY`` set.
  - Running ZeroClaw gateway with a working default provider (judge uses real LLM tokens).
  - If pairing is enabled: ``ZEROCLAW_GATEWAY_TOKEN`` (or ``GATEWAY_BEARER_TOKEN``).

Usage::

    cd tests/pilot
    set INGEST_API_KEY=...
    set ZEROCLAW_GATEWAY_TOKEN=...   # if required
    py -3 ingestion_llm_judge_run.py --output ..\\..\\zeroclaw_data\\benchmarks\\ingestion_judge.json

    # Collect retrieval only, skip LLM judge (e.g. offline CI):
    py -3 ingestion_llm_judge_run.py --no-judge --output report.json

    # First N queries only:
    py -3 ingestion_llm_judge_run.py --max-queries 3
"""
from __future__ import annotations

import argparse
import asyncio
import json
import os
import re
import sys
import time
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

import httpx

sys.path.insert(0, str(Path(__file__).resolve().parent))

from diagnostic_bench import D6_E2E_QUERY_CASES, NAMESPACE  # noqa: E402
from ingestion_benchmark_http import ingestion_base_url, ingestion_headers  # noqa: E402
# diagnostic_bench import applies pilot_embedding_hub host defaults


def _gateway_base() -> str:
    return (
        os.environ.get("ZEROCLAW_BASE_URL", "")
        or os.environ.get("GATEWAY_URL", "")
        or "http://127.0.0.1:42617"
    ).rstrip("/")


def _webhook_headers() -> Dict[str, str]:
    h: Dict[str, str] = {"Content-Type": "application/json"}
    tok = (
        os.environ.get("ZEROCLAW_GATEWAY_TOKEN", "").strip()
        or os.environ.get("GATEWAY_BEARER_TOKEN", "").strip()
    )
    if tok:
        h["Authorization"] = f"Bearer {tok}"
    return h


def _chunk_ids_from_response(data: Dict[str, Any], limit: int = 12) -> List[str]:
    out: List[str] = []
    for p in data.get("passages") or []:
        if isinstance(p, dict) and p.get("chunk_id"):
            cid = str(p["chunk_id"])
            if cid not in out:
                out.append(cid)
        if len(out) >= limit:
            return out
    seen: set = set()
    for cid in data.get("graph_seeds") or []:
        if cid and str(cid) not in seen:
            seen.add(str(cid))
            out.append(str(cid))
        if len(out) >= limit:
            break
    return out


def _parse_judge_json(text: str) -> Optional[Dict[str, Any]]:
    """Extract first JSON object with score keys from model reply."""
    t = (text or "").strip()
    if not t:
        return None
    for block in re.findall(r"```(?:json)?\s*([\s\S]*?)```", t, re.IGNORECASE):
        try:
            obj = json.loads(block.strip())
            if isinstance(obj, dict):
                return obj
        except json.JSONDecodeError:
            continue
    try:
        obj = json.loads(t)
        if isinstance(obj, dict):
            return obj
    except json.JSONDecodeError:
        pass
    i = t.find("{")
    j = t.rfind("}")
    if i >= 0 and j > i:
        try:
            obj = json.loads(t[i : j + 1])
            if isinstance(obj, dict):
                return obj
        except json.JSONDecodeError:
            pass
    return None


def _overall_from_scores(d: Dict[str, Any]) -> Optional[float]:
    keys = ("relevance", "sufficiency", "grounding", "coherence")
    vals: List[float] = []
    for k in keys:
        v = d.get(k)
        if v is None:
            continue
        try:
            vals.append(float(v))
        except (TypeError, ValueError):
            continue
    if not vals:
        v = d.get("overall")
        if v is not None:
            try:
                return float(v)
            except (TypeError, ValueError):
                return None
        return None
    return sum(vals) / len(vals)


def _build_judge_prompt(
    *,
    query: str,
    case_id: str,
    level: str,
    expected_entities: List[str],
    meta: Dict[str, Any],
    context_excerpts: List[str],
) -> str:
    meta_s = json.dumps(meta, indent=2, default=str)[:8000]
    ctx = "\n\n---\n\n".join(context_excerpts)[:12000]
    rubric = ", ".join(expected_entities) if expected_entities else "(none)"
    return f"""You are an expert evaluator for Graph-RAG **retrieval** (not chat style).
Case id: {case_id} (level {level}).

USER QUERY:
{query}

Optional rubric themes (soft hints for sufficiency, not a checklist): {rubric}

RETRIEVAL_METADATA (JSON excerpt from /v1/query):
{meta_s}

CONTEXT_EXCERPTS (from /v1/chunks, truncated):
{ctx}

Task: Score how useful this retrieval bundle is for producing a **grounded** answer to the USER QUERY.

Return ONLY one JSON object (no markdown fences) with these keys, each a number from 0.0 to 1.0:
- relevance: retrieved material relates to the query.
- sufficiency: enough substance to answer without inventing facts.
- grounding: excerpts look like real retrieved text, not empty noise.
- coherence: metadata (sub_questions, agree verdict, pipeline_log steps) is plausible given the excerpts.

Also include:
- overall: your weighted mean of the four scores (or explicit mean).
- notes: one short English sentence (string).

Example: {{"relevance":0.8,"sufficiency":0.7,"grounding":0.9,"coherence":0.75,"overall":0.79,"notes":"..."}}
"""


@dataclass
class RunRow:
    case_id: str
    level: str
    query: str
    ingestion_ms: float
    ingestion_http_ok: bool
    ingestion_error: str
    passage_count: int
    chunk_count: int
    agree_verdict: str
    judge_ms: float
    judge_scores: Optional[Dict[str, Any]]
    judge_error: str


@dataclass
class _Pending:
    q: Dict[str, Any]
    ingestion_ms: float
    ok: bool
    err: str
    data: Dict[str, Any]
    excerpts: List[str]


async def _ingestion_round(
    client: httpx.AsyncClient, base: str, namespace: str, q: Dict[str, Any]
) -> Tuple[bool, str, Dict[str, Any], float]:
    t0 = time.monotonic()
    try:
        r = await client.post(
            f"{base}/v1/query",
            headers=ingestion_headers(),
            json={
                "query": q["query"],
                "namespace": namespace,
                "top_k": 10,
                "max_agree_iterations": 3,
                "include_analysis": True,
            },
            timeout=120.0,
        )
        ms = (time.monotonic() - t0) * 1000
        if r.status_code != 200:
            return False, f"HTTP {r.status_code}: {r.text[:500]}", {}, ms
        return True, "", r.json(), ms
    except Exception as e:
        ms = (time.monotonic() - t0) * 1000
        return False, str(e), {}, ms


async def _fetch_chunks(
    client: httpx.AsyncClient,
    base: str,
    namespace: str,
    chunk_ids: List[str],
) -> List[str]:
    if not chunk_ids:
        return []
    try:
        r = await client.post(
            f"{base}/v1/chunks",
            headers=ingestion_headers(),
            json={"chunk_ids": chunk_ids, "namespace": namespace},
            timeout=60.0,
        )
        if r.status_code != 200:
            return [f"[chunks HTTP {r.status_code}]"]
        excerpts: List[str] = []
        for c in r.json().get("chunks") or []:
            if not isinstance(c, dict):
                continue
            tid = c.get("chunk_id", "")
            text = (c.get("text") or "")[:2500]
            excerpts.append(f"[{tid}]\n{text}")
        return excerpts
    except Exception as e:
        return [f"[chunks error: {e}]"]


async def _call_judge(prompt: str) -> Tuple[Optional[Dict[str, Any]], str, float]:
    t0 = time.monotonic()
    url = f"{_gateway_base()}/webhook"
    try:
        async with httpx.AsyncClient(timeout=180.0) as client:
            r = await client.post(
                url,
                headers=_webhook_headers(),
                json={"message": prompt},
            )
        ms = (time.monotonic() - t0) * 1000
        if r.status_code != 200:
            return None, f"webhook HTTP {r.status_code}: {r.text[:400]}", ms
        body = r.json()
        raw = str(body.get("response") or body.get("message") or "")
        parsed = _parse_judge_json(raw)
        if parsed is None:
            return None, "could not parse JSON scores from gateway response", ms
        return parsed, "", ms
    except Exception as e:
        ms = (time.monotonic() - t0) * 1000
        return None, str(e), ms


async def run_all(
    *,
    namespace: str,
    max_queries: Optional[int],
    do_judge: bool,
    judge_concurrency: int,
) -> List[RunRow]:
    if not os.environ.get("INGEST_API_KEY", "").strip():
        raise SystemExit("Set INGEST_API_KEY for live Ingestion calls.")

    cases = list(D6_E2E_QUERY_CASES)
    if max_queries is not None and max_queries > 0:
        cases = cases[:max_queries]

    base = ingestion_base_url()
    pending: List[_Pending] = []

    async with httpx.AsyncClient() as hclient:
        for q in cases:
            ok, err, data, in_ms = await _ingestion_round(hclient, base, namespace, q)
            cids = _chunk_ids_from_response(data) if ok else []
            excerpts = await _fetch_chunks(hclient, base, namespace, cids) if ok else []
            pending.append(
                _Pending(
                    q=q,
                    ingestion_ms=in_ms,
                    ok=ok,
                    err=err,
                    data=data,
                    excerpts=excerpts,
                )
            )

    sem = asyncio.Semaphore(max(1, judge_concurrency))

    async def _judge_pending(p: _Pending) -> Tuple[Optional[Dict[str, Any]], str, float]:
        if not do_judge:
            return None, "skipped (--no-judge)", 0.0
        if not p.ok:
            return None, "skipped (ingestion failed)", 0.0
        meta = {
            "sub_questions": p.data.get("sub_questions"),
            "keywords": p.data.get("keywords"),
            "agree": p.data.get("agree"),
            "pipeline_log": p.data.get("pipeline_log"),
            "total_ms": p.data.get("total_ms"),
            "graph_seeds_count": len(p.data.get("graph_seeds") or []),
        }
        prompt = _build_judge_prompt(
            query=p.q["query"],
            case_id=p.q["id"],
            level=p.q["level"],
            expected_entities=list(p.q.get("expected_entities") or []),
            meta=meta,
            context_excerpts=p.excerpts,
        )
        async with sem:
            return await _call_judge(prompt)

    judge_results = await asyncio.gather(*[_judge_pending(p) for p in pending])

    rows: List[RunRow] = []
    for p, (j_scores, j_err, j_ms) in zip(pending, judge_results):
        agree = (p.data.get("agree") or {}) if p.ok else {}
        verdict = str(agree.get("verdict", ""))
        rows.append(
            RunRow(
                case_id=p.q["id"],
                level=p.q["level"],
                query=p.q["query"],
                ingestion_ms=p.ingestion_ms,
                ingestion_http_ok=p.ok,
                ingestion_error=p.err,
                passage_count=len(p.data.get("passages") or []) if p.ok else 0,
                chunk_count=len(p.excerpts),
                agree_verdict=verdict,
                judge_ms=j_ms,
                judge_scores=j_scores,
                judge_error=j_err,
            )
        )

    return rows


def _row_to_dict(r: RunRow) -> Dict[str, Any]:
    d = {
        "case_id": r.case_id,
        "level": r.level,
        "query": r.query,
        "ingestion_ms": round(r.ingestion_ms, 1),
        "ingestion_http_ok": r.ingestion_http_ok,
        "ingestion_error": r.ingestion_error,
        "passage_count": r.passage_count,
        "chunk_excerpt_count": r.chunk_count,
        "agree_verdict": r.agree_verdict,
        "judge_ms": round(r.judge_ms, 1),
        "judge_scores": r.judge_scores,
        "judge_error": r.judge_error,
    }
    if r.judge_scores:
        d["judge_overall"] = _overall_from_scores(r.judge_scores)
    return d


def main() -> int:
    p = argparse.ArgumentParser(description="D6 full matrix + LLM-as-judge over Ingestion (no hard asserts).")
    p.add_argument("--namespace", default=os.environ.get("REAL_API_NAMESPACE", NAMESPACE))
    p.add_argument("--max-queries", type=int, default=0, help="0 = all D6 cases")
    p.add_argument("--no-judge", action="store_true", help="only run Ingestion + chunks, skip webhook")
    p.add_argument("--judge-concurrency", type=int, default=1, help="parallel webhook calls (default 1)")
    p.add_argument("--output", "-o", type=Path, default=None)
    args = p.parse_args()

    mq = args.max_queries if args.max_queries > 0 else None

    async def _run() -> Tuple[List[RunRow], Dict[str, Any]]:
        rows = await run_all(
            namespace=args.namespace,
            max_queries=mq,
            do_judge=not args.no_judge,
            judge_concurrency=args.judge_concurrency,
        )
        dict_rows = [_row_to_dict(r) for r in rows]
        over = [
            x["judge_overall"]
            for x in dict_rows
            if x.get("judge_overall") is not None
        ]
        summary = {
            "cases": len(rows),
            "ingestion_ok": sum(1 for r in rows if r.ingestion_http_ok),
            "judge_ok": sum(1 for r in rows if r.judge_scores),
            "mean_judge_overall": round(sum(over) / len(over), 4) if over else None,
        }
        report = {
            "timestamp": datetime.now(timezone.utc).isoformat(),
            "ingestion_base": ingestion_base_url(),
            "gateway_base": _gateway_base(),
            "namespace": args.namespace,
            "judge_enabled": not args.no_judge,
            "summary": summary,
            "runs": dict_rows,
        }
        return rows, report

    _, report = asyncio.run(_run())

    txt = json.dumps(report, indent=2, ensure_ascii=False)
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(txt, encoding="utf-8")
        print(f"Wrote {args.output}")
    else:
        print(txt)

    print(
        f"\nSummary: ingestion_ok={report['summary']['ingestion_ok']}/{report['summary']['cases']} "
        f"judge_ok={report['summary']['judge_ok']} "
        f"mean_judge_overall={report['summary']['mean_judge_overall']}"
    )
    return 0 if report["summary"]["ingestion_ok"] == report["summary"]["cases"] else 1


if __name__ == "__main__":
    sys.exit(main())
