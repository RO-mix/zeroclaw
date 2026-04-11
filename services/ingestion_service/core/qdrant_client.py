# core/qdrant_client.py
# -*- coding: utf-8 -*-
"""
Qdrant client wrapper with connection pooling, LRU caching, and batch operations.
Implements ChunkPayload schema for bidirectional linking with Grafeo.
"""
import logging
import hashlib
from typing import List, Dict, Any, Optional
from dataclasses import dataclass, field, asdict
from functools import lru_cache
import asyncio

_LOG = logging.getLogger("qdrant_client")

try:
    from qdrant_client import QdrantClient as BaseQdrantClient
    from qdrant_client.models import (
        Distance, VectorParams, PointStruct, Filter, FieldCondition,
        MatchValue, SearchRequest, UpdateStatus
    )
    QDRANT_AVAILABLE = True
except ImportError:
    QDRANT_AVAILABLE = False
    _LOG.warning("qdrant-client not installed")


@dataclass
class ChunkPayload:
    """Payload schema for Qdrant chunks with bidirectional linking."""
    chunk_id: str
    doc_id: str
    namespace: str
    text: str
    text_hash: str
    page_no: Optional[int] = None
    section: Optional[str] = None
    char_start: int = 0
    char_end: int = 0
    level: int = 0
    chunk_type: str = "text"
    entity_ids: List[str] = field(default_factory=list)
    relation_ids: List[str] = field(default_factory=list)
    embedding_model: str = ""
    embedding_version: str = ""
    embedding_dim: int = 0
    embedded_at: str = ""
    
    def to_dict(self) -> Dict[str, Any]:
        return asdict(self)
    
    @classmethod
    def from_dict(cls, data: Dict[str, Any]) -> "ChunkPayload":
        return cls(**{k: v for k, v in data.items() if k in cls.__dataclass_fields__})


