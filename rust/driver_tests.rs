use au_fpa_pack::{
    DriverSeries, RBA_SERIES, SkipReason,
    SkipReason::{InvalidPeriod, InvalidValue, MissingValue},
    abs_series, rba_series,
};
use chrono::NaiveDate;
use indexmap::IndexMap;

const F1: &str = "\u{feff}F1 INTEREST RATES AND YIELDS \u{2013} MONEY MARKET,,,
Title,Cash Rate Target,Other
Units,Per cent,Index
Series ID,FIRMMCRTD,OTHER
02-Feb-2026,3.60,1
27-Feb-2026,3.85,1
31-Mar-2026,3.85,1
30-Apr-2026,,1
27-Aug-2026,4.35,1
28-Aug-2026,,1
";
const F11: &str = "F11.1 EXCHANGE RATES
Title,A$1=USD,Trade-weighted Index
Units,USD,Index
Series ID,FXRUSD,FXRTWI
02-Feb-2026,0.7010,64.10
27-Feb-2026,0.7100,65.20
2026-08-27,0.7196,66.40
28-Aug-2026,,
";

const TWI: &str = "Title,A\nSeries ID,FXRTWI\n";

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 8, 28).unwrap()
}

fn rba(name: &str, csv: &str) -> Result<DriverSeries, String> {
    rba_series(name, csv, day())
}

fn abs(name: &str, csv: &str, selection: &[(&str, &str)]) -> Result<DriverSeries, String> {
    let dimensions = selection
        .iter()
        .map(|&(k, v)| (k.into(), v.into()))
        .collect();
    abs_series(name, csv, day(), &dimensions)
}

fn sample(name: &str) -> &'static str {
    if name == "cash_rate_target" { F1 } else { F11 }
}

fn pairs(series: &DriverSeries) -> Vec<(&str, f64)> {
    series.data.iter().map(|(k, v)| (k.as_str(), *v)).collect()
}

fn skips(series: &DriverSeries) -> Vec<(&str, SkipReason)> {
    let skipped = &series.skipped_observations;
    skipped
        .iter()
        .map(|s| (s.period.as_str(), s.reason))
        .collect()
}

fn refused(result: Result<DriverSeries, String>) -> String {
    result.expect_err("input should be refused")
}

#[test]
fn rba_tables_select_the_named_column_and_the_latest_day_of_each_month() {
    let cash = rba("cash_rate_target", F1).unwrap();
    assert_eq!(
        (cash.source.as_str(), cash.frequency.as_str()),
        ("rba", "M")
    );
    assert_eq!(
        cash.source_url,
        "https://www.rba.gov.au/statistics/tables/csv/f1-data.csv"
    );
    assert_eq!(
        (cash.series_id.as_str(), cash.units.as_str()),
        ("FIRMMCRTD", "Per cent")
    );
    assert_eq!(
        pairs(&cash),
        [("2026-02", 3.85), ("2026-03", 3.85), ("2026-08", 4.35)]
    );
    assert!(cash.dimensions.is_empty());
    assert_eq!(
        skips(&cash),
        [("30-Apr-2026", MissingValue), ("28-Aug-2026", MissingValue)]
    );
    let usd = rba("aud_usd", F11).unwrap();
    let twi = rba("twi", F11).unwrap();
    assert_eq!(
        (usd.series_id.as_str(), usd.units.as_str()),
        ("FXRUSD", "USD")
    );
    assert_eq!(
        (twi.series_id.as_str(), twi.units.as_str()),
        ("FXRTWI", "Index")
    );
    assert_eq!(pairs(&usd), [("2026-02", 0.71), ("2026-08", 0.7196)]);
    assert_eq!(pairs(&twi), [("2026-02", 65.2), ("2026-08", 66.4)]);
    let duplicated = "Title,A,B\nSeries ID,FXRTWI,FXRTWI\n01-JAN-2026,1,2\n0001-01-01,3,4";
    assert_eq!(
        pairs(&rba("twi", duplicated).unwrap()),
        [("0001-01", 3.), ("2026-01", 1.)]
    );
}

