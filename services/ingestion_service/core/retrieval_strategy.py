# core/retrieval_strategy.py
# -*- coding: utf-8 -*-
"""
Retrieval strategies: graph_primary, graph_weighted, vector_expand.
Implements Graph-First Retrieval for reduced reranker load.
"""
import logging
from typing import List, Dict, Any, Optional
from dataclasses import dataclass
from enum import Enum, auto
from abc import ABC, abstractmethod

_LOG = logging.getLogger("retrieval_strategy")


class StrategyType(Enum):
    GRAPH_PRIMARY = auto()
    GRAPH_WEIGHTED = auto()
    VECTOR_EXPAND = auto()
    HYBRID = auto()


@dataclass
class RetrievalConfig:
    graph_weight: float = 0.7
    vector_weight: float = 0.3
    max_graph_results: int = 20
    max_vector_results: int = 50
    rerank_limit: int = 15
    score_threshold: float = 0.5


@dataclass
class RetrievalResult:
    chunk_id: str
    text: str
    score: float
    source: str
    doc_id: Optional[str] = None
    page_no: Optional[int] = None
    entity_ids: List[str] = None
    metadata: Dict[str, Any] = None


class RetrievalStrategy(ABC):
    def __init__(self, config: RetrievalConfig = None):
        self.config = config or RetrievalConfig()

    @abstractmethod
    async def retrieve(
        self,
        query: str,
        namespace: str,
        qdrant_client=None,
        grafeo_client=None,
        embedding_fn=None,
        **kwargs
    ) -> List[RetrievalResult]:
        pass


class GraphPrimaryStrategy(RetrievalStrategy):
    """
    Graph-first retrieval: query graph for structured facts,
    then expand with targeted vector search.
    """
    
    async def retrieve(
        self,
        query: str,
        namespace: str,
        qdrant_client=None,
        grafeo_client=None,
        embedding_fn=None,
        **kwargs
    ) -> List[RetrievalResult]:
        results = []
        entity_ids_seen = set()
        
        if grafeo_client:
            try:
                entities = await grafeo_client.get_entities_by_namespace(
                    namespace, limit=self.config.max_graph_results
                )
                
                for entity in entities:
                    if entity.id in entity_ids_seen:
                        continue
                    entity_ids_seen.add(entity.id)
                    
                    for chunk_id in entity.source_chunk_ids[:3]:
                        results.append(RetrievalResult(
                            chunk_id=chunk_id,
                            text=f"[{entity.type}] {entity.name}",
                            score=1.0,
                            source="graph",
                            entity_ids=[entity.id],
                            metadata=entity.properties
                        ))
                
                _LOG.debug(f"Graph retrieval: {len(results)} results from {len(entities)} entities")
            except Exception as e:
                _LOG.warning(f"Graph retrieval failed: {e}")
        
        if qdrant_client and embedding_fn and len(results) < self.config.rerank_limit:
            try:
                query_embedding = await embedding_fn(query)
                vector_results = await qdrant_client.search(
                    namespace=namespace,
                    query_vector=query_embedding,
                    limit=self.config.max_vector_results,
                    score_threshold=self.config.score_threshold
                )
                
                for vr in vector_results:
                    if vr["chunk_id"] not in [r.chunk_id for r in results]:
                        results.append(RetrievalResult(
                            chunk_id=vr["chunk_id"],
                            text=vr["text"],
                            score=vr["score"] * self.config.vector_weight,
                            source="vector",
                            doc_id=vr.get("doc_id"),
                            page_no=vr.get("page_no"),
                            entity_ids=vr.get("entity_ids", []),
                            metadata=vr.get("metadata")
                        ))
                
                _LOG.debug(f"Vector expansion: added {len(vector_results)} results")
            except Exception as e:
                _LOG.warning(f"Vector retrieval failed: {e}")
        
        results.sort(key=lambda r: r.score, reverse=True)
        return results[:self.config.rerank_limit]


