# -*- coding: utf-8 -*-
import pytest
from core.agree_loop import AgREELoop, AgREEConfig, Verdict
from core.local_graph_builder import LocalGraphAnalysis
from core.query_decomposer import SubQuestion

def test_agree_sufficient_coverage():
    config = AgREEConfig(min_coverage_score=0.5)
    agree = AgREELoop(config)
    
    analysis = LocalGraphAnalysis(
        namespace="test",
        node_count=10,
        edge_count=5,
        connected_components=1,
        communities=[{"members": ["entity1", "entity2"]}],
        pagerank_top=[{"node_id": "entity1", "score": 0.5}],
        evidence_chains=["chain1", "bridge1"]
    )
    
    sub_questions = [SubQuestion(text="What is entity1?", keywords=["entity1"])]
    query_keywords = ["entity1"]
    
    result = agree.evaluate(analysis, sub_questions, query_keywords)
    assert result.verdict == Verdict.SUFFICIENT
    assert result.coverage_score > 0.5

def test_agree_detects_gaps_disconnected():
    config = AgREEConfig(max_cc_components=1)
    agree = AgREELoop(config)
    
    # 3 components is more than max_cc_components=1
    analysis = LocalGraphAnalysis(
        namespace="test",
        node_count=10,
        edge_count=5,
        connected_components=3,
        communities=[],
        pagerank_top=[],
        evidence_chains=[]
    )
    
    result = agree.evaluate(analysis, [], [])
    assert result.verdict == Verdict.GAPS_FOUND
    assert any(g.gap_type == "disconnected_components" for g in result.gaps)

def test_agree_detects_missing_keywords():
    agree = AgREELoop()
    
    analysis = LocalGraphAnalysis(
        namespace="test",
        node_count=5,
        edge_count=2,
        connected_components=1,
        communities=[{"members": ["apple"]}],
        pagerank_top=[{"node_id": "apple"}],
        evidence_chains=[]
    )
    
    query_keywords = ["banana", "cherry"]
    result = agree.evaluate(analysis, [], query_keywords)
    
    assert result.verdict == Verdict.GAPS_FOUND
    assert result.keyword_coverage == 0.0
    assert any(g.gap_type == "missing_keywords" for g in result.gaps)

def test_agree_max_iterations():
    config = AgREEConfig(max_iterations=1)
    agree = AgREELoop(config)
    
    analysis = LocalGraphAnalysis(namespace="test", node_count=10, edge_count=5, connected_components=5)
    
    # Iteration 1
    result1 = agree.evaluate(analysis, [], [])
    assert result1.verdict == Verdict.GAPS_FOUND
    
    # Iteration 2 (exceeds max_iterations=1)
    result2 = agree.evaluate(analysis, [], [])
    assert result2.verdict == Verdict.MAX_ITERATIONS
