# OzFPA weekly cash forecasts

Use `au-fpa-pack` to find the lowest cash balance, the first week below
zero and every week below a facility buffer. Compare up to 3 alternatives
with the base forecast. The Rust library and command run offline without
Python. The wider OzFPA workbench, including Excel output, remains available
through the Python package.

Run `au-fpa-pack cash13 cash13.yaml --scenarios scenarios.yaml`. Omit
`--scenarios` for the base case alone. The command writes JSON to standard
output. The `weekly` rows describe the base forecast. The `scenarios` rows
give the closing balance, trough and breach weeks for each case.

For example, save this as `cash13.yaml`.

```yaml
opening_cash: 800
weeks: 3
facility_limit: 250
headroom_buffer: 100
receipts:
  - {name: Sales, amount: 600, start_week: 2}
disbursements:
  - {name: Rent, amount: 400, start_week: 1, recurrence: weekly}
```

Save the change as `scenarios.yaml`.

```yaml
scenarios:
  - name: Late payment
    receipts:
      - {name: Sales, delay_weeks: 2}
```

The base closes at 200. The delayed receipt falls outside the forecast.
That case closes at −400 and first breaches the buffer in week 3.

Weeks start at 1. The default horizon is 13 weeks and the range is 1 to 52.
Amounts are non-negative magnitudes on the appropriate side. Use `once`
(the default), `weekly`, `biweekly`, `monthly` or `quarterly`. For calendar
flows set `window_start` on the forecast and `anchor_date` on the flow, both
as YYYY-MM-DD. A short month clips the day for that occurrence only.
`end_week` is inclusive.

A scenario may override `opening_cash`, change a named flow by
`amount_factor` or `delay_weeks`, supply new flows in `add_receipts` or
`add_disbursements`, or map week numbers to `extra_receipts` or
`extra_payments`. Changes apply to every matching base flow on that side.
The facility adds capacity without changing cash. Breaches use a strict
less-than comparison. Projections follow the Python model's floating point
arithmetic without rounding each week to cents.

## Simulate late payments

Run `au-fpa-pack cash-floor-bands delays.yaml` with the following example.
The library function `cash_floor_bands` takes the same YAML as a string.

```yaml
opening_cash: 100
window_start: 2026-10-01
window_end: 2026-10-10
seed: 7
runs: 200
events:
  - {id: invoice, date: 2026-10-01, receipts: 100, payments: 0}
  - {id: bill, date: 2026-10-04, receipts: 0, payments: 150}
delays:
  - {ids: [invoice], low_days: 0, high_days: 9, basis: Example payment window}
```

In 107 of these 200 runs the invoice arrives after the bill falls due.
Cash then drops to −50. Each of the P10, P50 and P90 columns follows the
first run that reached that ranked minimum. Each row shows that run’s
lowest closing balance for the week. The final week can be shorter.

Each delayed event draws independently from its inclusive range of 0 to
366 days. Keep event order and the seed fixed to reproduce the draws.
Payments beyond the end date fall outside the calculation. The ranges are
assumptions. The counts describe these runs only.

Use unique text IDs, a seed from 0 to 2^63 − 1 and 1 to 100,000 runs
(default 1,000). Set `buffer` to count runs that drop strictly below a
chosen balance. It defaults to zero. Each amount must be finite and
smaller than 2^53 in magnitude. Only opening cash may be negative.
The simulation rounds each amount separately to cents, with half cents
rounded away from zero.
