"""Evaluate the Rust integration test's fabricated cases with the Python models."""

from __future__ import annotations

import json
import sys
from dataclasses import asdict
from datetime import date, timedelta
from decimal import Decimal

import pandas as pd
import yaml

from pyfpa.cash13.forecast import cash13_forecast
from pyfpa.cash13.scenarios import Scenario, compare_scenarios
from pyfpa.cash13.schemas import Cash13Config


def reference(source, alternatives):
    config = Cash13Config.model_validate(yaml.safe_load(source))
    changes = yaml.safe_load(alternatives)["scenarios"] if alternatives else []
    scenarios = [Scenario.model_validate(change) for change in changes]
    weekly = cash13_forecast(config).reset_index()
    table = compare_scenarios(config, scenarios).reset_index()
    return {
        "weekly": weekly.to_dict("records"),
        "scenarios": table.replace({pd.NA: None}).to_dict("records"),
    }


def band_reference(case):
    from pyfpa.cash13.bands import DelayRange, cash_floor_bands

    events = pd.DataFrame(case["events"], columns=["id", "date", "receipts", "payments"])
    rules = [DelayRange.model_validate(rule) for rule in case["delays"]]
    result = cash_floor_bands(**{**case, "events": events, "delays": rules})
    return {"summary": result.summary, "paths": result.paths.reset_index().to_dict("records")}


def collection_reference(case):
    from pyfpa.cash13.levers import debtor_lateness, pull_forward_levers

    events = pd.DataFrame(case["events"])
    events["date"] = pd.to_datetime(events["date"])
    invoices = pd.DataFrame(case["receivables"], columns=["id", "debtor", "due_date"])
    debtors = debtor_lateness(events, invoices)
    levers = pull_forward_levers(**{**case, "events": events, "receivables": invoices})
    return {"debtors": debtors.to_dict("records"), "levers": levers.to_dict("records")}


def action_reference(case):
    from pyfpa.cash13.actions import risk_week_actions

    config = Cash13Config.model_validate(case["forecast"])
    fields = ["amount", "due_on", "week"]
    invoices = pd.DataFrame(case["receivables"], columns=["invoice", "customer", *fields])
    bills = pd.DataFrame(case["payables"], columns=["bill", "payee", *fields])
    return risk_week_actions(config, invoices, bills).to_dict("records")


def records(frame):
    rows = frame.astype(object).where(frame.notna(), None).to_dict("records")
    return [{key: value.isoformat() if isinstance(value, date) else value for key, value in row.items()} for row in rows]


def ledger(case):
    return tuple(pd.DataFrame(case[key]) for key in ("invoices", "receipts", "open_invoices"))


def receipt_reference(case, closed):
    from pyfpa.cash13.receivables import predicted_receipt_flows, predicted_receipts
    from pyfpa.cash13.reforecast import reforecast_from_actuals

    start = date.fromisoformat(case["window_start"])
    prior = predicted_receipts(*ledger(case), start, case["weeks"])
    flows = [flow.model_dump(mode="json") for flow in predicted_receipt_flows(prior)]
    if closed is None:
        return case, {**prior.attrs, "receivables": records(prior), "receipts": flows}

    # Use the Python placements as the starting forecast for both engines.
    config = closed["forecast"]
    config["receipts"].extend(flows)
    result = reforecast_from_actuals(
        Cash13Config.model_validate(config), closed["actuals_by_week"], prior, *ledger(closed)
    )
    closed["predicted"] = records(prior)
    return closed, {
        **result.receivables.attrs,
        "config": result.config.model_dump(mode="json"),
        "receivables": records(result.receivables),
        "changes": records(result.changes),
    }


def as_yaml(value):
    if value is None or isinstance(value, str):
        return value
    return yaml.safe_dump(value)


def month_reference(config):
    from pyfpa.backtest.holdout import scored_lines
    from pyfpa.backtest.score import (
        DEFAULT_SCORE_LINES,
        aggregate_periods,
        extract_lines,
        score_forecast,
    )

    weights, lines = scored_lines(config.get("score_lines", DEFAULT_SCORE_LINES), config.get("weights"))
    months = sorted(config["actuals_by_month"])
    forecast = pd.DataFrame([config["forecast_by_month"][month] for month in months])
    actual = [config["actuals_by_month"][month] for month in months]
    result = score_forecast(extract_lines(forecast, lines), aggregate_periods(actual, lines), weights=weights)
    return result.model_dump(mode="json")


