# core/hasher.py
# -*- coding: utf-8 -*-
import hashlib
from pathlib import Path

def get_file_hash(file_path: str) -> str:
    """Вычисляет SHA-256 хеш файла для дедупликации."""
    sha256_hash = hashlib.sha256()
    with open(file_path, "rb") as f:
        # Читаем по 64КБ
        for byte_block in iter(lambda: f.read(65536), b""):
            sha256_hash.update(byte_block)
    return sha256_hash.hexdigest()

def get_url_hash(url: str) -> str:
    """Вычисляет хеш URL строки."""
    return hashlib.sha256(url.encode('utf-8')).hexdigest()
