# Modified to check which dependencies the CLI loads.

import pyfpa


def test_public_api_exports():
    for name in [
        "EntityConfig", "Channel", "OpexLine", "DebtInstrument",
        "WorkingCapitalConfig", "OpeningBalances", "load_config",
        "revenue_from_config", "cogs_from_config", "opex_from_config",
        "working_capital_from_config", "debt_from_config", "cashflow_from_config",
    ]:
        assert hasattr(pyfpa, name), f"missing public export: {name}"


def test_top_level_smoke():
    from pathlib import Path
    repo_root = Path(__file__).resolve().parents[1]
    cfg = pyfpa.load_config(repo_root / "examples/ridgeline/config.yaml")
    df = pyfpa.cashflow_from_config(cfg)
    assert len(df) == 12


def test_lazy_exports_cover_all_and_reject_unknown_attribute():
    import pytest

    exported = set(pyfpa.__all__)
    assert pyfpa.__getattr__("models") is pyfpa.models
    assert exported.issubset(set(dir(pyfpa)))
    for name in pyfpa.__all__:
        assert getattr(pyfpa, name) is not None, name
    with pytest.raises(AttributeError, match="no attribute 'does_not_exist'"):
        getattr(pyfpa, "does_not_exist")


def test_package_and_cli_import_without_heavy_dependencies():
    import subprocess
    import sys

    code = (
        "import sys, pyfpa, pyfpa.cli; "
        "assert 'pyfpa.cli_commands' not in sys.modules; "
        "pyfpa.cli.build_parser().format_help(); "
        "assert 'pyfpa.io.atomic' not in sys.modules; "
        "heavy = sorted(m for m in ('pandas', 'numpy', 'pydantic', 'openpyxl', 'yaml') if m in sys.modules); "
        "assert heavy == [], heavy; "
        "assert pyfpa.models.__name__ == 'pyfpa.models'; "
        "names = 'analysis au backtest cash13 config excel io memory models portfolio research'.split(); "
        "assert set(names) <= set(dir(pyfpa)); "
        "assert all(getattr(pyfpa, n).__name__ == 'pyfpa.' + n for n in names)"
    )
    subprocess.run([sys.executable, "-c", code], check=True)


def test_cli_kind_choices_match_literal_schemas():
    from typing import get_args

    import pyfpa.cli
    from pyfpa.memory.entrypoints import EntrypointKind
    from pyfpa.memory.lineage import SourceKind

    assert pyfpa.cli._ENTRYPOINT_KINDS == get_args(EntrypointKind)
    assert pyfpa.cli._SOURCE_KINDS == get_args(SourceKind)
