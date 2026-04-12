# UX / memory research harness: multi-turn WebSocket + optional metrics + GET /api/memory.
# See docs/benchmarks/MEMORY-UX-API-ORCHESTRATION-PLAN.md
#
# Supervised autonomy: with [autonomy] level = "supervised", tool approval may block in the
# daemon terminal. For unattended runs, narrow tools via policy or use auto_approve where safe.
#
# Scenarios: short_term, long_term, path_b, acceptance (plan checklist S1–S3[+S2]),
# local_dream (S5). Optional: --fetch-session-transcript → GET /api/sessions/{id}/messages (plan S1).
# retrieval_metrics_snapshot: S6 helper — scrape /metrics + /v1/metrics, filter lines, optional JSON diff.
# Qdrant-off still needs two daemon configs; script does not flip config. Scope: SOTA hybrid (no Honcho).

from __future__ import annotations

import argparse
import asyncio
import json
import logging
import os
import re
import subprocess
import sys
import uuid
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

_LOG = logging.getLogger(__name__)

try:
    import websockets  # type: ignore
except ImportError:  # pragma: no cover
    websockets = None

try:
    import httpx  # type: ignore
except ImportError:  # pragma: no cover
    httpx = None

from gateway_ws_benchmark import (
    _env_truthy,
    _http_base,
    _recv_until_done,
    _ws_connect_kwargs,
    fetch_gateway_health,
    fetch_gateway_metrics_text,
    fetch_ingestion_health,
    fetch_ingestion_metrics_json,
    gateway_ws_uri,
    path_b_metrics_begin,
    path_b_metrics_end,
    run_path_b_session,
)

ANCHOR_SHORT = "UXANCHOR_7f3a"
ANCHOR_LONG = "UXANCHOR_LONG_9c21"
MEMORY_TOOL_NAMES = frozenset(
    {"memory", "memory_store", "memory_recall", "project_knowledge"}
)

# Path B turn-2 focus (plan Part D S7 — graph-heavy wording vs definition baseline).
_PATH_B_TURN2: Dict[str, str] = {
    "definition": (
        "What is MultiplexMemory in this codebase? One short sentence. "
    ),
    "multihop": (
        "Which types or modules link retrieval (for example RetrievalPipeline) to graph-backed "
        "recall in this workspace? Give up to two concrete symbol or path names from the graph "
        "if the tool returns them. One short paragraph. "
    ),
}

_UUID_IN_TEXT = re.compile(
    r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}",
    re.I,
)

# Substrings for lines kept from gateway /metrics (S6 baseline vs Qdrant-off A/B runs).
_DEFAULT_RETRIEVAL_METRIC_KEYWORDS: Tuple[str, ...] = (
    "zeroclaw_graph_rag",
    "zeroclaw_tool_calls",
    "zeroclaw_errors",
    "zeroclaw_cache_",
    "qdrant",
    "vector",
    "embedding",
)


def _env_skip() -> bool:
    return os.environ.get("MEMORY_UX_SKIP", "").strip().lower() in ("1", "true", "yes", "on")


def _repo_root_default() -> str:
    return str(Path(__file__).resolve().parent.parent.parent)


def _scenario_needs_websockets(name: str) -> bool:
    return name in ("short_term", "long_term", "path_b", "acceptance")


def _metrics_from_env_or_flag(metrics_flag: bool) -> bool:
    if metrics_flag:
        return True
    return _env_truthy("MEMORY_UX_SCRAPE_METRICS", False)


def _fetch_transcript_from_env_or_flag(flag: bool) -> bool:
    if flag:
        return True
    return _env_truthy("MEMORY_UX_FETCH_SESSION_TRANSCRIPT", False)


def _tool_names_from_events(events: List[Dict[str, Any]]) -> List[str]:
    names: List[str] = []
    for e in events:
        if e.get("type") != "tool_call":
            continue
        n = e.get("name")
        if isinstance(n, str):
            names.append(n)
    return names


def _memory_tools_used_across(per_turn: List[Dict[str, Any]]) -> bool:
    for t in per_turn:
        for n in t.get("tool_names", []):
            if n in MEMORY_TOOL_NAMES:
                return True
    return False


async def ws_multi_turn(
    *,
    session_id: str,
    turns: List[str],
    timeout_per_turn: float,
) -> Dict[str, Any]:
    """Run N user turns on one WebSocket with a fixed session_id."""
    if websockets is None:
        raise RuntimeError("websockets package not installed (pip install websockets)")

    uri = gateway_ws_uri(session_id=session_id)
    per_turn: List[Dict[str, Any]] = []

    async with websockets.connect(uri, **_ws_connect_kwargs()) as ws:  # type: ignore
        first = json.loads(await asyncio.wait_for(ws.recv(), timeout=30.0))
        if first.get("type") != "session_start":
            raise RuntimeError(f"expected session_start, got: {first}")

        for i, content in enumerate(turns):
            await ws.send(json.dumps({"type": "message", "content": content}))
            events, full = await _recv_until_done(ws, timeout_per_turn)
            tool_names = _tool_names_from_events(events)
            per_turn.append(
                {
                    "index": i,
                    "event_count": len(events),
                    "tool_names": tool_names,
                    "response_preview": (full or "")[:400],
                }
            )

    return {
        "session_id": session_id,
        "gateway_ws_path": uri.split("?")[0],
        "session_start": {
            "message_count": first.get("message_count"),
            "resumed": first.get("resumed"),
        },
        "per_turn": per_turn,
    }


