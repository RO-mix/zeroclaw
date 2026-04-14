# -*- coding: utf-8 -*-
"""
Dual-Agent Runner: Orchestrates the UX Actor and the Observability Watcher.
"""
import asyncio
import subprocess
import sys
import os
import json
from pathlib import Path

async def run_dual_agent_scenario(scenario_id: str):
    print(f"--- Starting Dual-Agent Session for Scenario: {scenario_id} ---")
    
    trace_file = Path(r"D:\prog\zeroclaw\state\runtime-trace.jsonl")
    
    # 1. Start Watcher
    watcher_cmd = [sys.executable, "observability_watcher.py"]
    watcher_proc = subprocess.Popen(
        watcher_cmd, 
        stdout=subprocess.PIPE, 
        stderr=subprocess.PIPE,
        cwd=os.path.dirname(__file__),
        text=True,
        encoding="utf-8"
    )
    
    print("Watcher started. Launching UX Actor...")
    
    # 2. Run UX Actor (Scenario)
    actor_cmd = [sys.executable, "multi_turn_judge.py", "--scenario", scenario_id]
    actor_proc = await asyncio.create_subprocess_exec(
        *actor_cmd,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
        cwd=os.path.dirname(__file__)
    )
    
    stdout, stderr = await actor_proc.communicate()
    
    print("UX Actor finished. Stopping Watcher...")
    
    # 3. Stop Watcher and get its output
    watcher_proc.terminate()
    watcher_out, watcher_err = watcher_proc.communicate()
    
    print("\n--- UX Actor Results ---")
    if stdout: print(stdout.decode("utf-8", "replace"))
    if stderr: print(f"ERROR: {stderr.decode('utf-8', 'replace')}")
    
    print("\n--- Observability Watcher Analysis ---")
    if watcher_out: print(watcher_out)
    if watcher_err: print(f"WATCHER ERROR: {watcher_err}")
    
    print("--- Session Complete ---")

if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser()
    parser.add_argument("--scenario", default="S1", help="Scenario ID to run")
    args = parser.parse_args()
    
    asyncio.run(run_dual_agent_scenario(args.scenario))