def by_month(table):
    return {str(month): row for month, row in table.to_dict("index").items()}


def monthly_series(values):
    series = pd.Series(values, dtype=float).sort_index()
    series.index = pd.PeriodIndex(series.index, freq="M")
    return series


def payment_frame(rows, label=None):
    columns = ["due_date", "amount"]
    if label is not None:
        columns.append(label)
    if any("nominal_due_date" in row for row in rows):
        columns.append("nominal_due_date")
    items = []
    for row in rows:
        item = dict(row)
        for key in ("due_date", "nominal_due_date"):
            if item.get(key) is not None:
                item[key] = date.fromisoformat(str(item[key]))
        items.append(item)
    return pd.DataFrame(items, columns=columns)


def payroll_events(rows):
    from pyfpa.au.payroll_settlement import SettlementEvent

    events = []
    for row in rows:
        item = dict(row)
        item["source_period"] = pd.Period(item["source_period"], freq="M")
        for key in ("obligation_date", "due_date", "cash_date"):
            item[key] = date.fromisoformat(str(item[key]))
        events.append(SettlementEvent(**item))
    return events


class PayrollReferenceCalendar:
    def __init__(self, reviewed_from, reviewed_until, holidays=()):
        self.reviewed_from = date.fromisoformat(str(reviewed_from))
        self.reviewed_until = date.fromisoformat(str(reviewed_until))
        self.holidays = {date.fromisoformat(str(item)) for item in holidays}

    def add_business_days(self, day, count):
        while count:
            day += timedelta(days=1)
            if problem := self.check_horizon(day):
                raise ValueError(problem)
            if day.weekday() < 5 and day not in self.holidays:
                count -= 1
        return day

    def check_horizon(self, day):
        if not self.reviewed_from <= day <= self.reviewed_until:
            return f"{day} falls outside the reviewed super calendar"
        return None


def payroll_due_rules(config, due_dates):
    from pyfpa.au.paygw import paygw_due_rule
    from pyfpa.au.payroll_tax import payroll_tax_due_rule
    from pyfpa.au.super_guarantee import super_due_rule

    def overlay(explicit, policy):
        return lambda day: explicit[day] if day in explicit else policy(day)

    rules = {}
    if (payg := config.get("payg_withholding")) is not None:
        rules["payg_withholding"] = lambda day: paygw_due_rule(**payg)(day)
    if (calendar := config.get("super_guarantee")) is not None:
        rules["super_guarantee"] = super_due_rule(PayrollReferenceCalendar(**calendar))
    if (jurisdiction := config.get("payroll_tax")) is not None:
        rules["payroll_tax"] = lambda day: payroll_tax_due_rule(jurisdiction)(day)
    for component, dates in due_dates.items():
        rules[component] = overlay(dates, rules[component]) if component in rules else dates.__getitem__
    return rules


def settlement_reference(config):
    from decimal import Decimal

    from pyfpa.au.payg_withholding import RolePay, RoleWithholding
    from pyfpa.au.payroll_settlement import settlement_events

    columns = ["source_period", "gross_wages", "bonuses", "super_guarantee", "payroll_tax", "workers_comp"]
    frame = pd.DataFrame(config["payroll"], columns=columns)
    frame.index = pd.PeriodIndex(frame.pop("source_period"), freq="M")
    due_dates = {}
    for row in config.get("due_dates", []):
        obligation = date.fromisoformat(str(row["obligation_date"]))
        due_dates.setdefault(row["component"], {})[obligation] = date.fromisoformat(str(row["due_date"]))
    roles = config.get("role_withholding")
    results = None if roles is None else [
        RoleWithholding(
            RolePay(role["role_name"], date.fromisoformat(str(role["payday"])),
                    Decimal(role["earnings"]), "weekly", 2, True),
            Decimal(role["withholding"]), "{}",
        )
        for role in roles
    ]
    events = settlement_events(
        frame, [date.fromisoformat(str(day)) for day in config["paydays"]],
        payg_withholding_rate_assumption=config.get("payg_withholding_rate_assumption"),
        due_rules=payroll_due_rules(config.get("due_rules", {}), due_dates),
        pay_days_before_due=config.get("pay_days_before_due"), role_withholding=results,
    )
    return [
        {"component": event.component, "source_period": str(event.source_period), "amount": event.amount,
         "obligation_date": event.obligation_date.isoformat(), "due_date": event.due_date.isoformat(),
         "cash_date": event.cash_date.isoformat()}
        for event in events
    ]