async def get_api_memory(
    *,
    query: Optional[str],
    token: Optional[str] = None,
) -> Dict[str, Any]:
    """GET /api/memory. Bearer used only if token is non-empty (when require_pairing=false, omit it)."""
    if httpx is None:
        return {"ok": False, "skipped": True, "reason": "httpx not installed"}

    base = _http_base().rstrip("/")
    url = f"{base}/api/memory"
    headers: Dict[str, str] = {}
    tok = (token or "").strip()
    if tok:
        headers["Authorization"] = f"Bearer {tok}"
    params: Dict[str, str] = {}
    if query:
        params["query"] = query

    try:
        async with httpx.AsyncClient(timeout=20.0) as client:
            r = await client.get(url, headers=headers or None, params=params or None)
    except Exception as e:
        return {"ok": False, "error": str(e), "url": url}

    body: Any = None
    try:
        body = r.json()
    except (json.JSONDecodeError, ValueError):
        body = {"raw": (r.text or "")[:500]}

    entries: List[Any] = []
    if isinstance(body, dict):
        raw_entries = body.get("entries")
        if isinstance(raw_entries, list):
            entries = raw_entries[:3]

    out: Dict[str, Any] = {
        "ok": 200 <= r.status_code < 300,
        "status_code": r.status_code,
        "url": url,
        "entry_count": len(body.get("entries", [])) if isinstance(body, dict) else 0,
        "entries_preview": entries,
    }
    if r.status_code >= 400:
        out["response_preview"] = (r.text or "")[:800]
    return out


def _shrink_session_messages_payload(
    body: Any, *, max_messages: int = 40, content_preview: int = 280
) -> Any:
    """Trim transcript JSON for reports (full text can be large)."""
    if not isinstance(body, dict):
        return body
    msgs = body.get("messages")
    if not isinstance(msgs, list):
        return body
    total = len(msgs)
    tail = msgs[-max_messages:] if total > max_messages else msgs
    slim: List[Any] = []
    for m in tail:
        if not isinstance(m, dict):
            slim.append(m)
            continue
        c = m.get("content")
        if isinstance(c, str) and len(c) > content_preview:
            c = c[:content_preview] + "…"
        slim.append({"role": m.get("role"), "content": c})
    out = dict(body)
    out["messages"] = slim
    out["messages_total"] = total
    out["messages_omitted_head"] = max(0, total - len(slim))
    return out


async def get_session_messages(
    *,
    session_id: str,
    token: Optional[str] = None,
) -> Dict[str, Any]:
    """GET /api/sessions/{id}/messages (gateway WebSocket transcript if persistence enabled)."""
    if httpx is None:
        return {"ok": False, "skipped": True, "reason": "httpx not installed"}

    sid = (session_id or "").strip()
    if not sid:
        return {"ok": False, "error": "empty session_id"}

    base = _http_base().rstrip("/")
    url = f"{base}/api/sessions/{sid}/messages"
    headers: Dict[str, str] = {}
    tok = (token or "").strip()
    if tok:
        headers["Authorization"] = f"Bearer {tok}"

    try:
        async with httpx.AsyncClient(timeout=20.0) as client:
            r = await client.get(url, headers=headers or None)
    except Exception as e:
        return {"ok": False, "error": str(e), "url": url}

    body: Any = None
    try:
        body = r.json()
    except (json.JSONDecodeError, ValueError):
        body = {"raw": (r.text or "")[:800]}

    out: Dict[str, Any] = {
        "ok": 200 <= r.status_code < 300,
        "status_code": r.status_code,
        "url": url,
        "session_id": sid,
    }
    if isinstance(body, dict):
        out["session_persistence"] = body.get("session_persistence", True)
        out["message_count_reported"] = len(body.get("messages", [])) if isinstance(
            body.get("messages"), list
        ) else None
        out["body"] = _shrink_session_messages_payload(body)
    else:
        out["body"] = body
    if r.status_code >= 400:
        out["response_preview"] = (r.text or "")[:800]
    return out


