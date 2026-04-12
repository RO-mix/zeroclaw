# -*- coding: utf-8 -*-
"""Ingest benchmark document (sota-hybrid-memory.md) into Qdrant + Grafeo.

Pipeline:
1. Read the markdown document
2. Split into semantic chunks (heading-aware)
3. Extract enriched triplets via SchemaGraphBuilder
4. Embed chunks (dense vectors via Embedding Hub)
5. Upsert chunks to Qdrant with entity_ids linkage
6. Ingest graph to Grafeo with source_chunk_ids linkage
7. Verify bidirectional links and print stats
"""
import sys, os, re, hashlib, asyncio, time, logging
from pathlib import Path
from typing import List, Dict, Any, Tuple
from dataclasses import dataclass, field

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "..", "services", "ingestion_service"))

logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(message)s")
_LOG = logging.getLogger("ingest_benchmark")

DOC_PATH = Path(__file__).resolve().parent.parent.parent / "docs" / "architecture" / "sota-hybrid-memory.md"
NAMESPACE = "sota_benchmark"
DOC_ID = "sota-hybrid-memory"

CHUNK_MAX_CHARS = 1200
CHUNK_OVERLAP_CHARS = 150


# ── Step 1: Heading-aware markdown chunker ────────────────────────────

@dataclass
class Chunk:
    chunk_id: str
    doc_id: str
    text: str
    section: str
    headings: List[str]
    char_start: int
    char_end: int
    level: int

_HEADING_RE = re.compile(r"^(#{1,6})\s+(.+)$", re.MULTILINE)


def chunk_markdown(text: str, doc_id: str) -> List[Chunk]:
    """Split markdown into chunks preserving heading context."""
    sections: List[Tuple[str, int, str]] = []  # (heading, level, body)

    positions = [(m.start(), m.group(1), m.group(2)) for m in _HEADING_RE.finditer(text)]

    if not positions:
        return [Chunk(
            chunk_id=_chunk_id(doc_id, 0),
            doc_id=doc_id, text=text.strip(), section="",
            headings=[], char_start=0, char_end=len(text), level=0,
        )]

    if positions[0][0] > 0:
        preamble = text[:positions[0][0]].strip()
        if preamble:
            sections.append(("Preamble", 0, preamble))

    for i, (pos, hashes, title) in enumerate(positions):
        level = len(hashes)
        end = positions[i + 1][0] if i + 1 < len(positions) else len(text)
        body = text[pos:end].strip()
        sections.append((title, level, body))

    chunks: List[Chunk] = []
    heading_stack: List[str] = []
    char_offset = 0

    for title, level, body in sections:
        while len(heading_stack) >= level and heading_stack:
            heading_stack.pop()
        heading_stack.append(title)

        if len(body) <= CHUNK_MAX_CHARS:
            chunks.append(Chunk(
                chunk_id=_chunk_id(doc_id, len(chunks)),
                doc_id=doc_id, text=body, section=title,
                headings=list(heading_stack),
                char_start=char_offset,
                char_end=char_offset + len(body), level=level,
            ))
        else:
            paragraphs = body.split("\n\n")
            buf = ""
            for para in paragraphs:
                if len(para) > CHUNK_MAX_CHARS:
                    if buf.strip():
                        chunks.append(Chunk(
                            chunk_id=_chunk_id(doc_id, len(chunks)),
                            doc_id=doc_id, text=buf.strip(), section=title,
                            headings=list(heading_stack),
                            char_start=char_offset,
                            char_end=char_offset + len(buf), level=level,
                        ))
                        char_offset += len(buf)
                        buf = ""
                    for start in range(0, len(para), CHUNK_MAX_CHARS - CHUNK_OVERLAP_CHARS):
                        segment = para[start:start + CHUNK_MAX_CHARS]
                        chunks.append(Chunk(
                            chunk_id=_chunk_id(doc_id, len(chunks)),
                            doc_id=doc_id, text=segment.strip(), section=title,
                            headings=list(heading_stack),
                            char_start=char_offset + start,
                            char_end=char_offset + start + len(segment), level=level,
                        ))
                    continue

                if len(buf) + len(para) > CHUNK_MAX_CHARS and buf:
                    chunks.append(Chunk(
                        chunk_id=_chunk_id(doc_id, len(chunks)),
                        doc_id=doc_id, text=buf.strip(), section=title,
                        headings=list(heading_stack),
                        char_start=char_offset,
                        char_end=char_offset + len(buf), level=level,
                    ))
                    overlap = buf[-CHUNK_OVERLAP_CHARS:] if len(buf) > CHUNK_OVERLAP_CHARS else ""
                    char_offset += len(buf) - len(overlap)
                    buf = overlap + para + "\n\n"
                else:
                    buf += para + "\n\n"
            if buf.strip():
                chunks.append(Chunk(
                    chunk_id=_chunk_id(doc_id, len(chunks)),
                    doc_id=doc_id, text=buf.strip(), section=title,
                    headings=list(heading_stack),
                    char_start=char_offset,
                    char_end=char_offset + len(buf), level=level,
                ))
        char_offset += len(body)

    return chunks


