# core/schema_graph_builder.py
# -*- coding: utf-8 -*-
"""
SchemaGraphBuilder: produces enriched triplets (SPO + meta-properties)
compatible with both the Rust GrafeoMemory GraphExtraction format and the
Python GrafeoClient.

Extends TieredExtractor with:
- Unified triplet schema (node/edge meta-properties, provenance)
- Markdown-aware extraction (headings -> hierarchy, code -> technology, lists -> components)
- Pluggable domain schemas via register_type()
- Hash-stable entity IDs: md5(f"{type}:{normalized_name}")[:12]
"""
import re
import hashlib
import logging
from typing import List, Dict, Any, Tuple, Optional, Set
from dataclasses import dataclass, field, asdict
from datetime import datetime, timezone

from core.graph_builder import (
    TieredExtractor,
    ExtractionTier,
    Entity as BaseEntity,
    Relation as BaseRelation,
    slug,
)
from core.metrics import Timer, increment

_LOG = logging.getLogger("schema_graph_builder")


def stable_id(entity_type: str, name: str) -> str:
    normalized = f"{entity_type}:{name.strip().lower()}"
    return hashlib.md5(normalized.encode("utf-8")).hexdigest()[:12]


@dataclass
class EnrichedEntity:
    id: str
    name: str
    label: str
    namespace: str
    aliases: List[str] = field(default_factory=list)
    source_chunk_ids: List[str] = field(default_factory=list)
    source_doc_ids: List[str] = field(default_factory=list)
    description: str = ""
    confidence: float = 0.5
    extraction_tier: str = "unknown"
    properties: Dict[str, Any] = field(default_factory=dict)

    def to_grafeo_dict(self) -> Dict[str, Any]:
        return {
            "id": self.id,
            "name": self.name,
            "label": self.label,
            "aliases": self.aliases,
            "namespace": self.namespace,
            "source_chunk_ids": self.source_chunk_ids,
            "source_doc_ids": self.source_doc_ids,
            "description": self.description,
            "confidence": self.confidence,
            "extraction_tier": self.extraction_tier,
            "properties": self.properties,
        }


@dataclass
class EnrichedRelation:
    id: str
    source_id: str
    target_id: str
    rel_type: str
    weight: float = 1.0
    confidence: float = 0.5
    source_chunk_ids: List[str] = field(default_factory=list)
    evidence_text: str = ""
    extraction_tier: str = "unknown"
    bidirectional: bool = False
    properties: Dict[str, Any] = field(default_factory=dict)

    def to_grafeo_dict(self) -> Dict[str, Any]:
        return {
            "from": self.source_id,
            "to": self.target_id,
            "type": self.rel_type,
            "weight": self.weight,
            "id": self.id,
            "confidence": self.confidence,
            "source_chunk_ids": self.source_chunk_ids,
            "evidence_text": self.evidence_text,
            "extraction_tier": self.extraction_tier,
            "bidirectional": self.bidirectional,
            "properties": self.properties,
        }


CORE_NODE_TYPES = {
    "Concept", "Component", "Technology", "Algorithm", "Pattern",
    "Person", "Organization", "Location", "Date", "MoneyAmount",
    "Document", "Event", "Metric", "Configuration", "Protocol",
}

CORE_RELATION_TYPES = {
    "USES", "IMPLEMENTS", "CONTAINS", "DEPENDS_ON", "RELATED_TO",
    "PART_OF", "HAS_COMPONENT", "EXTENDS", "COMMUNICATES_WITH",
    "WORKS_FOR", "LOCATED_IN", "DATED", "REFERENCES", "CONTRADICTS",
    "SUPPORTS", "PRECEDED_BY", "FOLLOWED_BY", "MENTIONS",
}

CONFIDENCE_BY_TIER = {
    ExtractionTier.RULE_BASED: 0.85,
    ExtractionTier.LIGHTWEIGHT_LLM: 0.7,
    ExtractionTier.HEAVY_LLM: 0.9,
    "markdown_heading": 0.95,
    "markdown_code": 0.9,
    "markdown_list": 0.8,
}