#[test]
fn rba_results_do_not_depend_on_observation_order() {
    for (name, _) in RBA_SERIES {
        let lines: Vec<&str> = sample(name).lines().collect();
        let start = lines
            .iter()
            .position(|l| l.starts_with("Series ID,"))
            .unwrap()
            + 1;
        let rows = &lines[start..];
        let reversed: Vec<&str> = rows.iter().rev().copied().collect();
        let odd = rows.iter().skip(1).step_by(2);
        let interleaved: Vec<&str> = odd.chain(rows.iter().step_by(2)).copied().collect();
        let expected = rba(name, sample(name)).unwrap();
        for order in [reversed, interleaved] {
            let text = [&lines[..start], &order[..]].concat().join("\n");
            assert_eq!(
                pairs(&rba(name, &text).unwrap()),
                pairs(&expected),
                "{name}"
            );
        }
    }
}

#[test]
fn rba_duplicate_dates_must_agree_even_when_a_later_day_wins_the_month() {
    for (name, (table, id)) in RBA_SERIES {
        let text = sample(name);
        let expected = rba(name, text).unwrap();
        let header = text.lines().find(|l| l.starts_with("Series ID,")).unwrap();
        let column = header.split(',').position(|cell| cell == *id).unwrap();
        let first = text.lines().find(|l| l.starts_with("02-Feb-2026")).unwrap();
        let mut row: Vec<String> = first.split(',').map(String::from).collect();
        let value: f64 = row[column].parse().unwrap();
        // 02-Feb-2026 does not win February, so only the conflict check sees it.
        for (copy, conflict) in [
            (row[column].clone(), false),
            (format!("{value:.6}"), false),
            (String::new(), false),
            (format!("{}", value + 1.), true),
        ] {
            row[column] = copy;
            let result = rba(name, &format!("{text}{}\n", row.join(",")));
            if conflict {
                let message = format!("conflicting observations for {id} on 2026-02-02");
                assert_eq!(refused(result), message, "{table}");
            } else {
                assert_eq!(pairs(&result.unwrap()), pairs(&expected));
            }
        }
    }
}

#[test]
fn rba_skips_follow_source_order_and_short_rows_are_padded() {
    let csv = "Title,X\nSeries ID,FXRTWI\n29-Feb-2026,1\nnot a date,\n2026-02-30,\n\
               01-Mar-2026,n/a\n,5\n02-Mar-2026\n2026-03-03, \u{3000}4\u{1f} ";
    let series = rba("twi", csv).unwrap();
    assert_eq!(pairs(&series), [("2026-03", 4.)]);
    let expected = [
        ("29-Feb-2026", InvalidPeriod),
        ("not a date", MissingValue),
        ("2026-02-30", MissingValue),
        ("01-Mar-2026", InvalidValue),
        ("", InvalidPeriod),
        ("02-Mar-2026", MissingValue),
    ];
    assert_eq!(skips(&series), expected);
}

#[test]
fn rba_lines_split_as_python_splitlines_does() {
    let rows = [
        "Title,X",
        "Series ID,FXRTWI",
        "01-Jan-2026,1",
        "02-Feb-2026,2",
    ];
    let expected = rba("twi", &rows.join("\n")).unwrap();
    for separator in [
        "\r\n", "\r", "\x0b", "\x0c", "\x1c", "\x1d", "\x1e", "\u{85}", "\u{2028}", "\u{2029}",
    ] {
        let text = format!("\u{feff}title row{separator}{}", rows.join(separator));
        assert_eq!(
            pairs(&rba("twi", &text).unwrap()),
            pairs(&expected),
            "{separator:?}"
        );
    }
    for text in [
        " Title,X\nSeries ID,FXRTWI",
        "\u{feff}\u{feff}Title,X\nSeries ID,FXRTWI",
        // \x1f is not a line break for splitlines().
        "title row\x1fTitle,X\nSeries ID,FXRTWI",
    ] {
        assert!(refused(rba("twi", text)).contains("Title"), "{text}");
    }
}

