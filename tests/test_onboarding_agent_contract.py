import argparse
import re
from pathlib import Path

from pyfpa.cli import build_parser

ROOT = Path(__file__).resolve().parents[1]


def _extract_documented_openfpa_subcommands(markdown: str) -> set[str]:
    """Extract subcommands from inline `openfpa <cmd>` spans and fenced shell blocks."""
    normalised = markdown.replace("\r\n", "\n")
    found: set[str] = set()
    for match in re.finditer(r"`openfpa\s+([a-z][a-z0-9-]*)[^`]*`", normalised):
        found.add(match.group(1))
    for block in re.findall(r"```(?:bash|sh|shell|powershell|text)?\n(.*?)```", normalised, flags=re.DOTALL):
        for line in block.splitlines():
            line_match = re.match(r"^\s*(?:\$\s*)?openfpa\s+([a-z][a-z0-9-]*)\b", line)
            if line_match:
                found.add(line_match.group(1))
    return found


def _registered_openfpa_subcommands() -> set[str]:
    parser = build_parser()
    for action in parser._actions:
        if isinstance(action, argparse._SubParsersAction):
            return set(action.choices.keys())
    return set()


def test_codex_and_claude_share_onboarding_contract():
    agents = (ROOT / "AGENTS.md").read_text()
    claude = (ROOT / "CLAUDE.md").read_text()
    skill = (ROOT / "skills/fpa-learn-business/SKILL.md").read_text()

    assert claude.splitlines()[0] == "@AGENTS.md"
    agents_normalised = " ".join(agents.lower().split())
    skill_normalised = " ".join(skill.lower().split())
    assert "inspect supplied local files before asking questions" in agents_normalised
    assert "`pyfpa.next_intake_questions`, in rounds of at most 3 related questions" in agents_normalised
    assert "inspect local evidence first" in skill_normalised
    assert "files, documentation, and existing model code before asking questions" in skill_normalised
    assert "`openfpa intake-next <company-root>` and ask that related round of at most 3 questions" in skill_normalised
    assert "until the user approves the architecture proposal" in agents_normalised
    assert "stop for approval" in skill_normalised
    assert "narrow" in agents.lower()
    assert "narrow" in skill.lower()
    assert "before broad company work, run `openfpa context-pack" in " ".join(
        agents.lower().split()
    )


def test_research_contract_allows_autonomous_epochs_but_not_promotion():
    agents = (ROOT / "AGENTS.md").read_text().lower()
    skill = (ROOT / "skills/fpa-research-loop/SKILL.md").read_text().lower()

    assert "never replace the champion without explicit approval" in " ".join(agents.split())
    assert "only promotion to the active champion requires human approval" in " ".join(skill.split())
    assert "autonomously discard weak or failed challengers" in " ".join(agents.split())
    assert "ai may generate, test, and discard challengers autonomously" in " ".join(skill.split())
    assert "5 challengers" in skill
    assert "after scoring closed periods, run `openfpa scorecard-render" in " ".join(
        agents.split()
    )


def test_documented_openfpa_subcommands_in_agents_exist_in_cli() -> None:
    agents = (ROOT / "AGENTS.md").read_text(encoding="utf-8")
    documented = _extract_documented_openfpa_subcommands(agents)
    registered = _registered_openfpa_subcommands()

    assert documented, "expected documented openfpa commands in AGENTS.md"
    unknown = sorted(documented - registered)
    assert unknown == [], f"AGENTS.md references unregistered openfpa commands: {unknown}"

    # Negative controls: inline and fenced (LF and CRLF) unknown commands are detected.
    bad_md = (
        "Run `openfpa nonexistent-cmd <root>` or:\n"
        "```bash\nopenfpa ghost-subcmd .\n```\n"
        "```powershell\r\nopenfpa crlf-ghost-cmd .\r\n```\r\n"
    )
    assert sorted(_extract_documented_openfpa_subcommands(bad_md) - registered) == [
        "crlf-ghost-cmd",
        "ghost-subcmd",
        "nonexistent-cmd",
    ]
    # Positive control: registered inline and fenced commands pass.
    good_md = "Use `openfpa status <root>` or:\n```bash\nopenfpa doctor .\n```\n"
    assert _extract_documented_openfpa_subcommands(good_md) - registered == set()
