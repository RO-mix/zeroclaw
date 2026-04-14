# -*- coding: utf-8 -*-
"""
gRPC server for Ingestion Service.
Implements all RPCs defined in ingestion.proto.
"""
import os
import logging
import asyncio
import hashlib
from pathlib import Path
from concurrent import futures
from datetime import datetime
from typing import Iterator

import grpc
from protos import ingestion_pb2, ingestion_pb2_grpc
from tasks import celery_app, process_ingestion

from core.config import settings
from core.document_store import DocumentStore, generate_doc_id
from core.document_lock import DocumentLock, MockDocumentLock
from core.hasher import get_file_hash, get_url_hash

_LOG = logging.getLogger("ingestion_grpc")

try:
    import redis
    _redis = redis.from_url(settings.redis.url)
    _doc_lock = DocumentLock(_redis)
except Exception as e:
    _LOG.warning(f"Redis not available, using mock lock: {e}")
    _doc_lock = MockDocumentLock()

_doc_store = DocumentStore()

VERSION = "1.0.0"


class IngestionServicer(ingestion_pb2_grpc.IngestionServiceServicer):
    
    # =========================================================================
    # Job Management (existing)
    # =========================================================================
    
    def GetJobStatus(self, request, context):
        task = celery_app.AsyncResult(request.job_id)
        progress = ""
        if isinstance(task.info, dict):
            progress = task.info.get('status', '')
        return ingestion_pb2.JobResponse(
            status=task.state,
            progress=progress,
            is_ready=task.ready()
        )

    def GetResult(self, request, context):
        task = celery_app.AsyncResult(request.job_id)
        if not task.ready():
            context.set_code(grpc.StatusCode.FAILED_PRECONDITION)
            context.set_details("Job not ready")
            return ingestion_pb2.ResultResponse()
            
        res = task.result
        if not res or res.get("status") != "completed":
            context.set_code(grpc.StatusCode.INTERNAL)
            context.set_details("Job failed or result empty")
            return ingestion_pb2.ResultResponse()

        proto_chunks = []
        for c in res.get("chunks", []):
            meta = c.get("metadata", {})
            proto_chunks.append(ingestion_pb2.Chunk(
                chunk_id=c.get("chunk_id", ""),
                text=c.get("text", ""),
                level=meta.get("level", 0),
                type=meta.get("type", "text"),
                page_no=meta.get("page_no"),
                section=meta.get("section"),
                char_start=meta.get("char_start", 0),
                char_end=meta.get("char_end", 0),
                embedding=c.get("embedding", []),
                entity_ids=c.get("entity_ids", []),
                relation_ids=c.get("relation_ids", [])
            ))
            
        metadata = {k: str(v) for k, v in res.get("metadata", {}).items()}
        
        graph_data = None
        if res.get("graph"):
            g = res["graph"]
            entities = [
                ingestion_pb2.GraphEntity(
                    id=e["id"],
                    name=e["name"],
                    type=e["type"],
                    namespace=e.get("namespace", ""),
                    source_chunk_ids=e.get("source_chunk_ids", []),
                    source_doc_ids=e.get("source_doc_ids", []),
                    properties={k: str(v) for k, v in e.get("properties", {}).items()}
                )
                for e in g.get("entities", [])
            ]
            relations = [
                ingestion_pb2.GraphRelation(
                    id=r["id"],
                    source_id=r["source_id"],
                    target_id=r["target_id"],
                    relation_type=r["relation_type"],
                    source_chunk_ids=r.get("source_chunk_ids", []),
                    properties={k: str(v) for k, v in r.get("properties", {}).items()}
                )
                for r in g.get("relations", [])
            ]
            graph_data = ingestion_pb2.GraphData(entities=entities, relations=relations)
        
        return ingestion_pb2.ResultResponse(
            job_id=request.job_id,
            title=res.get("title", ""),
            markdown=res.get("markdown", ""),
            chunks=proto_chunks,
            metadata=metadata,
            md_path=res.get("md_path", ""),
            graph=graph_data
        )

    def CancelJob(self, request, context):
        task = celery_app.AsyncResult(request.job_id)
        task.revoke(terminate=True)
        return ingestion_pb2.CancelResponse(success=True)

    # =========================================================================
    # Document Ingestion
    # =========================================================================
    
    def IngestFile(self, request_iterator, context) -> ingestion_pb2.IngestResponse:
        file_data = b""
        file_name = ""
        options = None
        
        for chunk in request_iterator:
            file_data += chunk.content
            if chunk.file_name:
                file_name = chunk.file_name
            if chunk.options.namespace:
                options = chunk.options
        
        if not file_data:
            context.set_code(grpc.StatusCode.INVALID_ARGUMENT)
            context.set_details("No file data received")
            return ingestion_pb2.IngestResponse()
        
        namespace = options.namespace if options else "default"
        content_hash = hashlib.sha256(file_data).hexdigest()
        
        if options and options.incremental:
            existing = _doc_store.get_by_content_hash(content_hash, namespace)
            if existing:
                return ingestion_pb2.IngestResponse(
                    job_id="",
                    status="cached",
                    cached=True,
                    doc_id=existing.doc_id
                )
        
        upload_dir = Path(settings.storage.upload_dir)
        upload_dir.mkdir(parents=True, exist_ok=True)
        file_path = upload_dir / f"{content_hash}_{file_name}"
        
        with open(file_path, "wb") as f:
            f.write(file_data)
        
        task_options = self._options_to_dict(options) if options else {}
        task_options["source"] = file_name
        
        task = process_ingestion.delay(str(file_path), task_options)
        
        return ingestion_pb2.IngestResponse(
            job_id=task.id,
            status="queued",
            cached=False,
            doc_id=generate_doc_id(file_name, namespace)
        )

    def IngestUrl(self, request, context) -> ingestion_pb2.IngestResponse:
        url = request.url
        options = request.options
        namespace = options.namespace if options.namespace else "default"
        
        url_hash = get_url_hash(url)
        
        if options.incremental:
            existing = _doc_store.get_by_source(url, namespace)
            if existing:
                return ingestion_pb2.IngestResponse(
                    job_id="",
                    status="cached",
                    cached=True,
                    doc_id=existing.doc_id
                )
        
        task_options = self._options_to_dict(options)
        task_options["source"] = url
        task_options["is_url"] = True
        
        task = process_ingestion.delay(url, task_options)
        
        return ingestion_pb2.IngestResponse(
            job_id=task.id,
            status="queued",
            cached=False,
            doc_id=generate_doc_id(url, namespace)
        )

    def IngestDirectory(self, request, context) -> Iterator[ingestion_pb2.IngestProgress]:
        dir_path = Path(request.path)
        pattern = request.pattern or "*.md"
        recursive = request.recursive
        options = request.options
        namespace = options.namespace if options.namespace else "default"
        
        if not dir_path.exists():
            context.set_code(grpc.StatusCode.NOT_FOUND)
            context.set_details(f"Directory not found: {dir_path}")
            return
        
        if recursive:
            files = list(dir_path.rglob(pattern))
        else:
            files = list(dir_path.glob(pattern))
        
        total = len(files)
        _LOG.info(f"Found {total} files matching {pattern} in {dir_path}")
        
        for idx, file_path in enumerate(files):
            file_name = file_path.name
            
            yield ingestion_pb2.IngestProgress(
                job_id="",
                file_name=file_name,
                status="processing",
                progress=(idx / total) if total > 0 else 0,
                message=f"Processing {idx + 1}/{total}"
            )
            
            content_hash = get_file_hash(str(file_path))
            
            if options.incremental:
                existing = _doc_store.get_by_content_hash(content_hash, namespace)
                if existing:
                    yield ingestion_pb2.IngestProgress(
                        job_id="",
                        file_name=file_name,
                        status="cached",
                        progress=((idx + 1) / total),
                        message="Skipped (unchanged)",
                        result=ingestion_pb2.IngestResult(
                            doc_id=existing.doc_id,
                            title=existing.title,
                            md_path=existing.md_path or "",
                            chunk_count=existing.chunk_count,
                            entity_count=existing.entity_count
                        )
                    )
                    continue
            
            task_options = self._options_to_dict(options)
            task_options["source"] = str(file_path)
            
            task = process_ingestion.delay(str(file_path), task_options)
            
            yield ingestion_pb2.IngestProgress(
                job_id=task.id,
                file_name=file_name,
                status="queued",
                progress=((idx + 1) / total),
                message=f"Queued job {task.id}"
            )

    # =========================================================================
    # Document Management
    # =========================================================================
    
    def ListDocuments(self, request, context) -> ingestion_pb2.DocumentList:
        namespace = request.namespace or "default"
        limit = request.limit or 100
        offset = request.offset or 0
        
        docs, total = _doc_store.list_by_namespace(namespace, limit, offset)
        
        return ingestion_pb2.DocumentList(
            documents=[self._record_to_proto(d) for d in docs],
            total_count=total
        )

    def GetDocument(self, request, context) -> ingestion_pb2.DocumentInfo:
        doc = _doc_store.get(request.doc_id)
        if not doc:
            context.set_code(grpc.StatusCode.NOT_FOUND)
            context.set_details(f"Document not found: {request.doc_id}")
            return ingestion_pb2.DocumentInfo()
        
        return self._record_to_proto(doc)

    def DeleteDocument(self, request, context) -> ingestion_pb2.DeleteResponse:
        doc = _doc_store.get(request.doc_id)
        if not doc:
            return ingestion_pb2.DeleteResponse(
                success=False,
                message=f"Document not found: {request.doc_id}"
            )
        
        deleted = _doc_store.delete(request.doc_id)
        
        return ingestion_pb2.DeleteResponse(
            success=deleted,
            message="Document deleted" if deleted else "Delete failed"
        )

    def ReindexDocument(self, request, context) -> ingestion_pb2.IngestResponse:
        doc = _doc_store.get(request.doc_id)
        if not doc:
            context.set_code(grpc.StatusCode.NOT_FOUND)
            context.set_details(f"Document not found: {request.doc_id}")
            return ingestion_pb2.IngestResponse()
        
        task_options = {
            "namespace": doc.namespace,
            "source": doc.source,
            "force_reindex": True
        }
        
        task = process_ingestion.delay(doc.source, task_options)
        
        return ingestion_pb2.IngestResponse(
            job_id=task.id,
            status="queued",
            cached=False,
            doc_id=doc.doc_id
        )

    # =========================================================================
    # Namespace Management
    # =========================================================================
    
    def ListNamespaces(self, request, context) -> ingestion_pb2.NamespaceList:
        namespaces = _doc_store.list_namespaces()
        
        return ingestion_pb2.NamespaceList(
            namespaces=[
                ingestion_pb2.NamespaceInfo(
                    namespace=ns["namespace"],
                    document_count=ns["document_count"],
                    chunk_count=ns.get("chunk_count", 0),
                    node_count=ns.get("entity_count", 0),
                    created_at=ns.get("created_at", ""),
                    updated_at=ns.get("updated_at", "")
                )
                for ns in namespaces
            ]
        )

    def GetNamespace(self, request, context) -> ingestion_pb2.NamespaceInfo:
        namespaces = _doc_store.list_namespaces()
        ns_info = next((ns for ns in namespaces if ns["namespace"] == request.namespace), None)
        
        if not ns_info:
            context.set_code(grpc.StatusCode.NOT_FOUND)
            context.set_details(f"Namespace not found: {request.namespace}")
            return ingestion_pb2.NamespaceInfo()
        
        return ingestion_pb2.NamespaceInfo(
            namespace=ns_info["namespace"],
            document_count=ns_info["document_count"],
            chunk_count=ns_info.get("chunk_count", 0),
            node_count=ns_info.get("entity_count", 0),
            created_at=ns_info.get("created_at", ""),
            updated_at=ns_info.get("updated_at", "")
        )

    def DeleteNamespace(self, request, context) -> ingestion_pb2.DeleteResponse:
        count = _doc_store.delete_namespace(request.namespace)
        
        return ingestion_pb2.DeleteResponse(
            success=count > 0,
            message=f"Deleted {count} documents from namespace {request.namespace}"
        )

    # =========================================================================
    # Graph Operations
    # =========================================================================
    
    def GetGraphStats(self, request, context) -> ingestion_pb2.GraphStats:
        namespace = request.namespace
        
        return ingestion_pb2.GraphStats(
            namespace=namespace,
            node_count=0,
            edge_count=0,
            node_types={},
            edge_types={}
        )

    def BuildGraph(self, request, context) -> Iterator[ingestion_pb2.BuildProgress]:
        namespace = request.namespace
        
        yield ingestion_pb2.BuildProgress(
            namespace=namespace,
            chunks_processed=0,
            chunks_total=0,
            entities_created=0,
            relations_created=0,
            status="not_implemented"
        )

    def ExportGraph(self, request, context) -> Iterator[ingestion_pb2.GraphChunk]:
        yield ingestion_pb2.GraphChunk(
            json_data=b"{}",
            is_last=True
        )

    # =========================================================================
    # Graph-RAG (Path B; same as POST /v1/query, /v1/chunks)
    # =========================================================================

    def GraphRagQuery(self, request, context):
        import asyncio
        import json

        from core.graph_rag_pipeline import QueryRequest, execute_graph_rag_query

        top_k = request.top_k if request.top_k > 0 else 10
        max_agree = request.max_agree_iterations if request.max_agree_iterations > 0 else 2
        req = QueryRequest(
            query=request.query,
            namespace=request.namespace or "default",
            top_k=top_k,
            max_agree_iterations=max_agree,
            include_analysis=request.include_analysis,
            include_pipeline_debug=request.include_pipeline_debug,
        )
        try:
            result = asyncio.run(execute_graph_rag_query(req))
        except Exception as e:
            _LOG.exception("GraphRagQuery failed")
            context.set_code(grpc.StatusCode.INTERNAL)
            context.set_details(str(e))
            return ingestion_pb2.GraphRagQueryResponse()
        return ingestion_pb2.GraphRagQueryResponse(json_response=json.dumps(result))

    def GetChunks(self, request, context):
        import asyncio
        import json

        from core.graph_rag_pipeline import ChunksRequest, execute_get_chunks

        req = ChunksRequest(
            chunk_ids=list(request.chunk_ids),
            namespace=request.namespace or "default",
        )
        try:
            result = asyncio.run(execute_get_chunks(req))
        except Exception as e:
            _LOG.exception("GetChunks failed")
            context.set_code(grpc.StatusCode.INTERNAL)
            context.set_details(str(e))
            return ingestion_pb2.GetChunksResponse()
        return ingestion_pb2.GetChunksResponse(json_response=json.dumps(result))

    # =========================================================================
    # Health
    # =========================================================================
    
    def Health(self, request, context) -> ingestion_pb2.HealthResponse:
        redis_ok = False
        qdrant_ok = False
        grafeo_ok = False
        
        try:
            _redis.ping()
            redis_ok = True
        except Exception:
            pass
        
        return ingestion_pb2.HealthResponse(
            status="healthy" if redis_ok else "degraded",
            redis_connected=redis_ok,
            qdrant_connected=qdrant_ok,
            grafeo_connected=grafeo_ok,
            version=VERSION
        )

    # =========================================================================
    # Helpers
    # =========================================================================
    
    def _options_to_dict(self, options) -> dict:
        return {
            "namespace": options.namespace or "default",
            "output_dir": options.output_dir or "",
            "build_graph": options.build_graph,
            "graph_use_llm": options.graph_use_llm,
            "store_to_qdrant": options.store_to_qdrant,
            "store_to_grafeo": options.store_to_grafeo,
            "vectorize": options.vectorize,
            "incremental": options.incremental
        }

    def _record_to_proto(self, doc) -> ingestion_pb2.DocumentInfo:
        return ingestion_pb2.DocumentInfo(
            doc_id=doc.doc_id,
            namespace=doc.namespace,
            title=doc.title,
            source=doc.source,
            md_path=doc.md_path or "",
            chunk_count=doc.chunk_count,
            entity_count=doc.entity_count,
            content_hash=doc.content_hash,
            created_at=doc.created_at,
            updated_at=doc.updated_at,
            metadata={k: str(v) for k, v in doc.metadata.items()}
        )


class QueryDecompositionServicer(ingestion_pb2_grpc.QueryDecompositionServicer):
    """Rust-parity JSON via ``core.decompose_bridge`` (optional delegate to Rust sidecar)."""

    def Decompose(self, request, context):
        import json

        from core.decompose_bridge import decompose_http_dict

        body = decompose_http_dict(request.query)
        return ingestion_pb2.DecomposeResponse(json_response=json.dumps(body))


def serve_ingestion_grpc(port: int = 50052):
    server = grpc.server(futures.ThreadPoolExecutor(max_workers=10))
    ingestion_pb2_grpc.add_IngestionServiceServicer_to_server(IngestionServicer(), server)
    ingestion_pb2_grpc.add_QueryDecompositionServicer_to_server(QueryDecompositionServicer(), server)
    server.add_insecure_port(f'[::]:{port}')
    server.start()
    _LOG.info(f"Ingestion gRPC server started on port {port}")
    server.wait_for_termination()