class _MarkdownExtractor:
    """Extracts entities and relations from markdown structural elements."""

    HEADING_RE = re.compile(r"^(#{1,6})\s+(.+)$", re.MULTILINE)
    CODE_BLOCK_RE = re.compile(r"```(\w+)?\n(.*?)```", re.DOTALL)
    INLINE_CODE_RE = re.compile(r"`([^`\n]+)`")
    LIST_ITEM_RE = re.compile(r"^\s*[-*+]\s+\*?\*?([^*\n]+)\*?\*?", re.MULTILINE)
    LINK_RE = re.compile(r"\[([^\]]+)\]\(([^)]+)\)")
    TABLE_HEADER_RE = re.compile(r"^\|(.+)\|$", re.MULTILINE)

    TECH_KEYWORDS = {
        "rust", "python", "grafeo", "qdrant", "sqlite", "redis",
        "grpc", "rest", "api", "llm", "embedding", "docker",
        "tokio", "serde", "async", "cypher", "bfs", "pagerank",
    }

    def extract(
        self,
        text: str,
        chunk_id: str,
        doc_id: str,
        namespace: str,
    ) -> Tuple[List[EnrichedEntity], List[EnrichedRelation]]:
        with Timer("schema_extract_markdown"):
            entities: Dict[str, EnrichedEntity] = {}
            relations: List[EnrichedRelation] = []
            heading_stack: List[str] = []

            for m in self.HEADING_RE.finditer(text):
                level = len(m.group(1))
                title = m.group(2).strip()
                heading_stack = heading_stack[:level - 1]
                heading_stack.append(title)

                eid = stable_id("Section", title)
                entities[eid] = EnrichedEntity(
                    id=eid,
                    name=title,
                    label="Section",
                    namespace=namespace,
                    source_chunk_ids=[chunk_id],
                    source_doc_ids=[doc_id],
                    confidence=CONFIDENCE_BY_TIER["markdown_heading"],
                    extraction_tier="markdown_heading",
                    properties={"level": level, "path": " > ".join(heading_stack)},
                )

                if len(heading_stack) > 1:
                    parent_title = heading_stack[-2]
                    parent_eid = stable_id("Section", parent_title)
                    if parent_eid in entities:
                        rid = f"{parent_eid}_CONTAINS_{eid}"
                        relations.append(EnrichedRelation(
                            id=rid,
                            source_id=parent_eid,
                            target_id=eid,
                            rel_type="CONTAINS",
                            confidence=0.95,
                            source_chunk_ids=[chunk_id],
                            extraction_tier="markdown_heading",
                        ))

            for m in self.CODE_BLOCK_RE.finditer(text):
                lang = m.group(1) or "unknown"
                if lang.lower() in self.TECH_KEYWORDS:
                    eid = stable_id("Technology", lang)
                    if eid not in entities:
                        entities[eid] = EnrichedEntity(
                            id=eid,
                            name=lang,
                            label="Technology",
                            namespace=namespace,
                            source_chunk_ids=[chunk_id],
                            source_doc_ids=[doc_id],
                            confidence=CONFIDENCE_BY_TIER["markdown_code"],
                            extraction_tier="markdown_code",
                        )
                    else:
                        entities[eid].source_chunk_ids.append(chunk_id)

            for m in self.INLINE_CODE_RE.finditer(text):
                code = m.group(1).strip()
                if len(code) > 2 and not code.startswith("/"):
                    eid = stable_id("Component", code)
                    if eid not in entities:
                        entities[eid] = EnrichedEntity(
                            id=eid,
                            name=code,
                            label="Component",
                            namespace=namespace,
                            source_chunk_ids=[chunk_id],
                            source_doc_ids=[doc_id],
                            confidence=CONFIDENCE_BY_TIER["markdown_code"],
                            extraction_tier="markdown_code",
                        )
                    else:
                        if chunk_id not in entities[eid].source_chunk_ids:
                            entities[eid].source_chunk_ids.append(chunk_id)

            for m in self.LIST_ITEM_RE.finditer(text):
                item = m.group(1).strip().rstrip(":")
                if len(item) < 3 or len(item) > 100:
                    continue
                eid = stable_id("Concept", item)
                if eid not in entities:
                    entities[eid] = EnrichedEntity(
                        id=eid,
                        name=item,
                        label="Concept",
                        namespace=namespace,
                        source_chunk_ids=[chunk_id],
                        source_doc_ids=[doc_id],
                        confidence=CONFIDENCE_BY_TIER["markdown_list"],
                        extraction_tier="markdown_list",
                    )

            ent_list = list(entities.values())
            increment("schema_entities", len(ent_list))
            increment("schema_relations", len(relations))
            return ent_list, relations