def schedules_reference(config):
    from pyfpa.config.schemas import EntityConfig
    from pyfpa.models.cogs import cogs_from_config
    from pyfpa.models.debt import debt_from_config
    from pyfpa.models.opex import opex_from_config
    from pyfpa.models.revenue import revenue_from_config
    from pyfpa.models.working_capital import working_capital_from_config

    cfg = EntityConfig.model_validate(config)
    sales = revenue_from_config(cfg)
    cost = cogs_from_config(cfg, sales)
    return {
        "revenue": by_month(sales),
        "cogs": by_month(cost),
        "opex": by_month(opex_from_config(cfg, sales)),
        "debt": by_month(debt_from_config(cfg)),
        "working_capital": by_month(working_capital_from_config(cfg, sales, cost)),
    }


def statement_reference(command, config):
    from pyfpa.au.gst import GstAssumptions, bas_schedule, gst_weekly_flows, monthly_gst
    from pyfpa.au.payroll_settlement import monthly_settlement, settlement_weekly_flows
    from pyfpa.config.schemas import EntityConfig
    from pyfpa.models.three_way import three_way_from_config

    gst = GstAssumptions.model_validate(config["gst"]) if "gst" in config else None
    if command == "monthly-gst":
        return by_month(monthly_gst(monthly_series(config["revenue"]), monthly_series(config["purchases"]), gst))
    if command == "bas-schedule":
        return records(bas_schedule(monthly_series(config["net_gst"]), gst))
    if command == "gst-weekly-flows":
        schedule = payment_frame(config["schedule"], "period_label")
        expected = {k: date.fromisoformat(str(v)) for k, v in config.get("expected_receipt_on", {}).items()}
        receipts, disbursements = gst_weekly_flows(schedule, config["window_start"], config.get("weeks", 13),
                                                expected_receipt_on=expected)
        return {"receipts": [flow.model_dump(mode="json") for flow in receipts],
                "disbursements": [flow.model_dump(mode="json") for flow in disbursements]}
    events = payroll_events(config.get("payroll", []))
    if command == "monthly-settlement":
        months = pd.period_range(config["start_month"], periods=config["horizon_months"], freq="M")
        return by_month(monthly_settlement(events, months))
    if command == "weekly-settlement":
        start = date.fromisoformat(str(config["window_start"]))
        return [flow.model_dump(mode="json") for flow in settlement_weekly_flows(events, start, config.get("weeks", 13))]
    result = three_way_from_config(EntityConfig.model_validate(config["entity"]), gst=gst, payroll=events)
    return {key: by_month(getattr(result, key)) for key in ("profit_and_loss", "balance_sheet", "cash_flow")}


def instalment_inputs(config):
    from pyfpa.au.payg_instalments import NotifiedAmount

    config = dict(config, instalment_income=monthly_series(config["instalment_income"]))
    if config.get("notified_amounts") is not None:
        config["notified_amounts"] = {
            month: NotifiedAmount(row["amount"], date.fromisoformat(str(row["notified_on"])))
            for month, row in config["notified_amounts"].items()
        }
    return config