def _collect_session_ids_for_transcript(data: Any, scenario: str) -> List[str]:
    """Gather WS session_id values from a scenario report for transcript fetch."""
    out: List[str] = []
    seen: set = set()

    def add(x: Any) -> None:
        if isinstance(x, str) and x.strip() and x not in seen:
            seen.add(x)
            out.append(x)

    if not isinstance(data, dict):
        return out

    if scenario == "short_term":
        add(data.get("session_id"))
    elif scenario == "path_b":
        ps = data.get("path_b_session")
        if isinstance(ps, dict):
            add(ps.get("session_id"))
    elif scenario == "long_term":
        add(data.get("phase_a_session_id"))
        add(data.get("phase_b_session_id"))
    elif scenario == "acceptance":
        st = data.get("short_term")
        if isinstance(st, dict):
            add(st.get("session_id"))
        pb = data.get("path_b")
        if isinstance(pb, dict):
            pbs = pb.get("path_b_session")
            if isinstance(pbs, dict):
                add(pbs.get("session_id"))
        lt = data.get("long_term")
        if isinstance(lt, dict):
            add(lt.get("phase_a_session_id"))
            add(lt.get("phase_b_session_id"))
    return out


def filter_retrieval_related_lines(
    text: str,
    keywords: Tuple[str, ...] = _DEFAULT_RETRIEVAL_METRIC_KEYWORDS,
) -> Dict[str, Any]:
    """Keep Prometheus sample lines whose substring matches any keyword (case-insensitive)."""
    lines_out: List[str] = []
    for raw in text.splitlines():
        s = raw.strip()
        if not s or s.startswith("#"):
            continue
        sl = s.lower()
        if any(k.lower() in sl for k in keywords):
            lines_out.append(s)
    return {
        "matching_lines": lines_out,
        "line_count": len(lines_out),
        "keywords": list(keywords),
    }


def _parse_prom_line_value(line: str) -> Tuple[str, Optional[float]]:
    s = line.strip()
    if s.startswith("#") or not s or " " not in s:
        return s, None
    metric, val_str = s.rsplit(None, 1)
    try:
        return metric, float(val_str)
    except ValueError:
        return metric, None


def samples_dict_from_lines(lines: List[str]) -> Dict[str, float]:
    out: Dict[str, float] = {}
    for ln in lines:
        k, v = _parse_prom_line_value(ln)
        if v is not None:
            out[k] = v
    return out


def compare_retrieval_snapshots(
    baseline_lines: List[str],
    current_lines: List[str],
) -> Dict[str, Any]:
    a = samples_dict_from_lines(baseline_lines)
    b = samples_dict_from_lines(current_lines)
    keys_a, keys_b = set(a), set(b)
    added = sorted(keys_b - keys_a)
    removed = sorted(keys_a - keys_b)
    common = keys_a & keys_b
    changed: List[Dict[str, Any]] = []
    for k in sorted(common):
        va, vb = a[k], b[k]
        if va != vb:
            changed.append({"metric": k, "baseline": va, "current": vb, "delta": vb - va})
    return {
        "baseline_sample_keys": len(a),
        "current_sample_keys": len(b),
        "added_series": added[:80],
        "removed_series": removed[:80],
        "changed_values": changed[:200],
        "added_count": len(added),
        "removed_count": len(removed),
        "changed_count": len(changed),
    }


def _extract_retrieval_lines_from_saved_report(data: Any) -> Optional[List[str]]:
    if not isinstance(data, dict):
        return None
    rml = data.get("retrieval_metric_lines")
    if isinstance(rml, dict):
        m = rml.get("matching_lines")
        if isinstance(m, list):
            return [str(x) for x in m]
    return None