class SchemaGraphBuilder:
    """Builds a static schema graph with enriched triplets.

    Wraps TieredExtractor and MarkdownExtractor, merges results, deduplicates,
    and produces output compatible with the Rust GraphExtraction JSON format.
    """

    def __init__(
        self,
        tiered_extractor: Optional[TieredExtractor] = None,
        namespace: str = "default",
    ):
        self._tiered = tiered_extractor or TieredExtractor()
        self._markdown = _MarkdownExtractor()
        self._namespace = namespace
        self._custom_types: Dict[str, Dict[str, Any]] = {}

    def register_type(
        self,
        name: str,
        patterns: Optional[List[str]] = None,
        parent_type: Optional[str] = None,
        default_properties: Optional[Dict[str, Any]] = None,
    ):
        """Register a domain-specific entity type.

        Args:
            name: Type name (used as Cypher label).
            patterns: Regex patterns for rule-based extraction.
            parent_type: Optional parent for IS_A edges.
            default_properties: Default properties for entities of this type.
        """
        self._custom_types[name] = {
            "patterns": [re.compile(p) for p in (patterns or [])],
            "parent_type": parent_type,
            "default_properties": default_properties or {},
        }

    async def extract(
        self,
        text: str,
        chunk_id: str,
        doc_id: str,
        namespace: Optional[str] = None,
        force_tier: Optional[ExtractionTier] = None,
        schema_name: str = "default",
    ) -> Tuple[List[EnrichedEntity], List[EnrichedRelation], ExtractionTier]:
        with Timer("schema_extract_full"):
            ns = namespace or self._namespace

            tiered_entities, tiered_relations, tier = await self._tiered.extract(
                text, chunk_id, doc_id, ns, force_tier, schema_name
            )

            md_entities, md_relations = self._markdown.extract(text, chunk_id, doc_id, ns)
            custom_entities, custom_relations = self._extract_custom(text, chunk_id, doc_id, ns)

            merged_entities, merged_relations = self._merge(
                tiered_entities, tiered_relations, tier,
                md_entities, md_relations,
                custom_entities, custom_relations,
            )
            return merged_entities, merged_relations, tier

    def _extract_custom(
        self, text: str, chunk_id: str, doc_id: str, namespace: str,
    ) -> Tuple[List[EnrichedEntity], List[EnrichedRelation]]:
        with Timer("schema_extract_custom"):
            entities: List[EnrichedEntity] = []
            relations: List[EnrichedRelation] = []
            seen: Set[str] = set()

            for type_name, config in self._custom_types.items():
                for pattern in config["patterns"]:
                    for m in pattern.finditer(text):
                        name = m.group(0).strip()
                        eid = stable_id(type_name, name)
                        if eid in seen:
                            continue
                        seen.add(eid)
                        entities.append(EnrichedEntity(
                            id=eid,
                            name=name,
                            label=type_name,
                            namespace=namespace,
                            source_chunk_ids=[chunk_id],
                            source_doc_ids=[doc_id],
                            confidence=0.8,
                            extraction_tier="custom_rule",
                            properties=dict(config["default_properties"]),
                        ))

                        if config.get("parent_type"):
                            parent_eid = stable_id("Concept", config["parent_type"])
                            relations.append(EnrichedRelation(
                                id=f"{eid}_IS_A_{parent_eid}",
                                source_id=eid,
                                target_id=parent_eid,
                                rel_type="IS_A",
                                confidence=0.9,
                                source_chunk_ids=[chunk_id],
                                extraction_tier="custom_rule",
                            ))

            return entities, relations

    def _merge(
        self,
        tiered_entities: List[BaseEntity],
        tiered_relations: List[BaseRelation],
        tier: ExtractionTier,
        md_entities: List[EnrichedEntity],
        md_relations: List[EnrichedRelation],
        custom_entities: List[EnrichedEntity],
        custom_relations: List[EnrichedRelation],
    ) -> Tuple[List[EnrichedEntity], List[EnrichedRelation]]:
        entity_map: Dict[str, EnrichedEntity] = {}
        relation_map: Dict[str, EnrichedRelation] = {}

        tier_name = tier.name.lower()
        tier_conf = CONFIDENCE_BY_TIER.get(tier, 0.5)

        for e in tiered_entities:
            eid = stable_id(e.type, e.name)
            if eid in entity_map:
                _merge_entity(entity_map[eid], e.source_chunk_ids, e.source_doc_ids)
            else:
                entity_map[eid] = EnrichedEntity(
                    id=eid,
                    name=e.name,
                    label=e.type,
                    namespace=e.namespace,
                    source_chunk_ids=list(e.source_chunk_ids),
                    source_doc_ids=list(e.source_doc_ids),
                    confidence=tier_conf,
                    extraction_tier=tier_name,
                    properties=dict(e.properties),
                )

        for r in tiered_relations:
            rid = r.id
            if rid not in relation_map:
                relation_map[rid] = EnrichedRelation(
                    id=rid,
                    source_id=r.source_id,
                    target_id=r.target_id,
                    rel_type=r.relation_type,
                    source_chunk_ids=list(r.source_chunk_ids),
                    confidence=tier_conf,
                    extraction_tier=tier_name,
                    properties=dict(r.properties),
                )
            else:
                _merge_relation(relation_map[rid], r.source_chunk_ids)

        for e in md_entities:
            if e.id in entity_map:
                _merge_entity(entity_map[e.id], e.source_chunk_ids, e.source_doc_ids)
                if e.confidence > entity_map[e.id].confidence:
                    entity_map[e.id].confidence = e.confidence
            else:
                entity_map[e.id] = e

        for r in md_relations:
            if r.id not in relation_map:
                relation_map[r.id] = r
            else:
                _merge_relation(relation_map[r.id], r.source_chunk_ids)

        for e in custom_entities:
            if e.id in entity_map:
                _merge_entity(entity_map[e.id], e.source_chunk_ids, e.source_doc_ids)
            else:
                entity_map[e.id] = e

        for r in custom_relations:
            if r.id not in relation_map:
                relation_map[r.id] = r

        return list(entity_map.values()), list(relation_map.values())

    def to_graph_extraction_json(
        self, entities: List[EnrichedEntity], relations: List[EnrichedRelation],
    ) -> Dict[str, Any]:
        """Produce a dict compatible with GrafeoMemory's GraphExtraction serde."""
        return {
            "nodes": [e.to_grafeo_dict() for e in entities],
            "edges": [r.to_grafeo_dict() for r in relations],
        }


def _merge_entity(existing: EnrichedEntity, new_chunks: List[str], new_docs: List[str]):
    for c in new_chunks:
        if c not in existing.source_chunk_ids:
            existing.source_chunk_ids.append(c)
    for d in new_docs:
        if d not in existing.source_doc_ids:
            existing.source_doc_ids.append(d)


def _merge_relation(existing: EnrichedRelation, new_chunks: List[str]):
    for c in new_chunks:
        if c not in existing.source_chunk_ids:
            existing.source_chunk_ids.append(c)
