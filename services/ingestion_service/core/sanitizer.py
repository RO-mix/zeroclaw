# core/sanitizer.py
# -*- coding: utf-8 -*-
import re
from typing import Optional

def strip_docling_leading_garbage(md: str) -> str:
    """
    Убирает ведущие HTML-комментарии, пустые строки и мусор из markdown Docling.
    Портировано из TextNet и улучшено.
    """
    if not md or not isinstance(md, str):
        return (md or "").strip()
    
    lines = md.strip().split("\n")
    start = 0
    for i, line in enumerate(lines):
        s = line.strip()
        if not s:
            continue
        # Пропуск HTML комментариев и служебных строк Docling
        if re.match(r"^\s*!?\s*--\s*", s) or re.match(r"^\s*<!--\s*", s) or s.startswith("!--"):
            continue
        start = i
        break
    
    result = "\n".join(lines[start:]).strip()
    return split_docling_concatenated_headings(result)

def fix_docling_url_spaces(text: str) -> str:
    """
    Исправляет ошибки в URL, возникающие при парсинге (например, 'arxiv . org' -> 'arxiv.org').
    """
    if not text or not isinstance(text, str):
        return text or ""
    return re.sub(r"(\w)\s+\.\s+(\w)", r"\1.\2", text)

def split_docling_concatenated_headings(md: str) -> str:
    """
    Разбивает склеенные в одну строку заголовки Markdown (# H1 ## H2), 
    которые иногда генерирует Docling.
    """
    if not md or not isinstance(md, str):
        return md or ""
    
    # Порядок важен: от длинных заголовков к коротким
    s = md
    for pattern in (r" (\#{6})\s+", r" (\#{5})\s+", r" (\#{4})\s+", r" (\#{3})\s+", r" (\#{2})\s+"):
        s = re.sub(pattern, r"\n\1 ", s)
    return s

def clean_docling_title(s: str) -> str:
    """
    Очищает извлеченный заголовок документа от мусора.
    """
    if not s or not isinstance(s, str):
        return (s or "").strip()
    
    s = s.strip()
    # Оставляем только первый заголовок, если они склеились через ##
    first = re.split(r"\s+##\s+", s, maxsplit=1)[0].strip()
    if first != s:
        s = first
        
    s = re.sub(r"^\s*!?\s*--\s*[^\-]*--\s*", "", s)
    s = re.sub(r"^\s*<!--\s*[^>]*-->\s*", "", s)
    s = re.sub(r"^#+\s*", "", s).strip()
    
    # Если заголовок похож на временный файл (tmp...), сбрасываем его
    if re.match(r"^tmp[\w\-]+$", s, re.IGNORECASE):
        return ""
        
    return s.strip()
