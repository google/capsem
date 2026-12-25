"""Time-span arithmetic shared by contention benchmarks."""

from __future__ import annotations


def overlapping_span_count(spans: list[tuple[float, float]], start: float, end: float) -> int:
    """Count writes in flight at any point of the read window.

    A write contends with reads from request to reply. On a slow disk one flush
    can outlast every read, so requiring a write to finish inside the window
    would fail exactly when the overlap is greatest.
    """
    return sum(span_start <= end and span_end >= start for span_start, span_end in spans)
