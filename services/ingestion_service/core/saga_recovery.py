# core/saga_recovery.py
# -*- coding: utf-8 -*-
"""
Saga pattern implementation for partial failure recovery during ingestion.
Tracks ingestion steps and performs rollback/cleanup on failure.
"""
import logging
import json
from enum import Enum, auto
from typing import List, Dict, Any, Optional, Callable
from dataclasses import dataclass, field, asdict
from datetime import datetime

_LOG = logging.getLogger("saga_recovery")


class SagaStep(Enum):
    PARSE_DOCUMENT = auto()
    CHUNK_TEXT = auto()
    EXTRACT_ENTITIES = auto()
    GENERATE_EMBEDDINGS = auto()
    STORE_QDRANT = auto()
    STORE_GRAFEO = auto()
    UPDATE_METADATA = auto()
    SAVE_MARKDOWN = auto()


class SagaStatus(Enum):
    PENDING = "pending"
    IN_PROGRESS = "in_progress"
    COMPLETED = "completed"
    FAILED = "failed"
    ROLLED_BACK = "rolled_back"


@dataclass
class StepResult:
    step: SagaStep
    status: SagaStatus
    data: Dict[str, Any] = field(default_factory=dict)
    error: Optional[str] = None
    started_at: Optional[str] = None
    completed_at: Optional[str] = None


@dataclass
class SagaState:
    saga_id: str
    doc_id: str
    namespace: str
    status: SagaStatus
    steps: List[StepResult]
    created_at: str
    updated_at: str
    
    def to_dict(self) -> Dict:
        return {
            "saga_id": self.saga_id,
            "doc_id": self.doc_id,
            "namespace": self.namespace,
            "status": self.status.value,
            "steps": [
                {
                    "step": s.step.name,
                    "status": s.status.value,
                    "data": s.data,
                    "error": s.error,
                    "started_at": s.started_at,
                    "completed_at": s.completed_at
                }
                for s in self.steps
            ],
            "created_at": self.created_at,
            "updated_at": self.updated_at
        }


