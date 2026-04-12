# core/agree_loop.py
# -*- coding: utf-8 -*-
"""
AgREE (Adaptive Graph-based Retrieval Evaluation and Enhancement):
iterative self-reflection loop that evaluates whether the retrieved context
is sufficient to answer the query, using graph analytics from the local
(ephemeral) graph.

Evaluation signals (all from Grafeo-native algorithms, no reimplementation):
  - Connected Components (CC): >1 component = disconnected evidence = gaps
  - Louvain communities: sub-question coverage check
  - Cross-passage bridges: low bridge count = weak evidence chains
  - PageRank top entities: coverage of query keywords

If gaps are found, AgREE refines the sub-questions and signals a re-retrieve.
Deterministic by default. Max 2 iterations (configurable).
"""
import logging
from typing import List, Dict, Any, Optional, Tuple, Set
from dataclasses import dataclass, field
from enum import Enum, auto

from core.local_graph_builder import LocalGraphAnalysis
from core.query_decomposer import SubQuestion, extract_keywords
from core.metrics import Timer, increment

_LOG = logging.getLogger("agree_loop")


class Verdict(Enum):
    SUFFICIENT = auto()
    GAPS_FOUND = auto()
    MAX_ITERATIONS = auto()


@dataclass
class GapInfo:
    """Describes a detected gap in the retrieved context."""
    gap_type: str
    description: str
    missing_keywords: List[str] = field(default_factory=list)
    suggested_refinement: Optional[str] = None
    severity: float = 0.5


@dataclass
class EvaluationResult:
    """Result of a single AgREE evaluation iteration."""
    verdict: Verdict
    iteration: int
    gaps: List[GapInfo] = field(default_factory=list)
    refined_sub_questions: List[SubQuestion] = field(default_factory=list)
    coverage_score: float = 0.0
    cc_count: int = 1
    community_count: int = 0
    bridge_count: int = 0
    keyword_coverage: float = 0.0
    details: Dict[str, Any] = field(default_factory=dict)


@dataclass
class AgREEConfig:
    """Configuration for the AgREE evaluation loop."""
    max_iterations: int = 2
    min_coverage_score: float = 0.6
    max_cc_components: int = 2
    min_bridge_ratio: float = 0.1
    min_keyword_coverage: float = 0.5
    min_nodes_for_eval: int = 3