def tax_cashflow_reference(command, config):
    from pyfpa.au import tax_cashflow as tax
    from pyfpa.au.gst import GstAssumptions

    def dates(row):
        return {key: date.fromisoformat(str(value)) if key in ("payday", "returned_on", "resubmitted_on")
                and value is not None else value for key, value in row.items()}

    calendar = PayrollReferenceCalendar(**config.pop("calendar")) if config.get("calendar") else None
    if command == "payday-super-deadline":
        return asdict(tax.payday_super_deadline(**dates(config), calendar=calendar))
    operating = pd.Series({pd.Period(k, freq="M"): Decimal(v) for k, v in config.pop("operating_cashflow").items()},
                          dtype=object)
    opening = Decimal(config.pop("opening_cash", 0))
    if "bas_net_gst" in config:
        config["bas_net_gst"] = monthly_series(config["bas_net_gst"])
    if "gst_assumptions" in config:
        config["gst_assumptions"] = GstAssumptions(**config["gst_assumptions"])
    if "payg_instalments" in config:
        config["payg_instalments"] = tax.PaygInstalmentInput(**instalment_inputs(config["payg_instalments"]))
    for key, entry in (("payg_withholding", tax.PaygWithholdingEntry), ("payday_super", tax.PaydaySuperEntry),
                       ("payroll_tax", tax.PayrollTaxEntry), ("company_tax", tax.CompanyTaxEntry),
                       ("fbt_returns", tax.FbtReturnEntry), ("fbt_instalments", tax.FbtInstalmentEntry)):
        rows = []
        for raw in config.get(key, []):
            row = dates(raw)
            row["amount"] = Decimal(row["amount"])
            for field in ("month", "quarter_end"):
                if field in row:
                    row[field] = pd.Period(row[field], freq="M")
            rows.append(entry(**row))
        config[key] = rows
    result = tax.build_tax_cashflow_overlay(operating, tax.TaxOverlayInputs(**config), opening_cash=opening, calendar=calendar)
    return {"periods": by_month(result.periods), "obligations": [asdict(row) for row in result.obligations],
            "unmapped_obligations": [asdict(row) for row in result.unmapped_obligations]}


TAX_SCHEDULES = ("payg-instalment-schedule", "fbt-schedule", "fbt-weekly-flows",
                 "company-tax-schedule", "individual-trust-tax-schedule", "income-tax-payment",
                 "payments-by-month", "tax-report")


def tax_reference(command, config):
    from pyfpa.au.company_tax import company_tax_schedule, income_tax_payment
    from pyfpa.au.fbt import fbt_schedule, fbt_weekly_flows
    from pyfpa.au.individual_trust_tax import individual_trust_tax_schedule
    from pyfpa.au.payg_instalments import (
        payg_instalment_schedule,
        payments_by_month,
    )
    from pyfpa.au.tax_report import tax_report

    if command == "payg-instalment-schedule":
        return records(payg_instalment_schedule(**instalment_inputs(config)))
    if command == "fbt-weekly-flows":
        expected = config.get("expected_receipt_on")
        receipts, payments = fbt_weekly_flows(
            payment_frame(config["schedule"], "period_label"), config["window_start"], config.get("weeks", 13),
            expected_receipt_on=None if expected is None else date.fromisoformat(str(expected)),
        )
        return {"receipts": [row.model_dump(mode="json") for row in receipts],
                "disbursements": [row.model_dump(mode="json") for row in payments]}
    if command == "payments-by-month":
        return payments_by_month(payment_frame(config["schedule"]))
    if command == "tax-report":
        schedules = {
            key: payment_frame(config[key], "quarter" if key == "payg_instalments" else "period_label")
            for key in ("bas", "payg_instalments", "fbt", "company_tax") if key in config
        }
        return records(tax_report(payroll=payroll_events(config.get("payroll", [])), **schedules))
    config = dict(config)
    for key in ("lodged_on", "notice_given_on", "nominal_due_date"):
        if config.get(key) is not None:
            config[key] = date.fromisoformat(str(config[key]))
    return records({
        "fbt-schedule": fbt_schedule, "company-tax-schedule": company_tax_schedule,
        "individual-trust-tax-schedule": individual_trust_tax_schedule, "income-tax-payment": income_tax_payment,
    }[command](**config))


