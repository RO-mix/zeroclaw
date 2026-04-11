# core/grafeo_client.py
# -*- coding: utf-8 -*-
"""
Grafeo REST client with batch operations and bidirectional linking support.
Entities store source_chunk_ids and source_doc_ids for linking back to Qdrant.
"""
import logging
import json
import asyncio
from typing import List, Dict, Any, Optional, Tuple
from dataclasses import dataclass, field, asdict
import aiohttp

_LOG = logging.getLogger("grafeo_client")


@dataclass
class GrafeoEntity:
    id: str
    name: str
    type: str
    namespace: str
    source_chunk_ids: List[str] = field(default_factory=list)
    source_doc_ids: List[str] = field(default_factory=list)
    properties: Dict[str, Any] = field(default_factory=dict)

    def to_dict(self) -> Dict[str, Any]:
        return asdict(self)


@dataclass
class GrafeoRelation:
    id: str
    source_id: str
    target_id: str
    relation_type: str
    source_chunk_ids: List[str] = field(default_factory=list)
    properties: Dict[str, Any] = field(default_factory=dict)

    def to_dict(self) -> Dict[str, Any]:
        return asdict(self)


class GrafeoClient:
    BATCH_SIZE = 50
    
    def __init__(
        self,
        url: str = None,
        timeout: float = 30.0
    ):
        if url is None:
            from core.config import settings
            url = settings.grafeo.url
        self.base_url = url.rstrip("/")
        self.timeout = aiohttp.ClientTimeout(total=timeout)
        self._session: Optional[aiohttp.ClientSession] = None

    async def _get_session(self) -> aiohttp.ClientSession:
        if self._session is None or self._session.closed:
            self._session = aiohttp.ClientSession(timeout=self.timeout)
        return self._session

    async def _execute_cypher(self, query: str, params: Dict[str, Any] = None) -> Dict:
        session = await self._get_session()
        endpoint = f"{self.base_url}/cypher"
        
        payload = {"query": query}
        if params:
            payload["params"] = params
        
        try:
            async with session.post(endpoint, json=payload) as resp:
                if resp.status != 200:
                    text = await resp.text()
                    _LOG.error(f"Cypher query failed: {resp.status} - {text}")
                    return {"columns": [], "rows": []}
                return await resp.json()
        except Exception as e:
            _LOG.error(f"Cypher execution error: {e}")
            return {"columns": [], "rows": []}

    async def create_entity(self, entity: GrafeoEntity) -> bool:
        chunks_str = "|".join(entity.source_chunk_ids)
        docs_str = "|".join(entity.source_doc_ids)
        props_json = json.dumps(entity.properties)
        
        query = """
        MERGE (n:Entity {id: $id})
        SET n.name = $name,
            n.type = $type,
            n.namespace = $namespace,
            n.source_chunk_ids = $chunks,
            n.source_doc_ids = $docs,
            n.properties = $props
        RETURN n.id
        """
        
        result = await self._execute_cypher(query, {
            "id": entity.id,
            "name": entity.name,
            "type": entity.type,
            "namespace": entity.namespace,
            "chunks": chunks_str,
            "docs": docs_str,
            "props": props_json
        })
        
        return len(result.get("rows", [])) > 0

    async def create_relation(self, relation: GrafeoRelation) -> bool:
        chunks_str = "|".join(relation.source_chunk_ids)
        props_json = json.dumps(relation.properties)
        
        query = """
        MATCH (a:Entity {id: $source_id})
        MATCH (b:Entity {id: $target_id})
        MERGE (a)-[r:RELATION {id: $id}]->(b)
        SET r.type = $rel_type,
            r.source_chunk_ids = $chunks,
            r.properties = $props
        RETURN r.id
        """
        
        result = await self._execute_cypher(query, {
            "id": relation.id,
            "source_id": relation.source_id,
            "target_id": relation.target_id,
            "rel_type": relation.relation_type,
            "chunks": chunks_str,
            "props": props_json
        })
        
        return len(result.get("rows", [])) > 0

    async def batch_create_entities(
        self,
        entities: List[GrafeoEntity]
    ) -> Tuple[int, int]:
        success = 0
        failed = 0
        
        for i in range(0, len(entities), self.BATCH_SIZE):
            batch = entities[i:i + self.BATCH_SIZE]
            tasks = [self.create_entity(e) for e in batch]
            results = await asyncio.gather(*tasks, return_exceptions=True)
            
            for r in results:
                if isinstance(r, Exception):
                    failed += 1
                    _LOG.error(f"Entity creation failed: {r}")
                elif r:
                    success += 1
                else:
                    failed += 1
        
        return success, failed

    async def batch_create_relations(
        self,
        relations: List[GrafeoRelation]
    ) -> Tuple[int, int]:
        success = 0
        failed = 0
        
        for i in range(0, len(relations), self.BATCH_SIZE):
            batch = relations[i:i + self.BATCH_SIZE]
            tasks = [self.create_relation(r) for r in batch]
            results = await asyncio.gather(*tasks, return_exceptions=True)
            
            for r in results:
                if isinstance(r, Exception):
                    failed += 1
                elif r:
                    success += 1
                else:
                    failed += 1
        
        return success, failed

    async def get_entity(self, entity_id: str) -> Optional[GrafeoEntity]:
        query = """
        MATCH (n:Entity {id: $id})
        RETURN n.id, n.name, n.type, n.namespace, n.source_chunk_ids, n.source_doc_ids, n.properties
        """
        
        result = await self._execute_cypher(query, {"id": entity_id})
        rows = result.get("rows", [])
        
        if not rows:
            return None
        
        row = rows[0]
        return GrafeoEntity(
            id=row[0],
            name=row[1],
            type=row[2],
            namespace=row[3],
            source_chunk_ids=row[4].split("|") if row[4] else [],
            source_doc_ids=row[5].split("|") if row[5] else [],
            properties=json.loads(row[6]) if row[6] else {}
        )

    async def get_entities_by_chunk(self, chunk_id: str) -> List[GrafeoEntity]:
        query = """
        MATCH (n:Entity)
        WHERE n.source_chunk_ids CONTAINS $chunk_id
        RETURN n.id, n.name, n.type, n.namespace, n.source_chunk_ids, n.source_doc_ids, n.properties
        """
        
        result = await self._execute_cypher(query, {"chunk_id": chunk_id})
        entities = []
        
        for row in result.get("rows", []):
            entities.append(GrafeoEntity(
                id=row[0],
                name=row[1],
                type=row[2],
                namespace=row[3],
                source_chunk_ids=row[4].split("|") if row[4] else [],
                source_doc_ids=row[5].split("|") if row[5] else [],
                properties=json.loads(row[6]) if row[6] else {}
            ))
        
        return entities

    async def get_entities_by_namespace(
        self,
        namespace: str,
        entity_type: Optional[str] = None,
        limit: int = 100
    ) -> List[GrafeoEntity]:
        if entity_type:
            query = """
            MATCH (n:Entity {namespace: $namespace, type: $type})
            RETURN n.id, n.name, n.type, n.namespace, n.source_chunk_ids, n.source_doc_ids, n.properties
            LIMIT $limit
            """
            params = {"namespace": namespace, "type": entity_type, "limit": limit}
        else:
            query = """
            MATCH (n:Entity {namespace: $namespace})
            RETURN n.id, n.name, n.type, n.namespace, n.source_chunk_ids, n.source_doc_ids, n.properties
            LIMIT $limit
            """
            params = {"namespace": namespace, "limit": limit}
        
        result = await self._execute_cypher(query, params)
        entities = []
        
        for row in result.get("rows", []):
            entities.append(GrafeoEntity(
                id=row[0],
                name=row[1],
                type=row[2],
                namespace=row[3],
                source_chunk_ids=row[4].split("|") if row[4] else [],
                source_doc_ids=row[5].split("|") if row[5] else [],
                properties=json.loads(row[6]) if row[6] else {}
            ))
        
        return entities

    async def delete_entity(self, entity_id: str) -> bool:
        query = """
        MATCH (n:Entity {id: $id})
        DETACH DELETE n
        RETURN count(n)
        """
        result = await self._execute_cypher(query, {"id": entity_id})
        return len(result.get("rows", [])) > 0

    async def delete_relation(self, relation_id: str) -> bool:
        query = """
        MATCH ()-[r:RELATION {id: $id}]->()
        DELETE r
        RETURN count(r)
        """
        result = await self._execute_cypher(query, {"id": relation_id})
        return len(result.get("rows", [])) > 0

    async def delete_by_doc_id(self, doc_id: str) -> Tuple[int, int]:
        query_entities = """
        MATCH (n:Entity)
        WHERE n.source_doc_ids CONTAINS $doc_id
        DETACH DELETE n
        RETURN count(n)
        """
        
        result = await self._execute_cypher(query_entities, {"doc_id": doc_id})
        entity_count = result.get("rows", [[0]])[0][0] if result.get("rows") else 0
        
        return entity_count, 0

    async def delete_namespace(self, namespace: str) -> Tuple[int, int]:
        query = """
        MATCH (n:Entity {namespace: $namespace})
        DETACH DELETE n
        RETURN count(n)
        """
        
        result = await self._execute_cypher(query, {"namespace": namespace})
        count = result.get("rows", [[0]])[0][0] if result.get("rows") else 0
        
        return count, 0

    async def get_stats(self, namespace: Optional[str] = None) -> Dict[str, Any]:
        if namespace:
            query = """
            MATCH (n:Entity {namespace: $namespace})
            WITH count(n) as nodeCount
            MATCH (n:Entity {namespace: $namespace})-[r]->()
            RETURN nodeCount, count(r) as relCount
            """
            result = await self._execute_cypher(query, {"namespace": namespace})
        else:
            query = """
            MATCH (n:Entity)
            WITH count(n) as nodeCount
            MATCH ()-[r]->()
            RETURN nodeCount, count(r) as relCount
            """
            result = await self._execute_cypher(query)
        
        rows = result.get("rows", [[0, 0]])
        row = rows[0] if rows else [0, 0]
        
        return {
            "namespace": namespace or "all",
            "node_count": row[0],
            "relation_count": row[1]
        }

    async def get_node_type_counts(self, namespace: str) -> Dict[str, int]:
        query = """
        MATCH (n:Entity {namespace: $namespace})
        RETURN n.type, count(n)
        """
        result = await self._execute_cypher(query, {"namespace": namespace})
        
        return {row[0]: row[1] for row in result.get("rows", [])}

    async def get_relation_type_counts(self, namespace: str) -> Dict[str, int]:
        query = """
        MATCH (n:Entity {namespace: $namespace})-[r]->(m:Entity {namespace: $namespace})
        RETURN r.type, count(r)
        """
        result = await self._execute_cypher(query, {"namespace": namespace})
        
        return {row[0]: row[1] for row in result.get("rows", [])}

    async def health_check(self) -> bool:
        try:
            result = await self._execute_cypher("RETURN 1")
            return len(result.get("rows", [])) > 0
        except Exception:
            return False

    async def close(self):
        if self._session and not self._session.closed:
            await self._session.close()
            self._session = None