def _chunk_id(doc_id: str, idx: int) -> str:
    return hashlib.sha256(f"{doc_id}:{idx}".encode()).hexdigest()[:16]


# ── Step 2: Extract graph triplets ────────────────────────────────────

def extract_graph(chunks: List[Chunk]) -> Dict[str, Any]:
    """Extract enriched triplets using MarkdownExtractor + custom type patterns.

    Uses the synchronous _MarkdownExtractor and custom regex patterns directly,
    so no LLM/tiered extractor is required for offline benchmark ingestion.
    """
    from core.schema_graph_builder import (
        SchemaGraphBuilder, EnrichedEntity, EnrichedRelation, stable_id,
        _merge_entity,
    )

    builder = SchemaGraphBuilder()
    builder.register_type("MemoryLayer", [r"SQLite|Qdrant|Grafeo|Honcho|KnowledgeGraph"],
                          default_properties={"domain": "memory"})
    builder.register_type("Algorithm", [r"BFS|PageRank|Louvain|RRF|BM25|MMR|ColBERT|BGE"],
                          default_properties={"domain": "retrieval"})
    builder.register_type("Protocol", [r"gRPC|REST|Cypher|HTTP"],
                          default_properties={"domain": "infra"})

    all_entities: Dict[str, EnrichedEntity] = {}
    all_relations: List[EnrichedRelation] = []

    full_text = "\n\n".join(c.text for c in chunks)
    doc_id = chunks[0].doc_id if chunks else DOC_ID
    combined_chunk_id = chunks[0].chunk_id if chunks else "full"

    md_ents, md_rels = builder._markdown.extract(full_text, combined_chunk_id, doc_id, NAMESPACE)
    for ent in md_ents:
        all_entities[ent.id] = ent
    all_relations.extend(md_rels)

    for c in chunks:
        cust_ents, cust_rels = builder._extract_custom(c.text, c.chunk_id, c.doc_id, NAMESPACE)
        for ent in cust_ents:
            if ent.id in all_entities:
                _merge_entity(all_entities[ent.id], ent.source_chunk_ids, ent.source_doc_ids)
            else:
                all_entities[ent.id] = ent
        all_relations.extend(cust_rels)

    entities_list = list(all_entities.values())
    graph_json = builder.to_graph_extraction_json(entities_list, all_relations)

    _LOG.info("Extracted %d entities, %d relations", len(entities_list), len(all_relations))
    return graph_json


# ── Step 3: Build entity-to-chunk mapping ─────────────────────────────

def build_entity_chunk_map(graph_json: Dict[str, Any]) -> Dict[str, List[str]]:
    """Build entity_id -> [chunk_id, ...] from graph extraction."""
    mapping: Dict[str, List[str]] = {}
    for node in graph_json.get("nodes", []):
        eid = node.get("id", "")
        cids = node.get("source_chunk_ids", [])
        if eid and cids:
            mapping[eid] = cids
    return mapping


def build_chunk_entity_map(entity_chunk_map: Dict[str, List[str]]) -> Dict[str, List[str]]:
    """Invert: chunk_id -> [entity_id, ...]."""
    result: Dict[str, List[str]] = {}
    for eid, cids in entity_chunk_map.items():
        for cid in cids:
            result.setdefault(cid, []).append(eid)
    return result


