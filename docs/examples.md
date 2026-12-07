## Runnable examples

### Lumbridge Services

[`examples/lumbridge-services/`](../examples/lumbridge-services/) is a synthetic
Newcastle NSW maintenance business with OSRS references. It reconciles source
accounts, monthly pre-tax profit and 13 weeks of dated bank cash. A
45-day receipt delay changes cash and receivables without changing profit.

```bash
uv run --locked --extra dev python examples/lumbridge-services/models/generated/lumbridge.py
```

The output includes a verified Excel workbook, management briefing and CSVs.
The [trial guide](../examples/lumbridge-services/TRIAL.md) separates technical
verification from an independent accountant trial, which has not been performed.

### Ridgeline Chair Co.

[`examples/ridgeline/`](../examples/ridgeline/) is a synthetic product-company
example with a monthly forecast, a 13-week cash forecast, and reporting output.

```bash
python3 examples/ridgeline/run_demo.py
```

The example shows an inventory build creating a near-term liquidity gap before
seasonal collections arrive.

The [decision guide](../examples/ridgeline/README.md) compares delayed wholesale
receipts, lower D2C sales and additional staff. Its
[12-cell liquidity grid](../examples/ridgeline/README.md#test-a-weekly-cash-floor)
tests receipt delays with and without hiring against a configurable weekly
ending cash floor. Results use model currency units and ordinal weeks; the
guide explains deferred receipts outside the horizon and the limits of the
counterfactual opening cash buffer.
The [committed zero-floor sample](../examples/ridgeline/output/liquidity.md)
can be inspected without installing the package.

### Fox Factory

[`examples/foxfactory/`](../examples/foxfactory/) applies the workflow to public,
source-traced SEC data for Fox Factory Holding Corp. The full proof runs in CI
across Python 3.14 and 3.15; see
[`examples/foxfactory/README.md`](../examples/foxfactory/README.md) for the
4 phases, replay command, methodology and limitations.
