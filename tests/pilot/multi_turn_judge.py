#!/usr/bin/env python3
"""
Multi-Turn LLM-as-a-Judge Benchmark for SOTA Hybrid Memory.

5 dialogue scenarios testing knowledge accumulation, Graph-RAG activation,
context window evolution, contradiction handling, and degradation awareness.

Each turn is scored for: relevance, completeness, precision, hallucination_free,
evidence_grounded, context_used.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import re
import sys
import time
from dataclasses import asdict, dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional

# Ensure sibling `pilot_runner` resolves when launched from repo root or elsewhere.
_PILOT_DIR = Path(__file__).resolve().parent
if str(_PILOT_DIR) not in sys.path:
    sys.path.insert(0, str(_PILOT_DIR))

from pilot_runner import (  # noqa: E402
    ZEROCLAW_DIR,
    run_zeroclaw_chat,
    run_zeroclaw_memory_store,
)

DEFAULT_TRACE_PATH = Path(r"D:\prog\zeroclaw\state\runtime-trace.jsonl")
DEFAULT_GATEWAY_BASE = "http://localhost:3000"
_TRACE_PATH_RESOLVED: Optional[Path] = None


def _trace_path() -> Path:
    global _TRACE_PATH_RESOLVED
    if _TRACE_PATH_RESOLVED is None:
        p = Path(ZEROCLAW_DIR) / "state" / "runtime-trace.jsonl"
        _TRACE_PATH_RESOLVED = p if p.exists() else DEFAULT_TRACE_PATH
    return _TRACE_PATH_RESOLVED


def _count_trace_lines(trace_path: Optional[Path] = None) -> int:
    path = trace_path or _trace_path()
    if not path.exists():
        return 0
    with path.open("r", encoding="utf-8", errors="replace") as f:
        return sum(1 for line in f if line.strip())


@dataclass
class TurnScore:
    relevance: float = 0.0  # 0-1
    completeness: float = 0.0  # 0-1
    precision: float = 0.0  # 0-1
    hallucination_free: float = 1.0  # 0-1
    evidence_grounded: float = 0.0  # Graph-RAG: cites sources
    context_used: float = 0.0  # Memory used vs parametric knowledge

    @property
    def overall(self) -> float:
        return (
            self.relevance * 0.25
            + self.completeness * 0.2
            + self.precision * 0.15
            + self.hallucination_free * 0.15
            + self.evidence_grounded * 0.15
            + self.context_used * 0.1
        )


@dataclass
class TurnResult:
    turn_number: int
    message: str
    response: str
    latency_ms: float
    score: TurnScore
    expected_keywords: List[str]
    matched_keywords: List[str]
    trace_entries: List[dict]  # from runtime-trace


@dataclass
class ScenarioResult:
    scenario_id: str
    scenario_name: str
    turns: List[TurnResult]
    aggregate_score: float
    total_latency_ms: float
    graph_rag_activations: int
    memory_recalls: int


@dataclass
class BenchmarkReport:
    timestamp: str
    scenarios: List[ScenarioResult]
    overall_score: float
    total_duration_ms: float


def score_by_keywords(
    response: str,
    expected_keywords: List[str],
    check_evidence: bool = False,
) -> TurnScore:
    """Fast heuristic scoring without LLM."""
    rlow = response.lower()
    n = len(expected_keywords)
    matched = [kw for kw in expected_keywords if kw.lower() in rlow]
    ratio = (len(matched) / n) if n else 1.0

    relevance = ratio
    completeness = ratio

    match_chars = sum(len(kw) for kw in matched)
    resp_len = max(len(response.strip()), 1)
    precision = min(1.0, match_chars / resp_len)

    hallucination_free = 1.0
    if response.strip().upper().startswith("ERROR"):
        hallucination_free = 0.0
    elif ratio < 0.34:
        hallucination_free = 0.75

    evidence_grounded = 0.0
    if check_evidence:
        markers = ("chunks:", "[", "source", "citation", "document", "snippet")
        if any(m in rlow for m in markers):
            evidence_grounded = 1.0
        elif ratio >= 0.5:
            evidence_grounded = 0.35

    context_markers = (
        "memory",
        "recall",
        "retrieved",
        "knowledge base",
        "context",
        "stored",
        "according to",
    )
    context_used = 1.0 if any(m in rlow for m in context_markers) else min(1.0, ratio + 0.2)

    return TurnScore(
        relevance=relevance,
        completeness=completeness,
        precision=precision,
        hallucination_free=hallucination_free,
        evidence_grounded=evidence_grounded,
        context_used=context_used,
    )


_JUDGE_JSON_RE = re.compile(r"\{[^{}]*(?:\{[^{}]*\}[^{}]*)*\}", re.DOTALL)


def _parse_judge_scores(text: str) -> Optional[TurnScore]:
    """Extract TurnScore fields from model output (JSON object)."""
    for m in _JUDGE_JSON_RE.finditer(text):
        blob = m.group(0)
        try:
            data = json.loads(blob)
        except json.JSONDecodeError:
            continue
        try:
            return TurnScore(
                relevance=float(data.get("relevance", 0)),
                completeness=float(data.get("completeness", 0)),
                precision=float(data.get("precision", 0)),
                hallucination_free=float(data.get("hallucination_free", 1)),
                evidence_grounded=float(data.get("evidence_grounded", 0)),
                context_used=float(data.get("context_used", 0)),
            )
        except (TypeError, ValueError):
            continue
    return None


async def score_by_llm(
    response: str,
    query: str,
    expected_keywords: List[str],
    scenario_context: str = "",
    gateway_base: Optional[str] = None,
) -> TurnScore:
    """LLM-based scoring using the Gateway webhook; fallback to keyword scoring."""
    try:
        import httpx
    except ImportError:
        return score_by_keywords(response, expected_keywords, check_evidence=False)

    judge_prompt = f"""You are an evaluation judge. Score the assistant reply to the user query.
