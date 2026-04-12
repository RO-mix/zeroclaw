#!/usr/bin/env python3
"""
Prometheus Metrics Collector for SOTA Benchmarks.

Scrapes /metrics endpoints, parses Prometheus text exposition format,
computes deltas between snapshots, and exports JSON reports.
"""

import argparse
import asyncio
import json
import logging
import re
import time
from dataclasses import asdict, dataclass, field
from datetime import datetime
from pathlib import Path
from typing import Any, Dict, List, Optional

import httpx

_LOG = logging.getLogger("prometheus_collector")

ZEROCLAW_METRICS_URL = "http://localhost:3000/metrics"  # ZeroClaw gateway
INGESTION_METRICS_URL = "http://localhost:8888/v1/metrics"  # Ingestion service


@dataclass
class MetricSample:
    """A single metric sample."""

    name: str
    labels: Dict[str, str]
    value: float
    metric_type: str  # counter, gauge, histogram, summary

    @property
    def label_key(self) -> str:
        """Unique key including labels."""
        if not self.labels:
            return self.name
        label_str = ",".join(f'{k}="{v}"' for k, v in sorted(self.labels.items()))
        return f"{self.name}{{{label_str}}}"


@dataclass
class MetricsSnapshot:
    """A complete snapshot of metrics at a point in time."""

    timestamp: str
    source: str  # "zeroclaw" or "ingestion"
    samples: Dict[str, MetricSample]  # keyed by label_key
    raw_text: str = ""


@dataclass
class MetricsDelta:
    """Delta between two snapshots."""

    metric_key: str
    metric_name: str
    labels: Dict[str, str]
    metric_type: str
    before: float
    after: float
    delta: float


@dataclass
class DeltaReport:
    """Complete delta report between two snapshots."""

    source: str
    before_timestamp: str
    after_timestamp: str
    duration_seconds: float
    deltas: List[MetricsDelta]

    @property
    def counters(self) -> List[MetricsDelta]:
        return [d for d in self.deltas if d.metric_type == "counter" and d.delta > 0]

    @property
    def gauges(self) -> List[MetricsDelta]:
        return [d for d in self.deltas if d.metric_type == "gauge"]


def parse_prometheus_text(text: str) -> Dict[str, MetricSample]:
    """Parse Prometheus text exposition format into MetricSample objects.

    Handles:
    - # HELP lines (ignored)
    - # TYPE lines (extract metric type)
    - metric_name{label1="val1",label2="val2"} value
    - metric_name value
    - Histogram _bucket, _count, _sum suffixes
    """
    samples: Dict[str, MetricSample] = {}
    current_type: Dict[str, str] = {}  # metric_name -> type

    for line in text.strip().splitlines():
        line = line.strip()
        if not line or line.startswith("# HELP"):
            continue
        if line.startswith("# TYPE"):
            # # TYPE metric_name type
            parts = line.split()
            if len(parts) >= 4:
                current_type[parts[2]] = parts[3]
            continue

        # Parse metric line: name{labels} value [timestamp]
        match = re.match(
            r"^([a-zA-Z_:][a-zA-Z0-9_:]*)"
            r"(?:\{([^}]*)\})?\s+"
            r"([0-9eE.+\-]+|NaN|Inf|-Inf)"
            r"(?:\s+\d+)?$",
            line,
        )
        if not match:
            continue

        name = match.group(1)
        labels_str = match.group(2) or ""
        value_str = match.group(3)

        # Parse labels
        labels: Dict[str, str] = {}
        if labels_str:
            for label_match in re.finditer(r'(\w+)="([^"]*)"', labels_str):
                labels[label_match.group(1)] = label_match.group(2)

        # Parse value
        try:
            value = float(value_str)
        except ValueError:
            continue

        # Determine metric type
        base_name = name
        for suffix in ("_total", "_bucket", "_count", "_sum", "_created"):
            if name.endswith(suffix):
                base_name = name[: -len(suffix)]
                break
        metric_type = current_type.get(base_name, current_type.get(name, "untyped"))

        sample = MetricSample(name=name, labels=labels, value=value, metric_type=metric_type)
        samples[sample.label_key] = sample

    return samples


