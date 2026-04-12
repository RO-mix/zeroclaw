# -*- coding: utf-8 -*-
import os
import shutil
import uuid
import asyncio
import json
import logging
from pathlib import Path
from typing import Optional, List, Union
from contextlib import asynccontextmanager

from fastapi import FastAPI, UploadFile, File, Header, HTTPException, Depends, Request, Query
from fastapi.responses import JSONResponse, StreamingResponse, FileResponse
from pydantic import BaseModel
from dotenv import load_dotenv
import structlog
import contextvars
import redis

from tasks import parse_document, celery_app
from core.url_resolver import fetch_url_to_temp_file
from core.hasher import get_file_hash, get_url_hash
from core.storage_manager import check_duplicate, load_result
from core.config import settings

load_dotenv()

REDIS_URL = settings.redis.url
r_conn = redis.from_url(REDIS_URL)

structlog.configure(
    processors=[
        structlog.contextvars.merge_contextvars,
        structlog.processors.add_log_level,
        structlog.processors.TimeStamper(fmt="iso"),
        structlog.processors.JSONRenderer()
    ],
    logger_factory=structlog.PrintLoggerFactory(),
)
_LOG = structlog.get_logger("ingestion_api")

request_id_context = contextvars.ContextVar("request_id", default="system")

API_KEY = settings.server.api_key

UPLOAD_DIR = Path(settings.storage.upload_dir)
RESULTS_DIR = Path(settings.storage.results_dir)
UPLOAD_DIR.mkdir(parents=True, exist_ok=True)
RESULTS_DIR.mkdir(parents=True, exist_ok=True)

from ingestion_grpc_server import serve_ingestion_grpc
import threading

INGEST_GRPC_PORT = settings.server.grpc_port

@asynccontextmanager
async def lifespan(app: FastAPI):
    _LOG.info("Ingestion API starting up")
    
    # Warmup: validate config
    try:
        from core.config_validator import fail_fast_if_invalid
        fail_fast_if_invalid(settings)
    except Exception as e:
        _LOG.error("Config validation failed", error=str(e))
    
    # Start gRPC server
    grpc_thread = threading.Thread(target=serve_ingestion_grpc, args=(INGEST_GRPC_PORT,), daemon=True)
    grpc_thread.start()
    
    # Warmup: preload caches
    try:
        from core.document_store import DocumentStore
        from core.entity_cache import EntityCache
        from core.embedding_cache import EmbeddingCache
        
        _doc_store = DocumentStore()
        _entity_cache = EntityCache(settings.cache.entity_cache_path)
        _embedding_cache = EmbeddingCache(settings.cache.embedding_cache_path)
        
        app.state.doc_store = _doc_store
        app.state.entity_cache = _entity_cache
        app.state.embedding_cache = _embedding_cache
        _LOG.info("Caches initialized")
    except Exception as e:
        _LOG.warning("Cache initialization failed", error=str(e))
    
    yield
    _LOG.info("Ingestion API shutting down")

app = FastAPI(title="Universal Ingestion Hub", version="1.8.0", lifespan=lifespan)

@app.middleware("http")
async def request_id_middleware(request: Request, call_next):
    req_id = request.headers.get("X-Request-ID", str(uuid.uuid4()))
    structlog.contextvars.bind_contextvars(request_id=req_id)
    token = request_id_context.set(req_id)
    try:
        response = await call_next(request)
        response.headers["X-Request-ID"] = req_id
        return response
    finally:
        request_id_context.reset(token)

async def verify_api_key(x_api_key: str = Header(None)):
    if API_KEY and x_api_key != API_KEY:
        raise HTTPException(status_code=403, detail="Invalid API Key")

class JobStatus(BaseModel):
    job_id: str
    status: str
    progress: Optional[str] = None
    result_url: Optional[str] = None

