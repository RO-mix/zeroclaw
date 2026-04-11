# core/metrics.py
# -*- coding: utf-8 -*-
"""
Metrics collection: latency histograms, quality tracking.
"""
import logging
import time
from typing import Dict, Any, List, Optional
from dataclasses import dataclass, field
from collections import defaultdict
from threading import Lock
import statistics

_LOG = logging.getLogger("metrics")


@dataclass
class LatencyMetrics:
    values: List[float] = field(default_factory=list)
    
    def add(self, latency_ms: float):
        self.values.append(latency_ms)
        if len(self.values) > 10000:
            self.values = self.values[-5000:]
    
    def percentile(self, p: float) -> float:
        if not self.values:
            return 0.0
        sorted_values = sorted(self.values)
        idx = int(len(sorted_values) * p / 100)
        return sorted_values[min(idx, len(sorted_values) - 1)]
    
    @property
    def p50(self) -> float:
        return self.percentile(50)
    
    @property
    def p95(self) -> float:
        return self.percentile(95)
    
    @property
    def p99(self) -> float:
        return self.percentile(99)
    
    @property
    def mean(self) -> float:
        return statistics.mean(self.values) if self.values else 0.0
    
    @property
    def count(self) -> int:
        return len(self.values)


@dataclass
class QualityMetrics:
    true_positives: int = 0
    false_positives: int = 0
    false_negatives: int = 0
    
    @property
    def precision(self) -> float:
        total = self.true_positives + self.false_positives
        return self.true_positives / total if total > 0 else 0.0
    
    @property
    def recall(self) -> float:
        total = self.true_positives + self.false_negatives
        return self.true_positives / total if total > 0 else 0.0
    
    @property
    def f1(self) -> float:
        p, r = self.precision, self.recall
        return 2 * p * r / (p + r) if (p + r) > 0 else 0.0


class MetricsCollector:
    def __init__(self):
        self._latencies: Dict[str, LatencyMetrics] = defaultdict(LatencyMetrics)
        self._counters: Dict[str, int] = defaultdict(int)
        self._quality: Dict[str, QualityMetrics] = defaultdict(QualityMetrics)
        self._lock = Lock()

    def record_latency(self, operation: str, latency_ms: float):
        with self._lock:
            self._latencies[operation].add(latency_ms)

    def increment(self, counter: str, value: int = 1):
        with self._lock:
            self._counters[counter] += value

    def record_quality(
        self, 
        operation: str, 
        true_positives: int = 0,
        false_positives: int = 0,
        false_negatives: int = 0
    ):
        with self._lock:
            q = self._quality[operation]
            q.true_positives += true_positives
            q.false_positives += false_positives
            q.false_negatives += false_negatives

    def get_latency_stats(self, operation: str) -> Dict[str, float]:
        with self._lock:
            m = self._latencies.get(operation)
            if not m:
                return {}
            return {
                "count": m.count,
                "mean_ms": round(m.mean, 2),
                "p50_ms": round(m.p50, 2),
                "p95_ms": round(m.p95, 2),
                "p99_ms": round(m.p99, 2),
            }

    def get_quality_stats(self, operation: str) -> Dict[str, float]:
        with self._lock:
            q = self._quality.get(operation)
            if not q:
                return {}
            return {
                "precision": round(q.precision, 4),
                "recall": round(q.recall, 4),
                "f1": round(q.f1, 4),
                "true_positives": q.true_positives,
                "false_positives": q.false_positives,
                "false_negatives": q.false_negatives,
            }

    def get_all_stats(self) -> Dict[str, Any]:
        with self._lock:
            return {
                "latencies": {
                    op: {
                        "count": m.count,
                        "mean_ms": round(m.mean, 2),
                        "p50_ms": round(m.p50, 2),
                        "p95_ms": round(m.p95, 2),
                        "p99_ms": round(m.p99, 2),
                    }
                    for op, m in self._latencies.items()
                },
                "counters": dict(self._counters),
                "quality": {
                    op: {
                        "precision": round(q.precision, 4),
                        "recall": round(q.recall, 4),
                        "f1": round(q.f1, 4),
                    }
                    for op, q in self._quality.items()
                }
            }

    def reset(self):
        with self._lock:
            self._latencies.clear()
            self._counters.clear()
            self._quality.clear()


_collector = MetricsCollector()


def record_latency(operation: str, latency_ms: float):
    _collector.record_latency(operation, latency_ms)


def increment(counter: str, value: int = 1):
    _collector.increment(counter, value)


def record_quality(operation: str, tp: int = 0, fp: int = 0, fn: int = 0):
    _collector.record_quality(operation, tp, fp, fn)


def get_stats() -> Dict[str, Any]:
    return _collector.get_all_stats()


class Timer:
    def __init__(self, operation: str):
        self.operation = operation
        self.start_time = None

    def __enter__(self):
        self.start_time = time.time()
        return self

    def __exit__(self, *args):
        elapsed_ms = (time.time() - self.start_time) * 1000
        record_latency(self.operation, elapsed_ms)
