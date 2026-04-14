# -*- coding: utf-8 -*-
import os
import shutil
import uuid
import asyncio
import json
import logging
from pathlib import Path
from typing import Optional, Union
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
from core.graph_rag_pipeline import ChunksRequest, QueryRequest, execute_get_chunks, execute_graph_rag_query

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

class DecomposeRequest(BaseModel):
    query: str


@app.post("/v1/decompose", dependencies=[Depends(verify_api_key)])
async def decompose_query(req: DecomposeRequest):
    """Decompose a query into sub-questions (deterministic, no LLM)."""
    from core.decompose_bridge import decompose_http_dict

    return decompose_http_dict(req.query)


@app.post("/v1/chunks", dependencies=[Depends(verify_api_key)])
async def get_chunks(req: ChunksRequest):
    """Fetch specific chunks by ID from Qdrant."""
    try:
        return await execute_get_chunks(req)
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
    return await execute_graph_rag_query(req)


if __name__ == "__main__":
    import uvicorn
    uvicorn.run(app, host="127.0.0.1", port=8888)
