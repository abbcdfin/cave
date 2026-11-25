#!/usr/bin/env python3
"""Measure cave release startup latency against bare `true`."""

from __future__ import annotations

import os
import statistics
import subprocess
import sys
import time
from pathlib import Path

RUNS = 25
BUDGET_MS = 100.0


def measure_command(cmd: list[str], runs: int) -> tuple[float, float]:
    # Warm-up run
    warmup = subprocess.run(
        cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False
    )
    if warmup.returncode != 0:
        raise RuntimeError(f"Warm-up failed for {cmd}: exit {warmup.returncode}")

    samples_ms: list[float] = []
    for _ in range(runs):
        t0 = time.perf_counter()
        res = subprocess.run(
            cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False
        )
        t1 = time.perf_counter()
        if res.returncode != 0:
            raise RuntimeError(f"Run failed for {cmd}: exit {res.returncode}")
        samples_ms.append((t1 - t0) * 1000.0)

    return statistics.mean(samples_ms), min(samples_ms)


def main() -> int:
    repo_root = Path(__file__).resolve().parents[2]
    cave_bin = repo_root / "target" / "release" / "cave"
    if not cave_bin.is_file():
        print(f"Release binary not found at {cave_bin}; run `cargo build --release` first.", file=sys.stderr)
        return 1

    os.chdir(repo_root)

    cases = [
        ("cave true", ["./target/release/cave", "true"]),
        ("cave --without docker true", ["./target/release/cave", "--without", "docker", "true"]),
        ("true", ["true"]),
    ]

    results: dict[str, tuple[float, float]] = {}
    print(f"Startup latency over {RUNS} runs (after 1 warm-up):")
    for label, cmd in cases:
        mean_ms, min_ms = measure_command(cmd, RUNS)
        results[label] = (mean_ms, min_ms)
        print(f"  {label:<28} mean={mean_ms:6.2f} ms  min={min_ms:6.2f} ms")

    cave_mean, cave_min = results["cave true"]
    without_mean, _ = results["cave --without docker true"]
    bare_mean, bare_min = results["true"]

    added_mean = cave_mean - bare_mean
    added_min = cave_min - bare_min
    docker_delta_mean = cave_mean - without_mean

    print(
        f"\nAdded overhead vs bare `true`: mean={added_mean:.2f} ms, min={added_min:.2f} ms "
        f"(budget < {BUDGET_MS:.0f} ms)"
    )
    print(f"Default docker delta vs --without docker: mean={docker_delta_mean:.2f} ms")

    if added_mean >= BUDGET_MS:
        print(f"FAIL: added startup overhead {added_mean:.2f} ms exceeds {BUDGET_MS:.0f} ms budget", file=sys.stderr)
        return 1

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
