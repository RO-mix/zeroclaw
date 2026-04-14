# -*- coding: utf-8 -*-
import time
from orchestrator import PhaseResult

async def run(use_llm_judge: bool, phase_num: int = 5) -> PhaseResult:
    """Phase 5: Run multi-turn LLM-as-Judge dialogues."""
    t = time.monotonic()
    try:
        from multi_turn_judge import run_all_scenarios, BenchmarkReport

        report: BenchmarkReport = await run_all_scenarios(use_llm_judge=use_llm_judge)

        scenarios_data = []
        for sc in report.scenarios:
            scenarios_data.append({
                "scenario_id": sc.scenario_id,
                "scenario_name": sc.scenario_name,
                "aggregate_score": sc.aggregate_score,
                "total_latency_ms": sc.total_latency_ms,
                "graph_rag_activations": sc.graph_rag_activations,
                "memory_recalls": sc.memory_recalls,
                "turns": [
                    {
                        "turn": tr.turn_number,
                        "overall": round(tr.score.overall, 3),
                        "latency_ms": tr.latency_ms,
                        "matched": tr.matched_keywords,
                    }
                    for tr in sc.turns
                ],
            })

        duration = (time.monotonic() - t) * 1000
        return PhaseResult(
            phase=phase_num, name="Multi-Turn LLM-as-Judge",
            status="passed",
            duration_ms=duration,
            details={
                "report": {
                    "overall_score": report.overall_score,
                    "total_duration_ms": report.total_duration_ms,
                    "scenarios": scenarios_data,
                },
            },
        )
    except Exception as e:
        return PhaseResult(
            phase=phase_num, name="Multi-Turn LLM-as-Judge", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])
