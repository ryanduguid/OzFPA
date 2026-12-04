//! Segment profit reporting and revenue channel inputs.

use serde::{Deserialize, Serialize};
use yaml_serde::Value;

use crate::{
    capital::precise_sum,
    entity::{Channel, finite},
    inputs::{magnitude, name, non_null, parse},
};

#[derive(Debug, Deserialize)]
pub struct Segment {
    pub name: String,
    pub net_sales: f64,
    #[serde(default)]
    pub growth_rate: f64,
    pub ebitda_margin: f64,
}

impl Segment {
    fn validate(&self) -> Result<(), String> {
        magnitude(self.net_sales, "net_sales")?;
        finite(self.growth_rate, "growth_rate")?;
        finite(self.ebitda_margin, "ebitda_margin")
    }

    fn adjusted_ebitda(&self) -> Result<f64, String> {
        let amount = self.net_sales * self.ebitda_margin;
        finite(amount, "adjusted_ebitda")?;
        Ok(amount)
    }
}

#[derive(Debug, Serialize)]
pub struct SegmentLine {
    pub name: String,
    #[serde(flatten)]
    pub profit: SegmentProfit,
}

#[derive(Debug, Serialize)]
pub struct SegmentProfit {
    pub net_sales: f64,
    pub adjusted_ebitda: f64,
    pub ebitda_margin: f64,
}

/// Calculate net sales and adjusted EBITDA per segment in input order.
pub fn segment_pnl(segments: &[Segment]) -> Result<Vec<SegmentLine>, String> {
    segments.iter().try_for_each(Segment::validate)?;
    segments
        .iter()
        .map(|segment| {
            Ok(SegmentLine {
                name: segment.name.clone(),
                profit: SegmentProfit {
                    net_sales: segment.net_sales,
                    adjusted_ebitda: segment.adjusted_ebitda()?,
                    ebitda_margin: segment.ebitda_margin,
                },
            })
        })
        .collect()
}

/// Consolidate net sales and adjusted EBITDA and recompute the weighted margin.
pub fn roll_up_segments(segments: &[Segment]) -> Result<SegmentProfit, String> {
    segments.iter().try_for_each(Segment::validate)?;
    let amounts = segments
        .iter()
        .map(Segment::adjusted_ebitda)
        .collect::<Result<Vec<_>, _>>()?;
    let net_sales = precise_sum(
        segments.iter().map(|segment| segment.net_sales),
        "net_sales",
    )?;
    // The final rounded sum can overflow when the individual partials were finite.
    finite(net_sales, "net_sales")?;
    let adjusted_ebitda = precise_sum(amounts, "adjusted_ebitda")?;
    finite(adjusted_ebitda, "adjusted_ebitda")?;
    let ebitda_margin = if net_sales == 0.0 {
        0.0
    } else {
        adjusted_ebitda / net_sales
    };
    finite(ebitda_margin, "ebitda_margin")?;
    Ok(SegmentProfit {
        net_sales,
        adjusted_ebitda,
        ebitda_margin,
    })
}

/// Prepare forecast channels with a common cost of goods sold and uniform seasonality.
pub fn segments_to_channels(segments: &[Segment], cogs_pct: f64) -> Result<Vec<Channel>, String> {
    segments.iter().try_for_each(Segment::validate)?;
    segments
        .iter()
        .map(|segment| {
            let name = name(&segment.name)?;
            if name.eq_ignore_ascii_case("total") {
                return Err("'total' is a reserved column name".into());
            }
            let channel = Channel {
                name: name.to_owned(),
                annual_revenue: segment.net_sales,
                growth_rate: segment.growth_rate,
                seasonality: [1.0; 12],
                cogs_pct,
            };
            channel.validate_rates()?;
            Ok(channel)
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SegmentInput {
    #[serde(deserialize_with = "non_null")]
    segments: Vec<Segment>,
    #[serde(default)]
    cogs_pct: Value,
}

/// Read segments from a YAML or JSON mapping and return their profit lines.
pub fn segment_pnl_from_config(config: &str) -> Result<Vec<SegmentLine>, String> {
    segment_pnl(&parse::<SegmentInput>(config)?.segments)
}

/// Read segments from a YAML or JSON mapping and consolidate them.
pub fn segment_rollup_from_config(config: &str) -> Result<SegmentProfit, String> {
    roll_up_segments(&parse::<SegmentInput>(config)?.segments)
}

/// Read segments and their blended cost percentage from a YAML or JSON mapping.
pub fn segment_channels_from_config(config: &str) -> Result<Vec<Channel>, String> {
    let input: SegmentInput = parse(config)?;
    segments_to_channels(
        &input.segments,
        input
            .cogs_pct
            .as_f64()
            .ok_or("cogs_pct is required and must be a number")?,
    )
}
