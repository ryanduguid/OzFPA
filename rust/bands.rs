//! End-of-day cash under independent, uniformly distributed payment delays.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Days, NaiveDate};
use rand_mt::Mt;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use crate::inputs::{date, magnitude, non_null, parse};

const LABEL: &str = "Scenario range under the stated delay ranges, not a forecast and not a probability that cash will fall this low.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    opening_cash: f64,
    #[serde(deserialize_with = "date")]
    window_start: NaiveDate,
    #[serde(deserialize_with = "date")]
    window_end: NaiveDate,
    #[serde(deserialize_with = "non_null")]
    events: Vec<Event>,
    #[serde(deserialize_with = "non_null")]
    delays: Vec<DelayRange>,
    seed: u64,
    #[serde(default = "default_runs")]
    runs: usize,
    #[serde(default)]
    buffer: f64,
}

fn default_runs() -> usize {
    1000
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    id: String,
    #[serde(deserialize_with = "date")]
    date: NaiveDate,
    receipts: f64,
    payments: f64,
}

/// Each named event gets its own draw, including events in the same range.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DelayRange {
    pub ids: Vec<String>,
    pub low_days: usize,
    pub high_days: usize,
    pub basis: String,
}

/// Nearest ranks across whole runs. Each column follows one representative run.
#[derive(Debug, Serialize)]
pub struct Percentiles<T> {
    pub p10: T,
    pub p50: T,
    pub p90: T,
}

impl<T> From<[T; 3]> for Percentiles<T> {
    fn from([p10, p50, p90]: [T; 3]) -> Self {
        Self { p10, p50, p90 }
    }
}

/// Lowest end-of-day balance within this week of each selected run.
#[derive(Debug, Serialize)]
pub struct WeekLow {
    pub week: usize,
    pub week_start: String,
    pub week_end: String,
    #[serde(flatten)]
    pub lows: Percentiles<f64>,
}

/// Run indices start at zero. A balance equal to the buffer is within it.
#[derive(Debug, Serialize)]
pub struct BandSummary {
    pub label: &'static str,
    pub seed: u64,
    pub runs: usize,
    pub window_start: String,
    pub window_end: String,
    pub delays: Vec<DelayRange>,
    pub floor: Percentiles<f64>,
    pub representative_runs: Percentiles<usize>,
    pub buffer: f64,
    pub runs_below_zero: usize,
    pub runs_below_buffer: usize,
}

#[derive(Debug, Serialize)]
pub struct CashFloorBands {
    pub summary: BandSummary,
    pub paths: Vec<WeekLow>,
}

// Match Decimal(str(amount)) before rounding. Multiplying a binary float
// directly would round 1.005 down. Reject integers beyond exact f64 input.
fn cents(amount: f64) -> Result<i128, String> {
    if !amount.is_finite() || amount.abs() >= (1_u64 << 53) as f64 {
        return Err("expected a finite amount with magnitude below 2^53".into());
    }
    if amount.abs() < 0.005 {
        return Ok(0);
    }
    let text = serde_json::Value::from(amount).to_string();
    let value: Decimal = text
        .parse()
        .ok()
        .ok_or("amount is outside decimal precision")?;
    Ok((value * Decimal::ONE_HUNDRED)
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero)
        .mantissa())
}

fn dollars(cents: i128) -> f64 {
    // A single conversion also rounds large totals the same way as integer / 100.
    format!("{cents}e-2").parse().expect("decimal cents")
}

// CPython seeds MT19937 with little-endian 32-bit words. random() consumes
// 27 high bits from one word and 26 from the next, even for a fixed delay.
fn generator(seed: u64) -> Mt {
    let words = [seed as u32, (seed >> 32) as u32];
    Mt::new_with_key(words.into_iter().take(if words[1] == 0 { 1 } else { 2 }))
}

fn draw(rng: &mut Mt) -> f64 {
    let high = u64::from(rng.next_u32() >> 5);
    let low = u64::from(rng.next_u32() >> 6);
    ((high << 26) | low) as f64 / (1_u64 << 53) as f64
}

struct Moving {
    first: usize,
    width: usize,
    amount: i128,
}

struct Schedule {
    opening: i128,
    days: usize,
    dates: Vec<usize>,
    fixed: Vec<i128>,
    moving: Vec<Moving>,
}

fn rules(delays: &[DelayRange]) -> Result<BTreeMap<&str, &DelayRange>, String> {
    let mut by_id = BTreeMap::new();
    for rule in delays {
        if rule.ids.is_empty()
            || rule.basis.is_empty()
            || rule.low_days > rule.high_days
            || rule.high_days > 366
        {
            return Err("a delay needs ids, a basis and ordered days between 0 and 366".into());
        }
        for id in &rule.ids {
            if by_id.insert(id.as_str(), rule).is_some() {
                return Err(format!("{id} occurs more than once in the delay ranges"));
            }
        }
    }
    Ok(by_id)
}

impl Event {
    fn dated_amount(&self, start: NaiveDate) -> Result<(usize, i128), String> {
        let day = usize::try_from((self.date - start).num_days())
            .map_err(|_| format!("{} precedes window_start", self.id))?;
        magnitude(self.receipts, "receipts")?;
        magnitude(self.payments, "payments")?;
        Ok((day, cents(self.receipts)? - cents(self.payments)?))
    }
}