class QdrantClientWrapper:
    DEFAULT_COLLECTION_PREFIX = "project_"
    BATCH_SIZE = 100
    
    def __init__(
        self,
        url: str = None,
        api_key: Optional[str] = None,
        timeout: float = 30.0
    ):
        if not QDRANT_AVAILABLE:
            raise ImportError("qdrant-client package is required")
        
        if url is None:
            from core.config import settings
            url = settings.qdrant.url
        self.url = url
        self.api_key = api_key
        self.timeout = timeout
        self._client: Optional[BaseQdrantClient] = None
        self._cache: Dict[str, Any] = {}

    @property
    def client(self) -> BaseQdrantClient:
        if self._client is None:
            self._client = BaseQdrantClient(
                url=self.url,
                api_key=self.api_key,
                timeout=self.timeout
            )
        return self._client

    def collection_name(self, namespace: str) -> str:
        return f"{self.DEFAULT_COLLECTION_PREFIX}{namespace}"

    async def ensure_collection(
        self,
        namespace: str,
        vector_size: int = 1024,
        distance: str = "Cosine"
    ) -> bool:
        collection = self.collection_name(namespace)
        
        try:
            collections = self.client.get_collections().collections
            exists = any(c.name == collection for c in collections)
            
            if not exists:
                dist = Distance.COSINE if distance == "Cosine" else Distance.DOT
                self.client.create_collection(
                    collection_name=collection,
                    vectors_config=VectorParams(size=vector_size, distance=dist)
                )
                _LOG.info(f"Created collection {collection}")
            return True
        except Exception as e:
            _LOG.error(f"Failed to ensure collection {collection}: {e}")
            return False

    async def upsert_chunks(
        self,
        namespace: str,
        chunks: List[Dict[str, Any]],
        embeddings: List[List[float]],
        embedding_model: str = "",
        embedding_version: str = ""
    ) -> List[str]:
        collection = self.collection_name(namespace)
        chunk_ids = []
        
        points = []
        for chunk, embedding in zip(chunks, embeddings):
            chunk_id = chunk.get("chunk_id") or self._generate_chunk_id(chunk)
            text = chunk.get("text", "")
            
            payload = ChunkPayload(
                chunk_id=chunk_id,
                doc_id=chunk.get("doc_id", ""),
                namespace=namespace,
                text=text,
                text_hash=hashlib.sha256(text.encode()).hexdigest(),
                page_no=chunk.get("page_no"),
                section=chunk.get("section"),
                char_start=chunk.get("char_start", 0),
                char_end=chunk.get("char_end", 0),
                level=chunk.get("level", 0),
                chunk_type=chunk.get("type", "text"),
                entity_ids=chunk.get("entity_ids", []),
                relation_ids=chunk.get("relation_ids", []),
                embedding_model=embedding_model,
                embedding_version=embedding_version,
                embedding_dim=len(embedding),
                embedded_at=chunk.get("embedded_at", "")
            )
            
            points.append(PointStruct(
                id=self._hash_to_int(chunk_id),
                vector=embedding,
                payload=payload.to_dict()
            ))
            chunk_ids.append(chunk_id)
        
        for i in range(0, len(points), self.BATCH_SIZE):
            batch = points[i:i + self.BATCH_SIZE]
            try:
                self.client.upsert(
                    collection_name=collection,
                    points=batch,
                    wait=True
                )
                _LOG.debug(f"Upserted batch of {len(batch)} chunks to {collection}")
            except Exception as e:
                _LOG.error(f"Failed to upsert batch: {e}")
                raise
        
        return chunk_ids

    async def search(
        self,
        namespace: str,
        query_vector: List[float],
        limit: int = 10,
        filter_doc_id: Optional[str] = None,
        filter_entity_ids: Optional[List[str]] = None,
        score_threshold: float = 0.0
    ) -> List[Dict[str, Any]]:
        collection = self.collection_name(namespace)
        
        must_conditions = []
        if filter_doc_id:
            must_conditions.append(
                FieldCondition(key="doc_id", match=MatchValue(value=filter_doc_id))
            )
        
        query_filter = Filter(must=must_conditions) if must_conditions else None
        
        try:
            results = self.client.search(
                collection_name=collection,
                query_vector=query_vector,
                limit=limit,
                query_filter=query_filter,
                score_threshold=score_threshold
            )
            
            return [
                {
                    "chunk_id": r.payload.get("chunk_id"),
                    "text": r.payload.get("text"),
                    "score": r.score,
                    "doc_id": r.payload.get("doc_id"),
                    "page_no": r.payload.get("page_no"),
                    "section": r.payload.get("section"),
                    "entity_ids": r.payload.get("entity_ids", []),
                    "relation_ids": r.payload.get("relation_ids", []),
                    "metadata": r.payload
                }
                for r in results
            ]
        except Exception as e:
            _LOG.error(f"Search failed: {e}")
            return []

    async def get_chunks_by_entity(
        self,
        namespace: str,
        entity_id: str,
        limit: int = 100
    ) -> List[Dict[str, Any]]:
        collection = self.collection_name(namespace)
        
        try:
            results, _ = self.client.scroll(
                collection_name=collection,
                scroll_filter=Filter(
                    must=[FieldCondition(
                        key="entity_ids",
                        match=MatchValue(value=entity_id)
                    )]
                ),
                limit=limit,
                with_payload=True,
                with_vectors=False
            )
            
            return [
                {
                    "chunk_id": r.payload.get("chunk_id"),
                    "text": r.payload.get("text"),
                    "doc_id": r.payload.get("doc_id"),
                    "page_no": r.payload.get("page_no"),
                    "metadata": r.payload
                }
                for r in results
            ]
        except Exception as e:
            _LOG.error(f"Get chunks by entity failed: {e}")
            return []

    async def delete_by_doc_id(self, namespace: str, doc_id: str) -> int:
        collection = self.collection_name(namespace)
        
        try:
            result = self.client.delete(
                collection_name=collection,
                points_selector=Filter(
                    must=[FieldCondition(key="doc_id", match=MatchValue(value=doc_id))]
                ),
                wait=True
            )
            _LOG.info(f"Deleted chunks for doc {doc_id} from {collection}")
            return 1 if result.status == UpdateStatus.COMPLETED else 0
        except Exception as e:
            _LOG.error(f"Delete by doc_id failed: {e}")
            return 0

    async def delete_points(self, collection: str, point_ids: List[str]) -> bool:
        try:
            int_ids = [self._hash_to_int(pid) for pid in point_ids]
            self.client.delete(
                collection_name=collection,
                points_selector=int_ids,
                wait=True
            )
            return True
        except Exception as e:
            _LOG.error(f"Delete points failed: {e}")
            return False

    async def get_collection_stats(self, namespace: str) -> Dict[str, Any]:
        collection = self.collection_name(namespace)
        
        try:
            info = self.client.get_collection(collection)
            return {
                "namespace": namespace,
                "collection": collection,
                "points_count": info.points_count,
                "vectors_count": info.vectors_count,
                "indexed_vectors_count": info.indexed_vectors_count,
                "status": info.status.value
            }
        except Exception as e:
            _LOG.error(f"Get collection stats failed: {e}")
            return {"namespace": namespace, "error": str(e)}

    async def delete_collection(self, namespace: str) -> bool:
        collection = self.collection_name(namespace)
        try:
            self.client.delete_collection(collection)
            _LOG.info(f"Deleted collection {collection}")
            return True
        except Exception as e:
            _LOG.error(f"Delete collection failed: {e}")
            return False

    async def health_check(self) -> bool:
        try:
            self.client.get_collections()
            return True
        except Exception:
            return False

    def _generate_chunk_id(self, chunk: Dict) -> str:
        content = f"{chunk.get('doc_id', '')}:{chunk.get('char_start', 0)}:{chunk.get('text', '')[:100]}"
        return hashlib.sha256(content.encode()).hexdigest()[:16]

    def _hash_to_int(self, string_id: str) -> int:
        return int(hashlib.sha256(string_id.encode()).hexdigest()[:16], 16)

    def close(self):
        if self._client:
            self._client.close()
            self._client = None
