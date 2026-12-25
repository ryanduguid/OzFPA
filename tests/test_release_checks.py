# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Require the reviewed component checks before a release can publish."""

import json
import re
import tomllib
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
# These are component jobs from successful main-branch runs, plus aggregates that
# require every job in their workflow to succeed; never a skip-tolerant aggregate
# gate. Review the list when a component's CI contract changes.
REQUIRED = {
    "release.yml": [
        ".github/workflows/no-ai-attribution.yml: Attribution policy / Attribution policy runner",
        ".github/workflows/ci.yml: connector-security-windows",
        ".github/workflows/ci.yml: lint",
        ".github/workflows/ci.yml: minimum-resolution (ubuntu-latest, 3.14)",
        ".github/workflows/ci.yml: minimum-resolution (windows-latest, 3.14)",
        ".github/workflows/ci.yml: test (3.14)",
        ".github/workflows/ci.yml: test (3.15)",
        ".github/workflows/ci.yml: ci-gates",
        ".github/workflows/codeql.yml: Analyze (actions)",
        ".github/workflows/codeql.yml: Analyze (python)",
        ".github/workflows/codeql.yml: codeql-gates",
        ".github/workflows/joined-fixtures.yml: public-fixtures-gates",
        ".github/workflows/secrets.yml: secrets",
    ]
}