@app.post("/v1/ingest", status_code=202, dependencies=[Depends(verify_api_key)])
async def ingest_document(
    file: Optional[UploadFile] = File(None),
    url: Optional[str] = Query(None),
    use_gpu: bool = Query(True),
    do_ocr: bool = Query(True),
    vectorize: bool = Query(False),
    use_browser: bool = Query(False)
):
    job_id = str(uuid.uuid4())
    temp_path = None
    content_hash = None
    
    if file:
        file_extension = Path(file.filename).suffix
        temp_path = UPLOAD_DIR / f"{job_id}{file_extension}"
        try:
            with temp_path.open("wb") as buffer:
                shutil.copyfileobj(file.file, buffer)
            content_hash = get_file_hash(str(temp_path))
        except Exception as e:
            _LOG.error("Failed to save upload", error=str(e))
            raise HTTPException(status_code=500, detail="Failed to save uploaded file")
    elif url:
        content_hash = get_url_hash(url)
    else:
        raise HTTPException(status_code=400, detail="Neither file nor URL provided")

    existing_job_id = check_duplicate(content_hash, r_conn)
    if existing_job_id:
        if temp_path and temp_path.exists(): os.remove(temp_path)
        return {"job_id": existing_job_id, "status": "completed", "cached": True}

    options = {
        "use_gpu": use_gpu, "do_ocr": do_ocr, "vectorize": vectorize,
        "use_browser": use_browser, "request_id": request_id_context.get(),
        "url": url, "content_hash": content_hash
    }
    parse_document.apply_async(args=[str(temp_path) if temp_path else None, options], task_id=job_id)
    return {"job_id": job_id, "status": "queued"}

@app.get("/v1/jobs/{job_id}", dependencies=[Depends(verify_api_key)])
async def get_job_status(job_id: str):
    task = celery_app.AsyncResult(job_id)
    if task.state == 'SUCCESS':
        res = task.result
        if isinstance(res, dict) and res.get("status") == "failed":
            return {"job_id": job_id, "status": "failed", "result": res}
        # Проверяем и MsgPack и JSON
        if (RESULTS_DIR / f"{job_id}.msgpack").exists() or (RESULTS_DIR / f"{job_id}.json").exists():
            return {"job_id": job_id, "status": "completed", "result_url": f"/v1/download/{job_id}"}
        # Если файлов нет, но задача SUCCESS (например, кэш очистили)
        return {"job_id": job_id, "status": "completed", "result": res}
    
    response = {"job_id": job_id, "status": task.state}
    if task.state == 'PROGRESS': response["progress"] = task.info.get('status')
    return response

@app.get("/v1/download/{job_id}", dependencies=[Depends(verify_api_key)])
async def download_result(job_id: str):
    # Приоритет MsgPack
    msg_path = RESULTS_DIR / f"{job_id}.msgpack"
    json_path = RESULTS_DIR / f"{job_id}.json"
    
    if msg_path.exists():
        return FileResponse(path=msg_path, filename=f"result_{job_id}.msgpack", media_type='application/x-msgpack')
    elif json_path.exists():
        return FileResponse(path=json_path, filename=f"result_{job_id}.json", media_type='application/json')
    
    raise HTTPException(status_code=404, detail="Result not found")

@app.get("/v1/health")
async def health():
    try:
        r_conn.ping()
        redis_up = True
    except:
        redis_up = False
    return {"status": "ok" if redis_up else "degraded", "redis_connected": redis_up, "version": "1.8.0"}


@app.get("/v1/ready")
async def ready():
    """Readiness probe - checks all backend connectivity."""
    checks = {
        "redis": False,
        "qdrant": False,
        "grafeo": False,
    }
    
    try:
        r_conn.ping()
        checks["redis"] = True
    except:
        pass
    
    try:
        import httpx
        qdrant_url = settings.qdrant.url
        async with httpx.AsyncClient(timeout=5.0) as client:
            resp = await client.get(f"{qdrant_url}/")
            checks["qdrant"] = resp.status_code == 200
    except:
        pass
    
    try:
        import httpx
        grafeo_url = settings.grafeo.url
        async with httpx.AsyncClient(timeout=5.0) as client:
            resp = await client.post(f"{grafeo_url}/cypher", json={"query": "RETURN 1"})
            checks["grafeo"] = resp.status_code == 200
    except:
        pass
    
    all_ready = checks["redis"]
    return {
        "ready": all_ready,
        "checks": checks
    }


@app.get("/v1/metrics")
async def metrics():
    """Return collected metrics."""
    try:
        from core.metrics import get_stats
        return get_stats()
    except Exception as e:
        return {"error": str(e)}


# ---------------------------------------------------------------------------
# Graph-RAG query pipeline endpoints
# ---------------------------------------------------------------------------

class QueryRequest(BaseModel):
    query: str
    namespace: str = "default"
    top_k: int = 10
    max_agree_iterations: int = 2
    include_analysis: bool = True

class DecomposeRequest(BaseModel):
    query: str

class ChunksRequest(BaseModel):
    chunk_ids: List[str]
    namespace: str = "default"


