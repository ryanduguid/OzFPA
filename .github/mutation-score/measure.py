"""Measure four calendar boundary changes against their existing tests."""

import json
import os
import shutil
import subprocess
import sys
import tempfile
from datetime import UTC, datetime
from pathlib import Path

SOURCE = Path("pyfpa/au/calendar.py")
TEST = Path("tests/test_au_calendar.py")
CASES = (
    ("test_fy_year_boundary", "+ 1 if p.month >= 7", "+ 1 if p.month > 7"),
    ("test_fy_quarter_labels_track_july_start", "((p.month - 7)", "((p.month - 6)"),
    ("test_fy_half_labels", "1 if p.month >= 7 else 2", "1 if p.month > 7 else 2"),
    ("test_fy_month_range_covers_july_to_june", "periods=12", "periods=11"),
)


def run_case(root: Path, test: str) -> bool:
    """Require the chosen test to run and accept only its own assertion failure."""
    result = subprocess.run(
        ["python", "-B", "-m", "pytest", "-q", "--tb=short"],
        env={
            **os.environ,
            "PATH": str(Path(sys.executable).parent),
            "PYTEST_ADDOPTS": f"{TEST}::{test}",
        },
        cwd=root,
        text=True,
        capture_output=True,
        timeout=90,
        check=False,
    )
    output = result.stdout
    if result.returncode == 0 and "1 passed" in output:
        return False
    if (
        result.returncode == 1
        and f"FAILED {TEST}::{test}" in output
        and "1 failed" in output
        and any(
            line.startswith(f"{TEST}:") and f"in {test}" in line
            for line in output.splitlines()
        )
        and any(
            line.startswith(("E   assert ", "E   AssertionError: assert "))
            for line in output.splitlines()
        )
        and "ERROR " not in output
    ):
        return True
    raise RuntimeError(f"No verified result for {test}\n{output[-1200:]}")


def measure() -> list[tuple[str, bool]]:
    source = SOURCE.read_text(encoding="utf-8")
    results = []
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        shutil.copytree(
            "pyfpa", root / "pyfpa", ignore=shutil.ignore_patterns("__pycache__")
        )
        (root / "tests").mkdir()
        shutil.copyfile(TEST, root / TEST)
        for test, old, new in CASES:
            if source.count(old) != 1:
                raise ValueError(f"Stale calendar case for {test}")
            (root / SOURCE).write_text(source, encoding="utf-8")
            if run_case(root, test):
                raise RuntimeError(f"Baseline failed for {test}")
            (root / SOURCE).write_text(source.replace(old, new), encoding="utf-8")
            results.append((test, run_case(root, test)))
    return results


def report(results: list[tuple[str, bool]], output: Path, revision: str) -> None:
    if [name for name, _ in results] != [name for name, _, _ in CASES]:
        raise ValueError("Incomplete calendar results")
    count = sum(caught for _, caught in results)
    score = f"{100 * count / len(results):.1f}%"
    date = datetime.now(UTC).date().isoformat()
    badge = {
        "schemaVersion": 1,
        "label": "Mutation score (AU calendar cases)",
        "message": f"{score} · {date}",
        "color": "23297A",
        "labelColor": "000000",
        "style": "flat",
    }
    lines = [
        "# Australian calendar mutation cases",
        f"{date} UTC · [Commit {revision}](https://github.com/ryanduguid/OzFPA/commit/{revision})",
        f"**{score}** · {count} of {len(results)} named changes caught in {SOURCE}.",
        "Each case uses one baseline and one changed copy with the same pytest test.",
        "",
        *[f"- {name} · {'caught' if caught else 'missed'}" for name, caught in results],
    ]
    output.mkdir()
    (output / "report.md").write_text("\n".join(lines) + "\n", encoding="utf-8")
    (output / "badge.json").write_text(json.dumps(badge) + "\n", encoding="utf-8")


if __name__ == "__main__":
    report(measure(), Path("mutation-summary"), os.environ["GITHUB_SHA"])
