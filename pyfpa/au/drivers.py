# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Australian economic driver adapters.

Official-source series for revenue, wage, financing and sensitivity
models. Two mechanisms:

- **RBA statistical tables** (no key): cash rate target (F1) and
  exchange rates (F11.1) as CSV downloads. Snapshot to disk with
  provenance metadata so a forecast stays reproducible after the RBA
  revises or republishes a series.
- **ABS Indicator API** (key required): CPI, WPI, retail trade, labour
  force and other headline releases. Key comes from the host
  environment variable ``ABS_API_KEY`` (request one from
  api.data@abs.gov.au); never committed.

Both parse into a common ``DriverSeries``: a monthly or quarterly
pandas Series carrying provenance (source_url, retrieved date, series
id). Snapshots are the auditable record; re-fetching replaces nothing
without an explicit new snapshot file.
"""

from __future__ import annotations

import io
import json
import math
import os
import re
import urllib.parse
import urllib.request
from datetime import UTC, date, datetime
from http.client import HTTPMessage
from pathlib import Path
from typing import IO, Literal

import pandas as pd
from pydantic import BaseModel, Field, FiniteFloat

RBA_BASE = "https://www.rba.gov.au/statistics/tables/csv"
ABS_BASE = "https://indicator.api.abs.gov.au/v1"

# RBA table F1 (interest rates) / F11.1 (exchange rates) series ids,
# read from the tables' own "Series ID" metadata rows.
RBA_SERIES = {
    "cash_rate_target": ("f1-data.csv", "FIRMMCRTD"),
    "aud_usd": ("f11.1-data.csv", "FXRUSD"),
    "twi": ("f11.1-data.csv", "FXRTWI"),
}

# ABS Indicator API dataflow identifiers for the headline series useful in FP&A
# driver models, with the frequency each key promises. Indicator API ids carry
# the _H suffix; the unsuffixed forms (CPI, WPI, RT, LF) belong to the separate
# Data API. Checked against the dataflowId enum in the ABS Indicator API
# description and the ABS Data API user guide updates on 13 September 2026:
# https://raw.githubusercontent.com/apigovau/api-descriptions/master/abs/indicator.openapi.yaml
# https://www.abs.gov.au/statistics/application-programming-interfaces-apis/data-api-user-guide/updates
#
# CPI_H became monthly in November 2025, when CPI_M and CPI_M_H ceased;
# quarterly CPI returned as CPI_Q_H in April 2026. Retail Trade ceased with the
# June 2025 period: RT_H is history, not a live driver. The Monthly Household
# Spending Indicator (HSI_M_H) is the ABS replacement publication, but it
# measures household spending rather than retail turnover, so it is not mapped
# here as a substitute.
ABS_DATAFLOWS = {
    "cpi_monthly": "CPI_H",
    "cpi_quarterly": "CPI_Q_H",
    "wpi": "WPI_H",
    "awote": "AWE_H",
    "ppi_final_demand": "PPI_FD_H",
    "retail_trade": "RT_H",
    "labour_force": "LF_H",
}

# Expected observation frequency per key, so a monthly dataflow cannot be
# returned under a quarterly name (or the reverse).
ABS_FREQUENCIES = {
    "cpi_monthly": "M",
    "cpi_quarterly": "Q",
    "wpi": "Q",
    "awote": "S",
    "ppi_final_demand": "Q",
    "retail_trade": "M",
    "labour_force": "M",
}

_MONTH_RE = re.compile(r"^(?!0000)[0-9]{4}-(0[1-9]|1[0-2])\Z")
_SEMESTER_RE = re.compile(r"^(\d{4})-?S([12])$")

_UA = "au-fpa-pack (github.com/ryanduguid/OzFPA)"


class SkippedObservation(BaseModel):
    """Source period and reason for omitting an observation."""

    period: str
    reason: Literal["missing value", "invalid period", "invalid value"]


class DriverSeries(BaseModel):
    """One fetched series with provenance."""

    name: str
    source: str  # 'rba' | 'abs'
    source_url: str
    series_id: str
    retrieved: date  # UTC fetch date, so provenance does not vary by machine
    units: str = ""
    base_period: str = ""
    frequency: str = ""
    dimensions: dict[str, str] = Field(default_factory=dict)
    data: dict[str, FiniteFloat] = Field(default_factory=dict)  # {period: value}
    skipped_observations: list[SkippedObservation] = Field(default_factory=list)

    def to_series(self) -> pd.Series:
        """Series indexed by PeriodIndex (M or Q) or semester labels (S)."""
        if self.frequency.startswith("S"):
            return pd.Series(list(self.data.values()), index=pd.Index(list(self.data)), name=self.name)
        freq = "Q" if self.frequency.startswith("Q") else "M"
        idx = pd.PeriodIndex(list(self.data), freq=freq)
        return pd.Series(list(self.data.values()), index=idx, name=self.name)


class _NoRedirectHandler(urllib.request.HTTPRedirectHandler):
    def redirect_request(
        self,
        req: urllib.request.Request,
        fp: IO[bytes],
        code: int,
        msg: str,
        headers: HTTPMessage,
        newurl: str,
    ) -> None:
        return None


def _validate_https_url(url: str) -> None:
    if any(ord(ch) <= 0x20 or ord(ch) == 0x7F for ch in url):
        raise ValueError(f"refusing invalid HTTPS URL {url!r}")
    parsed = urllib.parse.urlsplit(url)
    try:
        _ = parsed.port
    except ValueError as exc:
        raise ValueError(f"refusing invalid HTTPS URL {url!r}") from exc
    if (
        parsed.scheme != "https"
        or not parsed.hostname
        or parsed.username is not None
        or parsed.password is not None
        or "\\" in parsed.netloc
    ):
        raise ValueError(f"refusing non-HTTPS or unsafe URL {url!r}")


def _fetch(url: str, headers: dict[str, str] | None = None, timeout: int = 60) -> bytes:
    _validate_https_url(url)
    req = urllib.request.Request(url, headers={"User-Agent": _UA, **(headers or {})})
    opener = urllib.request.build_opener(_NoRedirectHandler())
    with opener.open(req, timeout=timeout) as resp:
        body: bytes = resp.read()
    return body


def _observation_value(raw_value: str, series_id: str, period: str) -> float | None:
    """Refuse non-finite numbers; defer unreadable-value skips to period validation."""
    try:
        value = float(raw_value)
    except ValueError:
        return None
    if not math.isfinite(value):
        raise ValueError(f"non-finite observation for {series_id} on {period}")
    return value


def fetch_rba_series(name: str) -> DriverSeries:
    """Fetch one RBA driver series by its key in ``RBA_SERIES``."""
    if name not in RBA_SERIES:
        raise ValueError(f"unknown RBA series {name!r}; expected one of {sorted(RBA_SERIES)}")
    table_csv, series_id = RBA_SERIES[name]
    url = f"{RBA_BASE}/{table_csv}"
    raw = _fetch(url).decode("utf-8-sig")
    lines = raw.splitlines()
    # First line is a ragged table title; the machine-readable block
    # starts at the 'Title' metadata row and includes the metadata rows
    # (Description, Frequency, Units, Source, Publication date,
    # 'Series ID') followed by dd-Mon-yyyy data rows.
    start = next((i for i, line in enumerate(lines) if line.startswith("Title,")), None)
    if start is None:
        raise ValueError(f"no 'Title,' metadata row in {table_csv}")
    frame = pd.read_csv(
        io.StringIO("\n".join(lines[start:])), header=None, dtype=str, keep_default_na=False,
    )

    header_row = frame.index[frame[0] == "Series ID"]
    if header_row.empty:
        raise ValueError(f"no 'Series ID' metadata row in {table_csv}")
    ids = frame.loc[header_row[0]]
    try:
        col = ids[ids == series_id].index[0]
    except IndexError as e:
        raise ValueError(f"series id {series_id} not present in {table_csv}") from e

    units = ""
    units_row = frame.index[frame[0] == "Units"]
    if not units_row.empty:
        units = str(frame.loc[units_row[0], col])

    observations: dict[date, float] = {}
    skipped: list[SkippedObservation] = []
    for i in range(header_row[0] + 1, len(frame)):
        raw_date = str(frame.iloc[i, 0]).strip()
        raw_val = str(frame.iloc[i, col]).strip()
        if not raw_val:
            skipped.append(SkippedObservation(period=raw_date, reason="missing value"))
            continue
        value = _observation_value(raw_val, series_id, raw_date)
        try:
            source_date = pd.Timestamp(raw_date).date()
            if pd.isna(source_date):
                raise ValueError("missing date")
        except (ValueError, TypeError):
            skipped.append(SkippedObservation(period=raw_date, reason="invalid period"))
            continue

        if value is None:
            skipped.append(SkippedObservation(period=raw_date, reason="invalid value"))
            continue

        if source_date in observations and observations[source_date] != value:
            raise ValueError(
                f"conflicting observations for {series_id} on {source_date.isoformat()}"
            )
        observations[source_date] = value

    data = {
        str(pd.Period(source_date, freq="M")): observations[source_date]
        for source_date in sorted(observations)
    }

    return DriverSeries(
        name=name,
        source="rba",
        source_url=url,
        series_id=series_id,
        retrieved=datetime.now(tz=UTC).date(),
        units=units,
        frequency="M",
        data=data,
        skipped_observations=skipped,
    )


def fetch_abs_series(
    name: str, *, dimensions: dict[str, str] | None = None,
) -> DriverSeries:
    """Fetch one ABS Indicator API dataflow as a DriverSeries.

    The key comes from ``ABS_API_KEY`` in the host environment and nowhere else,
    as skills/fpa-au-drivers/SKILL.md requires: no key handling in code, full
    stop. There is deliberately no argument for it, so no caller can route a
    credential through source or configuration. Raises RuntimeError when it is
    unset. Filter dimension columns explicitly when a dataflow contains multiple
    series. Duplicate periods are rejected, never resolved by row order.
    """
    if name not in ABS_DATAFLOWS:
        raise ValueError(f"unknown ABS dataflow {name!r}; expected one of {sorted(ABS_DATAFLOWS)}")
    key = os.environ.get("ABS_API_KEY")
    if not key:
        raise RuntimeError(
            "ABS Indicator API requires a key: set ABS_API_KEY in the host "
            "environment (request from api.data@abs.gov.au). Never commit it."
        )
    dataflow = ABS_DATAFLOWS[name]
    url = f"{ABS_BASE}/data/{dataflow}/csv"
    raw = _fetch(url, headers={"x-api-key": key}).decode("utf-8-sig")
    frame = pd.read_csv(io.StringIO(raw), dtype=str, keep_default_na=False)

    # SDMX-CSV shape varies per dataflow; locate the time + observation
    # columns by their standard names.
    time_col = next((c for c in frame.columns if c.upper() in ("TIME_PERIOD", "TIME")), None)
    obs_col = next((c for c in frame.columns if c.upper() == "OBS_VALUE"), None)
    if time_col is None or obs_col is None:
        raise ValueError(
            f"unexpected SDMX-CSV shape for {dataflow}: columns {list(frame.columns)}"
        )
    selection = dict(dimensions or {})
    for column, dimension_value in selection.items():
        if column not in frame.columns or column in (time_col, obs_col):
            raise ValueError(f"unknown ABS dimension {column!r}")
        frame = frame.loc[frame[column] == dimension_value]
    unit_col = next((c for c in frame.columns if c.upper() in ("UNIT_MEASURE", "UNIT")), None)
    units = frame.loc[frame[unit_col] != "", unit_col].unique().tolist() if unit_col else []
    if len(units) > 1:
        raise ValueError("ambiguous ABS units; select a single series with dimensions")
    base_col = next(
        (c for c in frame.columns if c.upper() in ("BASE_PERIOD", "REFERENCE BASE PERIOD")),
        None,
    )
    base_periods = frame.loc[frame[base_col] != "", base_col].unique().tolist() if base_col else []
    if len(base_periods) > 1:
        raise ValueError("ambiguous ABS base period; select a single series with dimensions")
    # Observation attributes may change over time within one series.
    # Units and base_period are already validated above for single non-empty values.
    excluded = {c for c in (time_col, base_col) if c is not None}
    dimension_columns = [
        column for column in frame.columns
        if column not in excluded and not column.upper().startswith("OBS_")
    ]
    if dimension_columns and len(frame[dimension_columns].drop_duplicates()) > 1:
        raise ValueError("ambiguous ABS dimensions; select a single series with dimensions")
    # Every observation must carry the frequency the key promises. Judging the
    # aggregate let a quarterly response smuggle in a monthly period, which
    # to_series() then folded into the same quarter as a duplicate.
    expected_frequency = ABS_FREQUENCIES[name]
    data: dict[str, float] = {}
    skipped: list[SkippedObservation] = []
    for raw_period, raw_value in zip(frame[time_col].tolist(), frame[obs_col].tolist(), strict=True):
        period_raw = str(raw_period).strip()
        value_raw = str(raw_value).strip()
        if not value_raw:
            skipped.append(SkippedObservation(period=period_raw, reason="missing value"))
            continue
        value = _observation_value(value_raw, dataflow, period_raw)
        if _MONTH_RE.match(period_raw):
            freq = "M"
            period = period_raw
        else:
            semester_match = _SEMESTER_RE.match(period_raw)
            if semester_match:
                year = int(semester_match.group(1))
                if not 1 <= year <= 9999:
                    skipped.append(SkippedObservation(period=period_raw, reason="invalid period"))
                    continue
                freq = "S"
                period = f"{year:04d}-S{semester_match.group(2)}"
            else:
                freq = "Q" if "Q" in period_raw else "M"
                try:
                    source_period = pd.Period(period_raw, freq=freq)
                    if pd.isna(source_period):
                        raise ValueError("missing period")
                except (ValueError, TypeError):
                    skipped.append(SkippedObservation(period=period_raw, reason="invalid period"))
                    continue
                period = str(source_period)
        if freq != expected_frequency:
            raise ValueError(
                f"ABS dataflow {dataflow} returned {freq} observations for {name!r}, "
                f"which is {expected_frequency}: the dataflow's frequency has changed"
            )
        if value is None:
            skipped.append(SkippedObservation(period=period_raw, reason="invalid value"))
            continue
        if period in data:
            raise ValueError(f"duplicate ABS period {period}: select a single series with dimensions")
        data[period] = value
    if not data:
        raise ValueError("no ABS observations match the selected dimensions")

    return DriverSeries(
        name=name,
        source="abs",
        source_url=url,
        series_id=dataflow,
        retrieved=datetime.now(tz=UTC).date(),
        units=str(units[0]) if units else "",
        base_period=str(base_periods[0]) if base_periods else "",
        dimensions=selection,
        frequency=expected_frequency,
        data=data,
        skipped_observations=skipped,
    )


def save_snapshot(series: DriverSeries, directory: str | Path) -> Path:
    """Persist a series snapshot with provenance as JSON.

    Filename: ``<source>_<name>_<retrieved>.json``. Never overwrites an
    existing snapshot; the same day re-fetch appends a counter.
    """
    payload = json.dumps(series.model_dump(mode="json"), indent=2, allow_nan=False)
    directory = Path(directory)
    # Library API; the caller chooses its own snapshot directory.
    directory.mkdir(parents=True, exist_ok=True)  # NOSONAR
    base = f"{series.source}_{series.name}_{series.retrieved.isoformat()}"
    path = directory / f"{base}.json"
    counter = 1
    while True:
        try:
            with path.open("x", encoding="utf-8") as output:
                output.write(payload)
            break
        except FileExistsError:
            path = directory / f"{base}_{counter}.json"
            counter += 1
    return path


def load_snapshot(path: str | Path) -> DriverSeries:
    """Reload a snapshot, preserving its recorded retrieved date."""
    return DriverSeries.model_validate(json.loads(Path(path).read_text(encoding="utf-8")))
