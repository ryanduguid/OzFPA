# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Check the gate jobs in CI, joined-fixtures and CodeQL workflows."""

from __future__ import annotations

import re
import unittest
from pathlib import Path
from typing import Any

import yaml

ROOT = Path(__file__).resolve().parents[1]
POLICY_VERSION = "0.7.0"
POLICY_SHA256 = "5f612b9631ad7a0950ef1785530a8e1d35d8bd158cba00ae23b75da9c62f83ca"
ARCHIVE_URL = (
    "https://github.com/ryanduguid/release-policy/releases/download/"
    "v${POLICY_VERSION}/release-policy-${POLICY_VERSION}-x86_64-unknown-linux-musl.tar.gz"
)

GATES: dict[str, tuple[str, tuple[str, ...]]] = {
    "ci.yml": ("ci-gates", ("codecov", "fuzzing", "live-network")),
    "joined-fixtures.yml": ("public-fixtures-gates", ()),
    "codeql.yml": ("codeql-gates", ()),
}


def _load_workflow(filename: str) -> dict[str, Any]:
    data = yaml.safe_load((ROOT / ".github/workflows" / filename).read_text(encoding="utf-8"))
    assert isinstance(data, dict)
    return data


class WorkflowGateTests(unittest.TestCase):
    def test_retired_python_gate_script_is_absent(self) -> None:
        self.assertFalse((ROOT / ".github/ci/check_gates.py").exists())

    def test_gate_jobs_cover_all_non_exempt_jobs_and_pin_release_policy(self) -> None:
        for filename, (gate_name, exempt) in GATES.items():
            with self.subTest(workflow=filename, gate=gate_name):
                workflow = _load_workflow(filename)
                jobs = workflow["jobs"]
                gate = jobs[gate_name]

                self.assertEqual(gate.get("if"), "always()")
                self.assertEqual(gate.get("permissions"), {"contents": "read"})
                self.assertEqual(
                    set(gate["needs"]),
                    set(jobs) - {gate_name} - set(exempt),
                )

                steps = gate["steps"]
                self.assertFalse(
                    any(step.get("uses", "").startswith("actions/setup-python@") for step in steps),
                    "gate job should run the compiled release-policy binary without Python",
                )
                checkout = next(
                    step for step in steps if step.get("uses", "").startswith("actions/checkout@")
                )
                self.assertEqual(checkout["with"].get("fetch-depth"), 2)
                self.assertEqual(checkout["with"].get("sparse-checkout"), ".github")

                gate_step = next(step for step in steps if "check-gates" in step.get("run", ""))
                env = gate_step["env"]
                self.assertEqual(env["POLICY_VERSION"], POLICY_VERSION)
                self.assertEqual(env["POLICY_SHA256"], POLICY_SHA256)
                self.assertEqual(env["RESULTS"], "${{ toJSON(needs) }}")

                script = gate_step["run"]
                lines = [line.strip() for line in script.splitlines() if line.strip()]
                self.assertIn("set -euo pipefail", lines)
                idx_url = script.index(ARCHIVE_URL)
                idx_sha = script.index("sha256sum --check")
                idx_tar = script.index("tar -xzf")
                exempt_flags = "".join(f" --exempt {name}" for name in exempt)
                expected_invocation = (
                    f"check-gates .github/workflows/{filename} {gate_name}{exempt_flags}"
                )
                binary_invocation = f'"$RUNNER_TEMP/release-policy" {expected_invocation}'
                idx_check = script.index(binary_invocation)
                self.assertLess(idx_url, idx_sha)
                self.assertLess(idx_sha, idx_tar)
                self.assertLess(idx_tar, idx_check)
                self.assertEqual(lines[-1], binary_invocation)
                self.assertEqual(re.findall(r"--exempt\s+\S+", script), [f"--exempt {n}" for n in exempt])


if __name__ == "__main__":
    unittest.main(verbosity=2)
