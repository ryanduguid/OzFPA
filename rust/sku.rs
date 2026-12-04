//! Per-product economics and revenue concentration.

use serde::{Deserialize, Serialize};

use crate::{
    entity::finite,
    inputs::{magnitude, non_null, parse},
    score::forecast_sum,
};

#[derive(Debug, Deserialize)]
pub struct Sku {
    pub name: String,
    pub units: f64,
    pub price: f64,
    pub unit_cost: f64,
}

#[derive(Debug, Serialize)]
pub struct SkuLine {
    pub sku: String,
    pub units: f64,
    pub revenue: f64,
    pub cogs: f64,
    pub gross_profit: f64,
    pub gross_margin: f64,
    pub revenue_share: f64,
    pub cumulative_revenue_pct: f64,
}

/// Rank by descending revenue, preserving input order within each tie.
pub fn sku_profitability(skus: &[Sku]) -> Result<Vec<SkuLine>, String> {
    let mut rows = Vec::with_capacity(skus.len());
    for sku in skus {
        magnitude(sku.units, "units")?;
        magnitude(sku.price, "price")?;
        magnitude(sku.unit_cost, "unit_cost")?;
        let revenue = sku.units * sku.price;
        let cogs = sku.units * sku.unit_cost;
        let gross_profit = revenue - cogs;
        rows.push(SkuLine {
            sku: sku.name.clone(),
            units: sku.units,
            revenue,
            cogs,
            gross_profit,
            gross_margin: if revenue == 0.0 {
                0.0
            } else {
                gross_profit / revenue
            },
            revenue_share: 0.0,
            cumulative_revenue_pct: 0.0,
        });
    }
    if rows.iter().any(|row| !row.revenue.is_finite()) {
        return Err("revenue must be finite".into());
    }
    if rows.iter().any(|row| !row.cogs.is_finite()) {
        return Err("cogs must be finite".into());
    }
    if rows.iter().any(|row| !row.gross_margin.is_finite()) {
        return Err("gross_margin must be finite".into());
    }
    rows.sort_by(|a, b| b.revenue.partial_cmp(&a.revenue).expect("finite revenue"));
    let revenues: Vec<_> = rows.iter().map(|row| row.revenue).collect();
    let total = forecast_sum(&revenues);
    finite(total, "total revenue")?;
    // Preserve the sign of the first share, including a negative zero.
    let mut cumulative = -0.0;
    for row in &mut rows {
        row.revenue_share = if total == 0.0 {
            row.revenue * 0.0
        } else {
            row.revenue / total
        };
        cumulative += row.revenue_share;
        row.cumulative_revenue_pct = cumulative;
    }
    Ok(rows)
}

/// Count the first rows reaching the given share, or all rows if it is unreachable.
pub fn pareto_breakpoint(rows: &[SkuLine], threshold: f64) -> usize {
    rows.iter()
        .position(|row| row.cumulative_revenue_pct >= threshold)
        .map_or(rows.len(), |i| i + 1)
}

#[derive(Debug, Serialize)]
pub struct SkuProfitability {
    pub rows: Vec<SkuLine>,
    pub pareto_breakpoint: usize,
}

fn pareto_threshold() -> f64 {
    0.8
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkuInput {
    #[serde(deserialize_with = "non_null")]
    skus: Vec<Sku>,
    #[serde(default = "pareto_threshold")]
    threshold: f64,
}

/// Read products from YAML or JSON and calculate their revenue concentration.
pub fn sku_profitability_from_config(config: &str) -> Result<SkuProfitability, String> {
    let input: SkuInput = parse(config)?;
    let rows = sku_profitability(&input.skus)?;
    let pareto_breakpoint = pareto_breakpoint(&rows, input.threshold);
    Ok(SkuProfitability {
        rows,
        pareto_breakpoint,
    })
}
