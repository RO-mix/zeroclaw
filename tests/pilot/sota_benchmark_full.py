#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
SOTA Benchmark Full Orchestrator (Thin Wrapper).
"""
import asyncio
import argparse
import sys
import os
import logging

# Add current directory and ingestion_service to path
sys.path.insert(0, os.path.dirname(__file__))
sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "..", "services", "ingestion_service"))

from orchestrator import BenchmarkOrchestrator

logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(message)s")

async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--phases", default=None, help="Comma-separated phases to run (e.g. 1,2,4)")
    parser.add_argument("--output", default="zeroclaw_data/benchmarks/sota_full_report.json", help="Report output path")
    parser.add_argument("--llm-judge", action="store_true", help="Enable LLM-as-a-Judge for multi-turn dialogues")
    parser.add_argument("--observability", action="store_true", help="Enable deep observability watcher")
    args = parser.parse_args()

    phases = [int(p.strip()) for p in args.phases.split(",")] if args.phases else None

    orchestrator = BenchmarkOrchestrator(
        use_llm_judge=args.llm_judge,
        observability=args.observability
    )
    
    await orchestrator.run_full_benchmark(phases=phases)
    orchestrator.save_report(args.output)

if __name__ == "__main__":
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        print("\nAborted by user.")
        sys.exit(1)