#[test]
fn rba_refusals() {
    let (nan, loose) = (format!("{TWI}NaT,NaN"), format!("{TWI}2026-1-1,1"));
    for (name, csv, message) in [
        (
            "house_prices",
            F1,
            "unknown RBA series 'house_prices'; expected one of ['aud_usd', 'cash_rate_target', 'twi']",
        ),
        (
            "twi",
            "Title,A",
            "no 'Series ID' metadata row in f11.1-data.csv",
        ),
        ("twi", F1, "series id FXRTWI not present in f11.1-data.csv"),
        (
            "twi",
            "Title,A\nSeries ID, FXRTWI",
            "series id FXRTWI not present in f11.1-data.csv",
        ),
        (
            "twi",
            nan.as_str(),
            "non-finite observation for FXRTWI on NaT",
        ),
        (
            "twi",
            loose.as_str(),
            "unsupported date '2026-1-1' for FXRTWI; use DD-Mon-YYYY or YYYY-MM-DD",
        ),
    ] {
        assert_eq!(refused(rba(name, csv)), message);
    }
}

#[test]
fn rba_malformed_tables_and_other_date_spellings_are_refused() {
    for (csv, message) in [
        ("Series ID,FXRTWI", "Title"),
        (
            "Title,A\nSeries ID,FXRTWI\n01-Jan-2026,1,2",
            "Expected 2 fields in line 3, saw 3",
        ),
        (
            "Title,A\nSeries ID,FXRTWI\n\"01-Jan-2026,1",
            "EOF inside string",
        ),
    ] {
        assert!(refused(rba("twi", csv)).contains(message), "{csv}");
    }
    let dates = "NaT 2026/01/01 1-Jan-2026 01-Foo-2026 00-Jan-2026 32-Jan-2026 2026-13-01 \
                 2026-00-10 0000-01-01 01-Jan-0000 20260101 2026-01-01T00:00 \u{ff12}026-01-01 +026-01-01";
    for date in dates.split(' ') {
        let message = refused(rba("twi", &format!("{TWI}{date},1")));
        assert!(message.starts_with("unsupported date"), "{date}: {message}");
    }
}

#[test]
fn non_finite_values_are_refused_before_periods_are_checked() {
    for value in ["NaN", "inf", "-Infinity", "1e309"] {
        let rba_text = format!("Title,A\nSeries ID,FXRTWI\n29-Feb-2026,{value}");
        let abs_text = format!("TIME,OBS_VALUE\n2026Q9,{value}\n2026-Q2,1");
        assert!(refused(rba("twi", &rba_text)).starts_with("non-finite observation for FXRTWI"));
        let message = refused(abs("wpi", &abs_text, &[]));
        assert_eq!(message, "non-finite observation for WPI_H on 2026Q9");
    }
    // A blank value is skipped before its period is read.
    let blank = rba("twi", "Title,A\nSeries ID,FXRTWI\nNaT,\n01-Jan-2026,1").unwrap();
    assert_eq!(skips(&blank), [("NaT", MissingValue)]);
}

const SDMX: &str = "TIME_PERIOD,REGION,INDUSTRY,OBS_VALUE,UNIT_MEASURE\n\
                    2026-Q1,AUS,MINING,4.0,Percent\n2026-Q2,AUS,RETAIL,3.0,Percent\n";

#[test]
fn abs_disjoint_series_are_ambiguous_with_or_without_a_partial_selection() {
    for selection in [&[][..], &[("REGION", "AUS")][..]] {
        let message = refused(abs("wpi", SDMX, selection));
        assert_eq!(
            message,
            "ambiguous ABS dimensions; select a single series with dimensions"
        );
    }
    let mining = abs("wpi", SDMX, &[("REGION", "AUS"), ("INDUSTRY", "MINING")]).unwrap();
    assert_eq!(pairs(&mining), [("2026Q1", 4.)]);
}

