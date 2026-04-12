# -*- coding: utf-8 -*-
"""Read selected keys from ZeroClaw's config.toml (same source as the daemon)."""
from __future__ import annotations

import logging
import os
from pathlib import Path
from typing import Any, Optional

_LOG = logging.getLogger(__name__)

try:
    import tomllib  # py3.11+
except ModuleNotFoundError:  # pragma: no cover
    import tomli as tomllib  # type: ignore[no-redef]


def _parse_toml(path: Path) -> Optional[dict[str, Any]]:
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as e:
        _LOG.debug("zeroclaw_config_read_failed path=%s err=%s", path, e)
        return None
    try:
        return tomllib.loads(text)
    except Exception as e:
        _LOG.warning("zeroclaw_config_toml_parse_failed path=%s err=%s", path, e)
        return None


def _candidate_config_files(config_dir: Path) -> list[Path]:
    """Same order as ZeroClaw with ZEROCLAW_CONFIG_DIR: root config.toml first (Docker), then workspace fallback."""
    return [
        config_dir / "config.toml",
        config_dir / "workspace" / "config.toml",
    ]


def normalize_grpc_target(raw: str) -> str:
    """Inference Hub gRPC expects `host:port`; strip accidental http(s):// and path."""
    s = raw.strip()
    for prefix in ("http://", "https://"):
        if s.lower().startswith(prefix):
            s = s[len(prefix) :]
    return s.split("/")[0].strip()


def read_inference_hub_grpc_from_zeroclaw() -> Optional[str]:
    """
    Return memory.project.inference_hub_grpc from ZeroClaw config if set.

    Resolution order (under ZEROCLAW_CONFIG_DIR):
    1. config.toml — same file as the daemon with ZEROCLAW_CONFIG_DIR (e.g. Docker `.zeroclaw/config.toml`).
    2. workspace/config.toml — fallback for layouts that keep overrides next to the workspace tree.

    Set ZEROCLAW_CONFIG_DIR to the daemon config root (e.g. mount host `.zeroclaw` read-only).
    """
    root = os.environ.get("ZEROCLAW_CONFIG_DIR", "").strip()
    if not root:
        return None
    base = Path(root)
    for cfg in _candidate_config_files(base):
        if not cfg.is_file():
            continue
        data = _parse_toml(cfg)
        if not data:
            continue
        memory = data.get("memory")
        if not isinstance(memory, dict):
            continue
        project = memory.get("project")
        if not isinstance(project, dict):
            continue
        raw = project.get("inference_hub_grpc")
        if raw is None:
            continue
        if isinstance(raw, str) and raw.strip():
            return normalize_grpc_target(raw)
        _LOG.warning("inference_hub_grpc present but not a non-empty string in %s", cfg)
    return None
