# core/entity_cache.py
# -*- coding: utf-8 -*-
"""
SQLite-based cache for extracted entities.
Avoids redundant LLM calls by caching extraction results by chunk hash.
"""
import sqlite3
import json
import logging
import hashlib
from pathlib import Path
from datetime import datetime
from typing import Optional, List, Dict, Any, Tuple
from contextlib import contextmanager

_LOG = logging.getLogger("entity_cache")


class EntityCache:
    def __init__(self, db_path: str = "/app/data/entity_cache.db"):
        self.db_path = Path(db_path)
        self.db_path.parent.mkdir(parents=True, exist_ok=True)
        self._init_db()

    def _init_db(self):
        with self._conn() as conn:
            conn.executescript("""
                CREATE TABLE IF NOT EXISTS entity_extractions (
                    chunk_hash TEXT PRIMARY KEY,
                    model TEXT NOT NULL,
                    schema_name TEXT NOT NULL,
                    entities TEXT NOT NULL,
                    relations TEXT NOT NULL,
                    extraction_time_ms INTEGER,
                    created_at TEXT NOT NULL
                );
                
                CREATE INDEX IF NOT EXISTS idx_extractions_model 
                ON entity_extractions(model);
                
                CREATE INDEX IF NOT EXISTS idx_extractions_schema 
                ON entity_extractions(schema_name);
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
    def compute_chunk_hash(text: str, model: str, schema_name: str) -> str:
        content = f"{text}|{model}|{schema_name}"
        return hashlib.sha256(content.encode()).hexdigest()

    def get(
        self, 
        chunk_hash: str
    ) -> Optional[Tuple[List[Dict], List[Dict]]]:
        with self._conn() as conn:
            row = conn.execute(
                "SELECT entities, relations FROM entity_extractions WHERE chunk_hash = ?",
                (chunk_hash,)
            ).fetchone()
            
            if row:
                _LOG.debug(f"Cache hit for {chunk_hash[:12]}...")
                return json.loads(row["entities"]), json.loads(row["relations"])
        return None

    def put(
        self,
        chunk_hash: str,
        model: str,
        schema_name: str,
        entities: List[Dict],
        relations: List[Dict],
        extraction_time_ms: int = 0
    ):
        now = datetime.utcnow().isoformat()
        with self._conn() as conn:
            conn.execute("""
                INSERT OR REPLACE INTO entity_extractions 
                (chunk_hash, model, schema_name, entities, relations, extraction_time_ms, created_at)
                VALUES (?, ?, ?, ?, ?, ?, ?)
            """, (chunk_hash, model, schema_name, 
                  json.dumps(entities), json.dumps(relations),
                  extraction_time_ms, now))
        _LOG.debug(f"Cached extraction for {chunk_hash[:12]}...")

    def get_or_extract(
        self,
        text: str,
        model: str,
        schema_name: str,
        extract_fn
    ) -> Tuple[List[Dict], List[Dict], bool]:
        chunk_hash = self.compute_chunk_hash(text, model, schema_name)
        cached = self.get(chunk_hash)
        
        if cached:
            return cached[0], cached[1], True
        
        import time
        start = time.time()
        entities, relations = extract_fn(text)
        elapsed_ms = int((time.time() - start) * 1000)
        
        self.put(chunk_hash, model, schema_name, entities, relations, elapsed_ms)
        return entities, relations, False

    def clear(self, model: Optional[str] = None, schema_name: Optional[str] = None):
        with self._conn() as conn:
            if model and schema_name:
                conn.execute(
                    "DELETE FROM entity_extractions WHERE model = ? AND schema_name = ?",
                    (model, schema_name)
                )
            elif model:
                conn.execute(
                    "DELETE FROM entity_extractions WHERE model = ?", (model,)
                )
            elif schema_name:
                conn.execute(
                    "DELETE FROM entity_extractions WHERE schema_name = ?", (schema_name,)
                )
            else:
                conn.execute("DELETE FROM entity_extractions")

    def stats(self) -> Dict[str, Any]:
        with self._conn() as conn:
            total = conn.execute(
                "SELECT COUNT(*) FROM entity_extractions"
            ).fetchone()[0]
            
            by_model = conn.execute("""
                SELECT model, COUNT(*) as count 
                FROM entity_extractions 
                GROUP BY model
            """).fetchall()
            
            by_schema = conn.execute("""
                SELECT schema_name, COUNT(*) as count 
                FROM entity_extractions 
                GROUP BY schema_name
            """).fetchall()
            
            avg_time = conn.execute(
                "SELECT AVG(extraction_time_ms) FROM entity_extractions"
            ).fetchone()[0]
            
            return {
                "total_entries": total,
                "by_model": {r["model"]: r["count"] for r in by_model},
                "by_schema": {r["schema_name"]: r["count"] for r in by_schema},
                "avg_extraction_time_ms": round(avg_time or 0, 2)
            }
