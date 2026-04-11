# tasks.py
# -*- coding: utf-8 -*-
import os
import time
import logging
import asyncio
from pathlib import Path
import structlog
from celery import Celery

from core.embedding_client import EmbeddingClient
from core.url_resolver import fetch_url_to_temp_file
from core.legacy_converter import convert_to_docx
from core.storage_manager import save_result, register_hash
from core.storage_manager import save_result, register_hash
import redis
from core.config import settings

structlog.configure(
    processors=[
        structlog.contextvars.merge_contextvars,
        structlog.processors.add_log_level,
        structlog.processors.TimeStamper(fmt="iso"),
        structlog.processors.JSONRenderer()
    ],
    logger_factory=structlog.PrintLoggerFactory(),
)
_LOG = structlog.get_logger("ingestion_worker")

REDIS_URL = settings.redis.url
celery_app = Celery("ingestion_tasks", broker=REDIS_URL, backend=REDIS_URL)
r_conn = redis.from_url(REDIS_URL)


async def _async_process_ingestion(file_path: str, options: dict, task_id: str):
    """Асинхронная логика делегирования инджеста в Inference Hub."""
    timings = {}
    start_total = time.time()
    request_id = options.get("request_id", "unknown")
    url = options.get("url")
    content_hash = options.get("content_hash")
    
    structlog.contextvars.bind_contextvars(job_id=task_id, request_id=request_id)
    temp_files = [file_path] if file_path else []
    
    try:
        # 1. Fetch
        if url and not file_path:
            t_start = time.time()
            downloaded, err = fetch_url_to_temp_file(url, use_browser=options.get("use_browser", False))
            if err: raise Exception(f"Download error: {err}")
            file_path = downloaded
            temp_files.append(file_path)
            timings['fetch_sec'] = time.time() - t_start

        # 2. Legacy Convert (Local)
        if file_path and file_path.lower().endswith(".doc"):
            t_start = time.time()
            modern, err = convert_to_docx(file_path)
            if not err:
                file_path = modern
                temp_files.append(file_path)
            timings['legacy_convert_sec'] = time.time() - t_start

        # 3. SOTA: Delegate to Inference Hub via gRPC Stream
        t_start = time.time()
        client = EmbeddingClient()
        try:
            # Стримим файл в Windows Hub и получаем результат
            result = await client.process_document_stream(file_path, options, request_id=request_id)
            timings['inference_hub_sec'] = time.time() - t_start
            
            timings['total_sec'] = time.time() - start_total
            
            final_result = {
                "job_id": task_id,
                "status": "completed",
                "title": result.get("title", ""),
                "markdown": result.get("markdown", ""),
                "chunks": result.get("chunks", []),
                "metadata": {
                    "timings": timings,
                    "request_id": request_id,
                    "source_url": url,
                    "content_hash": content_hash
                }
            }
            
            save_result(task_id, final_result)
            if content_hash: register_hash(content_hash, task_id, r_conn)
            return final_result
            
        finally:
            await client.close()
            
    except Exception as e:
        _LOG.exception("ingestion_failed", error=str(e))
        return {"status": "failed", "error": str(e)}
    finally:
        for f in temp_files:
            if f and os.path.exists(f):
                try: os.remove(f)
                except: pass
        structlog.contextvars.unbind_contextvars("job_id", "request_id")

@celery_app.task(name="parse_document", bind=True)
def parse_document(self, file_path, options):
    """Синхронная обертка Celery для запуска асинхронного пайплайна."""
    return asyncio.run(_async_process_ingestion(file_path, options, self.request.id))


@celery_app.task(name="process_ingestion", bind=True)
def process_ingestion(self, file_path, options):
    """Alias for parse_document - used by gRPC server."""
    return asyncio.run(_async_process_ingestion(file_path, options, self.request.id))
