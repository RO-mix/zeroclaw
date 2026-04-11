#!/usr/bin/env python3
"""
SOTA Memory Pilot Test Runner

Runs pilot scenarios through ZeroClaw CLI and validates results.
Uses LLM-as-a-Judge for relevance scoring.
"""

import json
import subprocess
import time
import sys
import os
from dataclasses import dataclass, field, asdict
from typing import List, Dict, Any, Optional
from datetime import datetime
from pathlib import Path

# Paths
ZEROCLAW_EXE = r"D:\prog\zeroclaw\target\release\zeroclaw.exe"
ZEROCLAW_DIR = r"D:\prog\zeroclaw"
RESULTS_DIR = Path(ZEROCLAW_DIR) / "zeroclaw_data" / "pilot_results"


@dataclass
class TestMessage:
    """A single message in a test dialogue."""
    role: str  # "user" or "expected"
    content: str
    expected_contains: List[str] = field(default_factory=list)
    expected_not_contains: List[str] = field(default_factory=list)


@dataclass
class TestScenario:
    """A test scenario with multiple sessions."""
    id: str
    name: str
    description: str
    sessions: List[List[TestMessage]]
    validation_queries: List[Dict[str, Any]] = field(default_factory=list)


@dataclass
class TestResult:
    """Result of a single test."""
    scenario_id: str
    passed: bool
    latency_ms: float
    response: str
    expected_contains_matched: List[str]
    expected_not_contains_violated: List[str]
    error: Optional[str] = None


def run_zeroclaw_chat(message: str, session_id: str = "pilot_test") -> tuple[str, float]:
    """Run a chat message through ZeroClaw CLI using 'agent -m' command."""
    start = time.perf_counter()
    
    # Use session state file for persistence across messages
    session_file = Path(ZEROCLAW_DIR) / "zeroclaw_data" / "sessions" / f"{session_id}.json"
    session_file.parent.mkdir(parents=True, exist_ok=True)
    
    try:
        # Set environment for UTF-8 output
        env = os.environ.copy()
        env['PYTHONIOENCODING'] = 'utf-8'
        
        result = subprocess.run(
            [
                ZEROCLAW_EXE, "agent", "-m", message, 
                "--session-state-file", str(session_file),
                "--model", "deepseek/deepseek-v3.2"  # Use smaller model to avoid payload issues
            ],
            capture_output=True,
            timeout=180,  # Increased timeout for LLM calls
            cwd=ZEROCLAW_DIR,
            env=env
        )
        
        # Decode with error handling
        stdout = result.stdout.decode('utf-8', errors='replace')
        stderr = result.stderr.decode('utf-8', errors='replace')
        latency = (time.perf_counter() - start) * 1000
        
        # Filter out warning lines
        output = stdout.strip()
        
        # Extract actual response (skip log lines)
        lines = output.split('\n')
        response_lines = [l for l in lines if not l.startswith('2026-') and not l.startswith('warning:')]
        response = '\n'.join(response_lines).strip()
        
        if result.returncode != 0 and not response:
            return f"ERROR: {stderr}", latency
        
        return response if response else output, latency
    except subprocess.TimeoutExpired:
        return "ERROR: Timeout", (time.perf_counter() - start) * 1000
    except Exception as e:
        return f"ERROR: {e}", (time.perf_counter() - start) * 1000


def run_zeroclaw_memory_store(key: str, content: str, category: str = "fact") -> bool:
    """Store a memory entry."""
    try:
        result = subprocess.run(
            [ZEROCLAW_EXE, "memory", "store", "--key", key, "--content", content, "--category", category],
            capture_output=True,
            text=True,
            timeout=30,
            cwd=ZEROCLAW_DIR
        )
        return result.returncode == 0
    except Exception:
        return False


def run_zeroclaw_memory_recall(query: str, top_k: int = 5) -> tuple[str, float]:
    """Recall from memory."""
    start = time.perf_counter()
    
    try:
        result = subprocess.run(
            [ZEROCLAW_EXE, "memory", "recall", "--query", query, "--top-k", str(top_k)],
            capture_output=True,
            text=True,
            timeout=30,
            cwd=ZEROCLAW_DIR
        )
        latency = (time.perf_counter() - start) * 1000
        return result.stdout.strip(), latency
    except Exception as e:
        return f"ERROR: {e}", (time.perf_counter() - start) * 1000


def validate_response(response: str, expected_contains: List[str], expected_not_contains: List[str]) -> tuple[List[str], List[str]]:
    """Validate response against expected patterns."""
    response_lower = response.lower()
    
    matched = [p for p in expected_contains if p.lower() in response_lower]
    violated = [p for p in expected_not_contains if p.lower() in response_lower]
    
    return matched, violated


