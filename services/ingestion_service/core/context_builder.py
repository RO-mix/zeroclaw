# core/context_builder.py
# -*- coding: utf-8 -*-
"""
Structured context compression for LLM.
Formats retrieved facts, norms, evidence, and quotes into compact context.
"""
import logging
from typing import List, Dict, Any, Optional
from dataclasses import dataclass

_LOG = logging.getLogger("context_builder")


@dataclass
class ContextConfig:
    max_tokens: int = 4000
    max_facts: int = 10
    max_evidence: int = 5
    max_quotes: int = 3
    include_sources: bool = True
    format: str = "structured"


class ContextBuilder:
    def __init__(self, config: ContextConfig = None, schema=None):
        self.config = config or ContextConfig()
        self.schema = schema

    def build(
        self,
        entities: List[Dict[str, Any]],
        relations: List[Dict[str, Any]],
        chunks: List[Dict[str, Any]],
        query: Optional[str] = None
    ) -> str:
        if self.schema:
            return self.schema.format_context(entities, relations)
        
        if self.config.format == "structured":
            return self._build_structured(entities, relations, chunks, query)
        else:
            return self._build_flat(entities, relations, chunks)

    def _build_structured(
        self,
        entities: List[Dict[str, Any]],
        relations: List[Dict[str, Any]],
        chunks: List[Dict[str, Any]],
        query: Optional[str] = None
    ) -> str:
        sections = []
        
        if query:
            sections.append(f"## Query\n{query}\n")
        
        facts = [e for e in entities if e.get("type") == "Fact"]
        if facts:
            sections.append("## Established Facts")
            for f in facts[:self.config.max_facts]:
                date = f.get("properties", {}).get("date", "")
                date_str = f" [{date}]" if date else ""
                sections.append(f"- {f.get('name')}{date_str}")
            sections.append("")
        
        evidence = [e for e in entities if e.get("type") == "Evidence"]
        if evidence:
            sections.append("## Evidence")
            for e in evidence[:self.config.max_evidence]:
                etype = e.get("properties", {}).get("type", "document")
                sections.append(f"- [{etype}] {e.get('name')}")
            sections.append("")
        
        norms = [e for e in entities if e.get("type") == "LegalNorm"]
        if norms:
            sections.append("## Legal Basis")
            for n in norms:
                props = n.get("properties", {})
                code = props.get("code", "")
                article = props.get("article", "")
                sections.append(f"- {code} ст. {article}: {n.get('name')}")
            sections.append("")
        
        persons = [e for e in entities if e.get("type") == "Person"]
        orgs = [e for e in entities if e.get("type") == "Organization"]
        if persons or orgs:
            sections.append("## Parties")
            for p in persons:
                role = p.get("properties", {}).get("role", "")
                role_str = f" ({role})" if role else ""
                sections.append(f"- {p.get('name')}{role_str}")
            for o in orgs:
                otype = o.get("properties", {}).get("type", "")
                type_str = f" [{otype}]" if otype else ""
                sections.append(f"- {o.get('name')}{type_str}")
            sections.append("")
        
        supports = [r for r in relations if r.get("type") == "SUPPORTS"]
        contradicts = [r for r in relations if r.get("type") == "CONTRADICTS"]
        
        if supports:
            sections.append("## Supporting Relations")
            for r in supports[:5]:
                sections.append(f"- {r.get('source')} supports {r.get('target')}")
            sections.append("")
        
        if contradicts:
            sections.append("## Contradictions")
            for r in contradicts[:5]:
                sections.append(f"- {r.get('source')} contradicts {r.get('target')}")
            sections.append("")
        
        if chunks and self.config.include_sources:
            sections.append("## Source Quotes")
            for c in chunks[:self.config.max_quotes]:
                text = c.get("text", "")[:500]
                page = c.get("page_no")
                page_str = f" (p.{page})" if page else ""
                sections.append(f"> {text}...{page_str}")
                sections.append("")
        
        context = "\n".join(sections)
        
        if len(context) > self.config.max_tokens * 4:
            context = context[:self.config.max_tokens * 4] + "\n\n[Context truncated]"
        
        return context

    def _build_flat(
        self,
        entities: List[Dict[str, Any]],
        relations: List[Dict[str, Any]],
        chunks: List[Dict[str, Any]]
    ) -> str:
        lines = []
        
        if entities:
            lines.append("Entities:")
            for e in entities[:20]:
                lines.append(f"- {e.get('name')} ({e.get('type')})")
        
        if relations:
            lines.append("\nRelations:")
            for r in relations[:10]:
                lines.append(f"- {r.get('source')} --[{r.get('type')}]--> {r.get('target')}")
        
        if chunks:
            lines.append("\nRelevant text:")
            for c in chunks[:5]:
                lines.append(f"- {c.get('text', '')[:200]}...")
        
        return "\n".join(lines)

    def estimate_tokens(self, text: str) -> int:
        return len(text) // 4
