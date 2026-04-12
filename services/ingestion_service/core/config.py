# core/config.py
# -*- coding: utf-8 -*-
import os
import yaml
from pathlib import Path
from dataclasses import dataclass, field
import logging

_LOG = logging.getLogger("config")

@dataclass
class ServerSettings:
    port: int = 8888
    grpc_port: int = 50052
    api_key: str = ""

@dataclass
class RedisSettings:
    url: str = "redis://localhost:6380/0"

@dataclass
class InferenceHubSettings:
    url: str = "localhost:50051"

@dataclass
class StorageSettings:
    upload_dir: str = "/app/data/uploads"
    results_dir: str = "/app/data/results"
    retention_days: int = 7

@dataclass
class QdrantSettings:
    url: str = "http://localhost:6333"
    collection_prefix: str = "project_"
    default_vector_size: int = 1024
    distance: str = "Cosine"

@dataclass
class GrafeoSettings:
    url: str = "http://localhost:7687"
    timeout: float = 30.0

@dataclass
class GraphSettings:
    schema: str = "default"
    lightweight_model: str = "gpt-4o-mini"
    heavy_model: str = "gpt-4o"
    use_llm_by_default: bool = False
    complexity_threshold_simple: int = 500
    complexity_threshold_medium: int = 2000

@dataclass
class CacheSettings:
    entity_cache_path: str = "/app/data/entity_cache.db"
    embedding_cache_path: str = "/app/data/embedding_cache.db"
    query_cache_ttl: int = 300
    max_cache_size_mb: int = 500

@dataclass
class MetricsSettings:
    enabled: bool = True
    latency_buckets: list = field(default_factory=lambda: [0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0])
    track_quality: bool = True

@dataclass
class ReliabilitySettings:
    lock_ttl: int = 300
    lock_timeout: int = 30
    saga_retention_hours: int = 24
    retry_max_attempts: int = 3
    retry_base_delay: float = 1.0
    circuit_breaker_threshold: int = 5
    circuit_breaker_timeout: int = 60

@dataclass
class Settings:
    server: ServerSettings = field(default_factory=ServerSettings)
    redis: RedisSettings = field(default_factory=RedisSettings)
    inference_hub: InferenceHubSettings = field(default_factory=InferenceHubSettings)
    storage: StorageSettings = field(default_factory=StorageSettings)
    qdrant: QdrantSettings = field(default_factory=QdrantSettings)
    grafeo: GrafeoSettings = field(default_factory=GrafeoSettings)
    graph: GraphSettings = field(default_factory=GraphSettings)
    cache: CacheSettings = field(default_factory=CacheSettings)
    metrics: MetricsSettings = field(default_factory=MetricsSettings)
    reliability: ReliabilitySettings = field(default_factory=ReliabilitySettings)

