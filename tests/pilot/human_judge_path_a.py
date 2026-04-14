# -*- coding: utf-8 -*-
"""Path A: Ingestion Graph-RAG (/v1/query) + optional context for manual LLM judging.

1. Calls POST {INGESTION_URL}/v1/query (same pipeline as benchmark Phase 4).
2. Fetches chunk text via POST /v1/chunks for scored passages.
3. Writes JSON artifact and prints a prompt block you can paste into
   `zeroclaw agent -m "..."` (or any LLM) for grounded answering.

Environment:
  INGEST_API_KEY   — required (matches ingestion service)
  INGESTION_URL    — default http://localhost:8888

Human evaluation (no automated LLM judge): check answers against
docs/architecture/sota-hybrid-memory.md for factual grounding.
"""
from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path
from typing import Any, Dict, List

try:
    import httpx
except ImportError:
    httpx = None  # type: ignore


DEFAULT_QUERIES = [
    "What backend types does MultiplexMemory support?",
    "What algorithms does Qdrant provide for hybrid search?",
    "How does the AgREE self-reflection loop detect context gaps?",
]


def main() -> int:
    if httpx is None:
        print("Install httpx: pip install httpx", file=sys.stderr)
        return 1

    if hasattr(sys.stdout, "reconfigure"):
        try:
            sys.stdout.reconfigure(encoding="utf-8")
            sys.stderr.reconfigure(encoding="utf-8")
        except Exception:
            pass

    parser = argparse.ArgumentParser(description="Path A human-judge retrieval bundle")
    parser.add_argument("--url", default=os.environ.get("INGESTION_URL", "http://localhost:8888"))
    parser.add_argument("--namespace", default="sota_benchmark")
    parser.add_argument(
        "--queries", nargs="*", default=None,
        help="Benchmark questions (default: built-in L1/L2/L3 samples)",
    )
    parser.add_argument(
        "--out", type=Path, default=Path("zeroclaw_data/benchmarks/human_judge_path_a.json"),
    )
    args = parser.parse_args()

    api_key = os.environ.get("INGEST_API_KEY", "").strip()
    if not api_key:
        print("Set INGEST_API_KEY", file=sys.stderr)
        return 1

    base = args.url.rstrip("/")
    queries = args.queries if args.queries else DEFAULT_QUERIES
    bundle: Dict[str, Any] = {"ingestion_url": base, "namespace": args.namespace, "runs": []}

    for q in queries:
        with httpx.Client(timeout=120.0) as client:
            r = client.post(
                f"{base}/v1/query",
                headers={"X-API-Key": api_key},
                json={
                    "query": q,
                    "namespace": args.namespace,
                    "top_k": 10,
                    "max_agree_iterations": 3,
                    "include_analysis": True,
                },
            )
            r.raise_for_status()
            data = r.json()

        chunk_ids: List[str] = []
        for p in data.get("passages", [])[:15]:
            cid = p.get("chunk_id")
            if cid:
                chunk_ids.append(cid)

        if not chunk_ids:
            seen_gs: set = set()
            for cid in data.get("graph_seeds", [])[:25]:
                if cid and cid not in seen_gs:
                    seen_gs.add(cid)
                    chunk_ids.append(cid)

        chunks_text: List[Dict[str, str]] = []
        if chunk_ids:
            with httpx.Client(timeout=60.0) as client:
                cr = client.post(
                    f"{base}/v1/chunks",
                    headers={"X-API-Key": api_key},
                    json={"chunk_ids": chunk_ids, "namespace": args.namespace},
                )
                if cr.status_code == 200:
                    for c in cr.json().get("chunks", []):
                        chunks_text.append({
                            "chunk_id": c.get("chunk_id", ""),
                            "section": c.get("section", ""),
                            "text": (c.get("text") or "")[:2000],
                        })

        bundle["runs"].append({
            "query": q,
            "query_response": data,
            "context_chunks": chunks_text,
        })

    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(bundle, indent=2, ensure_ascii=False), encoding="utf-8")
    print(f"Wrote {args.out}")

    # Prompt template for zeroclaw agent -m "..."
    print("\n--- Copy-paste block for grounded answer (human judges relevance) ---\n")
    for run in bundle["runs"]:
        q = run["query"]
        parts = [
            "Answer ONLY using the CONTEXT below. If missing, say you cannot infer.",
            f"QUESTION: {q}",
            "CONTEXT:",
        ]
        for c in run["context_chunks"]:
            parts.append(f"[{c['chunk_id']}] {c.get('section', '')}\n{c['text']}")
        parts.append("ANSWER:")
        prompt = "\n\n".join(parts)
        print(prompt[:12000])
        print("\n" + "-" * 60 + "\n")

    print(
        "Run locally: zeroclaw agent -m \"<paste shortened prompt>\"\n"
        "Or use ZEROCLAW_JUDGE_MODEL with tests/pilot/pilot_runner.py run_zeroclaw_chat."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
