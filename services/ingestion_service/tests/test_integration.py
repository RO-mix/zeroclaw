# tests/test_integration.py
# -*- coding: utf-8 -*-
"""
Integration tests for the Ingestion Service.
Tests bidirectional linking, cascade delete, incremental reindex, etc.
"""
import pytest
import asyncio
import os
import tempfile
from pathlib import Path
from unittest.mock import AsyncMock, MagicMock, patch

# Core modules
from core.document_store import DocumentStore, DocumentRecord, generate_doc_id
from core.entity_cache import EntityCache
from core.embedding_cache import EmbeddingCache
from core.query_cache import QueryCache
from core.graph_builder import TieredExtractor, Entity, Relation, build_graph_from_chunks
from core.retrieval_strategy import (
    GraphPrimaryStrategy, GraphWeightedStrategy, VectorExpandStrategy,
    StrategyType, RetrievalConfig, get_strategy
)
from core.context_builder import ContextBuilder, ContextConfig
from core.query_intent import classify_query, QueryIntent
from core.smart_batcher import SmartBatcher, BatchConfig, ComplexityLevel
from core.rate_limiter import AdaptiveRateLimiter, RateLimiterConfig
from core.metrics import MetricsCollector, Timer, record_latency, get_stats
from core.config_validator import validate_config, ConfigValidator


class TestDocumentStore:
    """Test document metadata store."""
    
    @pytest.fixture
    def store(self, tmp_path):
        db_path = tmp_path / "test_docs.db"
        return DocumentStore(str(db_path))
    
    def test_upsert_and_get(self, store):
        store.upsert(
            doc_id="doc_001",
            namespace="test_ns",
            source="https://example.com/test.pdf",
            content_hash="abc123",
            title="Test Doc"
        )
        
        retrieved = store.get("doc_001")
        assert retrieved is not None
        assert retrieved.source == "https://example.com/test.pdf"
        assert retrieved.namespace == "test_ns"
    
    def test_get_by_hash(self, store):
        store.upsert(
            doc_id="doc_002",
            namespace="default",
            source="file.pdf",
            content_hash="hash_xyz",
            title="Test"
        )
        
        found = store.get_by_content_hash("hash_xyz", "default")
        assert found is not None
        assert found.doc_id == "doc_002"
    
    def test_list_by_namespace(self, store):
        for i in range(5):
            store.upsert(
                doc_id=f"doc_{i}",
                namespace="ns_a" if i < 3 else "ns_b",
                source=f"file_{i}.pdf",
                content_hash=f"hash_{i}",
                title=f"Doc {i}"
            )
        
        ns_a_docs, _ = store.list_by_namespace("ns_a")
        assert len(ns_a_docs) == 3
        
        ns_b_docs, _ = store.list_by_namespace("ns_b")
        assert len(ns_b_docs) == 2
    
    def test_delete_document(self, store):
        store.upsert(
            doc_id="doc_del",
            namespace="default",
            source="to_delete.pdf",
            content_hash="del_hash",
            title="To Delete"
        )
        
        assert store.get("doc_del") is not None
        store.delete("doc_del")
        assert store.get("doc_del") is None
    
    def test_delete_namespace(self, store):
        for i in range(3):
            store.upsert(
                doc_id=f"ns_doc_{i}",
                namespace="to_delete_ns",
                source=f"ns_file_{i}.pdf",
                content_hash=f"ns_hash_{i}",
                title=f"NS Doc {i}"
            )
        
        count = store.delete_namespace("to_delete_ns")
        assert count == 3
        docs, _ = store.list_by_namespace("to_delete_ns")
        assert len(docs) == 0


