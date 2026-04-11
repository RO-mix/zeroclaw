# core/storage_manager.py
# -*- coding: utf-8 -*-
import os
import json
import logging
import time
import msgpack
from pathlib import Path
from typing import Optional, Any
from core.config import settings

_LOG = logging.getLogger("storage_manager")

UPLOAD_DIR = Path(settings.storage.upload_dir)
RESULTS_DIR = Path(settings.storage.results_dir)

def init_storage():
    UPLOAD_DIR.mkdir(parents=True, exist_ok=True)
    RESULTS_DIR.mkdir(parents=True, exist_ok=True)

def save_result(job_id: str, content: Any):
    # SOTA: Используем MsgPack для бинарного хранения
    file_path = RESULTS_DIR / f"{job_id}.msgpack"
    try:
        with open(file_path, "wb") as f:
            f.write(msgpack.packb(content, use_bin_type=True))
        return str(file_path)
    except Exception as e:
        _LOG.error(f"Failed to save result for {job_id}: {e}")
        return None

def load_result(job_id: str) -> Optional[dict]:
    # Поддерживаем и старый JSON, и новый MsgPack
    msg_path = RESULTS_DIR / f"{job_id}.msgpack"
    json_path = RESULTS_DIR / f"{job_id}.json"
    
    try:
        if msg_path.exists():
            with open(msg_path, "rb") as f:
                return msgpack.unpackb(f.read(), raw=False)
        elif json_path.exists():
            with open(json_path, "r", encoding="utf-8") as f:
                return json.load(f)
    except Exception as e:
        _LOG.error(f"Failed to load result for {job_id}: {e}")
    return None

def check_duplicate(content_hash: str, redis_conn) -> Optional[str]:
    job_id = redis_conn.get(f"hash:{content_hash}")
    if job_id:
        jid = job_id.decode('utf-8')
        if (RESULTS_DIR / f"{jid}.msgpack").exists() or (RESULTS_DIR / f"{jid}.json").exists():
            return jid
    return None

def register_hash(content_hash: str, job_id: str, redis_conn):
    redis_conn.setex(f"hash:{content_hash}", 30 * 24 * 3600, job_id)

def cleanup_old_data(ttl_days: int = 7):
    now = time.time()
    ttl_seconds = ttl_days * 24 * 3600
    count = 0
    for folder in [UPLOAD_DIR, RESULTS_DIR]:
        if not folder.exists(): continue
        for item in folder.iterdir():
            if item.is_file() and now - item.stat().st_mtime > ttl_seconds:
                try:
                    item.unlink()
                    count += 1
                except Exception: pass
    if count > 0:
        _LOG.info("storage_cleanup_finished", deleted_files=count)
    return count
