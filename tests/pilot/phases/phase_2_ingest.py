# -*- coding: utf-8 -*-
import time
import logging
from orchestrator import PhaseResult

_LOG = logging.getLogger("sota_benchmark")

async def run(phase_num: int = 2) -> PhaseResult:
    """Phase 2: Ingest benchmark document."""
    t = time.monotonic()
    try:
        from ingest_benchmark_doc import (
            chunk_markdown, extract_graph, build_entity_chunk_map,
            build_chunk_entity_map, embed_and_upsert, ingest_graph,
            DOC_PATH, DOC_ID,
        )

        if not DOC_PATH.exists():
            return PhaseResult(
                phase=phase_num, name="Ingest Benchmark Document", status="failed",
                duration_ms=(time.monotonic() - t) * 1000,
                errors=[f"Document not found: {DOC_PATH}"])

        text = DOC_PATH.read_text(encoding="utf-8")
        chunks = chunk_markdown(text, DOC_ID)
        graph_json = extract_graph(chunks)
        entity_chunk_map = build_entity_chunk_map(graph_json)
        chunk_entity_map = build_chunk_entity_map(entity_chunk_map)

        upserted = 0
        try:
            ids = await embed_and_upsert(chunks, chunk_entity_map)
            upserted = len(ids)
        except Exception as e:
            _LOG.warning("Qdrant upsert failed (continuing): %s", e)

        try:
            await ingest_graph(graph_json)
        except Exception as e:
            _LOG.warning("Grafeo ingestion failed (continuing): %s", e)

        duration = (time.monotonic() - t) * 1000
        return PhaseResult(
            phase=phase_num, name="Ingest Benchmark Document", status="passed",
            duration_ms=duration,
            details={
                "chunks": len(chunks),
                "entities": len(graph_json.get("nodes", [])),
                "relations": len(graph_json.get("edges", [])),
                "upserted_to_qdrant": upserted,
            },
        )
    except Exception as e:
        return PhaseResult(
            phase=phase_num, name="Ingest Benchmark Document", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])