def payment_plan_reference(command, config):
    from pyfpa.au.payment_plan import (
        PaymentPlanEstimate,
        payment_plan_estimate,
        payment_plan_weekly_flows,
    )

    if command == "payment-plan-weekly-flows":
        plan = PaymentPlanEstimate(payment_frame(config["schedule"], "period_label"), 0.0, 0.0, "")
        flows = payment_plan_weekly_flows(plan, config["window_start"], config.get("weeks", 13))
        return [flow.model_dump(mode="json") for flow in flows]
    terms = dict(config)
    for key in ("due_date", "upfront_on", "first_instalment_on"):
        terms[key] = date.fromisoformat(str(terms[key]))
    plan = payment_plan_estimate(**terms)
    return plan._asdict() | {"schedule": records(plan.schedule)}


def payroll_forecast_reference(config):
    from pyfpa.au.payroll import PayrollAssumptions, Role, payroll_forecast
    from pyfpa.au.rates import PayrollTaxEntry, RateEntry, Schedule

    def table(key, field, model):
        raw = config.get(key)
        if raw is None:
            return None
        until = raw.get("reviewed_until")
        return Schedule(
            (model.model_validate(row) for row in raw.get("entries", raw.get(field, []))),
            date.fromisoformat(str(until)) if until is not None else None,
        )

    months = pd.PeriodIndex(config["months"], freq="M")
    frame = payroll_forecast(
        [Role.model_validate(row) for row in config["roles"]],
        months,
        PayrollAssumptions.model_validate(config.get("assumptions") or {}),
        table("sg_table", "schedule", RateEntry),
        table("payroll_tax_table", "jurisdictions", PayrollTaxEntry),
    )
    return [{"source_period": str(month), **row} for month, row in zip(months, records(frame), strict=True)]


def _compare_fy_summary(command, config, _changes):
    from pyfpa.au import fy_summary

    frame = pd.DataFrame.from_dict(config, orient="index")
    frame.index = pd.PeriodIndex(frame.index, freq="M")
    return {"command": command, "config": json.dumps(config), "expected": fy_summary(frame).to_dict("index")}


def _compare_pl_csv(command, config, _changes):
    from pathlib import Path
    from tempfile import TemporaryDirectory

    from pyfpa.io.pl_csv import read_pl_csv

    with TemporaryDirectory() as folder:
        path = Path(folder) / "amounts.csv"
        path.write_text(config, encoding="utf-8", newline="")
        return {"command": command, "config": config, "expected": read_pl_csv(path)}


def _compare_payroll(command, config, _changes):
    if isinstance(config, str):
        source, settings = config, yaml.safe_load(config)
    else:
        source, settings = json.dumps(config, allow_nan=False), config
    payroll_reference = payroll_forecast_reference if command == "payroll-forecast" else settlement_reference
    return {"command": command, "config": source, "expected": payroll_reference(settings)}


def _compare_collection_profile(command, config, _changes):
    from pyfpa.models.working_capital import collection_profile_from_history

    source = as_yaml(config)
    case = yaml.safe_load(source)
    profile = collection_profile_from_history(pd.DataFrame(case["invoices"]), pd.DataFrame(case["receipts"]))
    return {"command": command, "config": source, "expected": profile}


def _compare_pvm(command, config, _changes):
    from pyfpa.analysis.pvm import price_volume_mix

    source = config if isinstance(config, str) else as_yaml(config)
    bridge = price_volume_mix(yaml.safe_load(source)["lines"])
    expected = json.loads(json.dumps(asdict(bridge), default=str))
    return {"command": command, "config": source, "expected": expected}


def _compare_cashflow(command, config, changes):
    from pyfpa.config.schemas import EntityConfig
    from pyfpa.models.cashflow import apply_receipt_delay, cashflow_from_config

    source = as_yaml(config)
    table = cashflow_from_config(EntityConfig.model_validate(yaml.safe_load(source)))
    if changes is not None:
        table = apply_receipt_delay(table, *changes)
    expected = by_month(table)
    delay = [str(value) for value in changes] if changes is not None else None
    return {"command": command, "config": source, "expected": expected, "delay": delay}


def _compare_score_forecast(command, config, _changes):
    from pyfpa.backtest.score import score_forecast

    source = as_yaml(config)
    result = score_forecast(**yaml.safe_load(source))
    return {"command": command, "config": source, "expected": result.model_dump(mode="json")}


