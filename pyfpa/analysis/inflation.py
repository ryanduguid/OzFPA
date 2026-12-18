# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""CPI, WPI, AWOTE and real-vs-nominal inflation helpers for Australian FP&A.

Provides exact Fisher-equation conversions, ABS reference-base rebasing
(for example, 2011-12 = 100 to Sep 2025 = 100.0), period and year-on-year
index changes, constant-dollar deflation and exact cent-level inflation vs
real-price variance splits matching `pyfpa.analysis.pvm`.
"""

from __future__ import annotations

import math
import re
from collections.abc import Mapping
from dataclasses import dataclass
from decimal import Decimal
from fractions import Fraction


def _finite(value: float, name: str) -> float:
    if isinstance(value, bool) or not math.isfinite(value):
        raise ValueError(f"{name} must be finite")
    return float(value)


def _positive(value: float, name: str) -> float:
    checked = _finite(value, name)
    if checked <= 0.0:
        raise ValueError(f"{name} must be greater than zero")
    return checked


def _finite_result(value: float, name: str) -> float:
    if not math.isfinite(value):
        raise ValueError(f"{name} overflows finite floating-point range")
    return value


def real_rate(nominal_rate: float, inflation_rate: float) -> float:
    """Exact Fisher equation: ``(1 + nominal_rate) / (1 + inflation_rate) - 1``."""
    nom = _finite(nominal_rate, "nominal_rate")
    inf = _finite(inflation_rate, "inflation_rate")
    if nom <= -1.0 or inf <= -1.0:
        raise ValueError("rates must be greater than -1")
    return _finite_result((1.0 + nom) / (1.0 + inf) - 1.0, "real_rate")


def nominal_rate(real: float, inflation_rate: float) -> float:
    """Exact Fisher equation: ``(1 + real) * (1 + inflation_rate) - 1``."""
    r = _finite(real, "real")
    inf = _finite(inflation_rate, "inflation_rate")
    if r <= -1.0 or inf <= -1.0:
        raise ValueError("rates must be greater than -1")
    return _finite_result((1.0 + r) * (1.0 + inf) - 1.0, "nominal_rate")


def rebase_index(
    values: Mapping[str, float],
    base_period: str,
    target_base: float = 100.0,
) -> dict[str, float]:
    """Rebase an index series so ``base_period`` equals ``target_base``."""
    if base_period not in values:
        raise ValueError(f"base_period {base_period!r} is not in the index series")
    target = _positive(target_base, "target_base")
    base_value = _positive(values[base_period], f"index value for {base_period!r}")
    return {
        period: _finite_result(
            _positive(val, f"index value for {period!r}") / base_value * target,
            f"rebased value for {period!r}",
        )
        for period, val in values.items()
    }


def index_change(values: Mapping[str, float], lag: int = 1) -> dict[str, float]:
    """Percentage change ``(v[t] / v[t - lag]) - 1`` in insertion order."""
    if isinstance(lag, bool) or not isinstance(lag, int) or lag < 1:
        raise ValueError("lag must be an integer of at least 1")
    items = [(period, _positive(val, f"index value for {period!r}")) for period, val in values.items()]
    if len(items) <= lag:
        return {}
    return {
        items[i][0]: _finite_result(
            items[i][1] / items[i - lag][1] - 1.0,
            f"index change for {items[i][0]!r}",
        )
        for i in range(lag, len(items))
    }


def deflate_series(
    nominal_values: Mapping[str, float],
    index_values: Mapping[str, float],
    base_period: str,
) -> dict[str, float]:
    """Convert nominal amounts to constant-dollar real amounts at ``base_period``."""
    if base_period not in index_values:
        raise ValueError(f"base_period {base_period!r} is not in the index series")
    base_index = _positive(index_values[base_period], f"index value for {base_period!r}")
    out: dict[str, float] = {}
    for period, nominal in nominal_values.items():
        amount = _finite(nominal, f"nominal value for {period!r}")
        if period not in index_values:
            raise ValueError(f"missing index value for period {period!r}")
        period_index = _positive(index_values[period], f"index value for {period!r}")
        out[period] = _finite_result(
            amount * (base_index / period_index),
            f"deflated value for {period!r}",
        )
    return out


_SIGNED_DECIMAL_RE = re.compile(r"^-?\d+(?:\.\d+)?$")


def _exact_signed(value: object, name: str) -> Fraction:
    if isinstance(value, bool) or not isinstance(value, (str, int, Decimal)):
        raise ValueError(f"{name} must be a decimal string, integer or Decimal")
    if isinstance(value, str) and not _SIGNED_DECIMAL_RE.fullmatch(value):
        raise ValueError(f"{name} must be written as a plain decimal: {value!r}")
    number = Decimal(value)
    if not number.is_finite():
        raise ValueError(f"{name} must be finite: {value!r}")
    return Fraction(number)


def _round_cents_half_up(value: Fraction) -> int:
    """Round signed dollars to integer cents, ties half away from zero."""
    scaled = value * 100
    if scaled >= 0:
        return math.floor(scaled + Fraction(1, 2))
    return -math.floor(-scaled + Fraction(1, 2))


def _money(cents: int) -> Decimal:
    return Decimal(f"{cents}E-2")


@dataclass(frozen=True)
class InflationPriceSplit:
    """Exact cent split of a nominal price variance into CPI/inflation and real price."""

    total_price: Decimal
    inflation: Decimal
    real_price: Decimal


def decompose_price_inflation(
    prior_at_current_units: Decimal | str | int,
    price_variance: Decimal | str | int,
    inflation_rate: Decimal | str | int,
) -> InflationPriceSplit:
    """Split a nominal PVM price variance into inflation and real-price components.

    ``inflation`` is ``prior_at_current_units * inflation_rate`` rounded half
    away from zero to cents; ``real_price`` is the exact residual so
    ``inflation + real_price == total_price``.
    """
    base = _exact_signed(prior_at_current_units, "prior_at_current_units")
    if base < 0:
        raise ValueError("prior_at_current_units must be non-negative")
    price = _exact_signed(price_variance, "price_variance")
    rate = _exact_signed(inflation_rate, "inflation_rate")
    if rate <= -1:
        raise ValueError("inflation_rate must be greater than -1")
    price_cents = _round_cents_half_up(price)
    if price * 100 != price_cents:
        raise ValueError("price_variance must be in whole cents")
    inflation_cents = _round_cents_half_up(base * rate)
    real_cents = price_cents - inflation_cents
    return InflationPriceSplit(
        total_price=_money(price_cents),
        inflation=_money(inflation_cents),
        real_price=_money(real_cents),
    )
