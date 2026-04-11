# core/url_resolver.py
# -*- coding: utf-8 -*-
import os
import re
import tempfile
import logging
import requests
import subprocess
import sys
from pathlib import Path
from typing import Optional, Tuple
from urllib.parse import urlparse

_LOG = logging.getLogger("url_resolver")

def github_blob_to_raw_url(url: str) -> str:
    if not url: return url
    m = re.match(r"^https?://(?:www\.)?github\.com/([^/]+)/([^/]+)/blob/([^/]+)/(.+)$", url.strip(), re.IGNORECASE)
    if not m: return url
    owner, repo, branch, path = m.groups()
    return f"https://raw.githubusercontent.com/{owner}/{repo}/{branch}/{path}"

def arxiv_abs_to_pdf_url(url: str) -> Optional[str]:
    try:
        parsed = urlparse(url.strip())
        if "arxiv.org" in parsed.netloc and "/abs/" in parsed.path:
            aid = parsed.path.split("/abs/")[-1].strip("/")
            return f"https://arxiv.org/pdf/{aid}.pdf"
    except Exception: pass
    return None

def fetch_html_via_playwright_cli(url: str) -> Tuple[Optional[str], Optional[str]]:
    """
    SOTA Ingestion: использование Playwright через внешний процесс для 100% изоляции памяти.
    """
    _LOG.info(f"fetching_html_via_cli url={url}")
    fd, path = tempfile.mkstemp(suffix=".html", dir="/app/data/uploads")
    os.close(fd)
    
    helper_script = Path(__file__).parent.parent / "scripts" / "fetch_page.py"
    
    try:
        # Запуск внешнего процесса Python с нашим скриптом
        result = subprocess.run([
            sys.executable, str(helper_script), 
            "--url", url, 
            "--output", path
        ], capture_output=True, text=True, timeout=60)
        
        if result.returncode != 0:
            if os.path.exists(path): os.unlink(path)
            return None, f"Playwright CLI failed: {result.stderr}"
            
        return path, None
    except subprocess.TimeoutExpired:
        if os.path.exists(path): os.unlink(path)
        return None, "Playwright CLI timeout (60s)"
    except Exception as e:
        if os.path.exists(path): os.unlink(path)
        return None, str(e)

def fetch_url_to_temp_file(url: str, use_browser: bool = False, timeout: int = 30) -> Tuple[Optional[str], Optional[str]]:
    url = url.strip()
    url = github_blob_to_raw_url(url)
    arxiv_pdf = arxiv_abs_to_pdf_url(url)
    if arxiv_pdf: url = arxiv_pdf
        
    if use_browser:
        return fetch_html_via_playwright_cli(url)
        
    try:
        headers = {
            "User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
            "Accept": "application/pdf,application/html,text/html,text/markdown,text/plain,*/*;q=0.9"
        }
        r = requests.get(url, timeout=timeout, stream=True, headers=headers, verify=False)
        r.raise_for_status()
        
        # Определение расширения: сначала из URL, потом из Content-Type
        parsed = urlparse(url)
        url_path = parsed.path.lower()
        
        # Приоритет: расширение из URL
        suffix = ".bin"
        if url_path.endswith(".md") or url_path.endswith(".markdown"):
            suffix = ".md"
        elif url_path.endswith(".pdf"):
            suffix = ".pdf"
        elif url_path.endswith(".html") or url_path.endswith(".htm"):
            suffix = ".html"
        elif url_path.endswith(".docx"):
            suffix = ".docx"
        elif url_path.endswith(".doc"):
            suffix = ".doc"
        elif url_path.endswith(".txt"):
            suffix = ".txt"
        else:
            # Fallback: Content-Type
            ct = r.headers.get("Content-Type", "").lower()
            if "application/pdf" in ct:
                suffix = ".pdf"
            elif "text/html" in ct:
                suffix = ".html"
            elif "text/markdown" in ct:
                suffix = ".md"
            elif "text/plain" in ct:
                suffix = ".txt"
            elif "openxmlformats" in ct:
                suffix = ".docx"
        
        fd, path = tempfile.mkstemp(suffix=suffix, dir="/app/data/uploads")
        with os.fdopen(fd, "wb") as f:
            for chunk in r.iter_content(chunk_size=1024*64):
                f.write(chunk)
        return path, None
    except Exception as e:
        _LOG.error(f"fetch_url_failed url={url} error={e}")
        return None, str(e)