class GraphWeightedStrategy(RetrievalStrategy):
    """
    Hybrid retrieval with weighted scoring from both graph and vector.
    """
    
    async def retrieve(
        self,
        query: str,
        namespace: str,
        qdrant_client=None,
        grafeo_client=None,
        embedding_fn=None,
        **kwargs
    ) -> List[RetrievalResult]:
        results_map: Dict[str, RetrievalResult] = {}
        
        if qdrant_client and embedding_fn:
            try:
                query_embedding = await embedding_fn(query)
                vector_results = await qdrant_client.search(
                    namespace=namespace,
                    query_vector=query_embedding,
                    limit=self.config.max_vector_results
                )
                
                for vr in vector_results:
                    results_map[vr["chunk_id"]] = RetrievalResult(
                        chunk_id=vr["chunk_id"],
                        text=vr["text"],
                        score=vr["score"] * self.config.vector_weight,
                        source="vector",
                        doc_id=vr.get("doc_id"),
                        page_no=vr.get("page_no"),
                        entity_ids=vr.get("entity_ids", []),
                        metadata=vr.get("metadata")
                    )
            except Exception as e:
                _LOG.warning(f"Vector retrieval failed: {e}")
        
        if grafeo_client:
            try:
                entities = await grafeo_client.get_entities_by_namespace(
                    namespace, limit=self.config.max_graph_results
                )
                
                for entity in entities:
                    for chunk_id in entity.source_chunk_ids:
                        if chunk_id in results_map:
                            results_map[chunk_id].score += self.config.graph_weight
                            results_map[chunk_id].entity_ids = list(set(
                                (results_map[chunk_id].entity_ids or []) + [entity.id]
                            ))
                        else:
                            results_map[chunk_id] = RetrievalResult(
                                chunk_id=chunk_id,
                                text=f"[{entity.type}] {entity.name}",
                                score=self.config.graph_weight,
                                source="graph",
                                entity_ids=[entity.id]
                            )
            except Exception as e:
                _LOG.warning(f"Graph retrieval failed: {e}")
        
        results = list(results_map.values())
        results.sort(key=lambda r: r.score, reverse=True)
        return results[:self.config.rerank_limit]


class VectorExpandStrategy(RetrievalStrategy):
    """
    Vector-first retrieval with graph expansion for entity context.
    """
    
    async def retrieve(
        self,
        query: str,
        namespace: str,
        qdrant_client=None,
        grafeo_client=None,
        embedding_fn=None,
        **kwargs
    ) -> List[RetrievalResult]:
        results = []
        
        if not qdrant_client or not embedding_fn:
            _LOG.warning("Vector expand strategy requires qdrant_client and embedding_fn")
            return results
        
        try:
            query_embedding = await embedding_fn(query)
            vector_results = await qdrant_client.search(
                namespace=namespace,
                query_vector=query_embedding,
                limit=self.config.max_vector_results
            )
            
            for vr in vector_results:
                result = RetrievalResult(
                    chunk_id=vr["chunk_id"],
                    text=vr["text"],
                    score=vr["score"],
                    source="vector",
                    doc_id=vr.get("doc_id"),
                    page_no=vr.get("page_no"),
                    entity_ids=vr.get("entity_ids", []),
                    metadata=vr.get("metadata")
                )
                
                if grafeo_client and vr.get("entity_ids"):
                    try:
                        for entity_id in vr["entity_ids"][:3]:
                            entity = await grafeo_client.get_entity(entity_id)
                            if entity:
                                result.metadata = result.metadata or {}
                                result.metadata[f"entity_{entity_id}"] = {
                                    "name": entity.name,
                                    "type": entity.type,
                                    "properties": entity.properties
                                }
                    except Exception as e:
                        _LOG.debug(f"Entity expansion failed: {e}")
                
                results.append(result)
        except Exception as e:
            _LOG.warning(f"Vector retrieval failed: {e}")
        
        return results[:self.config.rerank_limit]


def get_strategy(strategy_type: StrategyType, config: RetrievalConfig = None) -> RetrievalStrategy:
    strategies = {
        StrategyType.GRAPH_PRIMARY: GraphPrimaryStrategy,
        StrategyType.GRAPH_WEIGHTED: GraphWeightedStrategy,
        StrategyType.VECTOR_EXPAND: VectorExpandStrategy,
        StrategyType.HYBRID: GraphWeightedStrategy,
    }
    
    strategy_class = strategies.get(strategy_type, GraphPrimaryStrategy)
    return strategy_class(config)
