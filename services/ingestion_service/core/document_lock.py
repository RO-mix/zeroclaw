# core/document_lock.py
# -*- coding: utf-8 -*-
"""
Redis-based distributed locking for concurrent document ingestion.
Prevents race conditions when multiple workers process the same document.
"""
import logging
import time
import uuid
from typing import Optional
from contextlib import contextmanager

_LOG = logging.getLogger("document_lock")

LOCK_PREFIX = "ingest:lock:"
DEFAULT_TTL = 300  # 5 minutes
EXTEND_INTERVAL = 60  # extend lock every minute


class DocumentLock:
    def __init__(self, redis_client, ttl: int = DEFAULT_TTL):
        self.redis = redis_client
        self.ttl = ttl
        self._lock_id = str(uuid.uuid4())

    def _key(self, doc_hash: str) -> str:
        return f"{LOCK_PREFIX}{doc_hash}"

    def acquire(self, doc_hash: str, timeout: float = 30.0) -> bool:
        key = self._key(doc_hash)
        deadline = time.time() + timeout
        
        while time.time() < deadline:
            acquired = self.redis.set(
                key, self._lock_id, nx=True, ex=self.ttl
            )
            if acquired:
                _LOG.debug(f"Lock acquired for {doc_hash}")
                return True
            
            time.sleep(0.5)
        
        _LOG.warning(f"Failed to acquire lock for {doc_hash} within {timeout}s")
        return False

    def release(self, doc_hash: str) -> bool:
        key = self._key(doc_hash)
        script = """
        if redis.call("get", KEYS[1]) == ARGV[1] then
            return redis.call("del", KEYS[1])
        else
            return 0
        end
        """
        result = self.redis.eval(script, 1, key, self._lock_id)
        if result:
            _LOG.debug(f"Lock released for {doc_hash}")
        return bool(result)

    def extend(self, doc_hash: str) -> bool:
        key = self._key(doc_hash)
        script = """
        if redis.call("get", KEYS[1]) == ARGV[1] then
            return redis.call("expire", KEYS[1], ARGV[2])
        else
            return 0
        end
        """
        result = self.redis.eval(script, 1, key, self._lock_id, self.ttl)
        return bool(result)

    def is_locked(self, doc_hash: str) -> bool:
        return self.redis.exists(self._key(doc_hash)) > 0

    @contextmanager
    def lock(self, doc_hash: str, timeout: float = 30.0):
        if not self.acquire(doc_hash, timeout):
            raise LockAcquisitionError(f"Could not acquire lock for {doc_hash}")
        try:
            yield
        finally:
            self.release(doc_hash)


class LockAcquisitionError(Exception):
    pass


class MockDocumentLock:
    """In-memory lock for testing without Redis."""
    
    _locks: dict = {}
    
    def __init__(self, *args, **kwargs):
        pass
    
    def acquire(self, doc_hash: str, timeout: float = 30.0) -> bool:
        if doc_hash in self._locks:
            return False
        self._locks[doc_hash] = True
        return True
    
    def release(self, doc_hash: str) -> bool:
        return self._locks.pop(doc_hash, None) is not None
    
    def extend(self, doc_hash: str) -> bool:
        return doc_hash in self._locks
    
    def is_locked(self, doc_hash: str) -> bool:
        return doc_hash in self._locks
    
    @contextmanager
    def lock(self, doc_hash: str, timeout: float = 30.0):
        if not self.acquire(doc_hash, timeout):
            raise LockAcquisitionError(f"Could not acquire lock for {doc_hash}")
        try:
            yield
        finally:
            self.release(doc_hash)
