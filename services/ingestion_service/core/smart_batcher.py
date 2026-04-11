# core/smart_batcher.py
# -*- coding: utf-8 -*-
"""
Complexity-aware batching for LLM calls.
Groups chunks by estimated complexity to optimize batch sizes.
"""
import logging
import re
from typing import List, Dict, Any, Tuple, Callable
from dataclasses import dataclass
from enum import Enum, auto

_LOG = logging.getLogger("smart_batcher")


class ComplexityLevel(Enum):
    SIMPLE = auto()
    MEDIUM = auto()
    COMPLEX = auto()


@dataclass
class BatchConfig:
    simple_batch_size: int = 20
    medium_batch_size: int = 10
    complex_batch_size: int = 5
    simple_max_tokens: int = 500
    medium_max_tokens: int = 2000
    complex_indicators: List[str] = None
    
    def __post_init__(self):
        if self.complex_indicators is None:
            self.complex_indicators = [
                r'\bстатья\s+\d+',
                r'\bпункт\s+\d+',
                r'\bдоговор',
                r'\bиск',
                r'\bрешение\s+суда',
                r'\bэкспертиз',
                r'\bзакон',
                r'\bкодекс',
            ]


class SmartBatcher:
    def __init__(self, config: BatchConfig = None):
        self.config = config or BatchConfig()
        self._complex_patterns = [
            re.compile(p, re.IGNORECASE) 
            for p in self.config.complex_indicators
        ]

    def estimate_complexity(self, text: str) -> ComplexityLevel:
        length = len(text)
        
        if length < self.config.simple_max_tokens:
            return ComplexityLevel.SIMPLE
        
        complex_count = sum(
            1 for pattern in self._complex_patterns
            if pattern.search(text)
        )
        
        if complex_count >= 3 or length > self.config.medium_max_tokens:
            return ComplexityLevel.COMPLEX
        
        return ComplexityLevel.MEDIUM

    def get_batch_size(self, complexity: ComplexityLevel) -> int:
        if complexity == ComplexityLevel.SIMPLE:
            return self.config.simple_batch_size
        elif complexity == ComplexityLevel.MEDIUM:
            return self.config.medium_batch_size
        else:
            return self.config.complex_batch_size

    def create_batches(
        self, 
        items: List[Dict[str, Any]], 
        text_key: str = "text"
    ) -> List[Tuple[ComplexityLevel, List[Dict[str, Any]]]]:
        by_complexity: Dict[ComplexityLevel, List[Dict[str, Any]]] = {
            ComplexityLevel.SIMPLE: [],
            ComplexityLevel.MEDIUM: [],
            ComplexityLevel.COMPLEX: [],
        }
        
        for item in items:
            text = item.get(text_key, "")
            complexity = self.estimate_complexity(text)
            by_complexity[complexity].append(item)
        
        batches = []
        
        for complexity, complexity_items in by_complexity.items():
            if not complexity_items:
                continue
            
            batch_size = self.get_batch_size(complexity)
            for i in range(0, len(complexity_items), batch_size):
                batch = complexity_items[i:i + batch_size]
                batches.append((complexity, batch))
        
        return batches

    async def process_batches(
        self,
        items: List[Dict[str, Any]],
        process_fn: Callable[[List[Dict[str, Any]], ComplexityLevel], Any],
        text_key: str = "text"
    ) -> List[Any]:
        batches = self.create_batches(items, text_key)
        results = []
        
        for complexity, batch in batches:
            _LOG.debug(f"Processing batch of {len(batch)} {complexity.name} items")
            batch_results = await process_fn(batch, complexity)
            results.extend(batch_results)
        
        return results

    def stats(self, items: List[Dict[str, Any]], text_key: str = "text") -> Dict[str, Any]:
        counts = {
            ComplexityLevel.SIMPLE: 0,
            ComplexityLevel.MEDIUM: 0,
            ComplexityLevel.COMPLEX: 0,
        }
        
        for item in items:
            text = item.get(text_key, "")
            complexity = self.estimate_complexity(text)
            counts[complexity] += 1
        
        total = len(items)
        return {
            "total_items": total,
            "simple": counts[ComplexityLevel.SIMPLE],
            "medium": counts[ComplexityLevel.MEDIUM],
            "complex": counts[ComplexityLevel.COMPLEX],
            "simple_pct": round(counts[ComplexityLevel.SIMPLE] / total * 100, 1) if total else 0,
            "medium_pct": round(counts[ComplexityLevel.MEDIUM] / total * 100, 1) if total else 0,
            "complex_pct": round(counts[ComplexityLevel.COMPLEX] / total * 100, 1) if total else 0,
        }
