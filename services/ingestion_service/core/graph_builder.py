# core/graph_builder.py
# -*- coding: utf-8 -*-
"""
Graph builder with tiered entity extraction:
1. Rule-based extraction (fast, no LLM)
2. Lightweight LLM extraction (medium complexity)
3. Heavy LLM extraction (complex documents)
"""
import re
import logging
import hashlib
from typing import List, Dict, Any, Tuple, Optional, Callable
from dataclasses import dataclass, field, asdict
from enum import Enum, auto

_LOG = logging.getLogger("graph_builder")


class ExtractionTier(Enum):
    RULE_BASED = auto()
    LIGHTWEIGHT_LLM = auto()
    HEAVY_LLM = auto()


@dataclass
class Entity:
    id: str
    name: str
    type: str
    namespace: str
    source_chunk_ids: List[str] = field(default_factory=list)
    source_doc_ids: List[str] = field(default_factory=list)
    properties: Dict[str, Any] = field(default_factory=dict)

    def to_dict(self) -> Dict:
        return asdict(self)


@dataclass
class Relation:
    id: str
    source_id: str
    target_id: str
    relation_type: str
    source_chunk_ids: List[str] = field(default_factory=list)
    properties: Dict[str, Any] = field(default_factory=dict)

    def to_dict(self) -> Dict:
        return asdict(self)


def slug(text: str, namespace: str = "") -> str:
    clean = re.sub(r'[^\w\s-]', '', text.lower().strip())
    clean = re.sub(r'[-\s]+', '_', clean)
    if namespace:
        return f"{namespace}:{clean[:50]}"
    return clean[:50]


class RuleBasedExtractor:
    PERSON_PATTERNS = [
        r'\b([А-ЯЁ][а-яё]+\s+[А-ЯЁ]\.\s*[А-ЯЁ]\.)',  # Иванов И.И.
        r'\b([А-ЯЁ][а-яё]+\s+[А-ЯЁ][а-яё]+\s+[А-ЯЁ][а-яё]+ович|овна|евич|евна)',  # ФИО
        r'\b(Mr\.|Mrs\.|Ms\.|Dr\.)\s+([A-Z][a-z]+(?:\s+[A-Z][a-z]+)?)',  # English names
    ]
    
    ORG_PATTERNS = [
        r'\b(ООО|ОАО|ЗАО|ПАО|АО|ИП)\s*[«"]?([^»"]+)[»"]?',  # Russian orgs
        r'\b(LLC|Inc\.|Corp\.|Ltd\.)\s+([A-Za-z\s]+)',  # English orgs
    ]
    
    DATE_PATTERNS = [
        r'\b(\d{1,2}[./]\d{1,2}[./]\d{2,4})\b',
        r'\b(\d{4}-\d{2}-\d{2})\b',
        r'\b(\d{1,2}\s+(?:января|февраля|марта|апреля|мая|июня|июля|августа|сентября|октября|ноября|декабря)\s+\d{4})',
    ]
    
    MONEY_PATTERNS = [
        r'\b(\d[\d\s]*(?:,\d+)?)\s*(руб(?:лей|ля|\.)?|₽|RUB)',
        r'\b(\$|USD|EUR|€)\s*(\d[\d\s]*(?:[.,]\d+)?)',
        r'\b(\d[\d\s]*(?:[.,]\d+)?)\s*(долларов|евро)',
    ]

    def extract(
        self, 
        text: str, 
        chunk_id: str,
        doc_id: str,
        namespace: str
    ) -> Tuple[List[Entity], List[Relation]]:
        entities = []
        relations = []
        seen_names = set()
        
        for pattern in self.PERSON_PATTERNS:
            for match in re.finditer(pattern, text):
                name = match.group(0).strip()
                if name not in seen_names:
                    seen_names.add(name)
                    entities.append(Entity(
                        id=slug(name, namespace),
                        name=name,
                        type="Person",
                        namespace=namespace,
                        source_chunk_ids=[chunk_id],
                        source_doc_ids=[doc_id]
                    ))
        
        for pattern in self.ORG_PATTERNS:
            for match in re.finditer(pattern, text):
                org_type = match.group(1)
                org_name = match.group(2).strip() if len(match.groups()) > 1 else match.group(0)
                full_name = f"{org_type} {org_name}".strip()
                if full_name not in seen_names:
                    seen_names.add(full_name)
                    entities.append(Entity(
                        id=slug(full_name, namespace),
                        name=full_name,
                        type="Organization",
                        namespace=namespace,
                        source_chunk_ids=[chunk_id],
                        source_doc_ids=[doc_id]
                    ))
        
        for pattern in self.DATE_PATTERNS:
            for match in re.finditer(pattern, text):
                date_str = match.group(0)
                entities.append(Entity(
                    id=slug(f"date_{date_str}", namespace),
                    name=date_str,
                    type="Date",
                    namespace=namespace,
                    source_chunk_ids=[chunk_id],
                    source_doc_ids=[doc_id]
                ))
        
        for pattern in self.MONEY_PATTERNS:
            for match in re.finditer(pattern, text):
                amount = match.group(0)
                entities.append(Entity(
                    id=slug(f"money_{hashlib.md5(amount.encode()).hexdigest()[:8]}", namespace),
                    name=amount,
                    type="MoneyAmount",
                    namespace=namespace,
                    source_chunk_ids=[chunk_id],
                    source_doc_ids=[doc_id],
                    properties={"raw": amount}
                ))
        
        return entities, relations


