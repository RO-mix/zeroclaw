# core/retry.py
# -*- coding: utf-8 -*-
"""
Retry logic with exponential backoff and circuit breaker pattern.
"""
import logging
import time
import asyncio
from typing import Callable, TypeVar, Optional, Any
from functools import wraps
from dataclasses import dataclass
from enum import Enum, auto
from datetime import datetime, timedelta

_LOG = logging.getLogger("retry")

T = TypeVar("T")


class CircuitState(Enum):
    CLOSED = auto()
    OPEN = auto()
    HALF_OPEN = auto()


@dataclass
class CircuitBreakerConfig:
    failure_threshold: int = 5
    success_threshold: int = 2
    timeout: int = 60
    excluded_exceptions: tuple = ()


class CircuitBreaker:
    def __init__(self, name: str, config: CircuitBreakerConfig = None):
        self.name = name
        self.config = config or CircuitBreakerConfig()
        self._state = CircuitState.CLOSED
        self._failure_count = 0
        self._success_count = 0
        self._last_failure_time: Optional[datetime] = None

    @property
    def state(self) -> CircuitState:
        if self._state == CircuitState.OPEN:
            if self._last_failure_time and \
               datetime.utcnow() - self._last_failure_time > timedelta(seconds=self.config.timeout):
                self._state = CircuitState.HALF_OPEN
                self._success_count = 0
                _LOG.info(f"Circuit {self.name}: OPEN -> HALF_OPEN")
        return self._state

    def record_success(self):
        if self._state == CircuitState.HALF_OPEN:
            self._success_count += 1
            if self._success_count >= self.config.success_threshold:
                self._state = CircuitState.CLOSED
                self._failure_count = 0
                _LOG.info(f"Circuit {self.name}: HALF_OPEN -> CLOSED")
        elif self._state == CircuitState.CLOSED:
            self._failure_count = 0

    def record_failure(self, exc: Exception):
        if isinstance(exc, self.config.excluded_exceptions):
            return
        
        self._failure_count += 1
        self._last_failure_time = datetime.utcnow()
        
        if self._state == CircuitState.HALF_OPEN:
            self._state = CircuitState.OPEN
            _LOG.warning(f"Circuit {self.name}: HALF_OPEN -> OPEN (failure in half-open)")
        elif self._state == CircuitState.CLOSED:
            if self._failure_count >= self.config.failure_threshold:
                self._state = CircuitState.OPEN
                _LOG.warning(f"Circuit {self.name}: CLOSED -> OPEN (threshold reached)")

    def is_available(self) -> bool:
        return self.state != CircuitState.OPEN


class CircuitOpenError(Exception):
    pass


def with_retry(
    max_attempts: int = 3,
    base_delay: float = 1.0,
    max_delay: float = 30.0,
    exponential_base: float = 2.0,
    retryable_exceptions: tuple = (Exception,),
    circuit_breaker: Optional[CircuitBreaker] = None
):
    def decorator(func: Callable[..., T]) -> Callable[..., T]:
        @wraps(func)
        async def async_wrapper(*args, **kwargs) -> T:
            if circuit_breaker and not circuit_breaker.is_available():
                raise CircuitOpenError(f"Circuit {circuit_breaker.name} is open")
            
            last_exception = None
            for attempt in range(max_attempts):
                try:
                    result = await func(*args, **kwargs)
                    if circuit_breaker:
                        circuit_breaker.record_success()
                    return result
                except retryable_exceptions as e:
                    last_exception = e
                    if circuit_breaker:
                        circuit_breaker.record_failure(e)
                    
                    if attempt < max_attempts - 1:
                        delay = min(base_delay * (exponential_base ** attempt), max_delay)
                        _LOG.warning(
                            f"Attempt {attempt + 1}/{max_attempts} failed: {e}. "
                            f"Retrying in {delay:.1f}s..."
                        )
                        await asyncio.sleep(delay)
                    else:
                        _LOG.error(f"All {max_attempts} attempts failed: {e}")
            
            raise last_exception
        
        @wraps(func)
        def sync_wrapper(*args, **kwargs) -> T:
            if circuit_breaker and not circuit_breaker.is_available():
                raise CircuitOpenError(f"Circuit {circuit_breaker.name} is open")
            
            last_exception = None
            for attempt in range(max_attempts):
                try:
                    result = func(*args, **kwargs)
                    if circuit_breaker:
                        circuit_breaker.record_success()
                    return result
                except retryable_exceptions as e:
                    last_exception = e
                    if circuit_breaker:
                        circuit_breaker.record_failure(e)
                    
                    if attempt < max_attempts - 1:
                        delay = min(base_delay * (exponential_base ** attempt), max_delay)
                        _LOG.warning(
                            f"Attempt {attempt + 1}/{max_attempts} failed: {e}. "
                            f"Retrying in {delay:.1f}s..."
                        )
                        time.sleep(delay)
                    else:
                        _LOG.error(f"All {max_attempts} attempts failed: {e}")
            
            raise last_exception
        
        if asyncio.iscoroutinefunction(func):
            return async_wrapper
        return sync_wrapper
    
    return decorator


_circuit_breakers: dict[str, CircuitBreaker] = {}


def get_circuit_breaker(name: str, config: CircuitBreakerConfig = None) -> CircuitBreaker:
    if name not in _circuit_breakers:
        _circuit_breakers[name] = CircuitBreaker(name, config)
    return _circuit_breakers[name]


qdrant_circuit = get_circuit_breaker("qdrant", CircuitBreakerConfig(failure_threshold=5, timeout=60))
grafeo_circuit = get_circuit_breaker("grafeo", CircuitBreakerConfig(failure_threshold=5, timeout=60))
inference_circuit = get_circuit_breaker("inference", CircuitBreakerConfig(failure_threshold=3, timeout=120))