impl Schedule {
    fn new(input: &Input) -> Result<Self, String> {
        let span = (input.window_end - input.window_start).num_days();
        if span < 0 {
            return Err("window_end precedes window_start".into());
        }
        let days = span as usize + 1;
        // Cash can change only on an event date. Always count the first close.
        let mut net = BTreeMap::from([(0, 0)]);
        let mut moving = Vec::new();
        let mut rules = rules(&input.delays)?;
        let mut seen = BTreeSet::new();
        for event in &input.events {
            if event.id.is_empty() || !seen.insert(&event.id) {
                return Err("event ids must be unique and non-empty".into());
            }
            let (day, amount) = event.dated_amount(input.window_start)?;
            if let Some(rule) = rules.remove(event.id.as_str()) {
                let first = day + rule.low_days;
                let width = rule.high_days - rule.low_days + 1;
                for date in first..days.min(first + width) {
                    net.entry(date).or_default();
                }
                moving.push(Moving {
                    first,
                    width,
                    amount,
                });
            } else if day < days {
                *net.entry(day).or_default() += amount;
            }
        }
        if let Some(id) = rules.keys().next() {
            return Err(format!("unknown delayed event {id}"));
        }
        let (dates, fixed): (Vec<_>, _) = net.into_iter().unzip();
        // Each range occupies consecutive slots. A draw beyond the last slot
        // still consumes a random number, but adds nothing to this window.
        for event in &mut moving {
            event.first = dates.partition_point(|&date| date < event.first);
        }
        Ok(Self {
            opening: cents(input.opening_cash)?,
            days,
            dates,
            fixed,
            moving,
        })
    }

    fn balances(&self, rng: &mut Mt, daily: &mut [i128]) {
        daily.copy_from_slice(&self.fixed);
        for event in &self.moving {
            let day = event.first + (draw(rng) * event.width as f64) as usize;
            if let Some(net) = daily.get_mut(day) {
                *net += event.amount;
            }
        }
        let mut balance = self.opening;
        for net in daily {
            balance += *net;
            *net = balance;
        }
    }

    fn floors(&self, seed: u64, runs: usize) -> Vec<i128> {
        let mut rng = generator(seed);
        let mut daily = vec![0; self.fixed.len()];
        let varies = self
            .moving
            .iter()
            .any(|e| e.width > 1 && e.first < daily.len() && e.amount != 0);
        let count = if varies { runs } else { 1 };
        let mut floors = Vec::with_capacity(runs);
        for _ in 0..count {
            self.balances(&mut rng, &mut daily);
            floors.push(*daily.iter().min().unwrap());
        }
        floors.resize(runs, floors[0]);
        floors
    }

    fn weekly_lows(&self, balances: &[i128]) -> Vec<i128> {
        let mut changes = self.dates.iter().copied().zip(balances).peekable();
        let mut close = self.opening;
        let mut lows = Vec::with_capacity(self.days.div_ceil(7));
        for day in 0..self.days {
            if let Some((_, balance)) = changes.next_if(|&(date, _)| date == day) {
                close = *balance;
            }
            if day % 7 == 0 {
                lows.push(close);
            } else {
                lows[day / 7] = lows[day / 7].min(close);
            }
        }
        lows
    }

    // Expand the calendar only for the selected paths.
    fn replay(&self, seed: u64, selected: [usize; 3]) -> BTreeMap<usize, Vec<i128>> {
        let mut rng = generator(seed);
        let mut daily = vec![0; self.fixed.len()];
        let mut paths = BTreeMap::new();
        for run in 0..=*selected.iter().max().unwrap() {
            if selected.contains(&run) {
                self.balances(&mut rng, &mut daily);
                paths.insert(run, self.weekly_lows(&daily));
            } else {
                for _ in &self.moving {
                    draw(&mut rng);
                }
            }
        }
        paths
    }
}

fn representative_runs(floors: &[i128]) -> [usize; 3] {
    let mut ranked = floors.to_vec();
    ranked.sort_unstable();
    [10, 50, 90].map(|p| {
        let target = ranked[(p * floors.len()).div_ceil(100) - 1];
        floors.iter().position(|v| *v == target).unwrap()
    })
}

/// Simulate the lowest end-of-day balances from a typed YAML event schedule.
/// Invalid amounts, dates, identifiers or simulation settings return an error.
pub fn cash_floor_bands(config: &str) -> Result<CashFloorBands, String> {
    let input: Input = parse(config)?;
    if !(1..=100_000).contains(&input.runs) || input.seed > i64::MAX as u64 {
        return Err("expected 1 to 100000 runs and a seed from 0 to 2^63 - 1".into());
    }
    magnitude(input.buffer, "buffer")?;
    let buffer = cents(input.buffer)?;
    let schedule = Schedule::new(&input)?;
    let floors = schedule.floors(input.seed, input.runs);
    let selected = representative_runs(&floors);
    let lows = schedule.replay(input.seed, selected);
    let mut paths = Vec::new();
    for offset in (0..schedule.days).step_by(7) {
        let day = input.window_start + Days::new(offset as u64);
        let i = paths.len();
        paths.push(WeekLow {
            week: i + 1,
            week_start: day.to_string(),
            week_end: (day + Days::new(6)).min(input.window_end).to_string(),
            lows: selected.map(|run| dollars(lows[&run][i])).into(),
        });
    }
    let summary = BandSummary {
        label: LABEL,
        seed: input.seed,
        runs: input.runs,
        window_start: input.window_start.to_string(),
        window_end: input.window_end.to_string(),
        delays: input.delays,
        floor: selected.map(|run| dollars(floors[run])).into(),
        representative_runs: selected.into(),
        buffer: input.buffer,
        runs_below_zero: floors.iter().filter(|&&v| v < 0).count(),
        runs_below_buffer: floors.iter().filter(|&&v| v < buffer).count(),
    };
    Ok(CashFloorBands { summary, paths })
}
