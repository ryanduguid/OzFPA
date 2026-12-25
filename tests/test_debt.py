from pyfpa.config.schemas import (
    Channel,
    DebtInstrument,
    EntityConfig,
    WorkingCapitalConfig,
)
from pyfpa.models.debt import debt_from_config


def test_term_loan_amortization(sample_config):
    df = debt_from_config(sample_config)
    assert list(df.columns) == ["interest", "principal", "ending_debt"]
    # opening 1200 @ 1%/mo: month1 interest 12, principal 100, ending 1100
    assert round(df["interest"].iloc[0], 6) == 12.0
    assert round(df["principal"].iloc[0], 6) == 100.0
    assert round(df["ending_debt"].iloc[0], 6) == 1100.0
    # month2: interest 1100*1% = 11, ending 1000
    assert round(df["interest"].iloc[1], 6) == 11.0
    assert round(df["ending_debt"].iloc[1], 6) == 1000.0


def test_loc_is_interest_only():
    cfg = EntityConfig(
        name="L", start_month="2026-01", tax_rate=0.30, horizon_months=3,
        channels=[Channel(name="C", annual_revenue=12.0,
                          seasonality=[1.0] * 12, cogs_pct=0.5)],
        debt=[DebtInstrument(name="LOC", kind="loc", opening_balance=1000.0,
                             annual_rate=0.12)],
        working_capital=WorkingCapitalConfig(dso_days=0, dpo_days=0, dio_days=0),
    )
    df = debt_from_config(cfg)
    assert df["principal"].round(6).tolist() == [0.0, 0.0, 0.0]
    assert df["ending_debt"].round(6).tolist() == [1000.0, 1000.0, 1000.0]
    assert round(df["interest"].iloc[0], 6) == 10.0  # 1000 * 1%


def test_debt_sums_across_multiple_instruments():
    cfg = EntityConfig(
        name="Multi", start_month="2026-01", tax_rate=0.30, horizon_months=2,
        channels=[Channel(name="C", annual_revenue=12.0,
                          seasonality=[1.0] * 12, cogs_pct=0.5)],
        debt=[
            DebtInstrument(name="Term", kind="term_loan", opening_balance=1200.0,
                           annual_rate=0.12, monthly_principal=100.0),
            DebtInstrument(name="LOC", kind="loc", opening_balance=1000.0,
                           annual_rate=0.12),
        ],
        working_capital=WorkingCapitalConfig(dso_days=0, dpo_days=0, dio_days=0),
    )
    df = debt_from_config(cfg)
    # Month 1: interest = 1200*1% + 1000*1% = 22; principal = 100 + 0; ending = 1100 + 1000 = 2100
    assert round(df["interest"].iloc[0], 6) == 22.0
    assert round(df["principal"].iloc[0], 6) == 100.0
    assert round(df["ending_debt"].iloc[0], 6) == 2100.0
    # Month 2: interest = 1100*1% + 1000*1% = 21; ending = 1000 + 1000 = 2000
    assert round(df["interest"].iloc[1], 6) == 21.0
    assert round(df["ending_debt"].iloc[1], 6) == 2000.0


def test_debt_many_instruments_amortise_to_zero():
    debt = [
        DebtInstrument(
            name=f"Loan-{i}",
            kind="term_loan" if i % 2 == 0 else "loc",
            opening_balance=1000.0,
            annual_rate=0.12,
            monthly_principal=300.0 if i % 2 == 0 else 0.0,
        )
        for i in range(100)
    ]
    cfg = EntityConfig(
        name="Many", start_month="2026-01", tax_rate=0.30, horizon_months=6,
        channels=[Channel(name="C", annual_revenue=12.0,
                          seasonality=[1.0] * 12, cogs_pct=0.5)],
        debt=debt,
        working_capital=WorkingCapitalConfig(dso_days=0, dpo_days=0, dio_days=0),
    )
    df = debt_from_config(cfg)
    # 50 term loans: principal per loan is [300, 300, 300, 100, 0, 0]
    assert df["principal"].round(6).tolist() == [15000.0, 15000.0, 15000.0, 5000.0, 0.0, 0.0]
    # 50 LOCs stay at 1000 each = 50,000; term loans pay off after month 4.
    assert df["ending_debt"].round(6).tolist() == [85000.0, 70000.0, 55000.0, 50000.0, 50000.0, 50000.0]
    assert round(df["interest"].iloc[0], 6) == 1000.0
    assert round(df["interest"].iloc[4], 6) == 500.0


def test_debt_rollforward_invariant_for_large_balance_and_no_overflow_warning():
    import warnings

    cfg = EntityConfig(
        name="Large", start_month="2026-01", tax_rate=0.30, horizon_months=10,
        channels=[Channel(name="C", annual_revenue=12.0,
                          seasonality=[1.0] * 12, cogs_pct=0.5)],
        debt=[
            DebtInstrument(name="Huge", kind="term_loan", opening_balance=1e16,
                           annual_rate=0.0, monthly_principal=1.0),
        ],
        working_capital=WorkingCapitalConfig(dso_days=0, dpo_days=0, dio_days=0),
    )
    df = debt_from_config(cfg)
    prev = 1e16
    for i in range(len(df)):
        assert df["ending_debt"].iloc[i] == prev - df["principal"].iloc[i]
        prev = df["ending_debt"].iloc[i]

    cfg_ovf = cfg.model_copy(update={
        "debt": [
            DebtInstrument(name="MaxPrincipal", kind="term_loan", opening_balance=1e308,
                           annual_rate=0.0, monthly_principal=1e308),
        ],
    })
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        df_ovf = debt_from_config(cfg_ovf)
    assert not caught
    assert df_ovf["ending_debt"].tolist() == [0.0] * 10