#[test]
fn abs_selection_keeps_units_dimensions_and_source_order() {
    let csv = "\u{feff}\u{feff}time,obs_value,unit_measure,REGION,OBS_STATUS\r\n\
               2026-Q2,4.1,\"Per cent, annual\",AUS,F\r\n2026-Q1,3,Index,NSW,P\r\n\
               2026Q1,\"4.0\",\"Per cent, annual\",AUS,P\r\n2026-Q3,,\"Per cent, annual\",AUS,P";
    let units = refused(abs("wpi", csv, &[]));
    assert_eq!(
        units,
        "ambiguous ABS units; select a single series with dimensions"
    );
    let wpi = abs("wpi", csv, &[("REGION", "AUS")]).unwrap();
    assert_eq!(pairs(&wpi), [("2026Q2", 4.1), ("2026Q1", 4.)]);
    assert_eq!(
        (wpi.units.as_str(), wpi.frequency.as_str()),
        ("Per cent, annual", "Q")
    );
    assert_eq!(
        (wpi.source.as_str(), wpi.series_id.as_str()),
        ("abs", "WPI_H")
    );
    assert_eq!(
        wpi.source_url,
        "https://indicator.api.abs.gov.au/v1/data/WPI_H/csv"
    );
    assert_eq!(
        wpi.dimensions,
        IndexMap::from([("REGION".to_owned(), "AUS".to_owned())])
    );
    assert_eq!(skips(&wpi), [("2026-Q3", MissingValue)]);
    for (name, flow) in [
        ("cpi_monthly", "CPI_H"),
        ("retail_trade", "RT_H"),
        ("labour_force", "LF_H"),
    ] {
        let series = abs(name, "TIME,OBS_VALUE\n2026-02,\u{ff11}.2\n2026-01,0", &[]).unwrap();
        assert_eq!(
            (series.series_id.as_str(), series.frequency.as_str()),
            (flow, "M")
        );
        assert_eq!(pairs(&series), [("2026-02", 1.2), ("2026-01", 0.)]);
    }
    let quarterly = abs("cpi_quarterly", "TIME,OBS_VALUE\n0001Q4,1", &[]).unwrap();
    assert_eq!(
        (quarterly.series_id.as_str(), pairs(&quarterly)[0]),
        ("CPI_Q_H", ("0001Q4", 1.))
    );
}

#[test]
fn abs_skips_follow_source_order_and_the_frequency_check_precedes_bad_values() {
    let csv = "TIME,OBS_VALUE\n2026-Q5,1\n2026-Q1,\n ,2\n2026Q2,x\n2026Q0,x\n2026-13,1\n2026-Q3,5";
    let series = abs("wpi", csv, &[]).unwrap();
    assert_eq!(pairs(&series), [("2026Q3", 5.)]);
    let expected = [
        ("2026-Q5", InvalidPeriod),
        ("2026-Q1", MissingValue),
        ("", InvalidPeriod),
        ("2026Q2", InvalidValue),
        ("2026Q0", InvalidPeriod),
        ("2026-13", InvalidPeriod),
    ];
    assert_eq!(skips(&series), expected);
    let monthly = abs(
        "cpi_monthly",
        "TIME,OBS_VALUE\n2026-00,1\n2026-99,1\n2026-01,1",
        &[],
    );
    assert_eq!(skips(&monthly.unwrap()).len(), 2);
    for (name, csv, message) in [
        (
            "wpi",
            "TIME,OBS_VALUE\n2026-02,?",
            "ABS dataflow WPI_H returned M observations for 'wpi', which is Q: the dataflow's frequency has changed",
        ),
        (
            "cpi_monthly",
            "TIME,OBS_VALUE\n2026-02,1\n2026Q3,?",
            "ABS dataflow CPI_H returned Q observations for 'cpi_monthly', which is M: the dataflow's frequency has changed",
        ),
    ] {
        assert_eq!(refused(abs(name, csv, &[])), message);
    }
}