async def run_retrieval_metrics_snapshot(
    *,
    compare_json_path: Optional[str],
    extra_keywords_csv: Optional[str],
) -> Dict[str, Any]:
    """
    Plan S6: capture gateway + ingestion metrics slices for A/B (e.g. Qdrant on vs off).
    Does not change daemon config — compare two saved JSON reports.
    """
    gh = await fetch_gateway_health()
    ih = await fetch_ingestion_health()
    zm = await fetch_gateway_metrics_text()
    im = await fetch_ingestion_metrics_json()

    keywords = list(_DEFAULT_RETRIEVAL_METRIC_KEYWORDS)
    if extra_keywords_csv:
        keywords.extend(
            [x.strip() for x in extra_keywords_csv.split(",") if x.strip()]
        )

    text = zm.get("text") if isinstance(zm, dict) else ""
    if not isinstance(text, str):
        text = ""
    filt = filter_retrieval_related_lines(text, tuple(keywords))

    ing_hints: Dict[str, Any] = {}
    imb = im.get("body") if isinstance(im, dict) else None
    if isinstance(imb, dict):
        for k, v in imb.items():
            lk = str(k).lower()
            if any(
                x in lk
                for x in (
                    "qdrant",
                    "vector",
                    "embed",
                    "graph",
                    "grpc",
                    "collection",
                    "chunk",
                    "grafeo",
                )
            ):
                ing_hints[str(k)] = v

    zm_meta = {
        k: zm.get(k)
        for k in ("ok", "status_code", "url", "chars", "truncated", "error", "skipped", "reason")
        if isinstance(zm, dict) and k in zm
    }
    im_meta = {
        k: im.get(k)
        for k in ("ok", "status_code", "url", "error", "skipped", "reason")
        if isinstance(im, dict) and k in im
    }

    out: Dict[str, Any] = {
        "scenario": "retrieval_metrics_snapshot",
        "plan_ref": "docs/benchmarks/MEMORY-UX-API-ORCHESTRATION-PLAN.md (Part D S6)",
        "gateway_health": gh,
        "ingestion_health": ih,
        "zeroclaw_metrics_fetch": zm_meta,
        "ingestion_metrics_fetch": im_meta,
        "retrieval_metric_lines": filt,
        "ingestion_metric_hints": ing_hints,
        "s6_workflow_note": (
            "A/B: (1) Save --json-out with current config (e.g. Qdrant on). "
            "(2) Change config (e.g. disable [memory.qdrant]) and restart daemon. "
            "(3) Run again with --compare-metrics-json <first.json>. "
            "Interpret together with log_retrieval / behavior — Prometheus names vary by workload."
        ),
    }

    if compare_json_path:
        p = Path(compare_json_path)
        try:
            raw = json.loads(p.read_text(encoding="utf-8"))
        except OSError as e:
            out["compare_error"] = f"cannot read {compare_json_path}: {e}"
        except json.JSONDecodeError as e:
            out["compare_error"] = f"invalid JSON {compare_json_path}: {e}"
        else:
            base_lines = _extract_retrieval_lines_from_saved_report(raw)
            if base_lines is None:
                out["compare_error"] = (
                    f"no retrieval_metric_lines.matching_lines in {compare_json_path}"
                )
            else:
                out["compare_against"] = str(p.resolve())
                out["retrieval_metrics_diff"] = compare_retrieval_snapshots(
                    base_lines,
                    filt["matching_lines"],
                )
    return out


def _short_term_turns(anchor: str = ANCHOR_SHORT) -> List[str]:
    return [
        f"Remember this exact code word for this conversation only: {anchor}. Reply with ACK.",
        "Briefly: what is 2+2? One word.",
        f"What was the exact code word I asked you to remember? Reply with only that token.",
    ]


def _long_term_phase_a_turns(anchor: str = ANCHOR_LONG) -> List[str]:
    return [
        f"Remember the code word {anchor} for later sessions; use memory tools if your policy allows. "
        "Reply OK when done.",
    ]


def _long_term_phase_b_turns(_anchor: str = ANCHOR_LONG) -> List[str]:
    # Do not put the anchor in the user message — recall must come from memory/tools.
    return [
        "What was the long-term code word you were asked to remember in an earlier session? "
        "Reply with only that token.",
    ]


def _evaluate_anchor(
    *,
    anchor: str,
    per_turn: List[Dict[str, Any]],
) -> Tuple[bool, bool]:
    """Returns (anchor_in_text, memory_tools_used)."""
    last_preview = ""
    if per_turn:
        last_preview = per_turn[-1].get("response_preview") or ""
    anchor_lower = anchor.lower()
    in_text = anchor_lower in (last_preview or "").lower()
    mem_tools = _memory_tools_used_across(per_turn)
    return in_text, mem_tools


async def run_short_term(
    *,
    timeout_per_turn: float,
    anchor: str = ANCHOR_SHORT,
) -> Dict[str, Any]:
    sid = str(uuid.uuid4())
    turns = _short_term_turns(anchor)
    out = await ws_multi_turn(session_id=sid, turns=turns, timeout_per_turn=timeout_per_turn)
    per_turn = out["per_turn"]
    anchor_in_text, memory_tools_used = _evaluate_anchor(anchor=anchor, per_turn=per_turn)
    out["scenario"] = "short_term"
    out["anchor"] = anchor
    out["anchor_in_text"] = anchor_in_text
    out["memory_tools_used"] = memory_tools_used
    return out


async def run_long_term(
    *,
    timeout_per_turn: float,
    memory_query: Optional[str],
    anchor: str = ANCHOR_LONG,
) -> Dict[str, Any]:
    sid_a = str(uuid.uuid4())
    phase_a = await ws_multi_turn(
        session_id=sid_a,
        turns=_long_term_phase_a_turns(anchor),
        timeout_per_turn=timeout_per_turn,
    )
    sid_b = str(uuid.uuid4())
    phase_b = await ws_multi_turn(
        session_id=sid_b,
        turns=_long_term_phase_b_turns(anchor),
        timeout_per_turn=timeout_per_turn,
    )

    a_in_text_a, mem_a = _evaluate_anchor(anchor=anchor, per_turn=phase_a["per_turn"])
    a_in_text_b, mem_b = _evaluate_anchor(anchor=anchor, per_turn=phase_b["per_turn"])

    token = os.environ.get("ZEROCLAW_GATEWAY_TOKEN", "").strip() or None
    q = memory_query if memory_query is not None else anchor
    api_memory = await get_api_memory(query=q, token=token)

    return {
        "scenario": "long_term",
        "anchor": anchor,
        "phase_a_session_id": sid_a,
        "phase_b_session_id": sid_b,
        "phase_a": phase_a,
        "phase_b": phase_b,
        "anchor_in_text_phase_a": a_in_text_a,
        "anchor_in_text_phase_b": a_in_text_b,
        "memory_tools_used_phase_a": mem_a,
        "memory_tools_used_phase_b": mem_b,
        "api_memory": api_memory,
    }


