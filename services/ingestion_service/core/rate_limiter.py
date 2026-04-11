# core/rate_limiter.py
# -*- coding: utf-8 -*-
"""
Adaptive rate limiting for LLM and API calls.
Adjusts rate based on success/error rates and latencies.
"""
import logging
import time
import asyncio
from typing import Optional, Dict, Any
from dataclasses import dataclass, field
from collections import deque
from threading import Lock

_LOG = logging.getLogger("rate_limiter")


@dataclass
class RateLimiterConfig:
    initial_rps: float = 10.0
    min_rps: float = 1.0
    max_rps: float = 100.0
    window_size: int = 60
    increase_factor: float = 1.1
    decrease_factor: float = 0.5
    error_threshold: float = 0.1
    latency_threshold_ms: float = 5000.0


@dataclass
class RequestMetrics:
    timestamp: float
    success: bool
    latency_ms: float


class AdaptiveRateLimiter:
    def __init__(self, name: str, config: RateLimiterConfig = None):
        self.name = name
        self.config = config or RateLimiterConfig()
        self._current_rps = self.config.initial_rps
        self._metrics: deque = deque(maxlen=1000)
        self._last_request_time = 0.0
        self._lock = Lock()
        self._tokens = self.config.initial_rps
        self._last_refill = time.time()

    async def acquire(self, timeout: float = 30.0) -> bool:
        deadline = time.time() + timeout
        
        while time.time() < deadline:
            with self._lock:
                self._refill_tokens()
                if self._tokens >= 1.0:
                    self._tokens -= 1.0
                    self._last_request_time = time.time()
                    return True
            
            wait_time = 1.0 / self._current_rps
            await asyncio.sleep(min(wait_time, 0.1))
        
        return False

    def _refill_tokens(self):
        now = time.time()
        elapsed = now - self._last_refill
        self._tokens = min(
            self._current_rps,
            self._tokens + elapsed * self._current_rps
        )
        self._last_refill = now

    def record_success(self, latency_ms: float):
        with self._lock:
            self._metrics.append(RequestMetrics(
                timestamp=time.time(),
                success=True,
                latency_ms=latency_ms
            ))
            self._adjust_rate()

    def record_error(self, latency_ms: float = 0):
        with self._lock:
            self._metrics.append(RequestMetrics(
                timestamp=time.time(),
                success=False,
                latency_ms=latency_ms
            ))
            self._adjust_rate()

    def _adjust_rate(self):
        now = time.time()
        window_start = now - self.config.window_size
        
        recent = [m for m in self._metrics if m.timestamp > window_start]
        if len(recent) < 10:
            return
        
        error_rate = sum(1 for m in recent if not m.success) / len(recent)
        avg_latency = sum(m.latency_ms for m in recent if m.success) / max(1, sum(1 for m in recent if m.success))
        
        if error_rate > self.config.error_threshold:
            new_rps = self._current_rps * self.config.decrease_factor
            _LOG.warning(f"[{self.name}] High error rate ({error_rate:.1%}), reducing RPS: {self._current_rps:.1f} -> {new_rps:.1f}")
            self._current_rps = max(self.config.min_rps, new_rps)
        elif avg_latency > self.config.latency_threshold_ms:
            new_rps = self._current_rps * self.config.decrease_factor
            _LOG.warning(f"[{self.name}] High latency ({avg_latency:.0f}ms), reducing RPS: {self._current_rps:.1f} -> {new_rps:.1f}")
            self._current_rps = max(self.config.min_rps, new_rps)
        elif error_rate < 0.01 and avg_latency < self.config.latency_threshold_ms * 0.5:
            new_rps = self._current_rps * self.config.increase_factor
            if new_rps <= self.config.max_rps:
                _LOG.debug(f"[{self.name}] Good performance, increasing RPS: {self._current_rps:.1f} -> {new_rps:.1f}")
                self._current_rps = new_rps

    @property
    def current_rps(self) -> float:
        return self._current_rps

    def stats(self) -> Dict[str, Any]:
        with self._lock:
            now = time.time()
            window_start = now - self.config.window_size
            recent = [m for m in self._metrics if m.timestamp > window_start]
            
            if recent:
                error_rate = sum(1 for m in recent if not m.success) / len(recent)
                successful = [m for m in recent if m.success]
                avg_latency = sum(m.latency_ms for m in successful) / len(successful) if successful else 0
            else:
                error_rate = 0
                avg_latency = 0
            
            return {
                "name": self.name,
                "current_rps": round(self._current_rps, 2),
                "tokens_available": round(self._tokens, 2),
                "requests_in_window": len(recent),
                "error_rate_pct": round(error_rate * 100, 2),
                "avg_latency_ms": round(avg_latency, 2)
            }


_limiters: Dict[str, AdaptiveRateLimiter] = {}


def get_limiter(name: str, config: RateLimiterConfig = None) -> AdaptiveRateLimiter:
    if name not in _limiters:
        _limiters[name] = AdaptiveRateLimiter(name, config)
    return _limiters[name]


llm_limiter = get_limiter("llm", RateLimiterConfig(initial_rps=5.0, max_rps=20.0))
embedding_limiter = get_limiter("embedding", RateLimiterConfig(initial_rps=50.0, max_rps=200.0))
qdrant_limiter = get_limiter("qdrant", RateLimiterConfig(initial_rps=100.0, max_rps=500.0))
grafeo_limiter = get_limiter("grafeo", RateLimiterConfig(initial_rps=50.0, max_rps=200.0))