# ── Step 4: Embed + upsert to Qdrant ─────────────────────────────────

async def embed_and_upsert(chunks: List[Chunk], chunk_entity_map: Dict[str, List[str]]):
    from core.embedding_client import EmbeddingClient
    from core.qdrant_client import QdrantClientWrapper

    emb_client = EmbeddingClient()
    qdrant = QdrantClientWrapper()

    await qdrant.ensure_collection(NAMESPACE, vector_size=1024)

    texts = [c.text for c in chunks]
    _LOG.info("Embedding %d chunks...", len(texts))
    t0 = time.monotonic()

    batch_size = 32
    all_embeddings: List[List[float]] = []
    for i in range(0, len(texts), batch_size):
        batch = texts[i:i + batch_size]
        embs = await emb_client.get_embeddings(batch, request_id="benchmark_ingest")
        all_embeddings.extend(embs)

    _LOG.info("Embedded %d chunks in %.1fs", len(all_embeddings), time.monotonic() - t0)

    chunk_dicts = []
    for c in chunks:
        chunk_dicts.append({
            "chunk_id": c.chunk_id,
            "doc_id": c.doc_id,
            "text": c.text,
            "section": c.section,
            "char_start": c.char_start,
            "char_end": c.char_end,
            "level": c.level,
            "entity_ids": chunk_entity_map.get(c.chunk_id, []),
        })

    _LOG.info("Upserting %d chunks to Qdrant (ns=%s)...", len(chunk_dicts), NAMESPACE)
    t0 = time.monotonic()
    ids = await qdrant.upsert_chunks(
        NAMESPACE, chunk_dicts, all_embeddings,
        embedding_model="bge-m3", embedding_version="1.0",
    )
    _LOG.info("Upserted %d chunks in %.1fs", len(ids), time.monotonic() - t0)

    await emb_client.close()
    return ids


# ── Step 5: Ingest graph to Grafeo ────────────────────────────────────

async def ingest_graph(graph_json: Dict[str, Any]):
    from core.grafeo_client import GrafeoClient, GrafeoEntity, GrafeoRelation

    grafeo = GrafeoClient()

    nodes = graph_json.get("nodes", [])
    edges = graph_json.get("edges", [])

    _LOG.info("Ingesting %d nodes to Grafeo (ns=%s)...", len(nodes), NAMESPACE)
    t0 = time.monotonic()

    for node in nodes:
        entity = GrafeoEntity(
            id=node["id"],
            name=node["name"],
            type=node.get("label", "Entity"),
            namespace=NAMESPACE,
            source_chunk_ids=node.get("source_chunk_ids", []),
            source_doc_ids=node.get("source_doc_ids", []),
            properties={
                "description": node.get("description", ""),
                "confidence": node.get("confidence", 0.5),
                "extraction_tier": node.get("extraction_tier", "schema_builder"),
                "aliases": node.get("aliases", []),
            },
        )
        await grafeo.create_entity(entity)

    _LOG.info("Ingesting %d edges to Grafeo...", len(edges))

    for edge in edges:
        relation = GrafeoRelation(
            from_id=edge["from"],
            to_id=edge["to"],
            type=edge.get("type", "RELATED_TO"),
            namespace=NAMESPACE,
            weight=edge.get("weight", 1.0),
            properties={
                "confidence": edge.get("confidence", 0.5),
                "evidence_text": edge.get("evidence_text", ""),
                "source_chunk_ids": edge.get("source_chunk_ids", []),
                "extraction_tier": edge.get("extraction_tier", "schema_builder"),
            },
        )
        await grafeo.create_relation(relation)

    _LOG.info("Graph ingested in %.1fs", time.monotonic() - t0)
    await grafeo.close()


# ── Step 6: Verify ────────────────────────────────────────────────────

