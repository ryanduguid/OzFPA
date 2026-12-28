from pathlib import Path

import pytest

from pyfpa.portfolio.manifest import Portfolio
from pyfpa.portfolio.mine import find_recurring_skills, mine_priors
from tests.conftest import make_client


def _make_client(tmp_path, name, dio, *, gen_skills=()):
    ref = make_client(tmp_path, name, dio)
    for s in gen_skills:
        d = Path(ref.path) / "skills" / "generated" / s
        d.mkdir(parents=True, exist_ok=True)
        (d / "SKILL.md").write_text(f"---\nname: {s}\ndescription: x\n---\n")
    return ref


def _portfolio(clients):
    return Portfolio(library="lib", clients=clients)


def test_mine_priors_tight_cluster(tmp_path):
    clients = [_make_client(tmp_path, n, dio) for n, dio in [("a", 44.0), ("b", 45.0), ("c", 46.0)]]
    cands = mine_priors(_portfolio(clients), "d2c", min_support=3, dispersion_max=0.15)
    dio = [c for c in cands if c.driver == "working_capital.dio_days"]
    assert len(dio) == 1
    assert dio[0].value == 45.0
    assert len(dio[0].support) == 3


def test_mine_priors_scattered_yields_nothing(tmp_path):
    clients = [_make_client(tmp_path, n, dio) for n, dio in [("a", 20.0), ("b", 50.0), ("c", 95.0)]]
    cands = mine_priors(_portfolio(clients), "d2c", min_support=3, dispersion_max=0.15)
    assert [c for c in cands if c.driver == "working_capital.dio_days"] == []


def test_mine_priors_below_min_support(tmp_path):
    clients = [_make_client(tmp_path, n, 45.0) for n in ("a", "b")]
    assert mine_priors(_portfolio(clients), "d2c", min_support=3) == []


def test_mine_priors_unanimous_value_is_strongest_cluster(tmp_path):
    # all 3 clients run da_monthly=0 - a perfectly tight (unanimous) cluster
    # should still become a prior, not be dropped by a divide-by-zero mean.
    clients = [_make_client(tmp_path, n, 45.0) for n in ("a", "b", "c")]
    cands = mine_priors(_portfolio(clients), "d2c", min_support=3)
    da = [c for c in cands if c.driver == "da_monthly"]
    assert len(da) == 1
    assert da[0].value == 0.0
    assert da[0].dispersion == 0.0


def test_find_recurring_skills(tmp_path):
    clients = [_make_client(tmp_path, n, 45.0, gen_skills=["arr-waterfall"]) for n in ("a", "b", "c")]
    clients.append(_make_client(tmp_path, "d", 45.0, gen_skills=["one-off"]))
    skills = find_recurring_skills(_portfolio(clients), "d2c", min_support=3)
    names = [s.name for s in skills]
    assert "arr-waterfall" in names
    assert "one-off" not in names


def test_same_skill_name_with_different_content_is_not_reusable(tmp_path):
    clients = [_make_client(tmp_path, n, 45, gen_skills=["rollup"]) for n in ("a", "b", "c")]
    (Path(clients[0].path) / "skills/generated/rollup/SKILL.md").write_text("Different behaviour", encoding="utf-8")
    with pytest.raises(ValueError, match="different content"):
        find_recurring_skills(_portfolio(clients), "d2c")


def test_unrepresentable_driver_can_still_be_overridden():
    from pyfpa.portfolio.mine import _driver_value

    assumptions = {"capex_monthly": 10**400}
    assert _driver_value(assumptions, {}, "capex_monthly") is None
    assert _driver_value(assumptions, {"capex_monthly": 0.0}, "capex_monthly") == 0.0


def test_mine_priors_loads_each_client_once_and_respects_first_override(tmp_path, monkeypatch):
    from pyfpa.memory.corrections import (
        Correction,
        Override,
        load_corrections,
        save_correction,
    )
    from pyfpa.portfolio import mine
    from pyfpa.portfolio.manifest import ClientRef
    from pyfpa.portfolio.recover import best_snapshot

    clients = [_make_client(tmp_path, n, dio) for n, dio in (("a", 46.0), ("b", 44.0), ("c", 46.0))]
    corr_dir = Path(clients[0].path) / ".fpa" / "corrections"
    save_correction(Correction(
        slug="01-open", type="parametric", target="wc", status="open",
        date="2026-01-01", override=Override(path="working_capital.dio_days", value=999.0),
    ), corr_dir)
    save_correction(Correction(
        slug="02-first", type="parametric", target="wc", status="applied",
        date="2026-01-02", override=Override(path="working_capital.dio_days", value=43.0),
    ), corr_dir)
    save_correction(Correction(
        slug="03-second", type="parametric", target="wc", status="applied",
        date="2026-01-03", override=Override(path="working_capital.dio_days", value=888.0),
    ), corr_dir)
    clients.append(ClientRef(path=str(tmp_path / "no-snapshot"), type="d2c"))

    snap_calls = 0
    corr_calls = 0

    def counted_snap(path):
        nonlocal snap_calls
        snap_calls += 1
        return best_snapshot(path)

    def counted_corr(path):
        nonlocal corr_calls
        corr_calls += 1
        return load_corrections(path)

    monkeypatch.setattr(mine, "best_snapshot", counted_snap)
    monkeypatch.setattr(mine, "load_corrections", counted_corr)

    cands = mine_priors(_portfolio(clients), "d2c", min_support=3)
    dio = [c for c in cands if c.driver == "working_capital.dio_days"]
    assert len(dio) == 1
    assert dio[0].value == 44.0
    assert len(dio[0].support) == 3
    assert snap_calls == 4
    assert corr_calls == 3