@app.post("/v1/decompose", dependencies=[Depends(verify_api_key)])
async def decompose_query(req: DecomposeRequest):
    """Decompose a query into sub-questions (deterministic, no LLM)."""
    from core.query_decomposer import QueryDecomposer

    qd = QueryDecomposer()
    result = qd.decompose(req.query)

    return {
        "original_query": result.original_query,
        "tier": result.tier.name,
        "is_complex": result.is_complex,
        "intent": result.intent.intent.name,
        "keywords": result.keywords,
        "sub_questions": [
            {"text": sq.text, "keywords": sq.keywords, "weight": sq.weight}
            for sq in result.sub_questions
        ],
        "tree": {
            "node_type": result.tree.node_type.name,
            "cost": result.tree.cost,
            "children_count": len(result.tree.children),
        },
    }


@app.post("/v1/chunks", dependencies=[Depends(verify_api_key)])
async def get_chunks(req: ChunksRequest):
    """Fetch specific chunks by ID from Qdrant."""
    from core.qdrant_client import QdrantClientWrapper

    qdrant = QdrantClientWrapper()
    collection = qdrant.collection_name(req.namespace)

    try:
        results = qdrant.client.scroll(
            collection_name=collection,
            scroll_filter=None,
            limit=len(req.chunk_ids),
            with_payload=True,
            with_vectors=False,
        )
        points = results[0] if results else []
        chunks = []
        requested = set(req.chunk_ids)
        for point in points:
            cid = point.payload.get("chunk_id", "")
            if cid in requested:
                chunks.append({
                    "chunk_id": cid,
                    "text": point.payload.get("text", ""),
                    "doc_id": point.payload.get("doc_id", ""),
                    "section": point.payload.get("section", ""),
                    "entity_ids": point.payload.get("entity_ids", []),
                })
        return {"chunks": chunks, "found": len(chunks), "requested": len(req.chunk_ids)}
    except Exception as e:
        _LOG.error("Chunk fetch failed", error=str(e))
        raise HTTPException(status_code=500, detail=str(e))


