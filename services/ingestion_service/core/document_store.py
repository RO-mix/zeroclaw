# core/document_store.py
# -*- coding: utf-8 -*-
"""
SQLite-based document metadata store for tracking ingested documents.
Supports incremental re-indexing, cascade delete, and orphan cleanup.
"""
import sqlite3
import hashlib
import logging
from pathlib import Path
from datetime import datetime
from typing import Optional, List, Dict, Any
from dataclasses import dataclass, asdict
from contextlib import contextmanager

_LOG = logging.getLogger("document_store")


@dataclass
class DocumentRecord:
    doc_id: str
    namespace: str
    title: str
    source: str
    md_path: Optional[str]
    content_hash: str
    chunk_count: int
    entity_count: int
    embedding_model: Optional[str]
    embedding_version: Optional[str]
    created_at: str
    updated_at: str
    metadata: Dict[str, Any]


class DocumentStore:
    def __init__(self, db_path: str = "/app/data/documents.db"):
        self.db_path = Path(db_path)
        self.db_path.parent.mkdir(parents=True, exist_ok=True)
        self._init_db()

    def _init_db(self):
        with self._conn() as conn:
            conn.executescript("""
                CREATE TABLE IF NOT EXISTS documents (
                    doc_id TEXT PRIMARY KEY,
                    namespace TEXT NOT NULL,
                    title TEXT,
                    source TEXT NOT NULL,
                    md_path TEXT,
                    content_hash TEXT NOT NULL,
                    chunk_count INTEGER DEFAULT 0,
                    entity_count INTEGER DEFAULT 0,
                    embedding_model TEXT,
                    embedding_version TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    metadata TEXT
                );
                
                CREATE INDEX IF NOT EXISTS idx_documents_namespace ON documents(namespace);
                CREATE INDEX IF NOT EXISTS idx_documents_content_hash ON documents(content_hash);
                CREATE INDEX IF NOT EXISTS idx_documents_source ON documents(source);
                
                CREATE TABLE IF NOT EXISTS chunks (
                    chunk_id TEXT PRIMARY KEY,
                    doc_id TEXT NOT NULL,
                    namespace TEXT NOT NULL,
                    text_hash TEXT NOT NULL,
                    page_no INTEGER,
                    section TEXT,
                    char_start INTEGER,
                    char_end INTEGER,
                    embedding_model TEXT,
                    embedding_version TEXT,
                    created_at TEXT NOT NULL,
                    FOREIGN KEY (doc_id) REFERENCES documents(doc_id) ON DELETE CASCADE
                );
                
                CREATE INDEX IF NOT EXISTS idx_chunks_doc_id ON chunks(doc_id);
                CREATE INDEX IF NOT EXISTS idx_chunks_namespace ON chunks(namespace);
                CREATE INDEX IF NOT EXISTS idx_chunks_text_hash ON chunks(text_hash);
                
                CREATE TABLE IF NOT EXISTS chunk_entities (
                    chunk_id TEXT NOT NULL,
                    entity_id TEXT NOT NULL,
                    PRIMARY KEY (chunk_id, entity_id),
                    FOREIGN KEY (chunk_id) REFERENCES chunks(chunk_id) ON DELETE CASCADE
                );
                
                CREATE INDEX IF NOT EXISTS idx_chunk_entities_entity ON chunk_entities(entity_id);
            """)

    @contextmanager
    def _conn(self):
        conn = sqlite3.connect(str(self.db_path), timeout=30.0)
        conn.row_factory = sqlite3.Row
        conn.execute("PRAGMA foreign_keys = ON")
        try:
            yield conn
            conn.commit()
        except Exception:
            conn.rollback()
            raise
        finally:
            conn.close()

    def get_by_content_hash(self, content_hash: str, namespace: str) -> Optional[DocumentRecord]:
        with self._conn() as conn:
            row = conn.execute(
                "SELECT * FROM documents WHERE content_hash = ? AND namespace = ?",
                (content_hash, namespace)
            ).fetchone()
            if row:
                return self._row_to_record(row)
        return None

    def get_by_source(self, source: str, namespace: str) -> Optional[DocumentRecord]:
        with self._conn() as conn:
            row = conn.execute(
                "SELECT * FROM documents WHERE source = ? AND namespace = ?",
                (source, namespace)
            ).fetchone()
            if row:
                return self._row_to_record(row)
        return None

    def get(self, doc_id: str) -> Optional[DocumentRecord]:
        with self._conn() as conn:
            row = conn.execute(
                "SELECT * FROM documents WHERE doc_id = ?", (doc_id,)
            ).fetchone()
            if row:
                return self._row_to_record(row)
        return None

    def list_by_namespace(
        self, namespace: str, limit: int = 100, offset: int = 0
    ) -> tuple[List[DocumentRecord], int]:
        with self._conn() as conn:
            total = conn.execute(
                "SELECT COUNT(*) FROM documents WHERE namespace = ?", (namespace,)
            ).fetchone()[0]
            
            rows = conn.execute(
                """SELECT * FROM documents WHERE namespace = ? 
                   ORDER BY updated_at DESC LIMIT ? OFFSET ?""",
                (namespace, limit, offset)
            ).fetchall()
            
            return [self._row_to_record(r) for r in rows], total

    def upsert(
        self,
        doc_id: str,
        namespace: str,
        title: str,
        source: str,
        content_hash: str,
        md_path: Optional[str] = None,
        chunk_count: int = 0,
        entity_count: int = 0,
        embedding_model: Optional[str] = None,
        embedding_version: Optional[str] = None,
        metadata: Optional[Dict[str, Any]] = None
    ) -> DocumentRecord:
        now = datetime.utcnow().isoformat()
        import json
        meta_json = json.dumps(metadata or {})
        
        with self._conn() as conn:
            existing = conn.execute(
                "SELECT created_at FROM documents WHERE doc_id = ?", (doc_id,)
            ).fetchone()
            
            if existing:
                conn.execute("""
                    UPDATE documents SET
                        namespace = ?, title = ?, source = ?, md_path = ?,
                        content_hash = ?, chunk_count = ?, entity_count = ?,
                        embedding_model = ?, embedding_version = ?,
                        updated_at = ?, metadata = ?
                    WHERE doc_id = ?
                """, (namespace, title, source, md_path, content_hash,
                      chunk_count, entity_count, embedding_model, embedding_version,
                      now, meta_json, doc_id))
                created_at = existing[0]
            else:
                conn.execute("""
                    INSERT INTO documents (
                        doc_id, namespace, title, source, md_path, content_hash,
                        chunk_count, entity_count, embedding_model, embedding_version,
                        created_at, updated_at, metadata
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """, (doc_id, namespace, title, source, md_path, content_hash,
                      chunk_count, entity_count, embedding_model, embedding_version,
                      now, now, meta_json))
                created_at = now

        return DocumentRecord(
            doc_id=doc_id, namespace=namespace, title=title, source=source,
            md_path=md_path, content_hash=content_hash, chunk_count=chunk_count,
            entity_count=entity_count, embedding_model=embedding_model,
            embedding_version=embedding_version, created_at=created_at,
            updated_at=now, metadata=metadata or {}
        )

    def delete(self, doc_id: str) -> bool:
        with self._conn() as conn:
            cursor = conn.execute("DELETE FROM documents WHERE doc_id = ?", (doc_id,))
            return cursor.rowcount > 0

    def delete_namespace(self, namespace: str) -> int:
        with self._conn() as conn:
            cursor = conn.execute("DELETE FROM documents WHERE namespace = ?", (namespace,))
            return cursor.rowcount

    def add_chunk(
        self,
        chunk_id: str,
        doc_id: str,
        namespace: str,
        text_hash: str,
        page_no: Optional[int] = None,
        section: Optional[str] = None,
        char_start: int = 0,
        char_end: int = 0,
        embedding_model: Optional[str] = None,
        embedding_version: Optional[str] = None
    ):
        now = datetime.utcnow().isoformat()
        with self._conn() as conn:
            conn.execute("""
                INSERT OR REPLACE INTO chunks (
                    chunk_id, doc_id, namespace, text_hash, page_no, section,
                    char_start, char_end, embedding_model, embedding_version, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            """, (chunk_id, doc_id, namespace, text_hash, page_no, section,
                  char_start, char_end, embedding_model, embedding_version, now))

    def link_chunk_entity(self, chunk_id: str, entity_id: str):
        with self._conn() as conn:
            conn.execute("""
                INSERT OR IGNORE INTO chunk_entities (chunk_id, entity_id)
                VALUES (?, ?)
            """, (chunk_id, entity_id))

    def get_chunk_ids_for_doc(self, doc_id: str) -> List[str]:
        with self._conn() as conn:
            rows = conn.execute(
                "SELECT chunk_id FROM chunks WHERE doc_id = ?", (doc_id,)
            ).fetchall()
            return [r[0] for r in rows]

    def get_entity_ids_for_doc(self, doc_id: str) -> List[str]:
        with self._conn() as conn:
            rows = conn.execute("""
                SELECT DISTINCT ce.entity_id FROM chunk_entities ce
                JOIN chunks c ON ce.chunk_id = c.chunk_id
                WHERE c.doc_id = ?
            """, (doc_id,)).fetchall()
            return [r[0] for r in rows]

    def get_orphan_entities(self, entity_ids: List[str]) -> List[str]:
        if not entity_ids:
            return []
        placeholders = ",".join("?" * len(entity_ids))
        with self._conn() as conn:
            rows = conn.execute(f"""
                SELECT entity_id FROM (
                    SELECT DISTINCT entity_id FROM chunk_entities
                    WHERE entity_id IN ({placeholders})
                ) sub
                WHERE entity_id NOT IN (
                    SELECT DISTINCT entity_id FROM chunk_entities
                )
            """, entity_ids).fetchall()
            return [r[0] for r in rows]

    def list_namespaces(self) -> List[Dict[str, Any]]:
        with self._conn() as conn:
            rows = conn.execute("""
                SELECT 
                    namespace,
                    COUNT(*) as document_count,
                    SUM(chunk_count) as chunk_count,
                    SUM(entity_count) as entity_count,
                    MIN(created_at) as created_at,
                    MAX(updated_at) as updated_at
                FROM documents
                GROUP BY namespace
                ORDER BY updated_at DESC
            """).fetchall()
            return [dict(r) for r in rows]

    def _row_to_record(self, row: sqlite3.Row) -> DocumentRecord:
        import json
        return DocumentRecord(
            doc_id=row["doc_id"],
            namespace=row["namespace"],
            title=row["title"],
            source=row["source"],
            md_path=row["md_path"],
            content_hash=row["content_hash"],
            chunk_count=row["chunk_count"],
            entity_count=row["entity_count"],
            embedding_model=row["embedding_model"],
            embedding_version=row["embedding_version"],
            created_at=row["created_at"],
            updated_at=row["updated_at"],
            metadata=json.loads(row["metadata"]) if row["metadata"] else {}
        )


def generate_doc_id(source: str, namespace: str) -> str:
    return hashlib.sha256(f"{namespace}:{source}".encode()).hexdigest()[:16]
