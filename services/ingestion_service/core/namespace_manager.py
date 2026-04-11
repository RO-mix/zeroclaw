# core/namespace_manager.py
# -*- coding: utf-8 -*-
"""
Namespace/collection management for project knowledge bases.
Coordinates operations across Qdrant and Grafeo.
"""
import logging
from typing import List, Dict, Any, Optional
from dataclasses import dataclass

_LOG = logging.getLogger("namespace_manager")


@dataclass
class NamespaceStats:
    namespace: str
    document_count: int
    chunk_count: int
    node_count: int
    edge_count: int
    created_at: Optional[str] = None
    updated_at: Optional[str] = None


class NamespaceManager:
    def __init__(
        self,
        qdrant_client=None,
        grafeo_client=None,
        document_store=None,
        collection_prefix: str = "project_"
    ):
        self.qdrant = qdrant_client
        self.grafeo = grafeo_client
        self.document_store = document_store
        self.collection_prefix = collection_prefix

    def collection_name(self, namespace: str) -> str:
        return f"{self.collection_prefix}{namespace}"

    async def create_namespace(
        self,
        namespace: str,
        vector_size: int = 1024,
        distance: str = "Cosine"
    ) -> bool:
        success = True
        
        if self.qdrant:
            try:
                await self.qdrant.ensure_collection(namespace, vector_size, distance)
                _LOG.info(f"Created Qdrant collection for namespace {namespace}")
            except Exception as e:
                _LOG.error(f"Failed to create Qdrant collection: {e}")
                success = False
        
        return success

    async def list_namespaces(self) -> List[NamespaceStats]:
        namespaces = []
        
        if self.document_store:
            ns_list = self.document_store.list_namespaces()
            for ns in ns_list:
                stats = NamespaceStats(
                    namespace=ns["namespace"],
                    document_count=ns["document_count"],
                    chunk_count=ns.get("chunk_count", 0),
                    node_count=ns.get("entity_count", 0),
                    edge_count=0,
                    created_at=ns.get("created_at"),
                    updated_at=ns.get("updated_at")
                )
                
                if self.grafeo:
                    try:
                        grafeo_stats = await self.grafeo.get_stats(ns["namespace"])
                        stats.node_count = grafeo_stats.get("node_count", 0)
                        stats.edge_count = grafeo_stats.get("relation_count", 0)
                    except Exception as e:
                        _LOG.warning(f"Failed to get Grafeo stats for {ns['namespace']}: {e}")
                
                namespaces.append(stats)
        
        return namespaces

    async def get_namespace(self, namespace: str) -> Optional[NamespaceStats]:
        namespaces = await self.list_namespaces()
        for ns in namespaces:
            if ns.namespace == namespace:
                return ns
        return None

    async def delete_namespace(self, namespace: str) -> Dict[str, int]:
        results = {
            "documents_deleted": 0,
            "chunks_deleted": 0,
            "entities_deleted": 0,
            "relations_deleted": 0,
        }
        
        if self.document_store:
            results["documents_deleted"] = self.document_store.delete_namespace(namespace)
        
        if self.qdrant:
            try:
                await self.qdrant.delete_collection(namespace)
                _LOG.info(f"Deleted Qdrant collection for namespace {namespace}")
            except Exception as e:
                _LOG.error(f"Failed to delete Qdrant collection: {e}")
        
        if self.grafeo:
            try:
                entity_count, rel_count = await self.grafeo.delete_namespace(namespace)
                results["entities_deleted"] = entity_count
                results["relations_deleted"] = rel_count
                _LOG.info(f"Deleted Grafeo data for namespace {namespace}")
            except Exception as e:
                _LOG.error(f"Failed to delete Grafeo data: {e}")
        
        return results

    async def get_stats(self, namespace: Optional[str] = None) -> Dict[str, Any]:
        if namespace:
            ns_stats = await self.get_namespace(namespace)
            if ns_stats:
                return {
                    "namespace": ns_stats.namespace,
                    "documents": ns_stats.document_count,
                    "chunks": ns_stats.chunk_count,
                    "nodes": ns_stats.node_count,
                    "edges": ns_stats.edge_count,
                }
            return {"error": f"Namespace {namespace} not found"}
        
        namespaces = await self.list_namespaces()
        total_docs = sum(ns.document_count for ns in namespaces)
        total_chunks = sum(ns.chunk_count for ns in namespaces)
        total_nodes = sum(ns.node_count for ns in namespaces)
        total_edges = sum(ns.edge_count for ns in namespaces)
        
        return {
            "namespace_count": len(namespaces),
            "total_documents": total_docs,
            "total_chunks": total_chunks,
            "total_nodes": total_nodes,
            "total_edges": total_edges,
            "namespaces": [
                {
                    "namespace": ns.namespace,
                    "documents": ns.document_count,
                    "chunks": ns.chunk_count,
                    "nodes": ns.node_count,
                }
                for ns in namespaces
            ]
        }

    async def health_check(self) -> Dict[str, bool]:
        health = {
            "document_store": self.document_store is not None,
            "qdrant": False,
            "grafeo": False,
        }
        
        if self.qdrant:
            try:
                health["qdrant"] = await self.qdrant.health_check()
            except Exception:
                pass
        
        if self.grafeo:
            try:
                health["grafeo"] = await self.grafeo.health_check()
            except Exception:
                pass
        
        return health
