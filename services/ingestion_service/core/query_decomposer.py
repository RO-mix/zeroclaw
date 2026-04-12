# core/query_decomposer.py
# -*- coding: utf-8 -*-
"""
QueryDecomposer: hybrid deterministic + LLM query decomposition.

Deterministic by default (no LLM cost). LLM refinement is optional and
only triggered for complex multi-hop queries when an LLM client is provided.

Supports AND/OR tree structure for sub-questions:
  - AND: all sub-questions must be answered (conjunction, comparison)
  - OR:  any sub-question can satisfy the query (alternatives)

Integrates with QueryIntentClassifier for strategy selection.
"""
import re
import logging
from typing import List, Dict, Any, Optional, Tuple
from dataclasses import dataclass, field
from enum import Enum, auto

from core.query_intent import QueryIntentClassifier, IntentResult, QueryIntent
from core.metrics import Timer, increment

_LOG = logging.getLogger("query_decomposer")


class NodeType(Enum):
    AND = auto()
    OR = auto()
    LEAF = auto()


class DecompositionTier(Enum):
    PASSTHROUGH = auto()
    DETERMINISTIC = auto()
    LLM_REFINED = auto()


@dataclass
class SubQuestion:
    """A leaf node in the AND/OR decomposition tree."""
    text: str
    keywords: List[str] = field(default_factory=list)
    intent: Optional[QueryIntent] = None
    weight: float = 1.0
    parent_relation: str = "AND"


@dataclass
class DecompositionNode:
    """Node in the AND/OR decomposition tree."""
    node_type: NodeType
    question: Optional[str] = None
    children: List["DecompositionNode"] = field(default_factory=list)
    sub_questions: List[SubQuestion] = field(default_factory=list)
    cost: float = 1.0


@dataclass
class DecompositionResult:
    """Complete decomposition result."""
    original_query: str
    tier: DecompositionTier
    intent: IntentResult
    tree: DecompositionNode
    sub_questions: List[SubQuestion]
    keywords: List[str]
    is_complex: bool


_CONJUNCTION_RE = re.compile(
    r"\b(?:and|и|а также|а еще|плюс)\b",
    re.IGNORECASE,
)
_COMPARISON_RE = re.compile(
    r"\b(?:(?:how|чем|как)\s+(?:does|do|is|are)?\s*(?:\w+\s+){0,3}"
    r"(?:differ|отличается|compare|сравни|vs\.?|versus|против))\b"
    r"|\b(?:difference|различие|разница)\s+(?:between|между)\b"
    r"|\b(\w+)\s+(?:vs\.?|versus|против|или)\s+(\w+)\b",
    re.IGNORECASE,
)
_MULTI_HOP_RE = re.compile(
    r"\b(?:how does|как)\s+(\w+)\s+(?:connect|relate|link|связан|соединен)\s+"
    r"(?:to|with|с|к)\s+(\w+)",
    re.IGNORECASE,
)
_CONDITIONAL_RE = re.compile(
    r"\b(?:what happens|что будет|что произойдет)\s+(?:if|when|если|когда)\b",
    re.IGNORECASE,
)
_AGGREGATION_RE = re.compile(
    r"\b(?:which|какой|какие|how many|сколько)\s+\w+\s+"
    r"(?:have|has|имеют?|most|больше всего|least|меньше всего)\b",
    re.IGNORECASE,
)

_STOP_WORDS_EN = {
    "the", "a", "an", "is", "are", "was", "were", "be", "been", "being",
    "have", "has", "had", "do", "does", "did", "will", "would", "could",
    "should", "may", "might", "shall", "can", "must", "need",
    "in", "on", "at", "to", "for", "of", "with", "by", "from", "as",
    "into", "through", "during", "before", "after", "above", "below",
    "between", "under", "over", "about", "against", "along",
    "and", "but", "or", "not", "no", "if", "when", "where", "how",
    "what", "which", "who", "whom", "this", "that", "these", "those",
    "it", "its", "i", "me", "my", "we", "our", "you", "your", "he",
    "she", "they", "them", "their",
}

_STOP_WORDS_RU = {
    "и", "в", "на", "с", "по", "не", "что", "как", "это", "для",
    "из", "к", "от", "за", "до", "при", "без", "но", "да", "же",
    "ли", "бы", "все", "его", "её", "их", "мы", "вы", "он", "она",
    "они", "мне", "нас", "вам", "тот", "этот", "так", "уже", "ещё",
    "или", "если", "когда", "где", "чем", "кто", "чего", "тем",
}


