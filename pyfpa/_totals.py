# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Check dollar totals without losing small differences between large balances."""

from __future__ import annotations

import math
from collections.abc import Sequence

FLOW_TOLERANCE = 1e-6


def cash_sum(terms: Sequence[float]) -> float:
    # Scale by a power of two so opposing balances can cancel before overflow.
    return math.fsum(value / 16.0 for value in terms) * 16.0


def check_gap(terms: Sequence[float], label: str) -> float:
    if not all(math.isfinite(value) for value in terms):
        raise ValueError(f"non-finite {label}")
    gap = cash_sum(terms)
    if abs(gap) > FLOW_TOLERANCE:
        raise ValueError(f"{label} does not reconcile (difference {gap})")
    return gap