class LLMExtractor:
    LIGHTWEIGHT_PROMPT = """Extract entities and relations from the text.
Return JSON with format:
{
  "entities": [{"name": "...", "type": "Person|Organization|Location|Date|MoneyAmount|Document|Event", "properties": {}}],
  "relations": [{"source": "entity_name", "target": "entity_name", "type": "WORKS_FOR|LOCATED_IN|DATED|MENTIONS|RELATED_TO"}]
}

Text: {text}

JSON:"""

    HEAVY_PROMPT = """You are an expert entity extractor for legal/business documents.
Extract ALL entities and their relationships with high precision.

Entity types: Person, Organization, Location, Date, MoneyAmount, Document, Event, 
Claim, Evidence, LegalNorm, CourtDecision, Contract, Product, ExpertOpinion

Relation types: WORKS_FOR, LOCATED_IN, DATED, MENTIONS, RELATED_TO, CLAIMS, 
SUPPORTS, CONTRADICTS, REFERENCES, SIGNED_BY, PAID_TO, RESULTED_IN

For each entity, include relevant properties (role, position, amount, date, etc.)

Text:
{text}

Return valid JSON:
{{"entities": [...], "relations": [...]}}"""

    def __init__(self, llm_client, model: str = "gpt-4o-mini"):
        self.llm_client = llm_client
        self.model = model

    async def extract(
        self,
        text: str,
        chunk_id: str,
        doc_id: str,
        namespace: str,
        tier: ExtractionTier = ExtractionTier.LIGHTWEIGHT_LLM
    ) -> Tuple[List[Entity], List[Relation]]:
        import json
        
        prompt = self.LIGHTWEIGHT_PROMPT if tier == ExtractionTier.LIGHTWEIGHT_LLM else self.HEAVY_PROMPT
        prompt = prompt.format(text=text[:4000])
        
        try:
            response = await self.llm_client.complete(
                prompt=prompt,
                model=self.model,
                max_tokens=2000,
                temperature=0.1
            )
            
            json_str = response.strip()
            if json_str.startswith("```"):
                json_str = json_str.split("```")[1]
                if json_str.startswith("json"):
                    json_str = json_str[4:]
            
            data = json.loads(json_str)
            
            entities = []
            for e in data.get("entities", []):
                entities.append(Entity(
                    id=slug(e["name"], namespace),
                    name=e["name"],
                    type=e.get("type", "Unknown"),
                    namespace=namespace,
                    source_chunk_ids=[chunk_id],
                    source_doc_ids=[doc_id],
                    properties=e.get("properties", {})
                ))
            
            relations = []
            for r in data.get("relations", []):
                source_id = slug(r["source"], namespace)
                target_id = slug(r["target"], namespace)
                relations.append(Relation(
                    id=f"{source_id}_{r['type']}_{target_id}",
                    source_id=source_id,
                    target_id=target_id,
                    relation_type=r["type"],
                    source_chunk_ids=[chunk_id]
                ))
            
            return entities, relations
            
        except Exception as e:
            _LOG.error(f"LLM extraction failed: {e}")
            return [], []


