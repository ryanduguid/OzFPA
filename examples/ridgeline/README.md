# Review Ridgeline cash decisions

Compare the baseline with delayed wholesale receipts, lower D2C sales and 2
additional staff using the existing weekly scenario engine. These are fabricated
sensitivities for review, with no approval of funding or management action.

From the repository root, run the Rust example with a new output directory.
The weekly reports use the checked-in YAML and run without Python.

```powershell
cargo run --locked --example ridgeline -- decisions --output ..\ridgeline-decisions
```

`decisions.json` retains the changed assumptions, unrounded metrics and one-off
receipts beyond the horizon. `decisions.md` renders the same result and includes
the metric dictionary. Each weekly frame is calculated once. These outputs use
model currency units and ordinal forecast weeks. `cash13.yaml` supplies neither
a currency nor a calendar start date.

The wholesale scenario delays both flows named `Wholesale AR collection` by
5 weeks. One moves from week 9 to week 14, outside the 13-week horizon.
It remains due. The D2C scenario applies its factor to the named
weekly sales flow. The hiring scenario adds payroll from week 5. Inspect their
cash troughs and first negative weeks before accepting the proposed timing.

The monthly model's December ending cash is a separate metric. The weekly
decision pack does not substitute that value for week-13 cash. `run_demo.py`
continues to demonstrate the monthly model and verified workbook.

## Test a weekly cash floor

Inspect the [committed sample at a zero weekly ending cash floor](output/liquidity.md)
and its [unrounded results and metric dictionary](output/liquidity.json) without
running the model. Both use the fabricated inputs in this directory and the
command below. To refresh them, generate into a new directory, compare the
results and copy these 2 files. The command refuses an existing output directory.

Run the fixed grid of receipt delays from zero to 5 weeks, each with and
without the existing hiring package.

```powershell
cargo run --locked --example ridgeline -- liquidity --floor 0 --output ..\ridgeline-liquidity
```

The 12 cells each rerun the weekly model. They report the additional opening
cash needed to meet the chosen floor at every weekly ending balance, then rerun
with that buffer to check the result. The buffer excludes the opening balance
and intraweek cash troughs. It is a counterfactual amount, with no assumption
that funding is available. The delay to week 14 remains outside the forecast
and is reported separately. Negative floors are permitted. The command refuses
non-finite values. `liquidity.json` retains unrounded values and the metric
dictionary. `liquidity.md` renders the same cells.

## Use your own weekly inputs

The `decisions` and `liquidity` examples replace the source-only Python
modules `examples.ridgeline.decisions` and `examples.ridgeline.liquidity_grid`.
Run `cargo test --locked --example ridgeline` to check both outputs.
For another business, supply its YAML directly to the native commands.

```powershell
au-fpa-pack cash13-decisions .\cash13.yaml --scenarios .\scenarios.yaml
au-fpa-pack opening-buffer .\cash13.yaml --floor 0
```

The first command returns the baseline and up to 8 named alternatives.
The second reruns one configuration with the extra opening cash needed for
the chosen weekly floor. Both print JSON. A receipt beyond the horizon
remains visible in `one_off_receipts_beyond_horizon`.
