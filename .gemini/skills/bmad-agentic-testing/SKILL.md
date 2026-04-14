---
name: bmad-agentic-testing
description: Orchestrate interactive "Dual-Agent" testing where one agent acts as a user (UX Actor) and another analyzes internal logic (Observability Watcher). Use this to debug Graph-RAG, AgREE loops, and memory performance in real-time.
---

# BMad Agentic Testing

## Overview

This skill transforms testing from static script execution into an interactive "Dual-Agent" session.

- **UX Actor (Amelia/Generalist)**: Implements the user scenario by calling APIs or CLI.
- **Observability Watcher (Murat/Generalist)**: Monitors logs (`state/runtime-trace.jsonl`) and metrics in parallel.
- **LLM Judge (Main Agent)**: Coordinates subagents and provides the final technical verdict on algorithmic efficiency and relevance.

## Workflow

### 1. Preparation
- Verify service health (Ingestion, Qdrant, Grafeo).
- Clear test namespaces if necessary.

### 2. Orchestration (Parallel Execution)
Call two `generalist` subagents in parallel:

**Task for UX Actor**:
"Act as a technical user. Execute scenario [ID]. Send requests to [API] and report the raw responses. Focus on the correctness of the answer from a user's perspective."

**Task for Observability Watcher**:
"Monitor `state/runtime-trace.jsonl` during the UX Actor's session. Look for specific algorithmic moves: Grafeo calls (BFS, Louvain), AgREE cycles, and Gaps detection. Report a timeline of internal reasoning."

### 3. Evaluation (LLM Judge)
The Main Agent reviews both reports and synthesizes:
- **Relevance**: Did the user get the right answer?
- **Efficiency**: Did the graph algorithms minimize LLM calls?
- **Stability**: Were there any errors or retries?
- **AgREE Analysis**: Was the "Curiosity Loop" justified or redundant?

## Reference Material
- See [api-endpoints.md](./references/api-endpoints.md) for endpoint details.