class AgREELoop:
    """Iterative self-reflection loop for retrieval sufficiency.

    Usage:
        agree = AgREELoop(config)
        result = agree.evaluate(analysis, sub_questions, query_keywords)
        if result.verdict == Verdict.GAPS_FOUND:
            # re-retrieve with result.refined_sub_questions
            ...
    """

    def __init__(self, config: Optional[AgREEConfig] = None):
        self._config = config or AgREEConfig()
        self._iteration = 0

    @property
    def iteration(self) -> int:
        return self._iteration

    def reset(self):
        self._iteration = 0

    def evaluate(
        self,
        analysis: LocalGraphAnalysis,
        sub_questions: List[SubQuestion],
        query_keywords: List[str],
    ) -> EvaluationResult:
        """Evaluate whether the local graph provides sufficient evidence.

        Checks:
        1. CC count: multiple disconnected components = evidence gaps
        2. Keyword coverage: query keywords present in graph entities
        3. Sub-question coverage: each sub-question has supporting entities
        4. Bridge ratio: cross-passage bridges indicate strong evidence
        """
        with Timer("agree_evaluate"):
            self._iteration += 1
            cfg = self._config

            if self._iteration > cfg.max_iterations:
                increment("agree_iterations")
                increment("agree_max_iterations")
                return EvaluationResult(
                    verdict=Verdict.MAX_ITERATIONS,
                    iteration=self._iteration,
                    coverage_score=0.0,
                    details={"reason": "max iterations reached"},
                )

            if analysis.node_count < cfg.min_nodes_for_eval:
                increment("agree_iterations")
                increment("agree_sufficient")
                return EvaluationResult(
                    verdict=Verdict.SUFFICIENT,
                    iteration=self._iteration,
                    coverage_score=1.0,
                    cc_count=analysis.connected_components,
                    details={"reason": "too few nodes for meaningful evaluation"},
                )

            gaps: List[GapInfo] = []

            cc_score = self._evaluate_cc(analysis, gaps)
            kw_coverage = self._evaluate_keyword_coverage(analysis, query_keywords, gaps)
            sq_coverage = self._evaluate_subquestion_coverage(analysis, sub_questions, gaps)
            bridge_score = self._evaluate_bridges(analysis, gaps)

            coverage_score = (
                cc_score * 0.3
                + kw_coverage * 0.3
                + sq_coverage * 0.25
                + bridge_score * 0.15
            )

            if coverage_score >= cfg.min_coverage_score and not gaps:
                verdict = Verdict.SUFFICIENT
            elif gaps:
                verdict = Verdict.GAPS_FOUND
            else:
                verdict = Verdict.SUFFICIENT

            refined = []
            if verdict == Verdict.GAPS_FOUND:
                refined = self._build_refinements(gaps, sub_questions, query_keywords)

            result = EvaluationResult(
                verdict=verdict,
                iteration=self._iteration,
                gaps=gaps,
                refined_sub_questions=refined,
                coverage_score=coverage_score,
                cc_count=analysis.connected_components,
                community_count=len(analysis.communities),
                bridge_count=len(analysis.evidence_chains),
                keyword_coverage=kw_coverage,
                details={
                    "cc_score": cc_score,
                    "kw_coverage": kw_coverage,
                    "sq_coverage": sq_coverage,
                    "bridge_score": bridge_score,
                },
            )

            increment("agree_iterations")
            if verdict == Verdict.SUFFICIENT:
                increment("agree_sufficient")
            elif verdict == Verdict.GAPS_FOUND:
                increment("agree_gaps_found")
            elif verdict == Verdict.MAX_ITERATIONS:
                increment("agree_max_iterations")

            _LOG.info(
                "AgREE iter=%d verdict=%s coverage=%.2f gaps=%d refined=%d",
                self._iteration, verdict.name, coverage_score,
                len(gaps), len(refined),
            )
            return result

    def _evaluate_cc(self, analysis: LocalGraphAnalysis, gaps: List[GapInfo]) -> float:
        """Connected Components check: >max = disconnected evidence."""
        cc = analysis.connected_components
        max_cc = self._config.max_cc_components

        if cc <= 1:
            return 1.0
        if cc <= max_cc:
            return 0.7
        gaps.append(GapInfo(
            gap_type="disconnected_components",
            description=f"Evidence graph has {cc} disconnected components (max {max_cc})",
            severity=min(1.0, cc / (max_cc * 2)),
            suggested_refinement="Add bridging query to connect evidence clusters",
        ))
        return max(0.0, 1.0 - (cc - max_cc) * 0.2)

    def _evaluate_keyword_coverage(
        self,
        analysis: LocalGraphAnalysis,
        query_keywords: List[str],
        gaps: List[GapInfo],
    ) -> float:
        """Check how many query keywords appear in graph entities."""
        if not query_keywords:
            return 1.0

        entity_tokens: Set[str] = set()
        for pr in analysis.pagerank_top:
            node_id = pr.get("node_id", "")
            normalized = node_id.lower().replace("_", "").replace("-", "")
            entity_tokens.add(normalized)
            entity_tokens.add(node_id.lower())

        for comm in analysis.communities:
            for member in comm.get("members", []):
                m = str(member).lower()
                entity_tokens.add(m)
                entity_tokens.add(m.replace("_", "").replace("-", ""))

        covered = 0
        missing: List[str] = []
        for kw in query_keywords:
            kw_norm = kw.lower().replace("_", "").replace("-", "")
            if any(kw_norm in tok for tok in entity_tokens):
                covered += 1
            else:
                missing.append(kw)

        coverage = covered / len(query_keywords)

        if coverage < self._config.min_keyword_coverage and missing:
            gaps.append(GapInfo(
                gap_type="missing_keywords",
                description=f"Keywords not found in graph: {', '.join(missing[:5])}",
                missing_keywords=missing,
                severity=1.0 - coverage,
            ))

        return coverage

    def _evaluate_subquestion_coverage(
        self,
        analysis: LocalGraphAnalysis,
        sub_questions: List[SubQuestion],
        gaps: List[GapInfo],
    ) -> float:
        """Check that each sub-question has supporting entities."""
        if not sub_questions or len(sub_questions) <= 1:
            return 1.0

        all_entity_text = " ".join(
            str(m).lower().replace("_", "") for comm in analysis.communities
            for m in comm.get("members", [])
        )
        for pr in analysis.pagerank_top:
            all_entity_text += " " + str(pr.get("node_id", "")).lower().replace("_", "")

        covered = 0
        uncovered_sqs: List[SubQuestion] = []

        for sq in sub_questions:
            sq_covered = False
            for kw in sq.keywords:
                if kw.lower().replace("_", "") in all_entity_text:
                    sq_covered = True
                    break
            if sq_covered:
                covered += 1
            else:
                uncovered_sqs.append(sq)

        coverage = covered / len(sub_questions)

        if uncovered_sqs:
            for sq in uncovered_sqs:
                gaps.append(GapInfo(
                    gap_type="uncovered_subquestion",
                    description=f"Sub-question has no supporting entities: '{sq.text[:80]}'",
                    missing_keywords=sq.keywords[:3],
                    severity=0.7,
                    suggested_refinement=sq.text,
                ))

        return coverage

    def _evaluate_bridges(self, analysis: LocalGraphAnalysis, gaps: List[GapInfo]) -> float:
        """Cross-passage bridges indicate evidence chain strength."""
        if analysis.node_count == 0:
            return 1.0

        bridge_count = len(analysis.evidence_chains)
        bridge_ratio = bridge_count / max(1, analysis.node_count)

        if bridge_ratio >= self._config.min_bridge_ratio:
            return 1.0
        if bridge_count > 0:
            return 0.5 + (bridge_ratio / self._config.min_bridge_ratio) * 0.5

        gaps.append(GapInfo(
            gap_type="no_bridges",
            description="No cross-passage bridges found; evidence is isolated per passage",
            severity=0.6,
            suggested_refinement="Retrieve additional passages connecting existing entities",
        ))
        return 0.0

    def _build_refinements(
        self,
        gaps: List[GapInfo],
        original_sqs: List[SubQuestion],
        query_keywords: List[str],
    ) -> List[SubQuestion]:
        """Build refined sub-questions from detected gaps."""
        refined: List[SubQuestion] = []
        seen_texts: Set[str] = set()

        for gap in gaps:
            if gap.suggested_refinement and gap.suggested_refinement not in seen_texts:
                seen_texts.add(gap.suggested_refinement)
                kws = gap.missing_keywords or extract_keywords(gap.suggested_refinement)
                refined.append(SubQuestion(
                    text=gap.suggested_refinement,
                    keywords=kws,
                    weight=gap.severity,
                ))

            if gap.gap_type == "missing_keywords" and gap.missing_keywords:
                for kw in gap.missing_keywords[:2]:
                    q = f"What is {kw}?"
                    if q not in seen_texts:
                        seen_texts.add(q)
                        refined.append(SubQuestion(
                            text=q,
                            keywords=[kw],
                            weight=0.6,
                        ))

        return refined[:4]
