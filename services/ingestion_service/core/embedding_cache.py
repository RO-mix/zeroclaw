# core/embedding_cache.py
# -*- coding: utf-8 -*-
"""
SQLite-based deduplication cache for embeddings.
Avoids re-embedding identical text chunks.
"""
import sqlite3
import hashlib
import logging
import json
from pathlib import Path
from datetime import datetime
from typing import Optional, List, Dict, Any
from contextlib import contextmanager

_LOG = logging.getLogger("embedding_cache")


class EmbeddingCache:
    def __init__(self, db_path: str = "/app/data/embedding_cache.db"):
        self.db_path = Path(db_path)
        self.db_path.parent.mkdir(parents=True, exist_ok=True)
        self._init_db()

    def _init_db(self):
        with self._conn() as conn:
            conn.executescript("""
                CREATE TABLE IF NOT EXISTS embeddings (
                    text_hash TEXT PRIMARY KEY,
                    model TEXT NOT NULL,
                    dimension INTEGER NOT NULL,
                    embedding BLOB NOT NULL,
                    created_at TEXT NOT NULL
                );
                
                CREATE INDEX IF NOT EXISTS idx_embeddings_model 
                ON embeddings(model);
            """)

    @contextmanager
    def _conn(self):
        conn = sqlite3.connect(str(self.db_path), timeout=30.0)
        conn.row_factory = sqlite3.Row
        try:
            yield conn
            conn.commit()
        except Exception:
            conn.rollback()
            raise
        finally:
            conn.close()

    @staticmethod
    def compute_text_hash(text: str, model: str) -> str:
        content = f"{text}|{model}"
        return hashlib.sha256(content.encode()).hexdigest()

    def get(self, text: str, model: str) -> Optional[List[float]]:
        text_hash = self.compute_text_hash(text, model)
        with self._conn() as conn:
            row = conn.execute(
                "SELECT embedding FROM embeddings WHERE text_hash = ?",
                (text_hash,)
            ).fetchone()
            
            if row:
                _LOG.debug(f"Embedding cache hit for {text_hash[:12]}...")
                return json.loads(row["embedding"])
        return None

    def put(self, text: str, model: str, embedding: List[float]):
        text_hash = self.compute_text_hash(text, model)
        now = datetime.utcnow().isoformat()
        embedding_blob = json.dumps(embedding)
        
        with self._conn() as conn:
            conn.execute("""
                INSERT OR REPLACE INTO embeddings 
                (text_hash, model, dimension, embedding, created_at)
                VALUES (?, ?, ?, ?, ?)
            """, (text_hash, model, len(embedding), embedding_blob, now))
        _LOG.debug(f"Cached embedding for {text_hash[:12]}...")

    def get_batch(self, texts: List[str], model: str) -> Dict[int, List[float]]:
        results = {}
        for i, text in enumerate(texts):
            embedding = self.get(text, model)
            if embedding:
                results[i] = embedding
        return results

    def put_batch(self, texts: List[str], model: str, embeddings: List[List[float]]):
        for text, embedding in zip(texts, embeddings):
            self.put(text, model, embedding)

    def clear(self, model: Optional[str] = None):
        with self._conn() as conn:
            if model:
                conn.execute("DELETE FROM embeddings WHERE model = ?", (model,))
            else:
                conn.execute("DELETE FROM embeddings")

    def stats(self) -> Dict[str, Any]:
        with self._conn() as conn:
            total = conn.execute("SELECT COUNT(*) FROM embeddings").fetchone()[0]
            
            by_model = conn.execute("""
                SELECT model, COUNT(*) as count, AVG(dimension) as avg_dim
                FROM embeddings GROUP BY model
            """).fetchall()
            
            size_bytes = self.db_path.stat().st_size if self.db_path.exists() else 0
            
            return {
                "total_entries": total,
                "by_model": {r["model"]: {"count": r["count"], "avg_dim": r["avg_dim"]} for r in by_model},
                "cache_size_mb": round(size_bytes / (1024 * 1024), 2)
            }