async def run_metrics_only() -> Dict[str, Any]:
    collector, meta = await path_b_metrics_begin()
    summary: Dict[str, Any] = {"baseline": meta}
    if collector is not None:
        summary["after"] = await path_b_metrics_end(collector)
    return {"scenario": "metrics_only", "metrics": summary}


def _uuids_in_text(s: str) -> List[str]:
    found = _UUID_IN_TEXT.findall(s)
    return list(dict.fromkeys(found))


def _uuids_in_path_b_tool_previews(path_b: Dict[str, Any]) -> List[str]:
    parts: List[str] = []
    for key in ("turn1_tool_results", "turn2_tool_results"):
        for row in path_b.get(key) or []:
            if not isinstance(row, dict):
                continue
            pv = row.get("output_preview")
            if isinstance(pv, str):
                parts.append(pv)
    return _uuids_in_text("\n".join(parts))


async def run_path_b(
    *,
    timeout_per_turn: float,
    codeword: Optional[str] = None,
    focus: str = "definition",
) -> Dict[str, Any]:
    """
    Two WebSocket turns: codeword recall + forced project_knowledge (query_ingestion_graph_rag).
    Probes ingestion /v1/health from the pilot host and emits correlation hints (see doc).
    """
    cw = (codeword or "").strip() or f"ux_path_b_{uuid.uuid4().hex[:8]}"
    turn1 = f"Remember this exact codeword for the benchmark: {cw}. Reply with OK only."
    focus_key = focus if focus in _PATH_B_TURN2 else "definition"
    turn2 = (
        "Use the project_knowledge tool (action query_ingestion_graph_rag) to answer: "
        + _PATH_B_TURN2[focus_key]
        + f"Then state the codeword you were asked to remember ({cw})."
    )
    ingestion_health = await fetch_ingestion_health()
    path = await run_path_b_session(
        turn1=turn1,
        turn2=turn2,
        timeout_per_turn=timeout_per_turn,
        include_tool_results=True,
    )
    uuids = _uuids_in_path_b_tool_previews(path)
    correlation: Dict[str, Any] = {
        "howto_doc": "docs/ops/INGESTION_LOG_CORRELATION.md",
        "zeroclaw_log_target": "zeroclaw.tools.project_knowledge",
        "force_request_id_env_daemon": "ZEROCLAW_FORCE_REQUEST_ID",
        "ingestion_request_id_header": "X-Request-ID",
        "note": (
            "Match X-Request-ID in daemon tracing to ingestion logs; RAG JSON may contain "
            "other UUIDs unrelated to that header."
        ),
        "ingestion_health": ingestion_health,
        "uuids_found_in_tool_output_previews": uuids,
    }
    return {
        "scenario": "path_b",
        "path_b_focus": focus_key,
        "codeword": cw,
        "path_b_session": path,
        "ingestion_log_correlation": correlation,
    }


def _acceptance_summary(
    short_term: Dict[str, Any],
    path_b: Dict[str, Any],
    long_term: Optional[Dict[str, Any]],
) -> Dict[str, Any]:
    pb_sess = path_b.get("path_b_session") or {}
    ing = (path_b.get("ingestion_log_correlation") or {}).get("ingestion_health") or {}
    out: Dict[str, Any] = {
        "short_term_anchor_in_text": short_term.get("anchor_in_text"),
        "short_term_memory_tools_used": short_term.get("memory_tools_used"),
        "path_b_saw_project_knowledge": pb_sess.get("saw_project_knowledge"),
        "ingestion_health_ok": ing.get("ok"),
        "plan_checklist_doc": "docs/benchmarks/MEMORY-UX-API-ORCHESTRATION-PLAN.md",
    }
    if long_term is not None:
        out["long_term_phase_b_anchor_in_text"] = long_term.get("anchor_in_text_phase_b")
        out["long_term_api_memory_ok"] = (long_term.get("api_memory") or {}).get("ok")
    return out


def _acceptance_strict_reason(summary: Dict[str, Any], *, include_long_term: bool) -> Optional[str]:
    if not summary.get("short_term_anchor_in_text"):
        return "acceptance strict: short_term anchor not found in final reply preview"
    if not summary.get("path_b_saw_project_knowledge"):
        return "acceptance strict: project_knowledge was not invoked (tool_call)"
    if include_long_term:
        if not summary.get("long_term_phase_b_anchor_in_text") and not summary.get(
            "long_term_api_memory_ok"
        ):
            return (
                "acceptance strict: long_term phase_b anchor and api_memory both weak "
                "(omit --acceptance-include-long-term / MEMORY_UX_ACCEPTANCE_INCLUDE_LONG_TERM if flaky)"
            )
    return None


