//! `driver-snapshot`: save one RBA or ABS driver series from a saved CSV file.

use std::ffi::OsString;

use au_fpa_pack::{abs_series, rba_series};
use indexmap::IndexMap;
use jiff::civil::Date;

use crate::{Report, USAGE, python_text::quote, read};

fn text(arg: &OsString) -> Result<&str, &'static str> {
    arg.to_str().ok_or(USAGE)
}

fn dimensions(selection: &[OsString]) -> Result<IndexMap<String, String>, String> {
    let mut dimensions = IndexMap::new();
    for pair in selection {
        let (column, value) = text(pair)?.split_once('=').ok_or(USAGE)?;
        if dimensions.insert(column.into(), value.into()).is_some() {
            return Err(format!("dimension {} is given twice", quote(column)));
        }
    }
    Ok(dimensions)
}

pub(crate) fn run(args: &[OsString]) -> Report {
    let [source, name, file, retrieved, out, selection @ ..] = args else {
        return Err(USAGE.into());
    };
    let (source, name, retrieved) = (text(source)?, text(name)?, text(retrieved)?);
    if !matches!((source, selection), ("rba", []) | ("abs", _)) {
        return Err(USAGE.into());
    }
    let dimensions = dimensions(selection)?;
    let day = retrieved
        .parse::<Date>()
        .ok()
        .filter(|day| retrieved.len() == 10 && day.to_string() == retrieved)
        .ok_or_else(|| {
            format!(
                "retrieved date must be YYYY-MM-DD, not {}",
                quote(retrieved)
            )
        })?;
    let csv = read(file.as_ref())?;
    let series = if source == "rba" {
        rba_series(name, &csv, day)?
    } else {
        abs_series(name, &csv, day, &dimensions)?
    };
    Ok(series.save_snapshot(out.as_ref())?.display().to_string())
}
