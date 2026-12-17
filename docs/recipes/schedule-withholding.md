# Schedule withholding for payroll cash forecasts

Use `au-fpa-pack role-withholding` to calculate regular pays for a cash
forecast in Rust. Both the Rust and Python adapters call Australian Tax
Calculators. The calculator supplies the Schedule 1 amounts and evidence.
You can still use an average rate when modelling a separate scenario.

## Install the calculator

Use the [Australian Tax Calculators 2.1.3 release](https://github.com/ryanduguid/australian-accounting/releases/tag/australian-tax-calculators%2Fv2.1.3)
or install its source with [Rust](https://rustup.rs/) 1.99 or later.

```bash
cargo install --locked --git https://github.com/ryanduguid/australian-accounting --rev cff57f2b0649fc5cbc4796c73fe9390fdc88182e australian-tax-calculators
```

Verify the executable's origin before running it. Both adapters require
its absolute path and the version you expect it to report.

## Settle one month in Rust

Save this fictional payment as `pays.json`.

```json
[{"role_name":"Example role","payday":"2026-07-31","earnings":"5000.00",
  "pay_period":"monthly","scale":2,"scope_confirmed":true}]
```

Run the following in PowerShell after checking the calculator on your path.

```powershell
$calculator = (Get-Command australian-tax-calculators -CommandType Application).Source
au-fpa-pack role-withholding pays.json --calculator $calculator --engine-version 2.1.3
```

Keep the full JSON report with the forecast. Each entry in `evidence_json`
holds the calculator's reply for the matching row in `role_withholding`.
Copy only the `role_withholding` array into the payroll configuration.
For the payment above, save the resulting file as `payroll.yaml`.

```yaml
payroll:
  - {source_period: 2026-07, gross_wages: 5000, bonuses: 0, super_guarantee: 0, payroll_tax: 0, workers_comp: 0, leave_provisions: 0}
paydays: [2026-07-31]
role_withholding:
  - {role_name: Example role, payday: 2026-07-31, earnings: "5000.00", withholding: "810.00"}
due_rules:
  payg_withholding: {withholder: medium, deferred_bas_payer: false}
```

Run `au-fpa-pack settlement-events payroll.yaml`. This example covers
wages and withholding only. The forecast shows $4,190 on 31 July and
$810 on 21 August. Use the calculator's actual output for your own inputs.

## Settle the same month in Python

```python
import shutil
from datetime import date
from decimal import Decimal
from pathlib import Path

import pandas as pd

from pyfpa.au.payg_withholding import RolePay
from pyfpa.au.paygw import paygw_due_rule
from pyfpa.au.payroll import PayrollAssumptions, Role, payroll_forecast
from pyfpa.au.payroll_settlement import settlement_events
from pyfpa.io.native_tax import calculate_role_withholding

# A fabricated role on $60,000 a year: the frame holds $5,000.00 for July 2026.
months = pd.period_range("2026-07", periods=1, freq="M")
payroll = payroll_forecast([Role(name="Example role", annual_salary=60000)], months,
                           PayrollAssumptions(workers_comp_rate=0))
# This example settles wages and withholding only; super needs its own due rule.
payroll["super_guarantee"] = 0.0

payday = date(2026, 7, 31)
payments = [RolePay("Example role", payday, Decimal("5000.00"), "monthly", 2,
                    scope_confirmed=True)]
executable = Path(shutil.which("australian-tax-calculators") or "")
withholding = calculate_role_withholding(payments, executable=executable,
                                         engine_version="2.1.3")
events = settlement_events(
    payroll, [payday], role_withholding=withholding,
    due_rules={"payg_withholding": paygw_due_rule("medium", deferred_bas_payer=False)},
)
for event in events:
    print(event.component, event.due_date, event.amount)
```

```text
net_wages 2026-07-31 4190.0
payg_withholding 2026-08-21 810.0
```

$810 is the Schedule 1 amount for payments from 1 July 2026: $5,000 a month
is $1,153.99 a week, scale 2's coefficients for it (a = 0.3227,
b = 185.1935) give $187 a week, and $187 × 13 / 3 rounds to $810.

Each result keeps the calculator's full JSON in `evidence_json`, with its
sources, source date and warnings: keep it with the forecast. A refusal, a
timeout, a missing executable, a different `engine_version`, a result for
another scale or period, withholding that is not whole dollars or a result
without that evidence stops the calculation rather than falling back to an
average rate.

## Scope

Each role payment needs a distinct role and payday, an explicit scale and pay
period, earnings in whole cents and confirmed regular-pay scope. The adapter
sends scales 1, 2, 3, 5 and 6 with weekly, fortnightly or monthly pays. It
refuses scale 4 and quarterly pays, and sends no tax offsets, Medicare levy
adjustment or extra amount for 53 or 27 pays, although the calculator accepts
them. Bonuses, back payments, termination payments and study loans are outside
it too.

Settlement uses each payday's gross and withholding as given, so pays can
differ. A month's role pays must reconcile to the frame's gross wages within
half a cent a payment, and the frame's bonuses must be nil. `payroll_forecast`
holds a twelfth of each annual salary a month, so monthly pays reconcile to it
and weekly or fortnightly pays only to a frame holding the month's actual pays.
Repeated roles, undeclared or missing paydays, both modes at once and
unreconciled gross are refused. Super and the other payroll costs settle as
before.

These are forecast cash events, not a payroll calculation, lodgment or
compliance verdict. Use fabricated inputs for examples and keep private payroll
data local.