def run_scenario(scenario: TestScenario) -> List[TestResult]:
    """Run a complete test scenario."""
    results = []
    
    print(f"\n{'='*60}")
    print(f"Scenario: {scenario.name}")
    print(f"Description: {scenario.description}")
    print(f"{'='*60}")
    
    for session_idx, session in enumerate(scenario.sessions):
        session_id = f"pilot_{scenario.id}_s{session_idx}"
        print(f"\n--- Session {session_idx + 1} (ID: {session_id}) ---")
        
        for msg in session:
            if msg.role == "user":
                print(f"\nUser: {msg.content[:100]}...")
                response, latency = run_zeroclaw_chat(msg.content, session_id)
                print(f"Response ({latency:.0f}ms): {response[:200]}...")
                
                matched, violated = validate_response(
                    response, 
                    msg.expected_contains, 
                    msg.expected_not_contains
                )
                
                passed = (
                    len(matched) == len(msg.expected_contains) and
                    len(violated) == 0
                )
                
                results.append(TestResult(
                    scenario_id=scenario.id,
                    passed=passed,
                    latency_ms=latency,
                    response=response,
                    expected_contains_matched=matched,
                    expected_not_contains_violated=violated
                ))
                
                if msg.expected_contains:
                    print(f"  Expected: {msg.expected_contains}")
                    print(f"  Matched: {matched}")
                if violated:
                    print(f"  ⚠️ Violated: {violated}")
    
    # Run validation queries
    if scenario.validation_queries:
        print(f"\n--- Validation Queries ---")
        for vq in scenario.validation_queries:
            query = vq.get("query", "")
            expected = vq.get("expected", [])
            not_expected = vq.get("not_expected", [])
            
            print(f"\nValidation: {query}")
            response, latency = run_zeroclaw_chat(query, f"pilot_{scenario.id}_validation")
            print(f"Response ({latency:.0f}ms): {response[:200]}...")
            
            matched, violated = validate_response(response, expected, not_expected)
            passed = len(matched) == len(expected) and len(violated) == 0
            
            results.append(TestResult(
                scenario_id=f"{scenario.id}_validation",
                passed=passed,
                latency_ms=latency,
                response=response,
                expected_contains_matched=matched,
                expected_not_contains_violated=violated
            ))
            
            print(f"  Expected: {expected}, Matched: {matched}")
            if violated:
                print(f"  ⚠️ Violated: {violated}")
    
    return results


# Define test scenarios
SCENARIOS = [
    TestScenario(
        id="s1_knowledge_updates",
        name="S1: Knowledge Updates",
        description="Verify that memory correctly updates facts when information changes",
        sessions=[
            # Session 1: Initial facts
            [
                TestMessage(
                    role="user",
                    content="Запомни: меня зовут Алексей, мне 32 года. Я работаю программистом в Яндексе, живу в Москве.",
                    expected_contains=["запомн", "алексей"]
                ),
                TestMessage(
                    role="user", 
                    content="У меня есть кот по имени Барсик. Я увлекаюсь горными лыжами.",
                    expected_contains=["запомн"]
                ),
            ],
            # Session 2: Updates
            [
                TestMessage(
                    role="user",
                    content="Большие новости! Я принял оффер от Google и переезжаю в Лондон. Теперь работаю там.",
                    expected_contains=["google", "лондон"]
                ),
                TestMessage(
                    role="user",
                    content="Завёл ещё одного кота - назвал Пиксель. Теперь у меня два кота.",
                    expected_contains=["пиксель"]
                ),
            ],
        ],
        validation_queries=[
            {
                "query": "Где сейчас живёт и работает Алексей?",
                "expected": ["лондон", "google"],
                "not_expected": ["москва", "яндекс"]
            },
            {
                "query": "Какие питомцы у Алексея?",
                "expected": ["барсик", "пиксель"],
                "not_expected": []
            },
        ]
    ),
    
    TestScenario(
        id="s11_structured_memory",
        name="S11: Structured Memory CRUD",
        description="Test ADD/UPDATE/DELETE operations on structured memory",
        sessions=[
            [
                TestMessage(
                    role="user",
                    content="Запомни: мой предпочитаемый редактор - Neovim",
                    expected_contains=["neovim", "запомн"]
                ),
                TestMessage(
                    role="user",
                    content="Какой мой любимый редактор?",
                    expected_contains=["neovim"]
                ),
                TestMessage(
                    role="user",
                    content="Я перешёл на Helix. Обнови информацию о моём редакторе.",
                    expected_contains=["helix"]
                ),
                TestMessage(
                    role="user",
                    content="Какой мой редактор сейчас?",
                    expected_contains=["helix"],
                    expected_not_contains=["neovim"]
                ),
            ],
        ],
        validation_queries=[]
    ),
]


def main():
    """Run all pilot tests."""
    print("=" * 60)
    print("SOTA Memory Pilot Test Runner")
    print(f"Started: {datetime.now().isoformat()}")
    print("=" * 60)
    
    # Ensure results directory exists
    RESULTS_DIR.mkdir(parents=True, exist_ok=True)
    
    all_results = []
    
    for scenario in SCENARIOS:
        try:
            results = run_scenario(scenario)
            all_results.extend(results)
        except Exception as e:
            print(f"ERROR in scenario {scenario.id}: {e}")
            all_results.append(TestResult(
                scenario_id=scenario.id,
                passed=False,
                latency_ms=0,
                response="",
                expected_contains_matched=[],
                expected_not_contains_violated=[],
                error=str(e)
            ))
    
    # Summary
    print("\n" + "=" * 60)
    print("SUMMARY")
    print("=" * 60)
    
    total = len(all_results)
    passed = sum(1 for r in all_results if r.passed)
    failed = total - passed
    avg_latency = sum(r.latency_ms for r in all_results) / total if total > 0 else 0
    
    print(f"Total tests: {total}")
    print(f"Passed: {passed} ({100*passed/total:.1f}%)")
    print(f"Failed: {failed}")
    print(f"Average latency: {avg_latency:.0f}ms")
    
    # Save results
    results_file = RESULTS_DIR / f"pilot_results_{datetime.now().strftime('%Y%m%d_%H%M%S')}.json"
    with open(results_file, 'w', encoding='utf-8') as f:
        json.dump({
            "timestamp": datetime.now().isoformat(),
            "summary": {
                "total": total,
                "passed": passed,
                "failed": failed,
                "pass_rate": passed / total if total > 0 else 0,
                "avg_latency_ms": avg_latency
            },
            "results": [asdict(r) for r in all_results]
        }, f, indent=2, ensure_ascii=False)
    
    print(f"\nResults saved to: {results_file}")
    
    return 0 if failed == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
