# core/query_cache.py
# -*- coding: utf-8 -*-
"""
TTL cache for query results with namespace-aware invalidation.
"""
import hashlib
import logging
import time
from typing import Optional, Dict, Any, Callable
from dataclasses import dataclass
from threading import Lock

_LOG = logging.getLogger("query_cache")


@dataclass
class CacheEntry:
    value: Any
    expires_at: float
    namespace: str


class QueryCache:
    def __init__(self, default_ttl: int = 300, max_size: int = 1000):
        self.default_ttl = default_ttl
        self.max_size = max_size
        self._cache: Dict[str, CacheEntry] = {}
        self._lock = Lock()
        self._hits = 0
        self._misses = 0

    def _make_key(self, query: str, namespace: str, **kwargs) -> str:
        key_parts = f"{namespace}:{query}:{sorted(kwargs.items())}"
        return hashlib.sha256(key_parts.encode()).hexdigest()

    def get(self, query: str, namespace: str, **kwargs) -> Optional[Any]:
        key = self._make_key(query, namespace, **kwargs)
        
        with self._lock:
            entry = self._cache.get(key)
            if entry is None:
                self._misses += 1
                return None
            
            if time.time() > entry.expires_at:
                del self._cache[key]
                self._misses += 1
                return None
            
            self._hits += 1
            return entry.value

    def put(self, query: str, namespace: str, value: Any, ttl: Optional[int] = None, **kwargs):
        key = self._make_key(query, namespace, **kwargs)
        ttl = ttl or self.default_ttl
        
        with self._lock:
            if len(self._cache) >= self.max_size:
                self._evict_expired()
                if len(self._cache) >= self.max_size:
                    oldest_key = min(self._cache.keys(), 
                                    key=lambda k: self._cache[k].expires_at)
                    del self._cache[oldest_key]
            
            self._cache[key] = CacheEntry(
                value=value,
                expires_at=time.time() + ttl,
                namespace=namespace
            )

    def invalidate_namespace(self, namespace: str):
        with self._lock:
            keys_to_delete = [
                k for k, v in self._cache.items() 
                if v.namespace == namespace
            ]
            for key in keys_to_delete:
                del self._cache[key]
            _LOG.info(f"Invalidated {len(keys_to_delete)} cache entries for namespace {namespace}")

    def invalidate_all(self):
        with self._lock:
            self._cache.clear()
            _LOG.info("Cache cleared")

    def _evict_expired(self):
        now = time.time()
        expired = [k for k, v in self._cache.items() if v.expires_at < now]
        for key in expired:
            del self._cache[key]

    def get_or_compute(
        self, 
        query: str, 
        namespace: str, 
        compute_fn: Callable[[], Any],
        ttl: Optional[int] = None,
        **kwargs
    ) -> Any:
        cached = self.get(query, namespace, **kwargs)
        if cached is not None:
            return cached
        
        value = compute_fn()
        self.put(query, namespace, value, ttl, **kwargs)
        return value

    def stats(self) -> Dict[str, Any]:
        with self._lock:
            total = self._hits + self._misses
            hit_rate = (self._hits / total * 100) if total > 0 else 0
            
            return {
                "entries": len(self._cache),
                "max_size": self.max_size,
                "hits": self._hits,
                "misses": self._misses,
                "hit_rate_pct": round(hit_rate, 2),
                "default_ttl": self.default_ttl
            }
