# core/config_validator.py
# -*- coding: utf-8 -*-
"""
Configuration validation at startup.
Validates config.yaml, environment variables, and backend connectivity.
"""
import os
import logging
from typing import List, Dict, Any, Optional
from dataclasses import dataclass

_LOG = logging.getLogger("config_validator")


@dataclass
class ValidationError:
    field: str
    message: str
    severity: str = "error"


@dataclass
class ValidationResult:
    valid: bool
    errors: List[ValidationError]
    warnings: List[ValidationError]


class ConfigValidator:
    REQUIRED_ENV_VARS = [
        "REDIS_URL",
    ]
    
    OPTIONAL_ENV_VARS = [
        "EMBEDDING_HUB_URL",
        "QDRANT_URL",
        "GRAFEO_URL",
        "INGEST_PORT",
        "INGEST_GRPC_PORT",
        "INGEST_API_KEY",
    ]

    def __init__(self, settings=None):
        self.settings = settings

    def validate(self) -> ValidationResult:
        errors = []
        warnings = []
        
        errors.extend(self._validate_env_vars())
        
        if self.settings:
            errors.extend(self._validate_settings())
        
        warnings.extend(self._check_optional_config())
        
        return ValidationResult(
            valid=len(errors) == 0,
            errors=errors,
            warnings=warnings
        )

    def _validate_env_vars(self) -> List[ValidationError]:
        errors = []
        
        for var in self.REQUIRED_ENV_VARS:
            if not os.environ.get(var):
                errors.append(ValidationError(
                    field=var,
                    message=f"Required environment variable {var} is not set"
                ))
        
        return errors

    def _validate_settings(self) -> List[ValidationError]:
        errors = []
        
        if hasattr(self.settings, 'server'):
            if self.settings.server.port < 1 or self.settings.server.port > 65535:
                errors.append(ValidationError(
                    field="server.port",
                    message=f"Invalid port: {self.settings.server.port}"
                ))
            
            if self.settings.server.grpc_port < 1 or self.settings.server.grpc_port > 65535:
                errors.append(ValidationError(
                    field="server.grpc_port",
                    message=f"Invalid gRPC port: {self.settings.server.grpc_port}"
                ))
        
        if hasattr(self.settings, 'qdrant'):
            if not self.settings.qdrant.url:
                errors.append(ValidationError(
                    field="qdrant.url",
                    message="Qdrant URL is required"
                ))
        
        if hasattr(self.settings, 'cache'):
            if self.settings.cache.query_cache_ttl < 0:
                errors.append(ValidationError(
                    field="cache.query_cache_ttl",
                    message="Cache TTL must be non-negative"
                ))
        
        if hasattr(self.settings, 'reliability'):
            if self.settings.reliability.retry_max_attempts < 1:
                errors.append(ValidationError(
                    field="reliability.retry_max_attempts",
                    message="Retry attempts must be at least 1"
                ))
        
        return errors

    def _check_optional_config(self) -> List[ValidationError]:
        warnings = []
        
        if not os.environ.get("EMBEDDING_HUB_URL"):
            warnings.append(ValidationError(
                field="EMBEDDING_HUB_URL",
                message="Embedding hub URL not set, embeddings will not be generated",
                severity="warning"
            ))
        
        if not os.environ.get("GRAFEO_URL"):
            warnings.append(ValidationError(
                field="GRAFEO_URL",
                message="Grafeo URL not set, graph storage disabled",
                severity="warning"
            ))
        
        return warnings

    async def check_connectivity(self) -> Dict[str, bool]:
        results = {
            "redis": False,
            "qdrant": False,
            "grafeo": False,
            "inference_hub": False,
        }
        
        try:
            import redis
            redis_url = os.environ.get("REDIS_URL", "redis://localhost:6379/0")
            r = redis.from_url(redis_url)
            r.ping()
            results["redis"] = True
        except Exception as e:
            _LOG.warning(f"Redis connectivity check failed: {e}")
        
        try:
            import httpx
            qdrant_url = os.environ.get("QDRANT_URL", "http://localhost:6333")
            async with httpx.AsyncClient() as client:
                resp = await client.get(f"{qdrant_url}/")
                results["qdrant"] = resp.status_code == 200
        except Exception as e:
            _LOG.warning(f"Qdrant connectivity check failed: {e}")
        
        try:
            import httpx
            grafeo_url = os.environ.get("GRAFEO_URL", "http://localhost:7474")
            async with httpx.AsyncClient() as client:
                resp = await client.post(
                    f"{grafeo_url}/cypher",
                    json={"query": "RETURN 1"}
                )
                results["grafeo"] = resp.status_code == 200
        except Exception as e:
            _LOG.warning(f"Grafeo connectivity check failed: {e}")
        
        return results


def validate_config(settings=None) -> ValidationResult:
    validator = ConfigValidator(settings)
    return validator.validate()


def fail_fast_if_invalid(settings=None):
    result = validate_config(settings)
    
    if result.warnings:
        for w in result.warnings:
            _LOG.warning(f"Config warning [{w.field}]: {w.message}")
    
    if not result.valid:
        for e in result.errors:
            _LOG.error(f"Config error [{e.field}]: {e.message}")
        raise RuntimeError(f"Configuration validation failed with {len(result.errors)} errors")
    
    _LOG.info("Configuration validation passed")