async def run_acceptance(
    *,
    timeout_per_turn: float,
    include_long_term: bool,
    memory_query: Optional[str],
    path_b_codeword: Optional[str],
    path_b_focus: str,
    anchor_short: str = ANCHOR_SHORT,
    anchor_long: str = ANCHOR_LONG,
) -> Dict[str, Any]:
    """Plan Part D: chain S1 (short_term) + S3 (path_b) and optionally S2 (long_term)."""
    st = await run_short_term(timeout_per_turn=timeout_per_turn, anchor=anchor_short)
    pb = await run_path_b(
        timeout_per_turn=timeout_per_turn,
        codeword=path_b_codeword,
        focus=path_b_focus,
    )
    lt: Optional[Dict[str, Any]] = None
    if include_long_term:
        lt = await run_long_term(
            timeout_per_turn=timeout_per_turn,
            memory_query=memory_query,
            anchor=anchor_long,
        )
    summary = _acceptance_summary(st, pb, lt)
    return {
        "scenario": "acceptance",
        "include_long_term": include_long_term,
        "short_term": st,
        "path_b": pb,
        "long_term": lt,
        "acceptance_summary": summary,
    }


def run_local_dream_subprocess(*, timeout_sec: float) -> Dict[str, Any]:
    """S5: run `zeroclaw graph dream` from repo root (host binary, not gateway)."""
    if _env_truthy("MEMORY_UX_SKIP_LOCAL_DREAM", False):
        return {
            "scenario": "local_dream",
            "skipped": True,
            "reason": "MEMORY_UX_SKIP_LOCAL_DREAM",
        }

    exe = os.environ.get("ZEROCLAW_BIN", "zeroclaw").strip() or "zeroclaw"
    cwd = os.environ.get("MEMORY_UX_REPO_ROOT", "").strip() or _repo_root_default()

    try:
        r = subprocess.run(
            [exe, "graph", "dream"],
            cwd=cwd,
            capture_output=True,
            text=True,
            timeout=timeout_sec,
        )
    except FileNotFoundError:
        return {
            "scenario": "local_dream",
            "ok": False,
            "error": "executable not found",
            "exe": exe,
            "cwd": cwd,
        }
    except subprocess.TimeoutExpired as te:
        return {
            "scenario": "local_dream",
            "ok": False,
            "error": "timeout",
            "timeout_sec": timeout_sec,
            "stderr_preview": ((te.stderr or "")[:800] if isinstance(te.stderr, str) else ""),
        }

    out = (r.stdout or "")[-2000:]
    err = (r.stderr or "")[-2000:]
    return {
        "scenario": "local_dream",
        "ok": r.returncode == 0,
        "returncode": r.returncode,
        "stdout_preview": out,
        "stderr_preview": err,
        "cwd": cwd,
        "exe": exe,
    }


async def run_local_dream(*, timeout_sec: float) -> Dict[str, Any]:
    return await asyncio.to_thread(run_local_dream_subprocess, timeout_sec=timeout_sec)


async def _maybe_metrics_wrap(
    *,
    scrape: bool,
    fail_without_health: bool,
    fail_without_ingestion_metrics: bool,
    inner: Any,
) -> Tuple[Dict[str, Any], Optional[str]]:
    """
    Runs optional metrics snapshot around async callable inner() -> dict.
    Returns (report, error_reason or None).
    """
    if not scrape:
        return await inner(), None

    gh = await fetch_gateway_health()
    if fail_without_health and not gh.get("ok"):
        return (
            {"gateway_health": gh},
            "gateway /health check failed (ZEROCLAW_PATH_B_FAIL_WITHOUT_HEALTH)",
        )

    collector, meta = await path_b_metrics_begin()
    if fail_without_ingestion_metrics and not meta.get("ingestion_scrape_ok"):
        return (
            {"metrics": meta, "gateway_health": gh},
            "ingestion /v1/metrics unreachable (ZEROCLAW_PATH_B_FAIL_WITHOUT_INGESTION_METRICS)",
        )

    try:
        report = await inner()
    except Exception as e:
        err = str(e)
        if collector is not None:
            try:
                end_summary = await path_b_metrics_end(collector)
                return (
                    {"error": err, "metrics": {**meta, "after_session": end_summary}},
                    err,
                )
            except Exception:
                pass
        return {"error": err, "metrics": meta}, err

    if collector is not None:
        try:
            end_summary = await path_b_metrics_end(collector)
            report = {**report, "metrics": {"baseline": meta, "after_session": end_summary}}
        except Exception as e:
            report = {**report, "metrics": {**meta, "after_session_error": str(e)}}
    else:
        report = {**report, "metrics": meta}

    return report, None


def _skip_payload(reason: str) -> Dict[str, Any]:
    return {"skipped": True, "reason": reason, "script": "memory_ux_orchestrator"}


