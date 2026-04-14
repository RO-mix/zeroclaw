# -*- coding: utf-8 -*-
"""
Observability Watcher for SOTA Memory & RAG Engine.

Tails the agent logs (JSONL) and correlates them with API requests
to provide a deep technical summary of algorithmic behavior.
"""
import json
import os
import time
import asyncio
from typing import Dict, List, Any, Optional
from pathlib import Path

class ObservabilityWatcher:
    def __init__(self, trace_path: Path):
        self.trace_path = trace_path
        self._last_position = 0
        
    def reset(self):
        if self.trace_path.exists():
            self._last_position = self.trace_path.stat().st_size
        else:
            self._last_position = 0

    async def get_new_entries(self) -> List[Dict[str, Any]]:
        """Read new JSONL entries since last check."""
        if not self.trace_path.exists():
            return []
            
        entries = []
        with open(self.trace_path, "r", encoding="utf-8", errors="replace") as f:
            f.seek(self._last_position)
            for line in f:
                if not line.strip():
                    continue
                try:
                    entries.append(json.loads(line))
                except json.JSONDecodeError:
                    continue
            self._last_position = f.tell()
        return entries

    def analyze_behavior(self, entries: List[Dict[str, Any]]) -> Dict[str, Any]:
        """Synthesize algorithmic insights from raw logs."""
        stats = {
            "graph_algorithms": [],
            "agree_cycles": 0,
            "agree_gaps": [],
            "retrieval_fusion": [],
            "total_tokens_saved": 0,
            "errors": []
        }
        
        for entry in entries:
            msg = entry.get("message", "").lower()
            
            # Detect graph algorithms
            if "grafeo" in msg and "call" in msg:
                stats["graph_algorithms"].append(entry.get("message"))
                
            # Detect AgREE cycles
            if "agree" in msg and "verdict" in msg:
                stats["agree_cycles"] += 1
                if "gaps_found" in msg:
                    stats["agree_gaps"].append(entry.get("details", {}).get("gaps", []))
                    
            # Detect RRF/Fusion
            if "fusion" in msg or "rrf" in msg:
                stats["retrieval_fusion"].append(entry.get("message"))
                
            # Error tracking
            if entry.get("level") == "ERROR":
                stats["errors"].append(entry.get("message"))
                
        return stats

async def main():
    trace_file = Path(r"D:\prog\zeroclaw\state\runtime-trace.jsonl")
    watcher = ObservabilityWatcher(trace_file)
    watcher.reset()
    
    print(f"Watching {trace_file}...")
    try:
        while True:
            new_logs = await watcher.get_new_entries()
            if new_logs:
                summary = watcher.analyze_behavior(new_logs)
                if any(v for v in summary.values() if isinstance(v, list) or v > 0):
                    print(f"\n[{time.strftime('%H:%M:%S')}] Algorithmic Moves:")
                    print(json.dumps(summary, indent=2, ensure_ascii=False))
            await asyncio.sleep(1)
    except KeyboardInterrupt:
        print("Stopped watching.")

if __name__ == "__main__":
    asyncio.run(main())