#[test]
fn abs_refusals() {
    let unknown = concat!(
        "unknown ABS dataflow 'made_up'; expected one of ",
        "['awote', 'cpi_monthly', 'cpi_quarterly', 'labour_force', ",
        "'ppi_final_demand', 'retail_trade', 'wpi']"
    );
    assert_eq!(
        refused(abs("made_up", "TIME,OBS_VALUE\n2026Q1,1", &[])),
        unknown
    );
    for (csv, message) in [
        ("", "No columns to parse from file"),
        (" \n\t\r\n", "No columns to parse from file"),
        (
            "PERIOD,VALUE\n2026Q1,4",
            "unexpected SDMX-CSV shape for WPI_H: columns ['PERIOD', 'VALUE']",
        ),
        (
            "TIME,OBS_VALUE\n2026Q1,2\n2026-Q1,2",
            "duplicate ABS period 2026Q1: select a single series with dimensions",
        ),
        (
            "TIME,OBS_VALUE\n2026Q1,\nNaT,",
            "no ABS observations match the selected dimensions",
        ),
        (
            "TIME,OBS_VALUE\n2026-1,1",
            "unsupported ABS period '2026-1'; use YYYY-MM, YYYY-Qn, YYYYQn, YYYY-Sn or YYYYSn",
        ),
    ] {
        assert_eq!(refused(abs("wpi", csv, &[])), message, "{csv}");
    }
}

#[test]
fn abs_malformed_tables_periods_and_selections_are_refused() {
    for (csv, message) in [
        ("TIME,,OBS_VALUE\n2026Q1,x,1", "unnamed or repeated"),
        (
            "TIME,OBS_VALUE,TIME\n2026Q1,1,2026Q2",
            "unnamed or repeated",
        ),
        (
            "TIME,OBS_VALUE\n2026Q1,1,2",
            "Expected 2 fields in line 2, saw 3",
        ),
        ("TIME,OBS_VALUE\n2026Q1,\"1", "EOF inside string"),
        // utf-8-sig and pandas strip 2 BOMs; a third stays in the first column name.
        (
            "\u{feff}\u{feff}\u{feff}TIME,OBS_VALUE\n2026Q1,1",
            "unexpected SDMX-CSV shape",
        ),
    ] {
        assert!(refused(abs("wpi", csv, &[])).contains(message), "{csv}");
    }
    let periods = "NaT 2026-q1 2026Q10 2026-Q 0000Q1 0000-13 Q1-2026 2026-W01 2026-01-01";
    for period in periods.split(' ') {
        let message = refused(abs("wpi", &format!("TIME,OBS_VALUE\n{period},1"), &[]));
        assert!(
            message.starts_with("unsupported ABS period"),
            "{period}: {message}"
        );
    }
    let csv = "TIME,OBS_VALUE,REGION\n2026Q1,1,AUS";
    for column in ["TIME", "OBS_VALUE", "region", "UNKNOWN"] {
        let message = format!("unknown ABS dimension '{column}'");
        assert_eq!(refused(abs("wpi", csv, &[(column, "AUS")])), message);
    }
    let empty = refused(abs("wpi", csv, &[("REGION", "VIC")]));
    assert_eq!(empty, "no ABS observations match the selected dimensions");
}

#[test]
fn abs_months_pandas_reads_as_other_dates_are_refused_and_short_rows_padded() {
    let csv = "TIME,OBS_VALUE\n0013-13,1\n0012-00,1\n2026-99,1\n2026-02\n2026-01,1";
    let series = abs("cpi_monthly", csv, &[]).unwrap();
    assert_eq!(pairs(&series), [("2026-01", 1.)]);
    let expected = [
        ("0013-13", InvalidPeriod),
        ("0012-00", InvalidPeriod),
        ("2026-99", InvalidPeriod),
        ("2026-02", MissingValue),
    ];
    assert_eq!(skips(&series), expected);
    // pandas reads these as January 0001 and December 0099.
    for period in ["0001-13", "0012-99"] {
        let text = format!("TIME,OBS_VALUE\n{period},1\n2026-01,1");
        let message = refused(abs("cpi_monthly", &text, &[]));
        let wanted = format!(
            "unsupported ABS period '{period}'; use YYYY-MM, YYYY-Qn, YYYYQn, YYYY-Sn or YYYYSn"
        );
        assert_eq!(message, wanted);
    }
}