async def _async_main(args: argparse.Namespace) -> int:
    if _env_skip():
        print(json.dumps(_skip_payload("MEMORY_UX_SKIP set"), indent=2))
        return 0

    if _scenario_needs_websockets(args.scenario) and websockets is None:
        print(json.dumps(_skip_payload("websockets not installed"), indent=2))
        return 0

    fail_h = args.fail_without_health or _env_truthy("ZEROCLAW_PATH_B_FAIL_WITHOUT_HEALTH", False)
    fail_ing = args.fail_without_ingestion_metrics or _env_truthy(
        "ZEROCLAW_PATH_B_FAIL_WITHOUT_INGESTION_METRICS", False
    )
    scrape = _metrics_from_env_or_flag(args.metrics)
    timeout = float(args.timeout_turn)

    inner_report: Any
    err: Optional[str] = None

    if args.scenario == "metrics_only":
        inner_report = await run_metrics_only()
        payload = inner_report
        if args.memory_query:
            tok = os.environ.get("ZEROCLAW_GATEWAY_TOKEN", "").strip() or None
            payload = {
                **inner_report,
                "api_memory": await get_api_memory(query=args.memory_query, token=tok),
            }
    elif args.scenario == "short_term":

        async def _inner() -> Dict[str, Any]:
            return await run_short_term(timeout_per_turn=timeout)

        payload, err = await _maybe_metrics_wrap(
            scrape=scrape,
            fail_without_health=fail_h,
            fail_without_ingestion_metrics=fail_ing,
            inner=_inner,
        )
    elif args.scenario == "long_term":

        async def _inner_lt() -> Dict[str, Any]:
            return await run_long_term(
                timeout_per_turn=timeout,
                memory_query=args.memory_query,
            )

        payload, err = await _maybe_metrics_wrap(
            scrape=scrape,
            fail_without_health=fail_h,
            fail_without_ingestion_metrics=fail_ing,
            inner=_inner_lt,
        )
    elif args.scenario == "path_b":

        async def _inner_pb() -> Dict[str, Any]:
            return await run_path_b(
                timeout_per_turn=timeout,
                codeword=args.path_b_codeword,
                focus=args.path_b_focus,
            )

        payload, err = await _maybe_metrics_wrap(
            scrape=scrape,
            fail_without_health=fail_h,
            fail_without_ingestion_metrics=fail_ing,
            inner=_inner_pb,
        )
    elif args.scenario == "acceptance":
        include_lt = args.acceptance_include_long_term or _env_truthy(
            "MEMORY_UX_ACCEPTANCE_INCLUDE_LONG_TERM", False
        )

        async def _inner_acc() -> Dict[str, Any]:
            return await run_acceptance(
                timeout_per_turn=timeout,
                include_long_term=include_lt,
                memory_query=args.memory_query,
                path_b_codeword=args.path_b_codeword,
                path_b_focus=args.path_b_focus,
            )

        payload, err = await _maybe_metrics_wrap(
            scrape=scrape,
            fail_without_health=fail_h,
            fail_without_ingestion_metrics=fail_ing,
            inner=_inner_acc,
        )
    elif args.scenario == "local_dream":

        async def _inner_dream() -> Dict[str, Any]:
            return await run_local_dream(timeout_sec=float(args.dream_timeout))

        payload, err = await _maybe_metrics_wrap(
            scrape=scrape,
            fail_without_health=fail_h,
            fail_without_ingestion_metrics=fail_ing,
            inner=_inner_dream,
        )
    elif args.scenario == "retrieval_metrics_snapshot":
        cmp_path = (args.compare_metrics_json or "").strip() or None
        extra_kw = (args.retrieval_metric_keywords or "").strip() or None
        payload = await run_retrieval_metrics_snapshot(
            compare_json_path=cmp_path,
            extra_keywords_csv=extra_kw,
        )
        err = None
    else:
        print(json.dumps({"error": f"unknown scenario {args.scenario}"}, indent=2))
        return 2

    if args.memory_query and args.scenario in ("short_term", "path_b", "acceptance"):
        tok = os.environ.get("ZEROCLAW_GATEWAY_TOKEN", "").strip() or None
        extra = await get_api_memory(query=args.memory_query, token=tok)
        payload = {**payload, "api_memory": extra}

    if args.scenario == "acceptance" and args.acceptance_strict:
        include_lt = args.acceptance_include_long_term or _env_truthy(
            "MEMORY_UX_ACCEPTANCE_INCLUDE_LONG_TERM", False
        )
        summ = payload.get("acceptance_summary") if isinstance(payload, dict) else None
        if isinstance(summ, dict):
            sr = _acceptance_strict_reason(summ, include_long_term=include_lt)
            if sr:
                err = err or sr
                payload = {**payload, "acceptance_strict_failed": sr}

    if _fetch_transcript_from_env_or_flag(args.fetch_session_transcript):
        if isinstance(payload, dict) and args.scenario in (
            "short_term",
            "long_term",
            "path_b",
            "acceptance",
        ):
            tok = os.environ.get("ZEROCLAW_GATEWAY_TOKEN", "").strip() or None
            sids = _collect_session_ids_for_transcript(payload, args.scenario)
            transcripts: Dict[str, Any] = {}
            for sid in sids:
                transcripts[sid] = await get_session_messages(session_id=sid, token=tok)
            payload = {
                **payload,
                "session_transcripts": transcripts,
                "session_transcript_note": (
                    "GET /api/sessions/{id}/messages; requires auth when gateway pairing is on; "
                    "empty messages if session persistence disabled."
                ),
            }

    text = json.dumps(payload, indent=2, default=str)
    if args.json_out:
        from pathlib import Path

        p = Path(args.json_out)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")
    print(text)

    if err:
        return 1
    return 0


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        description=(
            "Memory UX orchestration: WebSocket scenarios, optional metrics, GET /api/memory, "
            "session transcript API, retrieval_metrics_snapshot (S6 A/B), acceptance, local_dream. See "
            "docs/benchmarks/MEMORY-UX-API-ORCHESTRATION-PLAN.md"
        ),
    )
    p.add_argument(
        "--scenario",
        choices=(
            "short_term",
            "long_term",
            "metrics_only",
            "path_b",
            "acceptance",
            "local_dream",
            "retrieval_metrics_snapshot",
        ),
        default="short_term",
        help=(
            "short_term | long_term | metrics_only | path_b | acceptance | local_dream | "
            "retrieval_metrics_snapshot (S6: scrape metrics + optional diff vs saved JSON)"
        ),
    )
    p.add_argument(
        "--metrics",
        action="store_true",
        help="Scrape ZeroClaw + Ingestion metrics before/after (or MEMORY_UX_SCRAPE_METRICS=1)",
    )
    p.add_argument(
        "--memory-query",
        type=str,
        default=None,
        help="After run, GET /api/memory?query=... (Bearer from ZEROCLAW_GATEWAY_TOKEN). "
        "For long_term default query is the anchor if omitted. Also used after short_term and path_b when set.",
    )
    p.add_argument(
        "--path-b-codeword",
        type=str,
        default=None,
        dest="path_b_codeword",
        help="Fixed codeword for path_b turn 1 (default: random ux_path_b_*).",
    )
    p.add_argument(
        "--path-b-focus",
        choices=tuple(_PATH_B_TURN2.keys()),
        default="definition",
        dest="path_b_focus",
        help="path_b / acceptance: definition (S3 baseline) vs multihop (S7 graph-heavy prompt)",
    )
    p.add_argument(
        "--acceptance-include-long-term",
        action="store_true",
        help="acceptance: also run long_term (S2). Or MEMORY_UX_ACCEPTANCE_INCLUDE_LONG_TERM=1",
    )
    p.add_argument(
        "--acceptance-strict",
        action="store_true",
        help="acceptance: exit 1 if checklist signals fail (anchor recall, project_knowledge, optional long_term)",
    )
    p.add_argument(
        "--dream-timeout",
        type=float,
        default=300.0,
        help="local_dream: subprocess timeout seconds (default 300)",
    )
    p.add_argument(
        "--fetch-session-transcript",
        action="store_true",
        help="After WS scenarios, GET /api/sessions/{id}/messages per session (or MEMORY_UX_FETCH_SESSION_TRANSCRIPT=1)",
    )
    p.add_argument(
        "--compare-metrics-json",
        type=str,
        default=None,
        dest="compare_metrics_json",
        help="retrieval_metrics_snapshot: prior --json-out report; diff retrieval_metric_lines vs this run",
    )
    p.add_argument(
        "--retrieval-metric-keywords",
        type=str,
        default=None,
        dest="retrieval_metric_keywords",
        help="retrieval_metrics_snapshot: extra comma-separated substrings to filter /metrics lines",
    )
    p.add_argument(
        "--timeout-turn",
        type=float,
        default=180.0,
        help="Max seconds per turn waiting for done (default 180)",
    )
    p.add_argument(
        "--json-out",
        type=str,
        default=None,
        help="Write full JSON report to this path",
    )
    p.add_argument(
        "--fail-without-health",
        action="store_true",
        help="Fail when metrics mode if GET /health is not OK (env: ZEROCLAW_PATH_B_FAIL_WITHOUT_HEALTH)",
    )
    p.add_argument(
        "--fail-without-ingestion-metrics",
        action="store_true",
        help="Fail when metrics mode if Ingestion /v1/metrics baseline fails (env)",
    )
    return p


def main() -> None:
    logging.basicConfig(level=logging.INFO, format="%(levelname)s %(message)s")
    parser = build_parser()
    args = parser.parse_args()
    rc = asyncio.run(_async_main(args))
    sys.exit(rc)


if __name__ == "__main__":
    main()