class PrometheusCollector:
    """Scrapes and manages Prometheus metric snapshots."""

    def __init__(
        self,
        zeroclaw_url: str = ZEROCLAW_METRICS_URL,
        ingestion_url: str = INGESTION_METRICS_URL,
        timeout: float = 5.0,
    ):
        self._zeroclaw_url = zeroclaw_url
        self._ingestion_url = ingestion_url
        self._timeout = timeout
        self._snapshots: Dict[str, List[MetricsSnapshot]] = {
            "zeroclaw": [],
            "ingestion": [],
        }

    async def scrape(self, source: str = "zeroclaw") -> Optional[MetricsSnapshot]:
        """Scrape metrics from the given source."""
        url = self._zeroclaw_url if source == "zeroclaw" else self._ingestion_url
        try:
            async with httpx.AsyncClient(timeout=self._timeout) as client:
                resp = await client.get(url)
                if resp.status_code != 200:
                    _LOG.warning("Scrape %s returned %d", source, resp.status_code)
                    return None

                text = resp.text
                if source == "ingestion":
                    # Ingestion service returns JSON metrics, not Prometheus text
                    return self._parse_ingestion_metrics(text)

                samples = parse_prometheus_text(text)
                snapshot = MetricsSnapshot(
                    timestamp=datetime.utcnow().isoformat(),
                    source=source,
                    samples=samples,
                    raw_text=text,
                )
                self._snapshots[source].append(snapshot)
                return snapshot
        except Exception as e:
            _LOG.warning("Failed to scrape %s: %s", source, e)
            return None

    def _parse_ingestion_metrics(self, text: str) -> MetricsSnapshot:
        """Parse ingestion service JSON metrics into a snapshot."""
        try:
            data = json.loads(text)
        except json.JSONDecodeError:
            # Might be Prometheus text format
            samples = parse_prometheus_text(text)
            snap = MetricsSnapshot(
                timestamp=datetime.utcnow().isoformat(),
                source="ingestion",
                samples=samples,
                raw_text=text,
            )
            self._snapshots["ingestion"].append(snap)
            return snap

        samples: Dict[str, MetricSample] = {}
        # Convert JSON structure to MetricSample objects
        if isinstance(data, dict):
            for key, val in data.items():
                if isinstance(val, dict):
                    # Nested: latencies, counters, quality
                    for sub_key, sub_val in val.items():
                        if isinstance(sub_val, (int, float)):
                            name = f"ingestion_{key}_{sub_key}"
                            sample = MetricSample(
                                name=name,
                                labels={},
                                value=float(sub_val),
                                metric_type="gauge",
                            )
                            samples[sample.label_key] = sample
                elif isinstance(val, (int, float)):
                    name = f"ingestion_{key}"
                    sample = MetricSample(
                        name=name,
                        labels={},
                        value=float(val),
                        metric_type="gauge",
                    )
                    samples[sample.label_key] = sample

        snap = MetricsSnapshot(
            timestamp=datetime.utcnow().isoformat(),
            source="ingestion",
            samples=samples,
            raw_text=text,
        )
        self._snapshots["ingestion"].append(snap)
        return snap

    async def scrape_all(self) -> Dict[str, Optional[MetricsSnapshot]]:
        """Scrape all sources."""
        zc = await self.scrape("zeroclaw")
        ing = await self.scrape("ingestion")
        return {"zeroclaw": zc, "ingestion": ing}

    def compute_delta(self, source: str = "zeroclaw") -> Optional[DeltaReport]:
        """Compute delta between first and last snapshot for given source."""
        snapshots = self._snapshots.get(source, [])
        if len(snapshots) < 2:
            _LOG.warning("Need at least 2 snapshots for delta (have %d)", len(snapshots))
            return None

        before = snapshots[0]
        after = snapshots[-1]

        # Parse timestamps for duration
        try:
            t1 = datetime.fromisoformat(before.timestamp)
            t2 = datetime.fromisoformat(after.timestamp)
            duration = (t2 - t1).total_seconds()
        except (ValueError, TypeError):
            duration = 0.0

        deltas: List[MetricsDelta] = []
        all_keys = set(before.samples.keys()) | set(after.samples.keys())

        for key in sorted(all_keys):
            before_sample = before.samples.get(key)
            after_sample = after.samples.get(key)

            before_val = before_sample.value if before_sample else 0.0
            after_val = after_sample.value if after_sample else 0.0

            sample = after_sample or before_sample
            delta_val = after_val - before_val

            if abs(delta_val) < 1e-9:
                continue  # Skip unchanged metrics

            deltas.append(
                MetricsDelta(
                    metric_key=key,
                    metric_name=sample.name,
                    labels=sample.labels,
                    metric_type=sample.metric_type,
                    before=before_val,
                    after=after_val,
                    delta=delta_val,
                )
            )

        return DeltaReport(
            source=source,
            before_timestamp=before.timestamp,
            after_timestamp=after.timestamp,
            duration_seconds=duration,
            deltas=deltas,
        )

    def get_key_metrics(self, source: str = "zeroclaw") -> Dict[str, float]:
        """Get the latest values for key metrics."""
        snapshots = self._snapshots.get(source, [])
        if not snapshots:
            return {}

        latest = snapshots[-1]
        key_prefixes = [
            "zeroclaw_llm_requests_total",
            "zeroclaw_tool_calls_total",
            "zeroclaw_request_latency_seconds",
            "zeroclaw_agent_starts_total",
            "zeroclaw_cache_hits_total",
            "zeroclaw_cache_misses_total",
            "zeroclaw_graph_rag_queries_total",
            "zeroclaw_graph_rag_seed_entities_total",
            "zeroclaw_graph_rag_stage_duration_seconds",
            "zeroclaw_errors_total",
        ]

        result: Dict[str, float] = {}
        for key, sample in latest.samples.items():
            for prefix in key_prefixes:
                if sample.name.startswith(prefix):
                    result[key] = sample.value
                    break

        return result

    def export_json(self, path: Optional[str] = None) -> str:
        """Export all snapshots and deltas as JSON."""
        report: Dict[str, Any] = {
            "timestamp": datetime.utcnow().isoformat(),
            "snapshots": {},
            "deltas": {},
        }

        for source in ["zeroclaw", "ingestion"]:
            snaps = self._snapshots.get(source, [])
            report["snapshots"][source] = [
                {
                    "timestamp": s.timestamp,
                    "metric_count": len(s.samples),
                    "metrics": {
                        k: {"value": v.value, "type": v.metric_type, "labels": v.labels}
                        for k, v in s.samples.items()
                    },
                }
                for s in snaps
            ]

            delta = self.compute_delta(source)
            if delta:
                report["deltas"][source] = {
                    "before": delta.before_timestamp,
                    "after": delta.after_timestamp,
                    "duration_s": delta.duration_seconds,
                    "changed_metrics": len(delta.deltas),
                    "counters_incremented": len(delta.counters),
                    "deltas": [asdict(d) for d in delta.deltas],
                }

        json_str = json.dumps(report, indent=2, default=str)

        if path:
            Path(path).parent.mkdir(parents=True, exist_ok=True)
            Path(path).write_text(json_str, encoding="utf-8")
            _LOG.info("Exported metrics to %s", path)

        return json_str

    def print_summary(self, source: str = "zeroclaw") -> None:
        """Print a human-readable summary of deltas."""
        delta = self.compute_delta(source)
        if not delta:
            print(f"  No delta available for {source}")
            return

        print(f"\n{'=' * 60}")
        print(f"  Prometheus Delta: {source}")
        print(f"  Duration: {delta.duration_seconds:.1f}s")
        print(f"  Changed metrics: {len(delta.deltas)}")
        print(f"{'=' * 60}")

        if delta.counters:
            print("\n  Counters (incremented):")
            for d in sorted(delta.counters, key=lambda x: -x.delta):
                print(f"    {d.metric_key}: +{d.delta:.0f} ({d.before:.0f} -> {d.after:.0f})")

        if delta.gauges:
            print("\n  Gauges (changed):")
            for d in delta.gauges:
                sign = "+" if d.delta > 0 else ""
                print(f"    {d.metric_key}: {sign}{d.delta:.2f} ({d.before:.2f} -> {d.after:.2f})")

        print()


async def _main() -> None:
    parser = argparse.ArgumentParser(description="Prometheus Metrics Collector")
    parser.add_argument("--output", type=str, help="Output JSON path")
    parser.add_argument("--wait", type=int, default=0, help="Wait N seconds between snapshots")
    parser.add_argument("--zeroclaw-url", type=str, default=ZEROCLAW_METRICS_URL)
    parser.add_argument("--ingestion-url", type=str, default=INGESTION_METRICS_URL)
    args = parser.parse_args()

    logging.basicConfig(level=logging.INFO, format="%(levelname)s %(name)s: %(message)s")

    collector = PrometheusCollector(
        zeroclaw_url=args.zeroclaw_url,
        ingestion_url=args.ingestion_url,
    )

    print("Scraping baseline metrics...")
    await collector.scrape_all()

    if args.wait > 0:
        print(f"Waiting {args.wait}s...")
        await asyncio.sleep(args.wait)
    else:
        input("Press Enter to scrape again...")

    print("Scraping post-benchmark metrics...")
    await collector.scrape_all()

    for source in ["zeroclaw", "ingestion"]:
        collector.print_summary(source)

    if args.output:
        collector.export_json(args.output)


if __name__ == "__main__":
    asyncio.run(_main())