class ReleaseChecksTests(unittest.TestCase):
    def test_test_matrix_keeps_coverage_and_audit_on_the_release_interpreter(self) -> None:
        workflow = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8"))
        job = workflow["jobs"]["test"]
        versions = job["strategy"]["matrix"]["python-version"]
        self.assertEqual(versions, ["3.14", "3.15"])
        self.assertEqual(job["env"]["UV_PYTHON"], "${{ matrix.python-version }}")
        windows = workflow["jobs"]["connector-security-windows"]
        self.assertEqual(windows["env"]["UV_PYTHON"], "3.15")
        self.assertEqual(
            {f".github/workflows/ci.yml: test ({version})" for version in versions},
            {selector for selector in REQUIRED["release.yml"] if ": test (" in selector},
        )
        for step in job["steps"]:
            if ("coverage" in step.get("run", "") or "uv audit" in step.get("run", "")
                    or step.get("with", {}).get("name") == "coverage-codecov"):
                self.assertEqual(step["if"], "matrix.python-version == '3.14'")

    def test_minimum_dependency_jobs_match_release_selectors(self) -> None:
        workflow = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8"))
        job = workflow["jobs"]["minimum-resolution"]
        self.assertEqual(
            job["name"], "minimum-resolution (${{ matrix.os }}, ${{ matrix.python-version }})"
        )
        matrix = job["strategy"]["matrix"]
        self.assertEqual(matrix, {
            "os": ["ubuntu-latest", "windows-latest"],
            "python-version": ["3.14"],
        })
        setup = next(step for step in job["steps"]
                     if step.get("uses", "").startswith("actions/setup-python@"))
        self.assertEqual(setup["with"]["python-version"], "${{ matrix.python-version }}")
        expected = {
            f".github/workflows/ci.yml: minimum-resolution ({os}, {version})"
            for os in matrix["os"] for version in matrix["python-version"]
        }
        self.assertEqual(expected, {
            selector for selector in REQUIRED["release.yml"] if ": minimum-resolution " in selector
        })

    def test_every_release_caller_requires_its_component_checks(self) -> None:
        workflows = ROOT / ".github" / "workflows"
        callers = sorted(
            path.name for path in workflows.glob("release*") if path.suffix in {".yml", ".yaml"}
        )
        self.assertEqual(callers, sorted(REQUIRED))
        for filename, expected in REQUIRED.items():
            with self.subTest(workflow=filename):
                text = (workflows / filename).read_text(encoding="utf-8")
                job = text.split("\n  release:\n", 1)[1].split("\n  pypi:", 1)[0]
                self.assertRegex(
                    job,
                    r"(?m)^    uses: ryanduguid/release-policy/\.github/workflows/"
                    r"release-(?:python|archive|skills)\.yml@[0-9a-f]{40}$",
                )
                permissions = job.split("    permissions:\n", 1)[1].split("    uses:", 1)[0]
                self.assertRegex(permissions, r"(?m)^      actions: read(?: #.*)?$")
                match = re.search(
                    r"^      required-checks: \|\n((?:        [^\n]*\n)+)", job, re.MULTILINE,
                )
                self.assertIsNotNone(match, "missing explicit component checks")
                assert match is not None
                actual = [line.strip() for line in match.group(1).splitlines()]
                self.assertCountEqual(actual, expected)
                self.assertEqual(len(actual), len(set(actual)), "duplicate check selector")
                for selector in actual:
                    path, name = selector.split(": ", 1)
                    self.assertTrue((ROOT / path).is_file(), path)
                    self.assertFalse(name.endswith(" / gates"), name)

    def test_uv_updates_hash_against_pypi(self) -> None:
        # Without a registry that replaces the base index, Dependabot looks up
        # hashes for requirements-fuzz.txt at a blank URL and the update fails.
        config = yaml.safe_load((ROOT / ".github/dependabot.yml").read_text(encoding="utf-8"))
        (uv,) = [entry for entry in config["updates"] if entry["package-ecosystem"] == "uv"]
        self.assertEqual([config["registries"][name] for name in uv["registries"]],
                         [{"type": "python-index", "url": "https://pypi.org/simple", "replaces-base": True}])

    def test_fuzz_requirements_match_uv_lock(self) -> None:
        data = tomllib.loads((ROOT / "uv.lock").read_text(encoding="utf-8"))
        if data.get("options", {}).get("resolution-mode") == "lowest-direct":
            self.skipTest("minimum-resolution rewrites uv.lock to lowest-direct")
        lock = {package["name"].lower(): package["version"] for package in data["package"]}
        for raw in (ROOT / "requirements-fuzz.in").read_text(encoding="utf-8").splitlines():
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            name, version = line.split("==", 1)
            if name.lower() == "atheris":
                continue
            self.assertEqual(lock.get(name.lower()), version, f"requirements-fuzz.in drift: {line}")

    def test_dev_extra_pins_the_build_backend(self) -> None:
        # release-python builds without isolation, so the backend must come from
        # the locked dev extra, pinned exactly as [build-system] requires.
        project = tomllib.loads((ROOT / "pyproject.toml").read_text(encoding="utf-8"))
        requires = project["build-system"]["requires"]
        self.assertTrue(requires)
        for requirement in requires:
            self.assertIn(requirement, project["project"]["optional-dependencies"]["dev"])

    def test_plugin_version_matches_the_package(self) -> None:
        # Claude Code pins installed plugins to the manifest's version until it
        # changes, so the manifest moves with each release of the package.
        project = tomllib.loads((ROOT / "pyproject.toml").read_text(encoding="utf-8"))
        plugin = json.loads((ROOT / ".claude-plugin/plugin.json").read_text(encoding="utf-8"))
        self.assertEqual(plugin["version"], project["project"]["version"])

    def test_marketplace_installs_this_repository_as_the_named_plugin(self) -> None:
        # Claude Code requires the entry to name the plugin as plugin.json does,
        # and "./" installs this repository. A user cannot add 2 marketplaces with
        # one name, so this one is not "ryanduguid", which another repository uses.
        plugin = json.loads((ROOT / ".claude-plugin/plugin.json").read_text(encoding="utf-8"))
        marketplace = json.loads((ROOT / ".claude-plugin/marketplace.json").read_text(encoding="utf-8"))
        self.assertEqual(plugin["name"], "au-fpa-pack")
        self.assertEqual(marketplace["name"], "au-fpa-pack")
        self.assertEqual([(entry["name"], entry["source"]) for entry in marketplace["plugins"]],
                         [(plugin["name"], "./")])

    def test_mcp_manifests_match_the_package(self) -> None:
        # The Official MCP Registry manifest, console-script alias and README
        # ownership marker move with each release alongside glama.json.
        project = tomllib.loads((ROOT / "pyproject.toml").read_text(encoding="utf-8"))["project"]
        server = json.loads((ROOT / "server.json").read_text(encoding="utf-8"))
        glama = json.loads((ROOT / "glama.json").read_text(encoding="utf-8"))
        readme = (ROOT / "README.md").read_text(encoding="utf-8")
        self.assertEqual(
            server["$schema"],
            "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json",
        )
        self.assertEqual(server["name"], "io.github.ryanduguid/au-fpa-pack")
        self.assertEqual(server["version"], project["version"])
        self.assertGreaterEqual(len(server["description"]), 1)
        self.assertLessEqual(len(server["description"]), 100)
        self.assertEqual(
            server["repository"],
            {"url": "https://github.com/ryanduguid/OzFPA", "source": "github"},
        )
        repo_url = server["repository"]["url"]
        website_url = server["websiteUrl"]
        self.assertTrue(website_url.startswith(f"{repo_url}#"))
        anchor = website_url.split("#", 1)[1]
        headings = {
            re.sub(r"[^a-z0-9 -]", "", heading.strip().lower()).replace(" ", "-")
            for heading in re.findall(r"^#{1,6}\s+(.+)$", readme, re.M)
        }
        self.assertIn(anchor, headings)
        self.assertEqual(
            server["packages"],
            [
                {
                    "registryType": "pypi",
                    "identifier": project["name"],
                    "version": project["version"],
                    "transport": {"type": "stdio"},
                }
            ],
        )
        self.assertNotIn("remotes", server)
        self.assertEqual(project["scripts"]["openfpa"], "pyfpa.cli:main")
        self.assertEqual(project["scripts"][project["name"]], "pyfpa.cli:main")
        self.assertIn(f"<!-- mcp-name: {server['name']} -->", readme)
        self.assertEqual(
            glama,
            {
                "$schema": "https://glama.ai/mcp/schemas/server.json",
                "maintainers": ["ryanduguid"],
            },
        )


if __name__ == "__main__":
    unittest.main()
