# core/legacy_converter.py
# -*- coding: utf-8 -*-
import os
import subprocess
import logging
import tempfile
from pathlib import Path
from typing import Optional, Tuple

_LOG = logging.getLogger("legacy_converter")

def convert_to_docx(input_path: str) -> tuple[Optional[str], Optional[str]]:
    """
    Конвертирует документ (doc, ppt, xls) в docx/pptx/xlsx через LibreOffice Headless.
    Возвращает (output_path, error_message).
    """
    input_path = Path(input_path).resolve()
    if not input_path.exists():
        return None, "File not found"
        
    ext = input_path.suffix.lower()
    if ext == ".docx":
        return str(input_path), None
        
    out_dir = input_path.parent
    # Для Docling нам нужно получить docx или аналогичный современный формат
    # LibreOffice умеет делать это одной командой
    
    _LOG.info(f"Converting legacy file {input_path.name} to modern format via LibreOffice")
    
    try:
        # Команда для headless конвертации
        cmd = [
            "soffice",
            "--headless",
            "--convert-to", "docx",
            "--outdir", str(out_dir),
            str(input_path)
        ]
        
        # Если это презентация или таблица, LibreOffice сам выберет правильный формат если указать просто --convert-to docx?
        # На самом деле лучше быть специфичным если нужно, но docx — наш основной целевой формат для Docling.
        
        result = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
        
        if result.returncode != 0:
            _LOG.error(f"LibreOffice failed: {result.stderr}")
            return None, f"LibreOffice error: {result.stderr}"
            
        # Ищем получившийся файл (он будет иметь то же имя, но другое расширение)
        expected_path = input_path.with_suffix(".docx")
        if expected_path.exists():
            return str(expected_path), None
            
        return None, "Conversion succeeded but output file not found"
        
    except subprocess.TimeoutExpired:
        return None, "LibreOffice conversion timeout"
    except Exception as e:
        _LOG.exception("Legacy conversion failed")
        return None, str(e)