class TieredExtractor:
    COMPLEXITY_THRESHOLDS = {
        "simple": 500,
        "medium": 2000,
    }
    
    COMPLEX_INDICATORS = [
        r'\bстатья\s+\d+',
        r'\bпункт\s+\d+',
        r'\bдоговор[а-я]*\b',
        r'\bиск[а-я]*\b',
        r'\bрешение\s+суда',
        r'\bэкспертиз[а-я]*\b',
    ]

    def __init__(
        self,
        llm_client=None,
        lightweight_model: str = "gpt-4o-mini",
        heavy_model: str = "gpt-4o",
        entity_cache=None
    ):
        self.rule_extractor = RuleBasedExtractor()
        self.llm_extractor = LLMExtractor(llm_client, lightweight_model) if llm_client else None
        self.heavy_model = heavy_model
        self.entity_cache = entity_cache

    def estimate_complexity(self, text: str) -> ExtractionTier:
        length = len(text)
        
        if length < self.COMPLEXITY_THRESHOLDS["simple"]:
            return ExtractionTier.RULE_BASED
        
        complex_count = sum(
            1 for pattern in self.COMPLEX_INDICATORS
            if re.search(pattern, text, re.IGNORECASE)
        )
        
        if complex_count >= 3 or length > self.COMPLEXITY_THRESHOLDS["medium"]:
            return ExtractionTier.HEAVY_LLM
        
        return ExtractionTier.LIGHTWEIGHT_LLM

    async def extract(
        self,
        text: str,
        chunk_id: str,
        doc_id: str,
        namespace: str,
        force_tier: Optional[ExtractionTier] = None,
        schema_name: str = "default"
    ) -> Tuple[List[Entity], List[Relation], ExtractionTier]:
        tier = force_tier or self.estimate_complexity(text)
        
        if self.entity_cache and tier != ExtractionTier.RULE_BASED:
            model = self.heavy_model if tier == ExtractionTier.HEAVY_LLM else self.llm_extractor.model
            chunk_hash = self.entity_cache.compute_chunk_hash(text, model, schema_name)
            cached = self.entity_cache.get(chunk_hash)
            if cached:
                entities = [Entity(**e) for e in cached[0]]
                relations = [Relation(**r) for r in cached[1]]
                for e in entities:
                    e.source_chunk_ids = [chunk_id]
                    e.source_doc_ids = [doc_id]
                return entities, relations, tier
        
        if tier == ExtractionTier.RULE_BASED:
            entities, relations = self.rule_extractor.extract(text, chunk_id, doc_id, namespace)
        elif self.llm_extractor:
            if tier == ExtractionTier.HEAVY_LLM:
                self.llm_extractor.model = self.heavy_model
            entities, relations = await self.llm_extractor.extract(
                text, chunk_id, doc_id, namespace, tier
            )
            
            if self.entity_cache:
                model = self.heavy_model if tier == ExtractionTier.HEAVY_LLM else self.llm_extractor.model
                chunk_hash = self.entity_cache.compute_chunk_hash(text, model, schema_name)
                self.entity_cache.put(
                    chunk_hash, model, schema_name,
                    [e.to_dict() for e in entities],
                    [r.to_dict() for r in relations]
                )
        else:
            entities, relations = self.rule_extractor.extract(text, chunk_id, doc_id, namespace)
            tier = ExtractionTier.RULE_BASED
        
        return entities, relations, tier


def build_graph_from_chunks(
    chunks: List[Dict],
    doc_id: str,
    namespace: str,
    extractor: TieredExtractor,
    schema_name: str = "default"
) -> Tuple[List[Entity], List[Relation], Dict[str, Any]]:
    """
    Build graph from document chunks.
    Returns merged entities, relations, and stats.
    """
    import asyncio
    
    all_entities: Dict[str, Entity] = {}
    all_relations: Dict[str, Relation] = {}
    stats = {
        "chunks_processed": 0,
        "rule_based": 0,
        "lightweight_llm": 0,
        "heavy_llm": 0,
        "cache_hits": 0
    }
    
    async def process_chunk(chunk: Dict) -> Tuple[List[Entity], List[Relation], ExtractionTier]:
        chunk_id = chunk.get("chunk_id", f"{doc_id}#chunk{chunk.get('index', 0)}")
        text = chunk.get("text", "")
        return await extractor.extract(text, chunk_id, doc_id, namespace, schema_name=schema_name)
    
    async def process_all():
        tasks = [process_chunk(c) for c in chunks]
        return await asyncio.gather(*tasks)
    
    results = asyncio.run(process_all())
    
    for entities, relations, tier in results:
        stats["chunks_processed"] += 1
        if tier == ExtractionTier.RULE_BASED:
            stats["rule_based"] += 1
        elif tier == ExtractionTier.LIGHTWEIGHT_LLM:
            stats["lightweight_llm"] += 1
        else:
            stats["heavy_llm"] += 1
        
        for entity in entities:
            if entity.id in all_entities:
                existing = all_entities[entity.id]
                existing.source_chunk_ids = list(set(existing.source_chunk_ids + entity.source_chunk_ids))
                existing.source_doc_ids = list(set(existing.source_doc_ids + entity.source_doc_ids))
                existing.properties.update(entity.properties)
            else:
                all_entities[entity.id] = entity
        
        for relation in relations:
            if relation.id in all_relations:
                existing = all_relations[relation.id]
                existing.source_chunk_ids = list(set(existing.source_chunk_ids + relation.source_chunk_ids))
            else:
                all_relations[relation.id] = relation
    
    return list(all_entities.values()), list(all_relations.values()), stats
