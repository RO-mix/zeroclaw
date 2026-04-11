# core/query_intent.py
# -*- coding: utf-8 -*-
"""
Query intent classification for retrieval strategy selection.
"""
import re
import logging
from typing import Optional, Dict, Any, List
from dataclasses import dataclass
from enum import Enum, auto

_LOG = logging.getLogger("query_intent")


class QueryIntent(Enum):
    FACTUAL = auto()
    LEGAL_BASIS = auto()
    EXPLORATORY = auto()
    COMPARISON = auto()
    TIMELINE = auto()
    ENTITY_LOOKUP = auto()
    SUMMARY = auto()


@dataclass
class IntentResult:
    intent: QueryIntent
    confidence: float
    entities_mentioned: List[str]
    suggested_strategy: str
    metadata: Dict[str, Any] = None


class QueryIntentClassifier:
    FACTUAL_PATTERNS = [
        r'\bкто\b',
        r'\bчто\b',
        r'\bкогда\b',
        r'\bгде\b',
        r'\bсколько\b',
        r'\bкакой\b',
        r'\bwho\b',
        r'\bwhat\b',
        r'\bwhen\b',
        r'\bwhere\b',
        r'\bhow much\b',
    ]
    
    LEGAL_PATTERNS = [
        r'\bстатья\b',
        r'\bзакон\b',
        r'\bкодекс\b',
        r'\bправо\b',
        r'\bобязанност',
        r'\bнорм',
        r'\bрегулир',
        r'\barticle\b',
        r'\blaw\b',
        r'\bregulation\b',
    ]
    
    COMPARISON_PATTERNS = [
        r'\bсравни',
        r'\bразниц',
        r'\bотлича',
        r'\bпротив\b',
        r'\bvs\b',
        r'\bcompare\b',
        r'\bdifference\b',
    ]
    
    TIMELINE_PATTERNS = [
        r'\bхроноло',
        r'\bпоследовательност',
        r'\bистори',
        r'\bэтап',
        r'\btimeline\b',
        r'\bsequence\b',
        r'\bhistory\b',
    ]
    
    SUMMARY_PATTERNS = [
        r'\bитог',
        r'\bрезюм',
        r'\bкратко',
        r'\bосновн',
        r'\bsummar',
        r'\bbrief',
        r'\boverview\b',
    ]
    
    ENTITY_PATTERNS = [
        r'\bрасскажи о\b',
        r'\bинформаци[яю] о\b',
        r'\bкто такой\b',
        r'\bчто такое\b',
        r'\btell me about\b',
        r'\bwho is\b',
        r'\bwhat is\b',
    ]

    def __init__(self):
        self._compile_patterns()

    def _compile_patterns(self):
        self._factual = [re.compile(p, re.IGNORECASE) for p in self.FACTUAL_PATTERNS]
        self._legal = [re.compile(p, re.IGNORECASE) for p in self.LEGAL_PATTERNS]
        self._comparison = [re.compile(p, re.IGNORECASE) for p in self.COMPARISON_PATTERNS]
        self._timeline = [re.compile(p, re.IGNORECASE) for p in self.TIMELINE_PATTERNS]
        self._summary = [re.compile(p, re.IGNORECASE) for p in self.SUMMARY_PATTERNS]
        self._entity = [re.compile(p, re.IGNORECASE) for p in self.ENTITY_PATTERNS]

    def _count_matches(self, text: str, patterns: List[re.Pattern]) -> int:
        return sum(1 for p in patterns if p.search(text))

    def _extract_entities(self, text: str) -> List[str]:
        entities = []
        
        person_pattern = re.compile(r'\b([А-ЯЁ][а-яё]+\s+[А-ЯЁ]\.\s*[А-ЯЁ]\.)')
        for match in person_pattern.finditer(text):
            entities.append(match.group(0))
        
        org_pattern = re.compile(r'\b(ООО|ОАО|ЗАО|ПАО|АО)\s*[«"]?([^»"]+)[»"]?')
        for match in org_pattern.finditer(text):
            entities.append(match.group(0))
        
        return entities

    def classify(self, query: str) -> IntentResult:
        scores = {
            QueryIntent.FACTUAL: self._count_matches(query, self._factual),
            QueryIntent.LEGAL_BASIS: self._count_matches(query, self._legal),
            QueryIntent.COMPARISON: self._count_matches(query, self._comparison),
            QueryIntent.TIMELINE: self._count_matches(query, self._timeline),
            QueryIntent.SUMMARY: self._count_matches(query, self._summary),
            QueryIntent.ENTITY_LOOKUP: self._count_matches(query, self._entity),
        }
        
        if not any(scores.values()):
            scores[QueryIntent.EXPLORATORY] = 1
        
        max_intent = max(scores, key=scores.get)
        max_score = scores[max_intent]
        total_score = sum(scores.values()) or 1
        confidence = max_score / total_score
        
        entities = self._extract_entities(query)
        
        strategy_map = {
            QueryIntent.FACTUAL: "graph_primary",
            QueryIntent.LEGAL_BASIS: "graph_primary",
            QueryIntent.COMPARISON: "graph_weighted",
            QueryIntent.TIMELINE: "graph_primary",
            QueryIntent.SUMMARY: "vector_expand",
            QueryIntent.ENTITY_LOOKUP: "graph_primary",
            QueryIntent.EXPLORATORY: "graph_weighted",
        }
        
        return IntentResult(
            intent=max_intent,
            confidence=confidence,
            entities_mentioned=entities,
            suggested_strategy=strategy_map.get(max_intent, "graph_weighted"),
            metadata={"scores": {k.name: v for k, v in scores.items()}}
        )


_classifier = QueryIntentClassifier()


def classify_query(query: str) -> IntentResult:
    return _classifier.classify(query)
