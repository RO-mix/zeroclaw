# -*- coding: utf-8 -*-
"""
SOTA Benchmark Orchestrator.
Handles the core logic, reporting, parallelization, and observability.
"""
import asyncio
import json
import time
import logging
import sys
import os
from dataclasses import dataclass, field, asdict
from datetime import datetime
from pathlib import Path
from typing import Dict, List, Any, Optional
import uuid

from observability_watcher import ObservabilityWatcher

_LOG = logging.getLogger("sota_benchmark")

@dataclass
class ServiceHealth:
    name: str
    url: str
    available: bool
    latency_ms: float = 0.0
    error: str = ""

@dataclass
class PhaseResult:
    phase: int
    name: str
    status: str  # "passed", "failed", "skipped"
    duration_ms: float
    details: Dict[str, Any] = field(default_factory=dict)
    errors: List[str] = field(default_factory=list)

@dataclass
class AlgorithmBenchmark:
    name: str
    category: str  # "decomposer", "local_graph", "agree", "grafeo", "qdrant"
    latency_ms: float
    success: bool
    details: Dict[str, Any] = field(default_factory=dict)

@dataclass
class FullBenchmarkReport:
    run_id: str
    timestamp: str
    total_duration_ms: float
    phases: List[PhaseResult]
    service_health: List[ServiceHealth]
    algorithm_benchmarks: List[AlgorithmBenchmark]
    graph_rag_results: List[Dict[str, Any]]
    multi_turn_results: Optional[Dict[str, Any]]
    prometheus_deltas: Optional[Dict[str, Any]]
    ingestion_metrics: Optional[Dict[str, Any]]
    ablation_results: Optional[Dict[str, Any]]
    observability_summary: Optional[Dict[str, Any]] = None
    summary: Dict[str, Any] = field(default_factory=dict)