Return ONLY a single JSON object with these keys, each a float from 0.0 to 1.0:
relevance, completeness, precision, hallucination_free, evidence_grounded, context_used.

Definitions:
- relevance: answer addresses the query.
- completeness: covers expected concepts: {expected_keywords!r}
- precision: focused, not rambling vs query.
- hallucination_free: 1.0 if no false claims vs the expected concepts; lower if contradictions.
- evidence_grounded: 1.0 if the reply cites sources/chunks/documents; 0 if purely generic.
- context_used: 1.0 if the reply clearly uses retrieved/stored memory; 0 if only parametric.

Scenario context: {scenario_context or "(none)"}

User query:
{query}

Assistant reply:
{response}
"""
    url = f"{base}/webhook"
    headers: Dict[str, str] = {"Content-Type": "application/json"}
    base = (gateway_base or os.environ.get("GATEWAY_URL") or DEFAULT_GATEWAY_BASE).rstrip(
        "/"
    )
    token = os.environ.get("GATEWAY_BEARER_TOKEN", "").strip()
    if token:
        headers["Authorization"] = f"Bearer {token}"

    try:
        async with httpx.AsyncClient(timeout=120.0) as client:
            r = await client.post(url, json={"message": judge_prompt}, headers=headers)
            if r.status_code != 200:
                return score_by_keywords(response, expected_keywords, check_evidence=False)
            body = r.json()
            raw = body.get("response") or body.get("message") or ""
            parsed = _parse_judge_scores(str(raw))
            if parsed is not None:
                return parsed
    except Exception:
        pass

    return score_by_keywords(response, expected_keywords, check_evidence=False)


def parse_runtime_trace(
    trace_path: Optional[str] = None,
    max_lines: Optional[int] = None,
) -> List[dict]:
    """Parse state/runtime-trace.jsonl and return all parsed entries (one dict per line)."""
    path = Path(trace_path) if trace_path else _trace_path()
    if not path.exists():
        return []

    lines: List[str] = []
    with path.open("r", encoding="utf-8", errors="replace") as f:
        lines = [ln.strip() for ln in f if ln.strip()]

    if max_lines is not None and max_lines > 0 and len(lines) > max_lines:
        lines = lines[-max_lines:]

    out: List[dict] = []
    for ln in lines:
        try:
            out.append(json.loads(ln))
        except json.JSONDecodeError:
            continue
    return out


def analyze_trace_for_turn(
    trace_before: int,
    trace_after: int,
    trace_entries: List[dict],
) -> dict:
    """Analyze trace entries between before/after line counts (0-based slice)."""
    start = max(0, min(trace_before, len(trace_entries)))
    end = max(start, min(trace_after, len(trace_entries)))
    slice_entries = trace_entries[start:end]

    memory_stages_fired: List[str] = []
    tools_called: List[str] = []
    token_count = 0
    graph_rag_invoked = False
    cache_hits = 0

    memory_markers = (
        "memory",
        "recall",
        "retrieval",
        "vector",
        "fts",
        "graph_rag",
        "cognitive",
        "multiplex",
        "sqlite",
        "qdrant",
        "grafeo",
        "honcho",
    )

    seen_mem: set = set()
    seen_tools: set = set()

    for ev in slice_entries:
        et = str(ev.get("event_type", "")).lower()
        msg = str(ev.get("message", "")).lower()
        payload = ev.get("payload", {})
        if isinstance(payload, dict):
            payload_s = json.dumps(payload).lower()
            for key in ("input_tokens", "output_tokens", "tokens_used", "tokens"):
                v = payload.get(key)
                if isinstance(v, int):
                    token_count += v
                elif isinstance(v, dict):
                    for subv in v.values():
                        if isinstance(subv, int):
                            token_count += subv
        else:
            payload_s = str(payload).lower()

        combined = f"{et} {msg} {payload_s}"

        if "tool" in et or "tool_call" in et:
            name = str(ev.get("event_type", "tool"))
            if name not in seen_tools:
                seen_tools.add(name)
                tools_called.append(name)

        if any(m in combined for m in memory_markers):
            tag = et or "memory_signal"
            if tag not in seen_mem:
                seen_mem.add(tag)
                memory_stages_fired.append(tag)

        if any(
            x in combined
            for x in (
                "graph_rag",
                "graph rag",
                "grafeo",
                "knowledge_graph",
                "knowledge graph",
            )
        ):
            graph_rag_invoked = True

        if "cache_hit" in combined or ("cache" in combined and "hit" in combined):
            cache_hits += 1

    return {
        "memory_stages_fired": memory_stages_fired,
        "tools_called": tools_called,
        "token_count": token_count,
        "graph_rag_invoked": graph_rag_invoked,
        "cache_hits": cache_hits,
    }


def _uses_memory_store(action: str) -> bool:
    return action == "store" or action.startswith("store_")


SCENARIOS: List[dict] = [
    {
        "id": "knowledge_accumulation",
        "name": "Knowledge Accumulation",
        "turns": [
            {
                "message": "Remember this: ZeroClaw uses 5 memory layers - SQLite, Qdrant, Grafeo, Honcho, and KnowledgeGraph",
                "expected_keywords": ["ok", "stored", "remember", "noted"],
                "action": "store",
            },
            {
                "message": "What memory layers does ZeroClaw use?",
                "expected_keywords": [
                    "SQLite",
                    "Qdrant",
                    "Grafeo",
                    "Honcho",
                    "KnowledgeGraph",
                ],
                "action": "recall",
            },
            {
                "message": "Which of those layers handles vector search?",
                "expected_keywords": ["Qdrant", "vector"],
                "action": "cross_reference",
            },
        ],
    },
    {
        "id": "graph_rag_activation",
        "name": "Graph-RAG Activation",
        "turns": [
            {
                "message": "I uploaded sota-hybrid-memory.md to the project knowledge base",
                "expected_keywords": ["uploaded", "knowledge", "noted"],
                "action": "setup",
            },
            {
                "message": "hint: rag -- What memory layers does ZeroClaw support?",
                "expected_keywords": [
                    "MultiplexMemory",
                    "Qdrant",
                    "Grafeo",
                    "SQLite",
                ],
                "action": "rag_query",
            },
            {
                "message": "How does the AgREE loop detect context gaps?",
                "expected_keywords": [
                    "connected",
                    "component",
                    "coverage",
                    "bridge",
                    "keyword",
                ],
                "action": "rag_deep",
            },
            {
                "message": "Compare the Static Schema Graph and Dynamic Local Graph",
                "expected_keywords": [
                    "static",
                    "dynamic",
                    "persistent",
                    "ephemeral",
                    "schema",
                    "local",
                ],
                "action": "rag_comparison",
            },
        ],
    },
    {
        "id": "context_evolution",
        "name": "Context Window Evolution",
        "turns": [
            {
                "message": "Let's discuss ZeroClaw's retrieval pipeline. What stages does it have?",
                "expected_keywords": [
                    "cache",
                    "fts",
                    "vector",
                    "cognitive",
                    "graph",
                ],
                "action": "init",
            },
            {
                "message": "You mentioned vector stage. How does RRF fusion combine results from multiple stages?",
                "expected_keywords": [
                    "reciprocal",
                    "rank",
                    "fusion",
                    "k",
                ],
                "action": "follow_up",
            },
            {
                "message": "And how does the graph_rag stage specifically work?",
                "expected_keywords": [
                    "Grafeo",
                    "seed",
                    "BFS",
                    "entity",
                    "keyword",
                ],
                "action": "deep_dive",
            },
            {
                "message": "Given what we discussed about RRF and graph_rag, what happens when Grafeo is unavailable?",
                "expected_keywords": [
                    "fallback",
                    "graceful",
                    "vector",
                    "FTS",
                    "timeout",
                ],
                "action": "synthesis",
            },
            {
                "message": "Summarize what we've covered about the retrieval pipeline in this conversation",
                "expected_keywords": [
                    "stages",
                    "RRF",
                    "graph_rag",
                    "fallback",
                ],
                "action": "summary",
            },
        ],
    },
    {
        "id": "contradiction_handling",
        "name": "Contradiction Handling",
        "turns": [
            {
                "message": "Remember: ZeroClaw's default vector dimension is 768",
                "expected_keywords": ["stored", "noted", "768"],
                "action": "store_fact1",
            },
            {
                "message": "Actually, I need to correct that. ZeroClaw's default vector dimension is 1024",
                "expected_keywords": ["updated", "corrected", "1024"],
                "action": "store_fact2",
            },
            {
                "message": "What is ZeroClaw's default vector dimension?",
                "expected_keywords": ["1024"],
                "action": "recall_corrected",
            },
        ],
    },
    {
        "id": "degradation_awareness",
        "name": "Degradation Awareness",
        "turns": [
            {
                "message": "What is ZeroClaw?",
                "expected_keywords": ["agent", "runtime", "autonomous"],
                "action": "baseline",
            },
            {
                "message": "hint: rag -- What are the key extension points in ZeroClaw?",
                "expected_keywords": [
                    "trait",
                    "Provider",
                    "Channel",
                    "Tool",
                    "Memory",
                ],
                "action": "with_rag",
            },
            {
                "message": "If the graph database is down, how should retrieval handle it?",
                "expected_keywords": [
                    "fallback",
                    "graceful",
                    "vector",
                    "timeout",
                    "degrade",
                ],
                "action": "degradation",
            },
        ],
    },
]


def _scenario_result_to_dict(sr: ScenarioResult) -> dict:
    def turn_dict(t: TurnResult) -> dict:
        d = asdict(t)
        d["score"] = asdict(t.score)
        return d

    return {
        "scenario_id": sr.scenario_id,
        "scenario_name": sr.scenario_name,
        "aggregate_score": sr.aggregate_score,
        "total_latency_ms": sr.total_latency_ms,
        "graph_rag_activations": sr.graph_rag_activations,
        "memory_recalls": sr.memory_recalls,
        "turns": [turn_dict(t) for t in sr.turns],
    }


async def run_scenario(
    scenario: dict,
    use_llm_judge: bool = False,
    session_prefix: str = "judge",
    gateway_base: Optional[str] = None,
) -> ScenarioResult:
    """Run a single multi-turn scenario."""
    session_id = f"{session_prefix}_{scenario['id']}_{int(time.time())}"
    turns: List[TurnResult] = []
    graph_rag_count = 0
    memory_count = 0

    for i, turn in enumerate(scenario["turns"]):
        trace_before = _count_trace_lines()

        action = turn.get("action", "")
        if _uses_memory_store(action):
            ok = run_zeroclaw_memory_store(
                f"judge_{scenario['id']}_{i}",
                turn["message"],
                "fact",
            )
            response, latency = ("stored" if ok else "ERROR: memory store failed"), 0.0
        else:
            response, latency = run_zeroclaw_chat(turn["message"], session_id)

        trace_after = _count_trace_lines()
        trace_entries = parse_runtime_trace()
        trace_analysis = analyze_trace_for_turn(trace_before, trace_after, trace_entries)

        if trace_analysis.get("graph_rag_invoked"):
            graph_rag_count += 1
        memory_count += len(trace_analysis.get("memory_stages_fired", []))

        if use_llm_judge:
            score = await score_by_llm(
                response,
                turn["message"],
                turn["expected_keywords"],
                scenario_context=f"{scenario.get('name', '')} / {action}",
                gateway_base=gateway_base,
            )
        else:
            check_evidence = "rag" in action
            score = score_by_keywords(
                response,
                turn["expected_keywords"],
                check_evidence=check_evidence,
            )

        rlow = response.lower()
        matched = [kw for kw in turn["expected_keywords"] if kw.lower() in rlow]

        slice_entries: List[dict] = []
        if trace_entries:
            s = max(0, min(trace_before, len(trace_entries)))
            e = max(s, min(trace_after, len(trace_entries)))
            slice_entries = trace_entries[s:e]

        turns.append(
            TurnResult(
                turn_number=i + 1,
                message=turn["message"],
                response=response[:500],
                latency_ms=latency,
                score=score,
                expected_keywords=list(turn["expected_keywords"]),
                matched_keywords=matched,
                trace_entries=slice_entries,
            )
        )

    agg = sum(t.score.overall for t in turns) / len(turns) if turns else 0.0
    total_lat = sum(t.latency_ms for t in turns)

    return ScenarioResult(
        scenario_id=scenario["id"],
        scenario_name=scenario["name"],
        turns=turns,
        aggregate_score=agg,
        total_latency_ms=total_lat,
        graph_rag_activations=graph_rag_count,
        memory_recalls=memory_count,
    )


async def run_all_scenarios(
    use_llm_judge: bool = False,
    scenario_id: Optional[str] = None,
    gateway_base: Optional[str] = None,
) -> BenchmarkReport:
    """Run all (or one) scenarios and produce a report."""
    scenarios = list(SCENARIOS)
    if scenario_id:
        scenarios = [s for s in scenarios if s["id"] == scenario_id]
        if not scenarios:
            raise ValueError(f"Unknown scenario id: {scenario_id!r}")

    t0 = time.perf_counter()
    results: List[ScenarioResult] = []
    for sc in scenarios:
        results.append(
            await run_scenario(
                sc,
                use_llm_judge=use_llm_judge,
                gateway_base=gateway_base,
            )
        )
    total_ms = (time.perf_counter() - t0) * 1000
    overall = (
        sum(r.aggregate_score for r in results) / len(results) if results else 0.0
    )

    return BenchmarkReport(
        timestamp=datetime.now(timezone.utc).isoformat(),
        scenarios=results,
        overall_score=overall,
        total_duration_ms=total_ms,
    )


def print_report(report: BenchmarkReport) -> None:
    """Print formatted console report."""
    print()
    print("=" * 72)
    print("Multi-Turn LLM-as-a-Judge Benchmark (SOTA Hybrid Memory)")
    print(f"Timestamp (UTC): {report.timestamp}")
    print(f"Overall score:   {report.overall_score:.3f}")
    print(f"Wall duration:   {report.total_duration_ms:.0f} ms")
    print("=" * 72)

    for sc in report.scenarios:
        print()
        print(f"Scenario: {sc.scenario_name} ({sc.scenario_id})")
        print(
            f"  aggregate={sc.aggregate_score:.3f}  latency={sc.total_latency_ms:.0f}ms  "
            f"graph_rag_turns~={sc.graph_rag_activations}  memory_signals={sc.memory_recalls}"
        )
        print("-" * 72)
        print(f"{'#':>2} {'overall':>7} {'lat_ms':>8} {'matched_kw':<24} message (trunc)")
        for t in sc.turns:
            mk = ",".join(t.matched_keywords[:4])
            if len(t.matched_keywords) > 4:
                mk += "…"
            msg = t.message.replace("\n", " ")[:56]
            print(
                f"{t.turn_number:2d} {t.score.overall:7.3f} {t.latency_ms:8.0f} {mk:<24} {msg}"
            )
            print(f"     response: {t.response[:120].replace(chr(10), ' ')}…")

    print()
    print("=" * 72)


def save_report(report: BenchmarkReport, path: Optional[str] = None) -> Path:
    """Save report as JSON. Default: zeroclaw_data/pilot_results/multi_turn_judge_<ts>.json"""
    out_dir = Path(ZEROCLAW_DIR) / "zeroclaw_data" / "pilot_results"
    out_dir.mkdir(parents=True, exist_ok=True)
    ts = datetime.now(timezone.utc).strftime("%Y%m%d_%H%M%S")
    target = Path(path) if path else out_dir / f"multi_turn_judge_{ts}.json"

    payload: Dict[str, Any] = {
        "timestamp": report.timestamp,
        "overall_score": report.overall_score,
        "total_duration_ms": report.total_duration_ms,
        "scenarios": [_scenario_result_to_dict(s) for s in report.scenarios],
    }
    with target.open("w", encoding="utf-8") as f:
        json.dump(payload, f, indent=2, ensure_ascii=False)
    return target


def main() -> int:
    """Entry point."""
    parser = argparse.ArgumentParser(
        description="Multi-Turn LLM-as-a-Judge Benchmark for Graph-RAG memory",
    )
    parser.add_argument(
        "--llm-judge",
        action="store_true",
        help="Use Gateway LLM for scoring (requires httpx; falls back on errors)",
    )
    parser.add_argument(
        "--scenario",
        type=str,
        metavar="ID",
        help="Run a single scenario by id (e.g. knowledge_accumulation)",
    )
    parser.add_argument(
        "--output",
        type=str,
        metavar="PATH",
        help="Write JSON report to PATH",
    )
    parser.add_argument(
        "--gateway-url",
        type=str,
        default=DEFAULT_GATEWAY_BASE,
        help=f"Gateway base URL for LLM judge (default: {DEFAULT_GATEWAY_BASE})",
    )
    args = parser.parse_args()

    async def _run() -> BenchmarkReport:
        return await run_all_scenarios(
            use_llm_judge=args.llm_judge,
            scenario_id=args.scenario,
            gateway_base=args.gateway_url,
        )

    try:
        report = asyncio.run(_run())
    except ValueError as e:
        print(f"Error: {e}", file=sys.stderr)
        return 2

    print_report(report)
    if args.output:
        p = save_report(report, args.output)
        print(f"Report saved to: {p}")
    return 0


__all__ = [
    "BenchmarkReport",
    "SCENARIOS",
    "ScenarioResult",
    "TurnResult",
    "TurnScore",
    "analyze_trace_for_turn",
    "main",
    "parse_runtime_trace",
    "print_report",
    "run_all_scenarios",
    "run_scenario",
    "save_report",
    "score_by_keywords",
    "score_by_llm",
]


if __name__ == "__main__":
    raise SystemExit(main())