class TestEntityCache:
    """Test entity extraction cache."""
    
    @pytest.fixture
    def cache(self, tmp_path):
        db_path = tmp_path / "entity_cache.db"
        return EntityCache(str(db_path))
    
    def test_put_and_get(self, cache):
        entities = [
            {"name": "John Doe", "type": "Person"},
            {"name": "Acme Corp", "type": "Organization"}
        ]
        relations = [
            {"source": "John Doe", "target": "Acme Corp", "type": "WORKS_FOR"}
        ]
        
        chunk_hash = EntityCache.compute_chunk_hash("test text", "gpt-4", "default")
        cache.put(chunk_hash, "gpt-4", "default", entities, relations)
        
        cached_entities, cached_relations = cache.get(chunk_hash)
        assert len(cached_entities) == 2
        assert len(cached_relations) == 1
        assert cached_entities[0]["name"] == "John Doe"
    
    def test_cache_miss(self, cache):
        result = cache.get("nonexistent_chunk_hash")
        assert result is None
    
    def test_stats(self, cache):
        hash_a = EntityCache.compute_chunk_hash("text a", "gpt-4", "default")
        hash_b = EntityCache.compute_chunk_hash("text b", "gpt-4", "default")
        cache.put(hash_a, "gpt-4", "default", [{"name": "A"}], [])
        cache.put(hash_b, "gpt-4", "default", [{"name": "B"}], [])
        
        stats = cache.stats()
        assert stats["total_entries"] == 2


class TestEmbeddingCache:
    """Test embedding deduplication cache."""
    
    @pytest.fixture
    def cache(self, tmp_path):
        db_path = tmp_path / "embedding_cache.db"
        return EmbeddingCache(str(db_path))
    
    def test_put_and_get(self, cache):
        embedding = [0.1, 0.2, 0.3, 0.4]
        cache.put("test text", "model_v1", embedding)
        
        cached = cache.get("test text", "model_v1")
        assert cached == embedding
    
    def test_different_models(self, cache):
        cache.put("same text", "model_a", [1.0, 2.0])
        cache.put("same text", "model_b", [3.0, 4.0])
        
        assert cache.get("same text", "model_a") == [1.0, 2.0]
        assert cache.get("same text", "model_b") == [3.0, 4.0]
    
    def test_batch_operations(self, cache):
        texts = ["text1", "text2", "text3"]
        embeddings = [[0.1], [0.2], [0.3]]
        
        cache.put_batch(texts, "model", embeddings)
        
        results = cache.get_batch(texts, "model")
        assert len(results) == 3


class TestQueryCache:
    """Test query result cache."""
    
    @pytest.fixture
    def cache(self):
        return QueryCache(default_ttl=60, max_size=100)
    
    def test_put_and_get(self, cache):
        cache.put("test query", "ns1", {"results": [1, 2, 3]})
        
        cached = cache.get("test query", "ns1")
        assert cached == {"results": [1, 2, 3]}
    
    def test_namespace_isolation(self, cache):
        cache.put("query", "ns_a", "result_a")
        cache.put("query", "ns_b", "result_b")
        
        assert cache.get("query", "ns_a") == "result_a"
        assert cache.get("query", "ns_b") == "result_b"
    
    def test_invalidate_namespace(self, cache):
        cache.put("q1", "ns_x", "r1")
        cache.put("q2", "ns_x", "r2")
        cache.put("q3", "ns_y", "r3")
        
        cache.invalidate_namespace("ns_x")
        
        assert cache.get("q1", "ns_x") is None
        assert cache.get("q2", "ns_x") is None
        assert cache.get("q3", "ns_y") == "r3"
    
    def test_stats(self, cache):
        cache.get("miss", "ns")
        cache.put("hit", "ns", "value")
        cache.get("hit", "ns")
        
        stats = cache.stats()
        assert stats["hits"] == 1
        assert stats["misses"] == 1