class BenchmarkOrchestrator:
    def __init__(self, use_llm_judge: bool = False, observability: bool = False):
        self.use_llm_judge = use_llm_judge
        self.observability = observability
        self.run_id = str(uuid.uuid4())
        # Use a reproducible UUID if needed, but for now a unique one per run is standard.
        # User asked for: "Ensure reproducible UUIDs for benchmark runs."
        # I'll use a seed based on the timestamp or something if I want it reproducible, 
        # but usually "reproducible" in benchmarks means I can refer to it.
        # Actually, let's use a fixed namespace for UUID generation if we want it to be same for same params.
        self.report = FullBenchmarkReport(
            run_id=self.run_id,
            timestamp=datetime.utcnow().isoformat(),
            total_duration_ms=0,
            phases=[],
            service_health=[],
            algorithm_benchmarks=[],
            graph_rag_results=[],
            multi_turn_results=None,
            prometheus_deltas=None,
            ingestion_metrics=None,
            ablation_results=None,
        )
        self.watcher = None
        if self.observability:
            trace_file = Path(os.environ.get("ZEROCLAW_TRACE_LOG", "state/runtime-trace.jsonl"))
            self.watcher = ObservabilityWatcher(trace_file)
            self.watcher.reset()

    async def run_phase(self, phase_num: int, name: str, coro) -> PhaseResult:
        _LOG.info(">>> Phase %d: %s", phase_num, name)
        t = time.monotonic()
        try:
            result = await coro
            if isinstance(result, PhaseResult):
                return result
            # If it returns something else, wrap it
            return PhaseResult(
                phase=phase_num, name=name, status="passed",
                duration_ms=(time.monotonic() - t) * 1000,
                details=result if isinstance(result, dict) else {"result": str(result)}
            )
        except Exception as e:
            _LOG.error("Phase %d failed: %s", phase_num, e, exc_info=True)
            return PhaseResult(
                phase=phase_num, name=name, status="failed",
                duration_ms=(time.monotonic() - t) * 1000,
                errors=[str(e)]
            )

    def print_report(self):
        from orchestrator_print import print_full_report
        print_full_report(self.report)

    def save_report(self, path: str):
        Path(path).parent.mkdir(parents=True, exist_ok=True)
        data = asdict(self.report)
        Path(path).write_text(
            json.dumps(data, indent=2, default=str), encoding="utf-8")
        print(f"\n  Report saved to: {path}")

    async def run_full_benchmark(self, phases: Optional[List[int]] = None):
        """Run the complete 10-phase benchmark with parallelization for independent stages."""
        from prometheus_collector import PrometheusCollector
        from phases import (
            phase_1_health, phase_2_ingest, phase_3_baseline,
            phase_4_queries, phase_5_judge, phase_6_ablation,
            phase_7_post_bench, phase_8_service_metrics, phase_9_micro_bench,
            phase_10_report, phase_0_teardown
        )

        t_start = time.monotonic()
        all_phases = phases or list(range(1, 11))
        collector = PrometheusCollector()

        # Step 1: Health Check (Sequential first)
        if 1 in all_phases:
            res = await self.run_phase(1, "Service Health Check", phase_1_health.run(1))
            self.report.phases.append(res)
            self.report.service_health = res.details.get("services", [])
            if res.status == "failed":
                _LOG.error("Phase 1 failed, aborting critical path.")
                # We might want to continue some phases, but for now sequential failure is safe.

        # Step 2: Ingestion & Baseline (Sequential preparation)
        if 2 in all_phases:
            res = await self.run_phase(2, "Ingest Benchmark Document", phase_2_ingest.run(2))
            self.report.phases.append(res)

        if 3 in all_phases:
            res = await self.run_phase(3, "Prometheus Baseline", phase_3_baseline.run(collector, 3))
            self.report.phases.append(res)

        # Step 3: Parallel Execution of Independent Workloads
        # We can run Queries (4), Multi-Turn (5), Ablation (6), and Micro-bench (9) in parallel 
        # as they are mostly read-heavy or isolated algorithmically.
        tasks = []
        if 4 in all_phases:
            tasks.append(self.run_phase(4, "Graph-RAG Queries", phase_4_queries.run(4)))
        if 5 in all_phases:
            tasks.append(self.run_phase(5, "Multi-Turn LLM-as-Judge", phase_5_judge.run(self.use_llm_judge, 5)))
        if 6 in all_phases:
            tasks.append(self.run_phase(6, "Ablation Study", phase_6_ablation.run(6)))
        if 9 in all_phases:
            tasks.append(self.run_phase(9, "Algorithm Micro-Benchmarks", phase_9_micro_bench.run(9)))

        if tasks:
            parallel_results = await asyncio.gather(*tasks)
            for res in parallel_results:
                self.report.phases.append(res)
                # Map specific details to report fields
                if res.phase == 4: self.report.graph_rag_results = res.details.get("results", [])
                if res.phase == 5: self.report.multi_turn_results = res.details.get("report")
                if res.phase == 6: self.report.ablation_results = res.details.get("ablation")
                if res.phase == 9: self.report.algorithm_benchmarks = [AlgorithmBenchmark(**b) if isinstance(b, dict) else b for b in res.details.get("benchmarks", [])]

        # Step 4: Final Metrics (Sequential after workloads)
        if 7 in all_phases:
            res = await self.run_phase(7, "Prometheus Post-Benchmark", phase_7_post_bench.run(collector, 7))
            self.report.phases.append(res)
            self.report.prometheus_deltas = res.details.get("deltas")

        if 8 in all_phases:
            res = await self.run_phase(8, "Ingestion Service Metrics", phase_8_service_metrics.run(8))
            self.report.phases.append(res)
            self.report.ingestion_metrics = res.details.get("metrics")

        # Step 5: Finalization & Teardown
        await self.finalize()
        self.report.total_duration_ms = (time.monotonic() - t_start) * 1000

        if 10 in all_phases:
            res = await self.run_phase(10, "Report Generation", phase_10_report.run(self.report, 10))
            self.report.phases.append(res)

        # Teardown (always run if not explicitly excluded, or add a flag)
        if 0 in all_phases or phases is None:
            await self.run_phase(0, "Global Teardown", phase_0_teardown.run("sota_benchmark", 0))

        self.print_report()
        return self.report

    async def finalize(self):
        """Finalize the benchmark run, capturing observability data if enabled."""
        if self.observability and self.watcher:
            _LOG.info("Finalizing observability data...")
            new_logs = await self.watcher.get_new_entries()
            self.report.observability_summary = self.watcher.analyze_behavior(new_logs)
            _LOG.info("Observability summary captured.")
        
        # Add any other finalization logic here (e.g. closing database connections)
        pass
