# -*- coding: utf-8 -*-
import pytest
from core.query_decomposer import QueryDecomposer, NodeType, DecompositionTier, extract_keywords, QueryIntent

def test_extract_keywords():
    text = "How does `MultiplexMemory` connect to `Grafeo` and SQLite?"
    keywords = extract_keywords(text)
    # The current implementation returns keywords as extracted from text (case-sensitive)
    assert "MultiplexMemory" in keywords
    assert "Grafeo" in keywords
    assert "SQLite" in keywords
    # Stop words should be removed
    assert "does" not in keywords
    assert "and" not in keywords

def test_deterministic_split_comparison():
    decomposer = QueryDecomposer()
    query = "Compare MultiplexMemory vs NoneMemory"
    result = decomposer.decompose(query)
    
    assert result.tier == DecompositionTier.DETERMINISTIC
    assert len(result.sub_questions) >= 2
    assert result.tree.node_type == NodeType.AND
    assert any("MultiplexMemory" in sq.text for sq in result.sub_questions)
    assert any("NoneMemory" in sq.text for sq in result.sub_questions)

def test_deterministic_split_multi_hop():
    decomposer = QueryDecomposer()
    query = "How does User connect to Case?"
    result = decomposer.decompose(query)
    
    assert result.tier == DecompositionTier.DETERMINISTIC
    assert len(result.sub_questions) == 3  # A, B, and the original query
    assert result.sub_questions[0].text == "What is User?"
    assert result.sub_questions[1].text == "What is Case?"

def test_deterministic_split_conditional():
    decomposer = QueryDecomposer()
    query = "What happens if the witness is lying?"
    result = decomposer.decompose(query)
    
    assert result.tier == DecompositionTier.DETERMINISTIC
    assert len(result.sub_questions) == 2
    assert "witness is lying" in result.sub_questions[0].text

def test_passthrough_simple_query():
    decomposer = QueryDecomposer()
    query = "What is the capital of France?"
    result = decomposer.decompose(query)
    
    assert result.tier == DecompositionTier.PASSTHROUGH
    assert len(result.sub_questions) == 1
    assert result.sub_questions[0].text == query

@pytest.mark.asyncio
async def test_decompose_async_matches_sync():
    decomposer = QueryDecomposer()
    query = "Trace the historical evolution of the legal framework surrounding digital assets in the European Union from 2010 to 2024"
    sync_r = decomposer.decompose(query)
    async_r = await decomposer.decompose_async(query)
    assert sync_r.tier == async_r.tier
    assert len(sync_r.sub_questions) == len(async_r.sub_questions)
    assert sync_r.original_query == async_r.original_query
