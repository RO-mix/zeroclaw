# core/__init__.py
from .config import settings
from .document_store import DocumentStore, DocumentRecord, generate_doc_id
from .document_lock import DocumentLock, MockDocumentLock, LockAcquisitionError
from .entity_cache import EntityCache
from .embedding_cache import EmbeddingCache
from .query_cache import QueryCache
from .graph_builder import (
    TieredExtractor, RuleBasedExtractor, LLMExtractor,
    Entity, Relation, ExtractionTier, build_graph_from_chunks, slug
)
from .saga_recovery import IngestionSaga, SagaStep, SagaStatus
from .retry import (
    with_retry, CircuitBreaker, CircuitBreakerConfig, CircuitOpenError,
    qdrant_circuit, grafeo_circuit, inference_circuit
)
from .rate_limiter import (
    AdaptiveRateLimiter, RateLimiterConfig,
    llm_limiter, embedding_limiter, qdrant_limiter, grafeo_limiter
)
from .smart_batcher import SmartBatcher, BatchConfig, ComplexityLevel
from .namespace_manager import NamespaceManager, NamespaceStats
from .retrieval_strategy import (
    RetrievalStrategy, GraphPrimaryStrategy, GraphWeightedStrategy, VectorExpandStrategy,
    StrategyType, RetrievalConfig, RetrievalResult, get_strategy
)
from .context_builder import ContextBuilder, ContextConfig
from .query_intent import QueryIntentClassifier, QueryIntent, IntentResult, classify_query
from .metrics import (
    MetricsCollector, LatencyMetrics, QualityMetrics, Timer,
    record_latency, increment, record_quality, get_stats
)
from .config_validator import ConfigValidator, ValidationResult, validate_config, fail_fast_if_invalid
from .hasher import get_file_hash, get_url_hash

__all__ = [
    # Config
    "settings",
    # Document management
    "DocumentStore", "DocumentRecord", "generate_doc_id",
    "DocumentLock", "MockDocumentLock", "LockAcquisitionError",
    # Caching
    "EntityCache", "EmbeddingCache", "QueryCache",
    # Graph building
    "TieredExtractor", "RuleBasedExtractor", "LLMExtractor",
    "Entity", "Relation", "ExtractionTier", "build_graph_from_chunks", "slug",
    # Reliability
    "IngestionSaga", "SagaStep", "SagaStatus",
    "with_retry", "CircuitBreaker", "CircuitBreakerConfig", "CircuitOpenError",
    "qdrant_circuit", "grafeo_circuit", "inference_circuit",
    # Rate limiting
    "AdaptiveRateLimiter", "RateLimiterConfig",
    "llm_limiter", "embedding_limiter", "qdrant_limiter", "grafeo_limiter",
    # Batching
    "SmartBatcher", "BatchConfig", "ComplexityLevel",
    # Namespace
    "NamespaceManager", "NamespaceStats",
    # Retrieval
    "RetrievalStrategy", "GraphPrimaryStrategy", "GraphWeightedStrategy", "VectorExpandStrategy",
    "StrategyType", "RetrievalConfig", "RetrievalResult", "get_strategy",
    # Context
    "ContextBuilder", "ContextConfig",
    # Query intent
    "QueryIntentClassifier", "QueryIntent", "IntentResult", "classify_query",
    # Metrics
    "MetricsCollector", "LatencyMetrics", "QualityMetrics", "Timer",
    "record_latency", "increment", "record_quality", "get_stats",
    # Validation
    "ConfigValidator", "ValidationResult", "validate_config", "fail_fast_if_invalid",
    # Utils
    "get_file_hash", "get_url_hash",
]
