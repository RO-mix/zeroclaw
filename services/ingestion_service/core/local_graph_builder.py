# core/local_graph_builder.py
# -*- coding: utf-8 -*-
"""
LocalGraphBuilder: builds an ephemeral query-time graph from retrieved passages.

Architecture (from graph-rag-pipeline.md):
  - Extracts entities from top-K passages via lightweight co-occurrence NER
  - Detects cross-passage bridges (entities in 2+ passages)
  - Writes to a Grafeo temporary namespace (_query_{uuid})
  - Runs native Grafeo algorithms (BFS, PageRank, Louvain, CC, K-Core, Betweenness)
  - Returns structured analysis + evidence chains
  - Cleanup deletes the temp namespace after use

All graph algorithms are executed server-side in Grafeo via Cypher CALL.
Communication uses gRPC as the primary protocol (falls back to REST via GrafeoClient).
"""
import re
import uuid
import logging
import time
from typing import List, Dict, Any, Tuple, Optional, Set
from dataclasses import dataclass, field

from core.schema_graph_builder import (
    EnrichedEntity,
    EnrichedRelation,
    stable_id,
    _MarkdownExtractor,
)
from core.metrics import Timer, increment

_LOG = logging.getLogger("local_graph_builder")


@dataclass
class Passage:
    """A retrieved passage (chunk) fed into the local graph."""
    chunk_id: str
    text: str
    doc_id: str = ""
    score: float = 0.0
    entity_ids: List[str] = field(default_factory=list)


@dataclass
class LocalGraphAnalysis:
    """Result of analyzing the ephemeral local graph."""
    namespace: str
    node_count: int
    edge_count: int
    communities: List[Dict[str, Any]] = field(default_factory=list)
    pagerank_top: List[Dict[str, Any]] = field(default_factory=list)
    connected_components: int = 0
    bridges: List[Dict[str, Any]] = field(default_factory=list)
    evidence_chains: List[List[Dict[str, Any]]] = field(default_factory=list)
    build_time_ms: int = 0
    analyze_time_ms: int = 0


@dataclass
class _CooccurrenceEdge:
    source_id: str
    target_id: str
    chunk_id: str
    weight: float = 1.0


class _PassageEntityExtractor:
    """Lightweight co-occurrence entity extraction from passages.

    No LLM calls. Uses regex + inline code + noun phrase heuristics.
    Designed for speed at query time (target: <10ms per passage).
    """

    INLINE_CODE_RE = re.compile(r"`([^`\n]+)`")
    CAPITALIZED_RE = re.compile(r"\b([A-Z][a-zA-Z]{2,}(?:\s+[A-Z][a-zA-Z]+)*)\b")
    TECH_TERM_RE = re.compile(
        r"\b(gRPC|REST|API|BFS|DFS|RRF|MMR|LLM|NER|BGE|ColBERT|"
        r"PageRank|Louvain|HNSW|BM25|Cypher|GraphRAG|AgREE|KARMA|DRKG)\b",
        re.IGNORECASE,
    )
    STOP_WORDS = {
        "The", "This", "That", "These", "Those", "Here", "There", "When",
        "Where", "What", "Which", "How", "Some", "Each", "Every", "Most",
        "Other", "Such", "Many", "All", "Any", "Both", "Few", "More",
        "Next", "Last", "First", "Second", "Third", "New", "Old", "Also",
        "However", "Therefore", "Thus", "Hence", "Furthermore", "Moreover",
        "Note", "See", "Use", "For", "With", "From", "Into", "Over",
        "Between", "Through", "After", "Before", "During", "Without",
    }

    def extract(
        self,
        text: str,
        chunk_id: str,
        namespace: str,
    ) -> Tuple[List[EnrichedEntity], List[_CooccurrenceEdge]]:
        entities: Dict[str, EnrichedEntity] = {}
        known_names: Set[str] = set()

        for m in self.INLINE_CODE_RE.finditer(text):
            code = m.group(1).strip()
            if len(code) < 2 or code.startswith("/") or code.startswith("http"):
                continue
            eid = stable_id("Component", code)
            known_names.add(code)
            if eid not in entities:
                entities[eid] = EnrichedEntity(
                    id=eid,
                    name=code,
                    label="Component",
                    namespace=namespace,
                    source_chunk_ids=[chunk_id],
                    confidence=0.9,
                    extraction_tier="passage_code",
                )
            elif chunk_id not in entities[eid].source_chunk_ids:
                entities[eid].source_chunk_ids.append(chunk_id)

        for m in self.TECH_TERM_RE.finditer(text):
            term = m.group(0)
            eid = stable_id("Technology", term.lower())
            known_names.add(term)
            if eid not in entities:
                entities[eid] = EnrichedEntity(
                    id=eid,
                    name=term,
                    label="Technology",
                    namespace=namespace,
                    source_chunk_ids=[chunk_id],
                    confidence=0.85,
                    extraction_tier="passage_tech",
                )
            elif chunk_id not in entities[eid].source_chunk_ids:
                entities[eid].source_chunk_ids.append(chunk_id)

        for m in self.CAPITALIZED_RE.finditer(text):
            name = m.group(1)
            words = name.split()
            while words and words[0] in self.STOP_WORDS:
                words.pop(0)
            name = " ".join(words)
            if not name or len(name) < 3 or name in self.STOP_WORDS:
                continue
            if name in known_names:
                continue
            eid = stable_id("Concept", name)
            if eid not in entities:
                entities[eid] = EnrichedEntity(
                    id=eid,
                    name=name,
                    label="Concept",
                    namespace=namespace,
                    source_chunk_ids=[chunk_id],
                    confidence=0.6,
                    extraction_tier="passage_capitalized",
                )
            elif chunk_id not in entities[eid].source_chunk_ids:
                entities[eid].source_chunk_ids.append(chunk_id)

        ent_list = list(entities.values())
        edges = self._build_cooccurrence_edges(ent_list, chunk_id)

        return ent_list, edges

    def _build_cooccurrence_edges(
        self, entities: List[EnrichedEntity], chunk_id: str,
    ) -> List[_CooccurrenceEdge]:
        edges: List[_CooccurrenceEdge] = []
        ids = [e.id for e in entities]
        seen: Set[Tuple[str, str]] = set()

        for i, a in enumerate(ids):
            for b in ids[i + 1:]:
                pair = (min(a, b), max(a, b))
                if pair not in seen:
                    seen.add(pair)
                    edges.append(_CooccurrenceEdge(
                        source_id=a,
                        target_id=b,
                        chunk_id=chunk_id,
                    ))
        return edges