def load_config() -> Settings:
    config_path = Path(__file__).parent.parent / "config.yaml"
    
    settings = Settings()
    if config_path.exists():
        try:
            with open(config_path, "r", encoding="utf-8") as f:
                data = yaml.safe_load(f) or {}
                
            if "server" in data:
                settings.server.port = data["server"].get("port", settings.server.port)
                settings.server.grpc_port = data["server"].get("grpc_port", settings.server.grpc_port)
                settings.server.api_key = data["server"].get("api_key", settings.server.api_key)
                
            if "redis" in data:
                settings.redis.url = data["redis"].get("url", settings.redis.url)
                
            if "inference_hub" in data:
                settings.inference_hub.url = data["inference_hub"].get("url", settings.inference_hub.url)
                
            if "storage" in data:
                settings.storage.upload_dir = data["storage"].get("upload_dir", settings.storage.upload_dir)
                settings.storage.results_dir = data["storage"].get("results_dir", settings.storage.results_dir)
                settings.storage.retention_days = data["storage"].get("retention_days", settings.storage.retention_days)
            
            if "qdrant" in data:
                settings.qdrant.url = data["qdrant"].get("url", settings.qdrant.url)
                settings.qdrant.collection_prefix = data["qdrant"].get("collection_prefix", settings.qdrant.collection_prefix)
                settings.qdrant.default_vector_size = data["qdrant"].get("default_vector_size", settings.qdrant.default_vector_size)
                settings.qdrant.distance = data["qdrant"].get("distance", settings.qdrant.distance)
            
            if "grafeo" in data:
                settings.grafeo.url = data["grafeo"].get("url", settings.grafeo.url)
                settings.grafeo.timeout = data["grafeo"].get("timeout", settings.grafeo.timeout)
            
            if "graph" in data:
                settings.graph.schema = data["graph"].get("schema", settings.graph.schema)
                settings.graph.lightweight_model = data["graph"].get("lightweight_model", settings.graph.lightweight_model)
                settings.graph.heavy_model = data["graph"].get("heavy_model", settings.graph.heavy_model)
                settings.graph.use_llm_by_default = data["graph"].get("use_llm_by_default", settings.graph.use_llm_by_default)
                settings.graph.complexity_threshold_simple = data["graph"].get("complexity_threshold_simple", settings.graph.complexity_threshold_simple)
                settings.graph.complexity_threshold_medium = data["graph"].get("complexity_threshold_medium", settings.graph.complexity_threshold_medium)
            
            if "cache" in data:
                settings.cache.entity_cache_path = data["cache"].get("entity_cache_path", settings.cache.entity_cache_path)
                settings.cache.embedding_cache_path = data["cache"].get("embedding_cache_path", settings.cache.embedding_cache_path)
                settings.cache.query_cache_ttl = data["cache"].get("query_cache_ttl", settings.cache.query_cache_ttl)
                settings.cache.max_cache_size_mb = data["cache"].get("max_cache_size_mb", settings.cache.max_cache_size_mb)
            
            if "metrics" in data:
                settings.metrics.enabled = data["metrics"].get("enabled", settings.metrics.enabled)
                settings.metrics.latency_buckets = data["metrics"].get("latency_buckets", settings.metrics.latency_buckets)
                settings.metrics.track_quality = data["metrics"].get("track_quality", settings.metrics.track_quality)
            
            if "reliability" in data:
                settings.reliability.lock_ttl = data["reliability"].get("lock_ttl", settings.reliability.lock_ttl)
                settings.reliability.lock_timeout = data["reliability"].get("lock_timeout", settings.reliability.lock_timeout)
                settings.reliability.saga_retention_hours = data["reliability"].get("saga_retention_hours", settings.reliability.saga_retention_hours)
                settings.reliability.retry_max_attempts = data["reliability"].get("retry_max_attempts", settings.reliability.retry_max_attempts)
                settings.reliability.retry_base_delay = data["reliability"].get("retry_base_delay", settings.reliability.retry_base_delay)
                settings.reliability.circuit_breaker_threshold = data["reliability"].get("circuit_breaker_threshold", settings.reliability.circuit_breaker_threshold)
                settings.reliability.circuit_breaker_timeout = data["reliability"].get("circuit_breaker_timeout", settings.reliability.circuit_breaker_timeout)
                
        except Exception as e:
            _LOG.error(f"Failed to load config.yaml: {e}")

    # Same config.toml as ZeroClaw daemon ([memory.project].inference_hub_grpc)
    try:
        from core.zeroclaw_config import read_inference_hub_grpc_from_zeroclaw

        zc_hub = read_inference_hub_grpc_from_zeroclaw()
        if zc_hub:
            settings.inference_hub.url = zc_hub
    except Exception as e:  # pragma: no cover
        _LOG.warning("zeroclaw_config_merge_failed error=%s", e)

    # ENV Overrides
    settings.server.port = int(os.environ.get("INGEST_PORT", settings.server.port))
    settings.server.grpc_port = int(os.environ.get("INGEST_GRPC_PORT", settings.server.grpc_port))
    settings.server.api_key = os.environ.get("INGEST_API_KEY", settings.server.api_key)
    settings.redis.url = os.environ.get("REDIS_URL", settings.redis.url)
    # Deployment override (wins over ZeroClaw config file)
    settings.inference_hub.url = os.environ.get("EMBEDDING_HUB_URL", settings.inference_hub.url)
    settings.qdrant.url = os.environ.get("QDRANT_URL", settings.qdrant.url)
    settings.grafeo.url = os.environ.get("GRAFEO_URL", settings.grafeo.url)

    # Convert Windows local paths if running outside docker
    if os.name == 'nt' and settings.storage.upload_dir.startswith("/app"):
        base = Path(__file__).parent.parent.absolute()
        settings.storage.upload_dir = str(base / "data" / "uploads")
        settings.storage.results_dir = str(base / "data" / "results")
        settings.cache.entity_cache_path = str(base / "data" / "entity_cache.db")
        settings.cache.embedding_cache_path = str(base / "data" / "embedding_cache.db")

    return settings

settings = load_config()