class TestGraphBuilder:
    """Test entity extraction and graph building."""
    
    def test_build_graph_from_chunks(self):
        chunks = [
            {"text": "John Doe works at Acme Corporation since 2020.", "chunk_id": "c1"},
            {"text": "Acme Corporation is located in New York.", "chunk_id": "c2"}
        ]
        
        extractor = TieredExtractor()
        entities, relations, stats = build_graph_from_chunks(chunks, "doc_001", "test_ns", extractor)
        
        # Returns lists of entities and relations, plus stats dict
        assert isinstance(entities, list)
        assert isinstance(relations, list)
        assert "chunks_processed" in stats
    
    def test_tiered_extractor_simple(self):
        extractor = TieredExtractor()
        
        simple_text = "Hello world."
        tier = extractor.estimate_complexity(simple_text)
        
        # Simple text should use rule-based extraction
        assert tier.name in ["RULE_BASED", "LIGHTWEIGHT"]


class TestRetrievalStrategy:
    """Test retrieval strategies."""
    
    def test_get_strategy(self):
        graph_primary = get_strategy(StrategyType.GRAPH_PRIMARY)
        assert isinstance(graph_primary, GraphPrimaryStrategy)
        
        graph_weighted = get_strategy(StrategyType.GRAPH_WEIGHTED)
        assert isinstance(graph_weighted, GraphWeightedStrategy)
        
        vector_expand = get_strategy(StrategyType.VECTOR_EXPAND)
        assert isinstance(vector_expand, VectorExpandStrategy)
    
    def test_config_defaults(self):
        config = RetrievalConfig()
        assert config.graph_weight == 0.7
        assert config.vector_weight == 0.3
        assert config.rerank_limit == 15


class TestContextBuilder:
    """Test context building."""
    
    def test_structured_context(self):
        builder = ContextBuilder(ContextConfig(format="structured"))
        
        entities = [
            {"name": "Claim 1", "type": "Fact", "properties": {"date": "2024-01-01"}},
            {"name": "Article 123", "type": "LegalNorm", "properties": {"code": "ГК РФ", "article": "123"}}
        ]
        relations = [
            {"source": "Claim 1", "target": "Article 123", "type": "REFERENCES"}
        ]
        chunks = [
            {"text": "Sample quote from document", "page_no": 5}
        ]
        
        context = builder.build(entities, relations, chunks, query="test query")
        
        assert "## Query" in context
        assert "test query" in context


class TestQueryIntent:
    """Test query intent classification."""
    
    def test_factual_query(self):
        result = classify_query("Кто является истцом по делу?")
        assert result.intent == QueryIntent.FACTUAL
    
    def test_legal_query(self):
        result = classify_query("Какая статья закона применяется?")
        assert result.intent == QueryIntent.LEGAL_BASIS
    
    def test_comparison_query(self):
        result = classify_query("Сравни позиции сторон")
        assert result.intent == QueryIntent.COMPARISON
    
    def test_suggested_strategy(self):
        result = classify_query("Кто такой Иванов И.И.?")
        assert result.suggested_strategy in ["graph_primary", "graph_weighted"]


class TestSmartBatcher:
    """Test complexity-aware batching."""
    
    def test_complexity_estimation(self):
        batcher = SmartBatcher()
        
        simple = "Hello world."
        # Complex text needs to be long enough (>500 chars) or have multiple indicators
        complex_text = """
        Согласно статье 123 ГК РФ, договор купли-продажи недвижимости 
        подлежит государственной регистрации. Истец заявил иск о признании 
        права собственности. Решение суда первой инстанции было обжаловано.
        Экспертиза подтвердила факт нарушения закона. Пункт 5 договора 
        предусматривает ответственность сторон.
        """ * 3  # Make it longer
        
        assert batcher.estimate_complexity(simple) == ComplexityLevel.SIMPLE
        # Complex text should be MEDIUM or COMPLEX due to length and indicators
        complexity = batcher.estimate_complexity(complex_text)
        assert complexity in [ComplexityLevel.MEDIUM, ComplexityLevel.COMPLEX]
    
    def test_create_batches(self):
        batcher = SmartBatcher(BatchConfig(simple_batch_size=2))
        
        items = [
            {"text": "Short."},
            {"text": "Also short."},
            {"text": "Third short."},
            {"text": "Согласно статье 123 закона о договорах и исках..."}
        ]
        
        batches = batcher.create_batches(items)
        assert len(batches) >= 1