def extract_keywords(text: str, max_keywords: int = 10) -> List[str]:
    """Extract meaningful keywords from query text.

    Strips stop words, short tokens, and normalizes case.
    Inline code tokens (backtick-wrapped) get highest priority.
    """
    with Timer("extract_keywords"):
        keywords: List[str] = []
        seen: set = set()

        for m in re.finditer(r"`([^`\n]+)`", text):
            kw = m.group(1).strip()
            low = kw.lower()
            if low not in seen and len(kw) >= 2:
                seen.add(low)
                keywords.append(kw)

        stop = _STOP_WORDS_EN | _STOP_WORDS_RU
        for token in re.findall(r"\b[a-zA-Zа-яА-ЯёЁ_]{3,}\b", text):
            low = token.lower()
            if low not in stop and low not in seen:
                seen.add(low)
                keywords.append(token)

        return keywords[:max_keywords]


class QueryDecomposer:
    """Hybrid query decomposer: deterministic splitting + optional LLM.

    Default mode: deterministic (zero LLM calls).
    If `llm_client` is provided and query is complex, optionally refines
    the decomposition with a single LLM call.
    """

    COMPLEXITY_THRESHOLD = 80

    LLM_DECOMPOSE_PROMPT = (
        "Decompose this question into 2-4 simpler sub-questions that together "
        "answer the original. Return JSON:\n"
        '{"sub_questions": ["q1", "q2", ...], "relation": "AND"|"OR"}\n\n'
        "Question: {question}\n\nJSON:"
    )

    def __init__(
        self,
        llm_client=None,
        llm_model: str = "gpt-4o-mini",
        enable_llm: bool = False,
    ):
        self._intent_classifier = QueryIntentClassifier()
        self._llm_client = llm_client
        self._llm_model = llm_model
        self._enable_llm = enable_llm and llm_client is not None

    def decompose(self, query: str) -> DecompositionResult:
        """Synchronous decomposition (deterministic only)."""
        with Timer("decompose_deterministic"):
            intent = self._intent_classifier.classify(query)
            keywords = extract_keywords(query)

            sub_questions, node_type, tier = self._deterministic_split(query, intent)

            if not sub_questions:
                sub_questions = [SubQuestion(text=query, keywords=keywords, intent=intent.intent)]
                tier = DecompositionTier.PASSTHROUGH

            is_complex = self._is_complex(query, intent) or len(sub_questions) >= 2
            if is_complex:
                increment("decompose_complex")

            for sq in sub_questions:
                if not sq.keywords:
                    sq.keywords = extract_keywords(sq.text)
                if sq.intent is None:
                    sq.intent = intent.intent

            tree = self._build_tree(sub_questions, node_type, query)

            result = DecompositionResult(
                original_query=query,
                tier=tier,
                intent=intent,
                tree=tree,
                sub_questions=sub_questions,
                keywords=keywords,
                is_complex=is_complex,
            )
            increment("decompose_total")
            return result

    async def decompose_async(self, query: str) -> DecompositionResult:
        """Async decomposition with optional LLM refinement for complex queries."""
        result = self.decompose(query)

        if (
            self._enable_llm
            and result.is_complex
            and result.tier == DecompositionTier.DETERMINISTIC
            and len(result.sub_questions) <= 1
        ):
            with Timer("decompose_llm_refine"):
                refined = await self._llm_refine(query)
            if refined:
                result.sub_questions = refined
                result.tier = DecompositionTier.LLM_REFINED
                result.tree = self._build_tree(refined, NodeType.AND, query)
                for sq in result.sub_questions:
                    if not sq.keywords:
                        sq.keywords = extract_keywords(sq.text)

        return result

    def _is_complex(self, query: str, intent: IntentResult) -> bool:
        if len(query) > self.COMPLEXITY_THRESHOLD:
            return True
        if intent.intent in (QueryIntent.COMPARISON, QueryIntent.TIMELINE):
            return True
        if _MULTI_HOP_RE.search(query) or _CONDITIONAL_RE.search(query):
            return True
        if _AGGREGATION_RE.search(query):
            return True
        return False

    def _deterministic_split(
        self, query: str, intent: IntentResult,
    ) -> Tuple[List[SubQuestion], NodeType, DecompositionTier]:

        cmp = _COMPARISON_RE.search(query)
        if cmp or intent.intent == QueryIntent.COMPARISON:
            subs = self._split_comparison(query)
            if subs:
                return subs, NodeType.AND, DecompositionTier.DETERMINISTIC

        hop = _MULTI_HOP_RE.search(query)
        if hop:
            entity_a = hop.group(1)
            entity_b = hop.group(2)
            return [
                SubQuestion(text=f"What is {entity_a}?", keywords=[entity_a], weight=0.8),
                SubQuestion(text=f"What is {entity_b}?", keywords=[entity_b], weight=0.8),
                SubQuestion(text=query, keywords=extract_keywords(query), weight=1.0),
            ], NodeType.AND, DecompositionTier.DETERMINISTIC

        cond = _CONDITIONAL_RE.search(query)
        if cond:
            parts = re.split(r"\b(?:if|when|если|когда)\b", query, maxsplit=1, flags=re.IGNORECASE)
            if len(parts) == 2:
                condition = parts[1].strip().rstrip("?")
                return [
                    SubQuestion(text=f"What is {condition}?", keywords=extract_keywords(condition)),
                    SubQuestion(text=query, keywords=extract_keywords(query)),
                ], NodeType.AND, DecompositionTier.DETERMINISTIC

        parts = _CONJUNCTION_RE.split(query)
        parts = [p.strip() for p in parts if p.strip() and len(p.strip()) > 10]
        if len(parts) >= 2:
            subs = [SubQuestion(text=p, keywords=extract_keywords(p)) for p in parts]
            return subs, NodeType.AND, DecompositionTier.DETERMINISTIC

        return [], NodeType.LEAF, DecompositionTier.PASSTHROUGH

    def _split_comparison(self, query: str) -> List[SubQuestion]:
        vs = re.search(
            r"(\w[\w\s]{1,30}?)\s+(?:vs\.?|versus|против|или)\s+(\w[\w\s]{1,30})",
            query, re.IGNORECASE,
        )
        if vs:
            a, b = vs.group(1).strip(), vs.group(2).strip()
            return [
                SubQuestion(text=f"What is {a}?", keywords=extract_keywords(a), weight=0.8),
                SubQuestion(text=f"What is {b}?", keywords=extract_keywords(b), weight=0.8),
                SubQuestion(text=query, keywords=extract_keywords(query), weight=1.0),
            ]

        between = re.search(
            r"(?:between|между)\s+(\w[\w\s]{1,30}?)\s+(?:and|и)\s+(\w[\w\s]{1,30})",
            query, re.IGNORECASE,
        )
        if between:
            a, b = between.group(1).strip(), between.group(2).strip()
            return [
                SubQuestion(text=f"What is {a}?", keywords=extract_keywords(a), weight=0.8),
                SubQuestion(text=f"What is {b}?", keywords=extract_keywords(b), weight=0.8),
                SubQuestion(text=query, keywords=extract_keywords(query), weight=1.0),
            ]

        differ = re.search(
            r"(?:how does|чем)\s+(\w[\w\s]{1,30}?)\s+(?:differ|отличается)\s+"
            r"(?:from|от)\s+(\w[\w\s]{1,30})",
            query, re.IGNORECASE,
        )
        if differ:
            a, b = differ.group(1).strip(), differ.group(2).strip()
            return [
                SubQuestion(text=f"What is {a}?", keywords=extract_keywords(a), weight=0.8),
                SubQuestion(text=f"What is {b}?", keywords=extract_keywords(b), weight=0.8),
                SubQuestion(text=query, keywords=extract_keywords(query), weight=1.0),
            ]

        return []

    async def _llm_refine(self, query: str) -> Optional[List[SubQuestion]]:
        """Optional LLM-based decomposition for queries deterministic can't split."""
        import json as _json

        prompt = self.LLM_DECOMPOSE_PROMPT.format(question=query)
        try:
            response = await self._llm_client.complete(
                prompt=prompt,
                model=self._llm_model,
                max_tokens=500,
                temperature=0.1,
            )
            text = response.strip()
            if text.startswith("```"):
                text = text.split("```")[1]
                if text.startswith("json"):
                    text = text[4:]
            data = _json.loads(text)
            subs = data.get("sub_questions", [])
            relation = data.get("relation", "AND").upper()
            if not subs or len(subs) < 2:
                return None
            return [
                SubQuestion(
                    text=sq,
                    keywords=extract_keywords(sq),
                    parent_relation=relation,
                )
                for sq in subs[:4]
            ]
        except Exception as e:
            _LOG.warning("LLM decomposition failed (falling back): %s", e)
            return None

    def _build_tree(
        self,
        sub_questions: List[SubQuestion],
        node_type: NodeType,
        original: str,
    ) -> DecompositionNode:
        if len(sub_questions) <= 1:
            return DecompositionNode(
                node_type=NodeType.LEAF,
                question=original,
                sub_questions=sub_questions,
                cost=1.0,
            )
        children = [
            DecompositionNode(
                node_type=NodeType.LEAF,
                question=sq.text,
                sub_questions=[sq],
                cost=sq.weight,
            )
            for sq in sub_questions
        ]
        if node_type == NodeType.AND:
            total_cost = sum(c.cost for c in children)
        else:
            total_cost = min(c.cost for c in children) if children else 1.0

        return DecompositionNode(
            node_type=node_type,
            question=original,
            children=children,
            sub_questions=sub_questions,
            cost=total_cost,
        )
