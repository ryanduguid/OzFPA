---
name: fpa-backtest-learn
description: Use when you want the model to learn from how its past forecasts actually turned out - scoring forecasts against the company's real actuals, backtesting assumptions on history, and proposing ratified improvements. Runs at/after monthly close.
---

# Backtest and learn (operate)

## Overview

The model should get measurably better at this business over time. This skill
scores past forecasts against the company's actuals, surfaces what keeps missing,
and proposes improvements a human ratifies. The objective metric is reconciliation
error against the user's own books (`pyfpa.score_forecast`) - the FP&A analogue of a
validation loss.

**Core principle:** self-experimenting, but never self-promoting. The AI may run
and discard bounded challengers autonomously; a human approves replacement of
the champion. Everything learned lives as plain files in `.fpa/`.

## Memory (`.fpa/`)

- `forecasts/<period>.snapshot.yaml` - each forecast's assumptions + predictions, and (after close) its score.
- `scorecard.md` - the running track record (rendered, never hand-edited).
- `experiments/<slug>.experiment.yaml` - each tested model change, its evidence,
  changed files, checks, before/after metrics, and decision.
- `learnings.md` - every accepted change: what, the evidence, the backtest delta, the date.

## Workflow

1. **Snapshot every forecast.** With the native CLI, run
   `au-fpa-pack snapshot-capture ROOT PERIOD INPUT.yaml`. Supply the label,
   creation date and entity assumptions. Include `forecast_by_month` to capture
   a previously generated monthly forecast. With the Python API, use
   `snapshot_forecast` and `save_snapshot` to write the same
   `.fpa/forecasts/PERIOD.snapshot.yaml` record.
2. **Score at close.** Get the actuals via **fpa-configure-actuals**. Run
   `au-fpa-pack snapshot-score ROOT PERIOD ACTUALS.yaml` and
   `au-fpa-pack scorecard-render ROOT` with the native CLI. With the Python API,
   score the saved predictions with `score_forecast`, write the score to the
   snapshot and render the scorecard with `render_scorecard`.
   For the 13-week cash forecast, score the weeks that have closed with
   `pyfpa.weekly_actuals_score(cfg, actuals_by_week)`: each week keyed by its first day,
   with its receipts, disbursements and closing bank balance. It scores each week and the
   weeks together with the same measure and weights as `holdout_backtest`, and refuses
   weeks that do not line up, a missing week, and balances the flows do not carry from
   the forecast's opening cash (a different basis). It is a check you run on closed
   weeks; it does not change the forecast. `pyfpa.reforecast_from_actuals` is the
   opt-in step that rolls it past the closed weeks. Both are in `docs/python-kernel.md`.
3. **Attribute** each material per-line miss to a driver (volume / price / cost ratio
   / working-capital timing). **Run the fpa-cfo-judgment one-time-item screen first** -
   never blame the model for a one-off.
   - **Monitor applied corrections:** if a `type: parametric` correction's target line keeps missing, flag it as possibly stale (`applied → superseded`) for the human - never auto-revert.
4. **Create an experiment** before changing the model. State the financial
   hypothesis, CFO question, evidence, fit periods, holdout periods, and files
   expected to change. Save the proposal with
   `au-fpa-pack experiment-record ROOT EXPERIMENT.yaml` or `pyfpa.save_experiment`.
5. **Propose**, tagged by type:
   - **Parametric** (an assumption change): re-score it with `holdout_backtest` on the
     company's history. Surface it **only if it lowers holdout fitness** (not in-sample),
     ranked by the delta. Clamp the proposed move with `magnitude_cap` (±25%/cycle).
   - **Structural** (a methodology/skill change, for example, a revenue-recognition lag): surface
     **only** when `persistent_miss` is true for the line (same-signed across K≥2 closes)
     and it survived the one-time screen. Hand it to **fpa-learn-business** to generate the
     skill *on approval* - propose, don't auto-write.
6. **Evaluate.** Record before/after metrics and explicit checks in the experiment.
   A model change that breaks reconciliation or another accounting invariant is
   failed even if one headline metric improves.
7. **Ratify + log.** Present each proposal for a human decision. On acceptance,
   add an `ExperimentDecision`, set `status: accepted` and save the complete record
   with `--overwrite` or Python's `overwrite=True`. Only then update the company
   model and append to `learnings.md`. Saving the decision does not apply it.
   Rejected and reverted experiments remain in memory.
8. **Run `fpa-research-loop`** when the miss warrants multiple autonomous
   challenger epochs instead of one manually proposed change.

## Bootstrap (day one)

If the company already has ~12+ months of actuals, you don't have to wait: run
`holdout_backtest` immediately (fit on the earlier months, hold out the recent ones)
to report current accuracy and the first round of parametric proposals.

## Guardrails (always)

- Never score on data the model was fit on (`holdout_backtest` enforces this).
- No proposal off a single period - require a persistent, same-signed miss.
- A parametric change must improve **holdout** fitness, not in-sample fit.
- Cap how far any assumption moves per cycle (`magnitude_cap`).
- Human ratifies champion promotion; autonomous failed epochs are logged and reversible.
- Missing or zero actuals are insufficient evidence, not perfect forecast performance.

## Next

Scored + learnt → **fpa-board-briefing** (report the forecast and how it's tracking).
