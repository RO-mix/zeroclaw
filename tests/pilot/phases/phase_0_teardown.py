# -*- coding: utf-8 -*-
import time
import logging
from orchestrator import PhaseResult

_LOG = logging.getLogger("sota_benchmark")

async def run(namespace: str = "sota_benchmark", phase_num: int = 0) -> PhaseResult:
    """Phase 0: Global Teardown / Cleanup."""
    t = time.monotonic()
    try:
        from core.grafeo_client import GrafeoClient
        from core.qdrant_client import QdrantClientWrapper

        # 1. Cleanup Grafeo
        try:
            grafeo = GrafeoClient()
            _LOG.info("Cleaning up Grafeo namespace: %s", namespace)
            await grafeo._execute_cypher(
                f"MATCH (n) WHERE n.namespace = '{namespace}' DETACH DELETE n"
            )
            await grafeo.close()
        except Exception as e:
            _LOG.warning("Grafeo cleanup failed: %s", e)

        # 2. Cleanup Qdrant
        try:
            qdrant = QdrantClientWrapper()
            collection = qdrant.collection_name(namespace)
            _LOG.info("Deleting Qdrant collection: %s", collection)
            qdrant.client.delete_collection(collection)
        except Exception as e:
            _LOG.warning("Qdrant cleanup failed: %s", e)

        duration = (time.monotonic() - t) * 1000
        return PhaseResult(
            phase=phase_num, name="Global Teardown", status="passed",
            duration_ms=duration,
        )
    except Exception as e:
        return PhaseResult(
            phase=phase_num, name="Global Teardown", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])