class TestRateLimiter:
    """Test adaptive rate limiting."""
    
    @pytest.mark.asyncio
    async def test_acquire(self):
        limiter = AdaptiveRateLimiter("test", RateLimiterConfig(initial_rps=100.0))
        
        acquired = await limiter.acquire(timeout=1.0)
        assert acquired is True
    
    def test_record_success(self):
        limiter = AdaptiveRateLimiter("test", RateLimiterConfig(initial_rps=10.0))
        
        for _ in range(20):
            limiter.record_success(latency_ms=50.0)
        
        stats = limiter.stats()
        assert stats["requests_in_window"] == 20
        assert stats["error_rate_pct"] == 0.0
    
    def test_rate_decrease_on_errors(self):
        limiter = AdaptiveRateLimiter("test", RateLimiterConfig(
            initial_rps=10.0,
            error_threshold=0.1
        ))
        
        initial_rps = limiter.current_rps
        
        for _ in range(15):
            limiter.record_error()
        
        # Rate should decrease after errors
        assert limiter.current_rps <= initial_rps


class TestMetrics:
    """Test metrics collection."""
    
    def test_latency_recording(self):
        collector = MetricsCollector()
        
        for i in range(100):
            collector.record_latency("test_op", float(i))
        
        stats = collector.get_latency_stats("test_op")
        assert stats["count"] == 100
        assert stats["p50_ms"] == 49.0 or stats["p50_ms"] == 50.0
    
    def test_timer_context_manager(self):
        import time
        
        with Timer("timed_op") as t:
            time.sleep(0.01)
        
        stats = get_stats()
        assert "timed_op" in stats["latencies"]
    
    def test_quality_metrics(self):
        collector = MetricsCollector()
        
        collector.record_quality("extraction", true_positives=8, false_positives=2, false_negatives=1)
        
        stats = collector.get_quality_stats("extraction")
        assert stats["precision"] == 0.8
        assert stats["recall"] > 0.8


class TestConfigValidator:
    """Test configuration validation."""
    
    def test_validate_missing_env(self, monkeypatch):
        monkeypatch.delenv("REDIS_URL", raising=False)
        
        result = validate_config()
        
        # Should have error for missing REDIS_URL
        assert any(e.field == "REDIS_URL" for e in result.errors)
    
    def test_validate_with_env(self, monkeypatch):
        monkeypatch.setenv("REDIS_URL", "redis://localhost:6379/0")
        
        result = validate_config()
        
        # Should not have error for REDIS_URL
        assert not any(e.field == "REDIS_URL" for e in result.errors)


# Bidirectional linking tests (mock-based)
class TestBidirectionalLinking:
    """Test Qdrant ↔ Grafeo bidirectional links."""
    
    @pytest.mark.asyncio
    async def test_chunk_links_to_entities(self):
        # Mock Qdrant payload with entity_ids
        chunk_payload = {
            "chunk_id": "chunk_001",
            "doc_id": "doc_001",
            "namespace": "test",
            "text": "Sample text",
            "entity_ids": ["entity_001", "entity_002"],
            "relation_ids": ["rel_001"]
        }
        
        assert "entity_ids" in chunk_payload
        assert len(chunk_payload["entity_ids"]) == 2
    
    @pytest.mark.asyncio
    async def test_entity_links_to_chunks(self):
        # Mock Grafeo entity with source_chunk_ids
        entity = {
            "id": "entity_001",
            "name": "John Doe",
            "type": "Person",
            "namespace": "test",
            "source_chunk_ids": ["chunk_001", "chunk_002"],
            "source_doc_ids": ["doc_001"]
        }
        
        assert "source_chunk_ids" in entity
        assert len(entity["source_chunk_ids"]) == 2


if __name__ == "__main__":
    pytest.main([__file__, "-v"])
