"""Pull Fox Factory (FOXF, CIK 1424929) financials from SEC EDGAR.

Re-runnable and source-auditable: every figure is fetched from EDGAR's XBRL APIs
or the rendered 10-K financial-report files, and `data/SOURCES.md` records the
accession numbers and URLs. SEC requires a descriptive User-Agent with contact
info - see https://www.sec.gov/os/accessing-edgar-data.

Usage:  python3 examples/foxfactory/pull_edgar.py
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
from io import StringIO
from pathlib import Path

import pandas as pd

CIK = "0001424929"
UA_ENV = "SEC_USER_AGENT"
DATA = Path(__file__).parent / "data"


def user_agent() -> str:
    """The SEC contact string, from the environment.

    SEC requires a descriptive User-Agent carrying a real contact address, and
    the address identifies whoever runs the pull. Hard-coding one address makes
    every other runner's requests claim to be that person, so the value comes
    from the environment and there is no default.
    """
    value = os.environ.get(UA_ENV, "").strip()
    if not value:
        raise RuntimeError(
            f"Set {UA_ENV} to a descriptive SEC User-Agent that includes your own "
            f'contact address, for example: {UA_ENV}="au-fpa-pack research '
            'you@example.com". See https://www.sec.gov/os/accessing-edgar-data.'
        )
    return value


# Fox's fiscal year ends on the Friday closest to Dec 31 (52/53-week year).
FY_END = {2022: "2022-12-30", 2023: "2023-12-29", 2024: "2025-01-03", 2025: "2026-01-02"}
FYS = (2023, 2024, 2025)

# 10-K accessions used (for the audit trail in SOURCES.md).
TENK = {
    2023: "000142492924000006",  # FY2023 (period end 2023-12-29)
    2024: "000142492925000007",  # FY2024 (period end 2025-01-03)
    2025: "000142492926000012",  # FY2025 (period end 2026-01-02)
}
SEG_REPORT = "R106.htm"  # "Segment Information - Summary of Segment Information (Details)" in FY2025 10-K


def _curl(url: str) -> bytes:
    # --fail turns an HTTP 4xx/5xx (SEC throttling returns 403) into a non-zero
    # exit instead of an error body that would parse as missing data. -S keeps
    # the reason on stderr.
    result = subprocess.run(
        [
            "curl", "-sS", "--fail",
            # Bounded so a stalled SEC endpoint cannot hang the pull.
            "--connect-timeout", "10",
            "--max-time", "60",
            "-H", f"User-Agent: {user_agent()}",
            url,
        ],
        capture_output=True,
        check=False,
    )
    if result.returncode != 0:
        raise RuntimeError(f"curl failed for {url}: {result.stderr.decode()[:200]}")
    return result.stdout


def _concept(tag: str) -> list[dict]:
    """USD facts for one us-gaap concept. Raises rather than returning None:
    a fetch or shape failure must abort the pull, never blank a committed CSV."""
    doc = json.loads(
        _curl(f"https://data.sec.gov/api/xbrl/companyconcept/CIK{CIK}/us-gaap/{tag}.json")
    )
    try:
        return doc["units"]["USD"]
    except KeyError as e:
        raise RuntimeError(f"no USD units for concept {tag}: got {list(doc)}") from e


def _accession(fy: int) -> str:
    """The 10-K accession that SOURCES.md records for `fy`, without separators.

    FY2022 is the opening balance-sheet column only. EDGAR carries it as a
    comparative in the FY2023 10-K, which is the accession the audit trail
    already names for that column.
    """
    return TENK.get(fy) or TENK[fy + 1]


def _from_accession(rows: list[dict], accession: str) -> list[dict]:
    """Keep only the facts filed under `accession`.

    Without this, a later filing that repeats the period as a comparative, or
    an amendment, can silently replace the value while SOURCES.md still records
    the original accession.
    """
    return [r for r in rows if str(r.get("accn", "")).replace("-", "") == accession]


def _one_value(rows: list[dict], what: str) -> float | None:
    """The single distinct value in `rows`, or None when there are none.

    Several facts can legitimately repeat one value. Two different values for
    the same period in the same filing mean the selection is wrong, so raise
    rather than let array order decide.
    """
    values = {float(r["val"]) for r in rows}
    if len(values) > 1:
        raise RuntimeError(f"{what}: expected one value, got {sorted(values)}")
    return next(iter(values), None)


def annual(tag: str, fy: int) -> float:
    """Full-year (10-K, ~365-day) value for a duration concept in fiscal year `fy`."""
    rows = [
        r
        for r in _from_accession(_concept(tag), _accession(fy))
        if r.get("form") == "10-K"
        and r.get("start")
        and 350 <= (pd.Timestamp(r["end"]) - pd.Timestamp(r["start"])).days <= 380
    ]
    value = _one_value(rows, f"FY{fy} 10-K annual value for concept {tag}")
    if value is None:
        raise RuntimeError(f"no FY{fy} 10-K annual value for concept {tag}")
    return value


def instant(tag: str, fy: int, *, required: bool = True) -> float | None:
    """Balance-sheet (point-in-time) value at the fiscal year-end of `fy`.

    `required=False` only for the FY2022 opening column, where EDGAR
    genuinely carries no instant fact for some tags. Every reported year
    is required so a fetch failure can never pass as an empty cell.
    """
    rows = [
        r
        for r in _from_accession(_concept(tag), _accession(fy))
        if r.get("end") == FY_END[fy] and not r.get("start")
    ]
    value = _one_value(rows, f"value at {FY_END[fy]} for concept {tag}")
    if value is None and required:
        raise RuntimeError(f"no value at {FY_END[fy]} for concept {tag}")
    return value


def latest_quarter(tag: str, fy: int = 2026) -> tuple[str, str, float]:
    """Select the requested fiscal Q1, independent of later quarterly filings."""
    rows = _concept(tag)
    start = (pd.Timestamp(FY_END[fy - 1]) + pd.Timedelta(days=1)).date().isoformat()
    quarters = [
        r for r in rows
        if r.get("form") == "10-Q" and r.get("fy") == fy and r.get("fp") == "Q1"
        and r.get("start") == start
        and 80 <= (pd.Timestamp(r["end"]) - pd.Timestamp(r["start"])).days <= 100
    ]
    values = {(r["start"], r["end"], float(r["val"])) for r in quarters}
    if len(values) != 1:
        raise RuntimeError(f"expected one Q1 FY{fy} value for concept {tag}, got {len(values)}")
    return next(iter(values))


def _row(line: str, tag: str, q1: float | None = None) -> dict:
    cells = {"line": line}
    for fy in FYS:
        cells[f"FY{fy}"] = annual(tag, fy)
    if q1 is not None:
        cells["Q1_FY2026"] = q1
    return cells


def pull_income_statement() -> pd.DataFrame:
    q1_rev = latest_quarter("RevenueFromContractWithCustomerExcludingAssessedTax")
    q1_gp = latest_quarter("GrossProfit")
    q1_ni = latest_quarter("NetIncomeLoss")
    rows = [
        _row("net_sales", "RevenueFromContractWithCustomerExcludingAssessedTax", q1_rev[2]),
        _row("cost_of_sales", "CostOfGoodsAndServicesSold", q1_rev[2] - q1_gp[2]),
        _row("gross_profit", "GrossProfit", q1_gp[2]),
        _row("general_and_admin", "GeneralAndAdministrativeExpense"),
        _row("research_and_development", "ResearchAndDevelopmentExpense"),
        _row("goodwill_impairment", "GoodwillImpairmentLoss", 0.0),
        _row("operating_income", "OperatingIncomeLoss"),
        _row("interest_expense", "InterestExpense"),
        _row("income_tax", "IncomeTaxExpenseBenefit"),
        _row("net_income", "NetIncomeLoss", q1_ni[2]),
    ]
    return pd.DataFrame(rows)


def pull_balance_sheet() -> pd.DataFrame:
    # FY2022 column included as the opening balance for FY2023 reconciliation.
    tags = [
        ("cash", "CashAndCashEquivalentsAtCarryingValue"),
        ("accounts_receivable", "AccountsReceivableNetCurrent"),
        ("inventory", "InventoryNet"),
        ("accounts_payable", "AccountsPayableCurrent"),
        ("long_term_debt_total", "LongTermDebt"),
        ("goodwill", "Goodwill"),
    ]
    rows = []
    for line, tag in tags:
        cells = {"line": line}
        for fy in (2022, *FYS):
            cells[f"FY{fy}"] = instant(tag, fy, required=fy in FYS)
        rows.append(cells)
    # The drawn revolver is not carried in LongTermDebt. These balances are transcribed
    # from the FY2025 10-K debt note (US$150M at FY2025, US$153M at FY2024), not pulled
    # from an XBRL concept, so a refresh keeps them rather than dropping the row.
    rows.append({"line": "revolving_borrowings", "FY2022": None, "FY2023": None,
                 "FY2024": 153_000_000.0, "FY2025": 150_000_000.0})
    return pd.DataFrame(rows)


def pull_cash_flow() -> pd.DataFrame:
    rows = [
        _row("operating_cash_flow", "NetCashProvidedByUsedInOperatingActivities"),
        _row("capex", "PaymentsToAcquirePropertyPlantAndEquipment"),
        _row("depreciation_amortization", "DepreciationAndAmortization"),
    ]
    return pd.DataFrame(rows)


def pull_quarterly() -> pd.DataFrame:
    """The fixed FY2025 and FY2026 Q1 net-sales comparison."""
    out = [{"line": "net_sales", **{
        f"Q1_FY{fy}": latest_quarter("RevenueFromContractWithCustomerExcludingAssessedTax", fy)[2]
        for fy in (2025, 2026)
    }}]
    return pd.DataFrame(out)


def pull_segments() -> pd.DataFrame:
    """Segment net sales + Adjusted EBITDA from the FY2025 10-K segment footnote.

    Fox reports segment Adjusted EBITDA (ASU 2023-07), not segment gross profit or
    operating income. The footnote table carries all 3 fiscal years.
    """
    url = f"https://www.sec.gov/Archives/edgar/data/1424929/{TENK[2025]}/{SEG_REPORT}"
    html = _curl(url).decode()
    table = pd.read_html(StringIO(html))[0]
    table.columns = ["label", "q4", "q1prev", "FY2025", "FY2024", "FY2023"]

    def money(v) -> float:
        return float(str(v).replace("$", "").replace(",", "").replace("(", "-").replace(")", "").strip())

    # Walk the long-form footnote: a segment header row (for example, "PVG | Operating Segments")
    # is followed by its "Net sales" and "Adjusted EBITDA" rows.
    seg_map = {
        "PVG": "PVG",
        "Aftermarket Applications Group": "AAG",
        "SSG": "SSG",
    }
    rows: list[dict] = []
    current: str | None = None
    metrics = {"Net sales": "net_sales", "Adjusted EBITDA": "adjusted_ebitda"}
    for _, r in table.iterrows():
        label = str(r["label"]).strip()
        for needle, code in seg_map.items():
            if label.startswith(needle) and "Operating Segments" in label:
                current = code
        if current and (metric := metrics.get(label)):
            rows.append({"segment": current, "metric": metric,
                         "FY2023": money(r["FY2023"]), "FY2024": money(r["FY2024"]),
                         "FY2025": money(r["FY2025"])})
            if metric == "adjusted_ebitda":
                current = None  # reset after capturing both metrics for a segment
    expected = {(segment, metric) for segment in seg_map.values() for metric in ("net_sales", "adjusted_ebitda")}
    keys = [(row["segment"], row["metric"]) for row in rows]
    if set(keys) != expected or len(keys) != len(expected):
        raise RuntimeError("segment table must contain exactly one sales and EBITDA row per segment")
    frame = pd.DataFrame(rows)
    if frame[["FY2023", "FY2024", "FY2025"]].isna().any().any():
        raise RuntimeError("segment table contains missing amounts")
    return frame


def write_sources() -> None:
    lines = [
        "# Sources",
        "",
        "All figures pulled from SEC EDGAR for **Fox Factory Holding Corp. (CIK 1424929)**.",
        "Regenerate with `python3 examples/foxfactory/pull_edgar.py`.",
        "",
        "## Consolidated income statement, balance sheet, cash flow",
        "",
        "XBRL company-concept API, e.g.:",
        "`https://data.sec.gov/api/xbrl/companyconcept/CIK0001424929/us-gaap/<TAG>.json`",
        "",
        "Filed in these 10-Ks:",
        f"- FY2023 (period end 2023-12-29): accession {TENK[2023]}",
        f"- FY2024 (period end 2025-01-03): accession {TENK[2024]}",
        f"- FY2025 (period end 2026-01-02): accession {TENK[2025]}",
        "- Q1 FY2026 (period end 2026-04-03): fiscal Q1 10-Q facts for FY2026",
        "",
        "`quarterly.csv` holds the fixed FY2025 and FY2026 Q1 net-sales comparison.",
        "Selection requires the fiscal year, Q1 filing period and start after the prior year-end.",
        "",
        "## Revolving borrowings and unallocated corporate expense",
        "",
        "`revolving_borrowings` in `balance_sheet.csv` is transcribed from the FY2025 10-K debt",
        "note, not pulled from an XBRL concept: US$150M drawn at FY2025 and US$153M at FY2024.",
        "`LongTermDebt` carries the term loan only, so total debt is the two rows added",
        "(US$673.5M at FY2025, US$705.1M at FY2024). `pull_edgar.py` re-emits the transcribed row.",
        "",
        "The forecast's `corporate_expense` assumption (US$57.3M a year, held flat) is the FY2025",
        "unallocated corporate expense from the segment reconciliation below, which sits between",
        "segment Adjusted EBITDA (US$225.7M) and consolidated Adjusted EBITDA (US$168.4M). The",
        "Phase B holdout scores consolidated Adjusted EBITDA with the same reconciliation's",
        "FY2023 and FY2024 figures (US$62.661M and US$56.362M): each candidate carries FY2024",
        "corporate expense forward, and the FY2025 actual deducts US$57.338M.",
        "",
        "## Segment net sales + Adjusted EBITDA",
        "",
        (
            f"FY2025 10-K segment footnote: "
            f"https://www.sec.gov/Archives/edgar/data/1424929/{TENK[2025]}/{SEG_REPORT}"
        ),
        "(Fox reports segment **Adjusted EBITDA** under ASU 2023-07 - not segment gross",
        "profit or operating income. The table carries FY2023-FY2025.)",
        "",
        "## Marucci acquisition anchor (Phase D divestiture)",
        "",
        (
            f"FY2023 10-K acquisitions footnote: "
            f"https://www.sec.gov/Archives/edgar/data/1424929/{TENK[2023]}/R97.htm"
        ),
        "- Acquired 2023-11-14; total consideration **$567,194K** (cash $567,092K).",
        "- Goodwill $244,790K; finite-lived intangibles $279,100K; inventory $44,972K.",
        "- Pro-forma (R98): combined FY2023 sales with full-year Marucci ~$1,632,076K.",
        "",
    ]
    (DATA / "SOURCES.md").write_text("\n".join(lines))


def main() -> None:
    try:
        user_agent()
    except RuntimeError as error:
        # Fail before the first request rather than part-way through the pull.
        sys.exit(str(error))
    # Pull everything first: a failed fetch must abort with the committed
    # source-traced CSVs untouched, never half-overwrite them.
    frames = {
        "income_statement.csv": pull_income_statement(),
        "balance_sheet.csv": pull_balance_sheet(),
        "cash_flow.csv": pull_cash_flow(),
        "quarterly.csv": pull_quarterly(),
        "segments.csv": pull_segments(),
    }
    DATA.mkdir(parents=True, exist_ok=True)
    for name, frame in frames.items():
        frame.to_csv(DATA / name, index=False)
    write_sources()
    print("Wrote data/*.csv and data/SOURCES.md")


if __name__ == "__main__":
    main()