def _compare_weekly_score(command, config, _changes):
    from pyfpa.backtest.weekly import weekly_actuals_score

    forecast = Cash13Config.model_validate(config["forecast"])
    args = {k: v for k, v in config.items() if k != "forecast"}
    expected = weekly_actuals_score(forecast, **args).model_dump(mode="json")
    return {"command": command, "config": as_yaml(config), "expected": expected}


def _compare_cash13(command, config, changes):
    # JSON object keys are strings. Weekly overrides use integer keys in YAML.
    if isinstance(changes, dict):
        for scenario in changes["scenarios"]:
            for key in ("extra_receipts", "extra_payments"):
                if key in scenario:
                    scenario[key] = {int(k): v for k, v in scenario[key].items()}
    config, changes = as_yaml(config), as_yaml(changes)
    expected = reference(config, changes)
    return {"command": command, "config": config, "scenarios": changes, "expected": expected}


def _compare_window_events(command, config, _changes):
    # Omitted fixture dates refer to the same first day. Reuse the object
    # so the YAML writer retains the original aliases.
    start = config["window_start"] = date.fromisoformat(config["window_start"])
    config["window_end"] = date.fromisoformat(config["window_end"]) if "window_end" in config else start
    for event in config["events"]:
        event["date"] = date.fromisoformat(event["date"]) if "date" in event else start
    for invoice in config.get("receivables", []):
        invoice["due_date"] = date.fromisoformat(invoice["due_date"])
    expected = {"cash-floor-bands": band_reference, "collections": collection_reference}[command](config)
    return {"command": command, "config": as_yaml(config), "expected": expected}


def _compare_yaml(fn):
    def _run(command, config, _changes):
        source = as_yaml(config)
        return {"command": command, "config": source, "expected": fn(command, yaml.safe_load(source))}
    return _run


_COMPARE_HANDLERS = {
    "fy-summary": _compare_fy_summary,
    "pl-csv": _compare_pl_csv,
    "payroll-forecast": _compare_payroll,
    "settlement-events": _compare_payroll,
    "collection-profile": _compare_collection_profile,
    "price-volume-mix": _compare_pvm,
    "schedules": _compare_yaml(lambda _c, d: schedules_reference(d)),
    "cashflow": _compare_cashflow,
    "score-forecast": _compare_score_forecast,
    "monthly-actuals-score": _compare_yaml(lambda _c, d: month_reference(d)),
    "weekly-actuals-score": _compare_weekly_score,
    "predicted-receipts": lambda c, cfg, ch: (lambda s, e: {"command": c, "config": as_yaml(s), "expected": e})(*receipt_reference(cfg, ch)),
    "reforecast": lambda c, cfg, ch: (lambda s, e: {"command": c, "config": as_yaml(s), "expected": e})(*receipt_reference(cfg, ch)),
    "risk-week-actions": lambda c, cfg, _ch: {"command": c, "config": as_yaml(cfg), "expected": action_reference(cfg)},
    "cash13": _compare_cash13,
    "payday-super-deadline": _compare_yaml(lambda c, d: json.loads(json.dumps(tax_cashflow_reference(c, d), default=str))),
    "tax-cashflow-overlay": _compare_yaml(lambda c, d: json.loads(json.dumps(tax_cashflow_reference(c, d), default=str))),
    "payment-plan-estimate": _compare_yaml(payment_plan_reference),
    "payment-plan-weekly-flows": _compare_yaml(payment_plan_reference),
}
for _cmd in ("three-way", "bas-schedule", "monthly-settlement", "monthly-gst", "gst-weekly-flows", "weekly-settlement"):
    _COMPARE_HANDLERS[_cmd] = _compare_yaml(statement_reference)
for _cmd in TAX_SCHEDULES:
    _COMPARE_HANDLERS[_cmd] = _compare_yaml(tax_reference)


def compare(command, config, changes):
    handler = _COMPARE_HANDLERS.get(command, _compare_window_events)
    return handler(command, config, changes)


if __name__ == "__main__":
    print(json.dumps([compare(*case) for case in json.load(sys.stdin.buffer)], allow_nan=False))