class IngestionSaga:
    def __init__(
        self,
        saga_id: str,
        doc_id: str,
        namespace: str,
        redis_client=None,
        qdrant_client=None,
        grafeo_client=None,
        document_store=None
    ):
        self.saga_id = saga_id
        self.doc_id = doc_id
        self.namespace = namespace
        self.redis = redis_client
        self.qdrant = qdrant_client
        self.grafeo = grafeo_client
        self.document_store = document_store
        
        self.state = SagaState(
            saga_id=saga_id,
            doc_id=doc_id,
            namespace=namespace,
            status=SagaStatus.PENDING,
            steps=[],
            created_at=datetime.utcnow().isoformat(),
            updated_at=datetime.utcnow().isoformat()
        )
        
        self._rollback_handlers: Dict[SagaStep, Callable] = {
            SagaStep.STORE_QDRANT: self._rollback_qdrant,
            SagaStep.STORE_GRAFEO: self._rollback_grafeo,
            SagaStep.UPDATE_METADATA: self._rollback_metadata,
            SagaStep.SAVE_MARKDOWN: self._rollback_markdown,
        }

    def _save_state(self):
        self.state.updated_at = datetime.utcnow().isoformat()
        if self.redis:
            key = f"saga:{self.saga_id}"
            self.redis.setex(key, 86400, json.dumps(self.state.to_dict()))

    def begin_step(self, step: SagaStep) -> StepResult:
        result = StepResult(
            step=step,
            status=SagaStatus.IN_PROGRESS,
            started_at=datetime.utcnow().isoformat()
        )
        self.state.steps.append(result)
        self.state.status = SagaStatus.IN_PROGRESS
        self._save_state()
        _LOG.debug(f"Saga {self.saga_id}: started step {step.name}")
        return result

    def complete_step(self, step: SagaStep, data: Dict[str, Any] = None):
        for s in self.state.steps:
            if s.step == step and s.status == SagaStatus.IN_PROGRESS:
                s.status = SagaStatus.COMPLETED
                s.data = data or {}
                s.completed_at = datetime.utcnow().isoformat()
                break
        self._save_state()
        _LOG.debug(f"Saga {self.saga_id}: completed step {step.name}")

    def fail_step(self, step: SagaStep, error: str):
        for s in self.state.steps:
            if s.step == step and s.status == SagaStatus.IN_PROGRESS:
                s.status = SagaStatus.FAILED
                s.error = error
                s.completed_at = datetime.utcnow().isoformat()
                break
        self.state.status = SagaStatus.FAILED
        self._save_state()
        _LOG.error(f"Saga {self.saga_id}: failed step {step.name}: {error}")

    async def rollback(self):
        _LOG.warning(f"Saga {self.saga_id}: initiating rollback")
        
        completed_steps = [
            s for s in reversed(self.state.steps)
            if s.status == SagaStatus.COMPLETED
        ]
        
        for step_result in completed_steps:
            handler = self._rollback_handlers.get(step_result.step)
            if handler:
                try:
                    await handler(step_result.data)
                    step_result.status = SagaStatus.ROLLED_BACK
                    _LOG.info(f"Saga {self.saga_id}: rolled back {step_result.step.name}")
                except Exception as e:
                    _LOG.error(f"Saga {self.saga_id}: rollback failed for {step_result.step.name}: {e}")
        
        self.state.status = SagaStatus.ROLLED_BACK
        self._save_state()

    async def _rollback_qdrant(self, data: Dict):
        if not self.qdrant:
            return
        chunk_ids = data.get("chunk_ids", [])
        collection = data.get("collection")
        if chunk_ids and collection:
            try:
                await self.qdrant.delete_points(collection, chunk_ids)
                _LOG.debug(f"Deleted {len(chunk_ids)} chunks from Qdrant")
            except Exception as e:
                _LOG.error(f"Qdrant rollback failed: {e}")

    async def _rollback_grafeo(self, data: Dict):
        if not self.grafeo:
            return
        entity_ids = data.get("entity_ids", [])
        relation_ids = data.get("relation_ids", [])
        
        try:
            for rid in relation_ids:
                await self.grafeo.delete_relation(rid)
            for eid in entity_ids:
                await self.grafeo.delete_entity(eid)
            _LOG.debug(f"Deleted {len(entity_ids)} entities, {len(relation_ids)} relations from Grafeo")
        except Exception as e:
            _LOG.error(f"Grafeo rollback failed: {e}")

    async def _rollback_metadata(self, data: Dict):
        if not self.document_store:
            return
        doc_id = data.get("doc_id")
        if doc_id:
            try:
                self.document_store.delete(doc_id)
                _LOG.debug(f"Deleted document metadata for {doc_id}")
            except Exception as e:
                _LOG.error(f"Metadata rollback failed: {e}")

    async def _rollback_markdown(self, data: Dict):
        import os
        md_path = data.get("md_path")
        if md_path and os.path.exists(md_path):
            try:
                os.remove(md_path)
                _LOG.debug(f"Deleted markdown file {md_path}")
            except Exception as e:
                _LOG.error(f"Markdown rollback failed: {e}")

    def complete(self):
        self.state.status = SagaStatus.COMPLETED
        self._save_state()
        _LOG.info(f"Saga {self.saga_id}: completed successfully")

    def get_completed_data(self, step: SagaStep) -> Optional[Dict]:
        for s in self.state.steps:
            if s.step == step and s.status == SagaStatus.COMPLETED:
                return s.data
        return None

    @classmethod
    def load(cls, saga_id: str, redis_client) -> Optional["IngestionSaga"]:
        if not redis_client:
            return None
        key = f"saga:{saga_id}"
        data = redis_client.get(key)
        if not data:
            return None
        
        state_dict = json.loads(data)
        saga = cls(
            saga_id=state_dict["saga_id"],
            doc_id=state_dict["doc_id"],
            namespace=state_dict["namespace"],
            redis_client=redis_client
        )
        saga.state = SagaState(
            saga_id=state_dict["saga_id"],
            doc_id=state_dict["doc_id"],
            namespace=state_dict["namespace"],
            status=SagaStatus(state_dict["status"]),
            steps=[
                StepResult(
                    step=SagaStep[s["step"]],
                    status=SagaStatus(s["status"]),
                    data=s.get("data", {}),
                    error=s.get("error"),
                    started_at=s.get("started_at"),
                    completed_at=s.get("completed_at")
                )
                for s in state_dict["steps"]
            ],
            created_at=state_dict["created_at"],
            updated_at=state_dict["updated_at"]
        )
        return saga