@app.post("/v1/query", dependencies=[Depends(verify_api_key)])
async def graph_rag_query(req: QueryRequest):
    """Full Graph-RAG query pipeline.

    Pipeline steps:
    1. QueryDecomposer.decompose(query)
    2. Qdrant hybrid search per sub-question
    3. Static graph seed lookup via Grafeo
    4. LocalGraphBuilder.build(passages) -> temp namespace
    5. LocalGraphBuilder.analyze() -> graph analytics
    6. AgREE evaluate -> re-query if gaps (max N iterations)
    7. Return evidence chains + analysis metadata
    8. Cleanup temp namespace
    """
    import time
    from core.query_decomposer import QueryDecomposer
    from core.local_graph_builder import LocalGraphBuilder, Passage
    from core.agree_loop import AgREELoop, AgREEConfig, Verdict
    from core.grafeo_client import GrafeoClient
    from core.qdrant_client import QdrantClientWrapper
    from core.embedding_client import EmbeddingClient

    t_start = time.monotonic()
    pipeline_log = []

    qd = QueryDecomposer()
    decomp = qd.decompose(req.query)
    pipeline_log.append({"step": "decompose", "tier": decomp.tier.name,
                         "sub_questions": len(decomp.sub_questions)})

    embedding_client = EmbeddingClient()
    qdrant = QdrantClientWrapper()
    all_passages: List[dict] = []
    seen_chunk_ids: set = set()

    t_search = time.monotonic()
    for sq in decomp.sub_questions:
        try:
            embeddings = await embedding_client.get_embeddings([sq.text])
            if embeddings:
                results = await qdrant.search(
                    namespace=req.namespace,
                    query_vector=embeddings[0],
                    limit=req.top_k,
                )
                for r in results:
                    cid = r.get("chunk_id", "")
                    if cid and cid not in seen_chunk_ids:
                        seen_chunk_ids.add(cid)
                        all_passages.append(r)
        except Exception as e:
            _LOG.warning("Search failed for sub-question", sq=sq.text[:80], error=str(e))

    pipeline_log.append({"step": "vector_search", "passages": len(all_passages),
                         "ms": int((time.monotonic() - t_search) * 1000)})

    t_graph_seed = time.monotonic()
    grafeo = GrafeoClient()
    graph_seed_chunks: List[str] = []
    try:
        for kw in decomp.keywords[:5]:
            kw_esc = kw.replace("'", "\\'")
            cypher = (
                f"MATCH (n) WHERE n.name =~ '(?i).*{kw_esc}.*' "
                f"AND (n.namespace = '{req.namespace}' OR n.namespace IS NULL) "
                f"RETURN n.source_chunk_ids LIMIT 5"
            )
            result = await grafeo._execute_cypher(cypher)
            for row in result.get("rows", []):
                if row and isinstance(row[0], list):
                    graph_seed_chunks.extend(row[0])
                elif row and isinstance(row[0], str):
                    graph_seed_chunks.extend(row[0].split("|"))
    except Exception as e:
        _LOG.warning("Grafeo seed lookup failed (non-fatal)", error=str(e))

    pipeline_log.append({"step": "graph_seeds", "seed_chunks": len(graph_seed_chunks),
                         "ms": int((time.monotonic() - t_graph_seed) * 1000)})

    passages = [
        Passage(
            chunk_id=p.get("chunk_id", ""),
            text=p.get("text", ""),
            doc_id=p.get("doc_id", ""),
            score=p.get("score", 0.0),
        )
        for p in all_passages
    ]

    t_local_graph = time.monotonic()
    builder = LocalGraphBuilder(grafeo)
    await builder.build(passages)
    analysis = await builder.analyze()
    pipeline_log.append({"step": "local_graph", "nodes": analysis.node_count,
                         "edges": analysis.edge_count,
                         "ms": int((time.monotonic() - t_local_graph) * 1000)})

    t_agree = time.monotonic()
    agree_config = AgREEConfig(max_iterations=req.max_agree_iterations)
    agree = AgREELoop(agree_config)
    eval_result = agree.evaluate(analysis, decomp.sub_questions, decomp.keywords)

    agree_iterations = 1
    while eval_result.verdict == Verdict.GAPS_FOUND and agree_iterations < req.max_agree_iterations:
        agree_iterations += 1
        for rsq in eval_result.refined_sub_questions:
            try:
                embeddings = await embedding_client.get_embeddings([rsq.text])
                if embeddings:
                    results = await qdrant.search(
                        namespace=req.namespace,
                        query_vector=embeddings[0],
                        limit=5,
                    )
                    for r in results:
                        cid = r.get("chunk_id", "")
                        if cid and cid not in seen_chunk_ids:
                            seen_chunk_ids.add(cid)
                            passages.append(Passage(
                                chunk_id=cid, text=r.get("text", ""),
                                doc_id=r.get("doc_id", ""), score=r.get("score", 0.0),
                            ))
            except Exception:
                pass

        await builder.cleanup()
        builder = LocalGraphBuilder(grafeo)
        await builder.build(passages)
        analysis = await builder.analyze()
        eval_result = agree.evaluate(analysis, decomp.sub_questions, decomp.keywords)

    pipeline_log.append({"step": "agree", "verdict": eval_result.verdict.name,
                         "iterations": agree_iterations,
                         "coverage": round(eval_result.coverage_score, 3),
                         "ms": int((time.monotonic() - t_agree) * 1000)})

    response = {
        "query": req.query,
        "sub_questions": [
            {"text": sq.text, "keywords": sq.keywords}
            for sq in decomp.sub_questions
        ],
        "passages": [
            {"chunk_id": p.chunk_id, "doc_id": p.doc_id, "score": p.score}
            for p in passages[:20]
        ],
        "evidence_chains": analysis.evidence_chains[:10],
        "agree": {
            "verdict": eval_result.verdict.name,
            "iterations": agree_iterations,
            "coverage_score": round(eval_result.coverage_score, 3),
            "gaps": [
                {"type": g.gap_type, "description": g.description}
                for g in eval_result.gaps
            ],
        },
        "graph_seeds": graph_seed_chunks[:20],
        "keywords": decomp.keywords,
        "total_ms": int((time.monotonic() - t_start) * 1000),
    }

    if req.include_analysis:
        response["analysis"] = {
            "node_count": analysis.node_count,
            "edge_count": analysis.edge_count,
            "connected_components": analysis.connected_components,
            "communities": len(analysis.communities),
            "pagerank_top": analysis.pagerank_top[:5],
            "bridges": analysis.bridges[:5],
        }

    response["pipeline_log"] = pipeline_log

    from core.metrics import record_latency, increment as metrics_increment
    for step in pipeline_log:
        ms = step.get("ms")
        if ms is not None:
            record_latency(f"pipeline_{step['step']}", float(ms))
    record_latency("pipeline_total", float(response["total_ms"]))
    metrics_increment("pipeline_queries")

    await builder.cleanup()

    return response


if __name__ == "__main__":
    import uvicorn
    uvicorn.run(app, host="127.0.0.1", port=8888)