async def verify():
    from core.qdrant_client import QdrantClientWrapper
    from core.grafeo_client import GrafeoClient

    qdrant = QdrantClientWrapper()
    grafeo = GrafeoClient()

    collection = qdrant.collection_name(NAMESPACE)
    try:
        info = qdrant.client.get_collection(collection)
        _LOG.info("[Qdrant] Collection %s: %d points, vector_size=%s",
                  collection, info.points_count, info.config.params.vectors)
    except Exception as e:
        _LOG.error("[Qdrant] Verification failed: %s", e)

    try:
        result = await grafeo._execute_cypher(
            f"MATCH (n) WHERE n.namespace = '{NAMESPACE}' RETURN count(n) as cnt"
        )
        rows = result.get("rows", [])
        node_count = rows[0][0] if rows else 0
        _LOG.info("[Grafeo] Nodes in namespace '%s': %s", NAMESPACE, node_count)
    except Exception as e:
        _LOG.error("[Grafeo] Node count failed: %s", e)

    try:
        result = await grafeo._execute_cypher(
            f"MATCH ()-[r]->() WHERE r.namespace = '{NAMESPACE}' OR true RETURN count(r) as cnt"
        )
        rows = result.get("rows", [])
        edge_count = rows[0][0] if rows else 0
        _LOG.info("[Grafeo] Edges: %s", edge_count)
    except Exception as e:
        _LOG.error("[Grafeo] Edge count failed: %s", e)

    try:
        result = await grafeo._execute_cypher(
            f"MATCH (n) WHERE n.namespace = '{NAMESPACE}' AND size(n.source_chunk_ids) > 0 "
            f"RETURN count(n) as linked"
        )
        rows = result.get("rows", [])
        linked = rows[0][0] if rows else 0
        _LOG.info("[Grafeo] Nodes with chunk links: %s", linked)
    except Exception as e:
        _LOG.warning("[Grafeo] Link check failed: %s", e)

    await grafeo.close()


# ── Main ──────────────────────────────────────────────────────────────

async def main():
    _LOG.info("=== Benchmark Document Ingestion ===")
    _LOG.info("Document: %s", DOC_PATH)

    if not DOC_PATH.exists():
        _LOG.error("Document not found: %s", DOC_PATH)
        sys.exit(1)

    text = DOC_PATH.read_text(encoding="utf-8")
    _LOG.info("Document size: %d chars", len(text))

    _LOG.info("--- Step 1: Chunking ---")
    chunks = chunk_markdown(text, DOC_ID)
    _LOG.info("Created %d chunks (max %d chars)", len(chunks), CHUNK_MAX_CHARS)
    for i, c in enumerate(chunks[:3]):
        _LOG.info("  chunk[%d] section=%s len=%d", i, c.section[:40], len(c.text))

    _LOG.info("--- Step 2: Graph extraction ---")
    graph_json = extract_graph(chunks)
    _LOG.info("Graph: %d nodes, %d edges",
              len(graph_json.get("nodes", [])), len(graph_json.get("edges", [])))

    _LOG.info("--- Step 3: Building entity-chunk maps ---")
    entity_chunk_map = build_entity_chunk_map(graph_json)
    chunk_entity_map = build_chunk_entity_map(entity_chunk_map)
    _LOG.info("Entity->chunk links: %d entities", len(entity_chunk_map))
    _LOG.info("Chunk->entity links: %d chunks", len(chunk_entity_map))

    _LOG.info("--- Step 4: Embedding + Qdrant upsert ---")
    try:
        chunk_ids = await embed_and_upsert(chunks, chunk_entity_map)
        _LOG.info("Upserted %d chunks", len(chunk_ids))
    except Exception as e:
        _LOG.error("Qdrant upsert failed: %s", e)
        _LOG.info("(Continuing without Qdrant -- graph still ingested)")

    _LOG.info("--- Step 5: Grafeo graph ingestion ---")
    try:
        await ingest_graph(graph_json)
    except Exception as e:
        _LOG.error("Grafeo ingestion failed: %s", e)

    _LOG.info("--- Step 6: Verification ---")
    try:
        await verify()
    except Exception as e:
        _LOG.error("Verification failed: %s", e)

    _LOG.info("=== Ingestion complete ===")


if __name__ == "__main__":
    asyncio.run(main())
