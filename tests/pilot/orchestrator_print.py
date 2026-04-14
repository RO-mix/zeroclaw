# -*- coding: utf-8 -*-
import logging
from typing import Dict, List, Any
from dataclasses import asdict

_LOG = logging.getLogger("sota_benchmark")

def print_full_report(report) -> None:
    """Print comprehensive console report."""
    print("\n" + "=" * 70)
    print("  SOTA Integration Benchmark Report")
    print(f"  Run ID:    {report.run_id}")
    print(f"  Timestamp: {report.timestamp}")
    print(f"  Duration:  {report.total_duration_ms:.0f}ms")
    print("=" * 70)

    # Service health
    print("\n  Service Health:")
    for s in report.service_health:
        s_dict = asdict(s) if hasattr(s, "__dataclass_fields__") else s
        avail = s_dict.get("available", False)
        lat_val = s_dict.get("latency_ms", 0)
        sname = s_dict.get("name", "?")
        surl = s_dict.get("url", "?")
        icon = "[OK]" if avail else "[FAIL]"
        lat = f" ({lat_val:.0f}ms)" if avail and lat_val > 0 else ""
        print(f"    {icon} {sname}: {surl}{lat}")

    # Phase summary
    print("\n  Phase Summary:")
    for p in report.phases:
        icons = {"passed": "[OK]", "failed": "[FAIL]", "skipped": "[SKIP]"}
        icon = icons.get(p.status, "[ ? ]")
        print(f"    {icon} Phase {p.phase}: {p.name} ({p.duration_ms:.0f}ms)")
        for err in p.errors:
            print(f"          Error: {err}")

    # Algorithm benchmarks
    if report.algorithm_benchmarks:
        print("\n  Algorithm Micro-Benchmarks:")
        by_category: Dict[str, List[Any]] = {}
        for ab in report.algorithm_benchmarks:
            item = asdict(ab) if hasattr(ab, "__dataclass_fields__") else ab
            by_category.setdefault(item["category"], []).append(item)
        for cat, benchmarks in sorted(by_category.items()):
            lats = [b["latency_ms"] for b in benchmarks]
            ok = sum(1 for b in benchmarks if b["success"])
            avg_lat = sum(lats) / len(lats) if lats else 0
            print(f"    {cat}: {ok}/{len(benchmarks)} passed, avg={avg_lat:.1f}ms")

    # Observability
    if report.observability_summary:
        print("\n  Observability Insights:")
        obs = report.observability_summary
        print(f"    AgREE Cycles: {obs.get('agree_cycles', 0)}")
        if obs.get("agree_gaps"):
            print(f"    AgREE Gaps:   {len(obs['agree_gaps'])}")
        if obs.get("graph_algorithms"):
            print(f"    Graph Algos:  {len(obs['graph_algorithms'])} calls")

    # Summary
    print("\n  Overall Summary:")
    for k, v in report.summary.items():
        print(f"    {k}: {v}")

    print("\n" + "=" * 70)
