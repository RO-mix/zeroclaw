# core/embedding_client.py
# -*- coding: utf-8 -*-
import os
import grpc
import logging
import asyncio
import json
from typing import List, AsyncGenerator
from protos import inference_pb2, inference_pb2_grpc
from core.config import settings

_LOG = logging.getLogger("embedding_client")

class EmbeddingClient:
    def __init__(self, host: str = None):
        self.host = host or settings.inference_hub.url
        self.channel = None
        self.stub = None

    async def _ensure_connected(self):
        if self.stub is None:
            self.channel = grpc.aio.insecure_channel(
                self.host,
                options=[
                    ('grpc.max_send_message_length', 100 * 1024 * 1024),
                    ('grpc.max_receive_message_length', 100 * 1024 * 1024)
                ]
            )
            self.stub = inference_pb2_grpc.InferenceHubStub(self.channel)

    async def get_embeddings(self, texts: List[str], request_id: str = "system", model: str = None) -> List[List[float]]:
        if not texts: return []
        await self._ensure_connected()
        try:
            request = inference_pb2.EmbedRequest(texts=texts, model=model or "", normalize=True)
            metadata = [('x-request-id', request_id)]
            response = await self.stub.Embed(request, metadata=metadata)
            return [list(e.vector) for e in response.embeddings]
        except Exception as e:
            _LOG.error(f"gRPC Embed failed: {e}")
            raise

    async def process_document_stream(self, file_path: str, options: dict, request_id: str = "system"):
        await self._ensure_connected()
        
        async def upload_generator():
            yield inference_pb2.DocumentUploadChunk(
                file_name=os.path.basename(file_path),
                options_json=json.dumps(options)
            )
            with open(file_path, "rb") as f:
                while chunk := f.read(512 * 1024):
                    yield inference_pb2.DocumentUploadChunk(content=chunk)

        metadata = [('x-request-id', request_id)]
        response_iterator = self.stub.ProcessDocumentStream(upload_generator(), metadata=metadata)
        
        full_markdown = ""
        all_chunks = []
        doc_title = ""
        
        try:
            async for res in response_iterator:
                if res.status == "error":
                    raise Exception(f"Inference Hub error: {res.error_message}")
                
                # SOTA: Безопасное получение атрибутов
                if hasattr(res, 'title') and res.title: doc_title = res.title
                if hasattr(res, 'markdown') and res.markdown: full_markdown += res.markdown
                
                if hasattr(res, 'chunks') and res.chunks:
                    for c in res.chunks:
                        all_chunks.append({
                            "text": c.text,
                            "metadata": dict(c.metadata),
                            "embedding": list(c.embedding) if c.embedding else []
                        })
            
            return {
                "title": doc_title,
                "markdown": full_markdown,
                "chunks": all_chunks,
                "status": "completed"
            }
        except Exception as e:
            _LOG.error(f"Collection failed: {e}")
            raise

    async def close(self):
        if self.channel:
            await self.channel.close()
            self.stub = None
