#!/usr/bin/env python3
"""Test that hybrid memory initializes Qdrant collection."""
import subprocess
import json
import time
import os

def check_qdrant_collections():
    """Check Qdrant collections via REST API."""
    try:
        import urllib.request
        with urllib.request.urlopen("http://localhost:6444/collections", timeout=5) as resp:
            data = json.loads(resp.read().decode())
            return [c["name"] for c in data.get("result", {}).get("collections", [])]
    except Exception as e:
        print(f"Error checking Qdrant: {e}")
        return []

def main():
    print("=" * 60)
    print("Testing Hybrid Memory Qdrant Initialization")
    print("=" * 60)
    
    # Check initial state
    print("\n1. Initial Qdrant collections:")
    initial = check_qdrant_collections()
    print(f"   {initial}")
    
    # Set workspace
    env = os.environ.copy()
    env["ZEROCLAW_WORKSPACE"] = r"D:\prog\zeroclaw\.zeroclaw"
    env["RUST_LOG"] = "zeroclaw::memory=info"
    
    # Run a simple agent command that should trigger memory init
    print("\n2. Running zeroclaw agent to trigger memory initialization...")
    
    cmd = [
        r"D:\prog\zeroclaw\target\release\zeroclaw.exe",
        "agent", "-m",
        "Hello, please remember that I am testing Qdrant initialization.",
        "--model", "deepseek/deepseek-v3.2",
    ]
    
    try:
        result = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            encoding='utf-8',
            errors='replace',
            timeout=90,
            env=env
        )
        print(f"   Exit code: {result.returncode}")
        if result.stderr:
            # Look for memory-related logs
            for line in result.stderr.split('\n'):
                if 'memory' in line.lower() or 'qdrant' in line.lower() or 'sota' in line.lower():
                    print(f"   LOG: {line}")
        if result.stdout:
            print(f"   Response preview: {result.stdout[:200]}...")
    except subprocess.TimeoutExpired:
        print("   TIMEOUT - agent took too long")
    except Exception as e:
        print(f"   Error: {e}")
    
    # Check final state
    print("\n3. Final Qdrant collections:")
    final = check_qdrant_collections()
    print(f"   {final}")
    
    # Check if zeroclaw_memories was created
    new_collections = set(final) - set(initial)
    if "zeroclaw_memories" in final:
        print("\n[OK] SUCCESS: zeroclaw_memories collection exists!")
    elif new_collections:
        print(f"\n? New collections created: {new_collections}")
    else:
        print("\n[FAIL] zeroclaw_memories collection was NOT created")
        print("   This indicates hybrid memory is not initializing Qdrant properly")
    
    print("\n" + "=" * 60)

if __name__ == "__main__":
    main()
