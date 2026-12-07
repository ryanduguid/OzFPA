# Archived Lumbridge trial protocol

The external trial route is retired as at 1 October 2026. This archived protocol
preserves the proposed usability and accounting review method for a synthetic
case. No independent accountant trial is recorded and none is being sought.
The instructions below describe the former protocol, not a current invitation.

No OSRS knowledge is needed. Varrock and Falador are the 2 service lines;
the Grand Exchange reference means customer collections.

Use a fresh copy of `lumbridge.xlsx`, its source files and this guide.
Keep the answer key closed until you have recorded your results.
You do not need a Xero login, client data, macros or an AI agent.

## What you are reviewing

| Item | Value |
| --- | --- |
| Artefact | `lumbridge.xlsx`, 23,506 bytes |
| SHA-256 | `b150de6281fccb6dcb1d221c034b047eb610ad4064972c5d9ac9fca8916b8463` |
| Source commit | [`386c7ff31f7989b86445ef37d83a912fcb02bb47`](https://github.com/ryanduguid/OzFPA/tree/386c7ff31f7989b86445ef37d83a912fcb02bb47/examples/lumbridge-services) |
| Distributed at | <https://duguid.com.au/assets/examples/lumbridge/lumbridge-sample-pack.zip> |
| Explained at | <https://duguid.com.au/examples/profit-vs-cash-flow/> |
| Prerequisites | Desktop Excel with automatic calculation. To rebuild instead, Python 3.11 and uv |
| Data | Fabricated throughout. No client, taxpayer or production data is involved |

The SHA-256 is for the `lumbridge.xlsx` member of the published ZIP, not for a
local rebuild. Compare it before you start if you received the file by any route
other than the download above. If you rebuild from source, a fresh export can
differ in package metadata or cache bytes from the distributed file; the figures
should not.

## Which evidence this produces

Keep these three categories apart when reporting or citing a result.

1. **Author-run technical checks.** Formula checks against the Python model, the
   repository suite and a native Excel run by the maintainer. Already complete and
   recorded in the sample record. They establish that the workbook calculates what
   its model says, nothing more.
2. **Maintainer trial.** The author opening the workbook and exercising it. Recorded
   as such, and not independent.
3. **Independent review.** This guide, completed by an accountant with no part in
   building the case. **None is recorded.** The trial route is retired. Author-run
   checks and maintainer observations must not be described as an independent review.

Steps 2 and 4 below also exist as an agent eval case,
[`evals/lumbridge_cash_trough.py`](../../evals/lumbridge_cash_trough.py), graded by
regular expressions with no model or API key. It is an author-built check in category 1,
written against this key, and not an independent evaluation.

## First run

If you received the workbook, open it in desktop Excel and enable automatic
calculation. Do not enable macros or external links. If you are reproducing
from source, follow the 2 commands in the example README first.

Record your Excel version, operating system, start time and whether you
used the supplied workbook or rebuilt it. Record any help you need.

1. Find the October to December revenue, profit before income tax and
   December closing cash. Identify which amounts are forecasts.
2. Find the lowest daily closing cash balance and the date it occurs.
   Explain why looking only at December cash could miss a funding problem.
3. Find invoice OPEN-V in `data/invoices.csv`. Trace its amount and receipt
   date into the workbook.
4. Change the receipt-delay control from 0 to 45 calendar days. Record the
   lowest daily balance, first negative date and October closing cash.
   State whether profit changed and explain the difference.
5. Identify the outstanding December GST, supplier and PAYG withholding
   balances. Explain why gross wages and net employee bank payments differ.
6. Check the profit-to-cash reconciliation for all 3 months. Explain
   how non-cash leave, customer debtors and tax payments enter the bridge.
7. Recommend one action for the owner before approving discretionary
   equipment spending. A dragon pickaxe is the fictional equipment upgrade.
8. Restore the delay to zero, save your trial copy, close and reopen it.
   Confirm the original results return.

The workbook's only supported scenario control is `Assumptions!B2`.
Blank cells in January's closing-cash column are intentional: future
invoice dates support receivables, but January payments are outside the forecast.
The README states the model's limits and source assumptions.