def _escape_cypher(value: str) -> str:
    return value.replace("\\", "\\\\").replace("'", "\\'")


class LocalGraphBuilder:
    """Builds an ephemeral local graph in a Grafeo temp namespace.

    Lifecycle:
        builder = LocalGraphBuilder(grafeo_client)
        ns = builder.create_namespace()
        await builder.build(passages)
        analysis = await builder.analyze()
        ...use analysis...
        await builder.cleanup()
    """

    def __init__(self, grafeo_client, query_id: Optional[str] = None):
        """
        Args:
            grafeo_client: GrafeoClient instance (uses gRPC or REST).
            query_id: Optional UUID for namespace. Auto-generated if None.
        """
        self._client = grafeo_client
        self._query_id = query_id or uuid.uuid4().hex[:12]
        self._namespace = f"_query_{self._query_id}"
        self._extractor = _PassageEntityExtractor()
        self._entities: Dict[str, EnrichedEntity] = {}
        self._edges: List[_CooccurrenceEdge] = []
        self._cross_bridges: Dict[str, Set[str]] = {}  # entity_id -> set of chunk_ids
        self._built = False

    @property
    def namespace(self) -> str:
        return self._namespace

    @property
    def node_count(self) -> int:
        return len(self._entities)

    @property
    def edge_count(self) -> int:
        return len(self._edges)

    async def build(self, passages: List[Passage]) -> int:
        """Extract entities from passages and write to Grafeo temp namespace.

        Returns: number of nodes created.
        """
        with Timer("local_graph_build"):
            t0 = time.monotonic()

            for passage in passages:
                ents, edges = self._extractor.extract(
                    passage.text, passage.chunk_id, self._namespace,
                )
                for e in ents:
                    if e.id in self._entities:
                        existing = self._entities[e.id]
                        for cid in e.source_chunk_ids:
                            if cid not in existing.source_chunk_ids:
                                existing.source_chunk_ids.append(cid)
                        if e.confidence > existing.confidence:
                            existing.confidence = e.confidence
                    else:
                        self._entities[e.id] = e

                self._edges.extend(edges)

            for e in self._entities.values():
                if len(e.source_chunk_ids) >= 2:
                    self._cross_bridges[e.id] = set(e.source_chunk_ids)

            dedup_edges: Dict[Tuple[str, str], _CooccurrenceEdge] = {}
            for edge in self._edges:
                key = (min(edge.source_id, edge.target_id), max(edge.source_id, edge.target_id))
                if key in dedup_edges:
                    dedup_edges[key].weight += 1.0
                else:
                    dedup_edges[key] = edge
            self._edges = list(dedup_edges.values())

            await self._write_to_grafeo()
            self._built = True

            elapsed_ms = int((time.monotonic() - t0) * 1000)
            _LOG.info(
                "local graph built: ns=%s nodes=%d edges=%d bridges=%d time=%dms",
                self._namespace, len(self._entities), len(self._edges),
                len(self._cross_bridges), elapsed_ms,
            )
            increment("local_graph_nodes", len(self._entities))
            increment("local_graph_edges", len(self._edges))
            increment("local_graph_bridges", len(self._cross_bridges))
            return len(self._entities)

    async def _write_to_grafeo(self):
        """Write all entities and edges to the Grafeo temp namespace via Cypher."""
        ns = _escape_cypher(self._namespace)

        for entity in self._entities.values():
            label = re.sub(r"[^a-zA-Z0-9]", "", entity.label) or "Entity"
            name = _escape_cypher(entity.name)
            eid = _escape_cypher(entity.id)
            chunk_ids_str = ", ".join(
                f"'{_escape_cypher(c)}'" for c in entity.source_chunk_ids
            )
            conf = entity.confidence

            cypher = (
                f"MERGE (n:{label} {{name: '{name}', namespace: '{ns}'}}) "
                f"ON CREATE SET n.id = '{eid}', "
                f"n.source_chunk_ids = [{chunk_ids_str}], "
                f"n.confidence = {conf}, "
                f"n.extraction_tier = '{_escape_cypher(entity.extraction_tier)}', "
                f"n.timestamp = timestamp() "
                f"ON MATCH SET n.source_chunk_ids = [{chunk_ids_str}], "
                f"n.confidence = CASE WHEN {conf} > n.confidence THEN {conf} ELSE n.confidence END"
            )
            await self._safe_cypher(cypher)

        for edge in self._edges:
            src = _escape_cypher(edge.source_id)
            tgt = _escape_cypher(edge.target_id)
            cid = _escape_cypher(edge.chunk_id)
            w = edge.weight

            cypher = (
                f"MATCH (a {{id: '{src}', namespace: '{ns}'}}), "
                f"(b {{id: '{tgt}', namespace: '{ns}'}}) "
                f"MERGE (a)-[r:CO_OCCURS]->(b) "
                f"ON CREATE SET r.weight = {w}, r.source_chunk_id = '{cid}', "
                f"r.timestamp = timestamp() "
                f"ON MATCH SET r.weight = r.weight + {w}"
            )
            await self._safe_cypher(cypher)

    async def analyze(self) -> LocalGraphAnalysis:
        """Run Grafeo-native algorithms on the temp namespace graph.

        Algorithms run server-side via Cypher CALL:
        - PageRank: entity importance
        - Louvain: community detection
        - Connected Components: gap detection
        - Betweenness Centrality: bridge entities
        """
        if not self._built:
            return LocalGraphAnalysis(namespace=self._namespace, node_count=0, edge_count=0)

        with Timer("local_graph_analyze"):
            t0 = time.monotonic()
            ns = _escape_cypher(self._namespace)

            with Timer("grafeo_pagerank"):
                pagerank_top = await self._run_pagerank(ns)
            with Timer("grafeo_louvain"):
                communities = await self._run_louvain(ns)
            with Timer("grafeo_connected_components"):
                cc_count = await self._run_connected_components(ns)
            with Timer("grafeo_betweenness"):
                bridges = await self._run_betweenness(ns)
            evidence_chains = self._build_evidence_chains()

            elapsed_ms = int((time.monotonic() - t0) * 1000)

            analysis = LocalGraphAnalysis(
                namespace=self._namespace,
                node_count=len(self._entities),
                edge_count=len(self._edges),
                communities=communities,
                pagerank_top=pagerank_top,
                connected_components=cc_count,
                bridges=bridges,
                evidence_chains=evidence_chains,
                analyze_time_ms=elapsed_ms,
            )

            _LOG.info(
                "local graph analyzed: ns=%s cc=%d communities=%d top_pr=%d bridges=%d time=%dms",
                self._namespace, cc_count, len(communities),
                len(pagerank_top), len(bridges), elapsed_ms,
            )
            return analysis

    async def _run_pagerank(self, ns: str) -> List[Dict[str, Any]]:
        """PageRank via Grafeo's built-in algorithm. Returns top-10 entities."""
        cypher = (
            f"CALL grafeo.algorithms.pagerank({{namespace: '{ns}'}}) "
            f"YIELD nodeId, score "
            f"RETURN nodeId, score ORDER BY score DESC LIMIT 10"
        )
        rows = await self._safe_cypher_rows(cypher)
        return [{"node_id": r[0], "score": r[1]} for r in rows if len(r) >= 2]

    async def _run_louvain(self, ns: str) -> List[Dict[str, Any]]:
        """Louvain community detection via Grafeo. Returns community summaries."""
        cypher = (
            f"CALL grafeo.algorithms.louvain({{namespace: '{ns}'}}) "
            f"YIELD nodeId, communityId "
            f"RETURN communityId, collect(nodeId) AS members "
            f"ORDER BY size(members) DESC"
        )
        rows = await self._safe_cypher_rows(cypher)
        return [
            {"community_id": r[0], "members": r[1], "size": len(r[1]) if isinstance(r[1], list) else 0}
            for r in rows if len(r) >= 2
        ]

    async def _run_connected_components(self, ns: str) -> int:
        """Connected Components via Grafeo. Returns component count."""
        cypher = (
            f"CALL grafeo.algorithms.connected_components({{namespace: '{ns}'}}) "
            f"YIELD nodeId, componentId "
            f"RETURN count(DISTINCT componentId) AS cc_count"
        )
        rows = await self._safe_cypher_rows(cypher)
        if rows and len(rows[0]) >= 1:
            val = rows[0][0]
            return int(val) if isinstance(val, (int, float)) else 1
        return 1

    async def _run_betweenness(self, ns: str) -> List[Dict[str, Any]]:
        """Betweenness Centrality via Grafeo. Returns top bridge entities."""
        cypher = (
            f"CALL grafeo.algorithms.betweenness_centrality({{namespace: '{ns}'}}) "
            f"YIELD nodeId, score "
            f"RETURN nodeId, score ORDER BY score DESC LIMIT 5"
        )
        rows = await self._safe_cypher_rows(cypher)
        return [{"node_id": r[0], "score": r[1]} for r in rows if len(r) >= 2]

    def _build_evidence_chains(self) -> List[List[Dict[str, Any]]]:
        """Build evidence chains from cross-passage bridges.

        Each chain is a sequence of entities linking multiple passages.
        """
        chains: List[List[Dict[str, Any]]] = []

        for eid, chunk_ids in self._cross_bridges.items():
            entity = self._entities.get(eid)
            if not entity:
                continue
            chain = [{
                "entity_id": eid,
                "entity_name": entity.name,
                "entity_label": entity.label,
                "chunk_ids": sorted(chunk_ids),
                "confidence": entity.confidence,
                "is_bridge": True,
            }]
            chains.append(chain)

        chains.sort(key=lambda c: len(c[0]["chunk_ids"]), reverse=True)
        return chains[:20]

    def get_cross_passage_bridges(self) -> Dict[str, Set[str]]:
        """Return entities that appear in 2+ passages (cross-passage bridges)."""
        return dict(self._cross_bridges)

    def get_entities(self) -> List[EnrichedEntity]:
        """Return all extracted entities."""
        return list(self._entities.values())

    def get_chunk_ids_for_entity(self, entity_id: str) -> List[str]:
        """Return source chunk IDs for a given entity."""
        entity = self._entities.get(entity_id)
        return list(entity.source_chunk_ids) if entity else []

    async def cleanup(self):
        """Delete the temporary namespace from Grafeo."""
        with Timer("local_graph_cleanup"):
            ns = _escape_cypher(self._namespace)
            cypher = (
                f"MATCH (n) WHERE n.namespace = '{ns}' "
                f"DETACH DELETE n"
            )
            await self._safe_cypher(cypher)
            self._entities.clear()
            self._edges.clear()
            self._cross_bridges.clear()
            self._built = False
            _LOG.info("local graph cleaned up: ns=%s", self._namespace)

    async def _safe_cypher(self, query: str):
        """Execute Cypher with error handling."""
        try:
            await self._client._execute_cypher(query)
        except Exception as e:
            _LOG.warning("Cypher failed (non-fatal): %s — query: %.100s", e, query)

    async def _safe_cypher_rows(self, query: str) -> List[List[Any]]:
        """Execute Cypher and return rows, with graceful fallback."""
        try:
            result = await self._client._execute_cypher(query)
            return result.get("rows", [])
        except Exception as e:
            _LOG.warning("Cypher query failed (returning empty): %s", e)
            return []
