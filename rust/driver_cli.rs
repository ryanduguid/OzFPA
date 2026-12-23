//! `driver-snapshot`: save one RBA or ABS driver series from a saved CSV file.

use std::ffi::OsString;

use au_fpa_pack::{abs_series, rba_series};
use indexmap::IndexMap;
use jiff::civil::Date;

use crate::{
    Report, USAGE,
    python_text::{date_fields, date_text, quote, to_date},
    read,
};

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
    let fields = date_fields(retrieved)
        .ok()
        .filter(|fields| date_text(*fields) == retrieved)
        .ok_or_else(|| {
            format!(
                "retrieved date must be YYYY-MM-DD, not {}",
                quote(retrieved)
            )
        })?;
    // Saving refuses years outside 1 to 9999, so any such date stands for one `Date` cannot hold.
    let day = to_date(fields).unwrap_or(Date::MIN);
    let csv = read(file.as_ref())?;
    let series = if source == "rba" {
        rba_series(name, &csv, day)?
    } else {
        abs_series(name, &csv, day, &dimensions)?
    };
    Ok(series.save_snapshot(out.as_ref())?.display().to_string())
}
