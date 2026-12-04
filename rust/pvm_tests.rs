use super::*;

const EXAMPLE: &str = include_str!("price-volume-mix.yaml");

#[test]
fn reports_signed_effects_and_reconciles_each_line() {
    let result = price_volume_mix(EXAMPLE).unwrap();
    assert_eq!(result.total_cents, BigInt::from(-48000));
    assert_eq!(result.volume_cents, BigInt::from(-30000));
    assert_eq!(result.mix_cents, BigInt::from(-30000));
    assert_eq!(result.price_cents, BigInt::from(12000));
    for row in &result.lines {
        assert_eq!(
            row.total_cents,
            &row.volume_cents + &row.mix_cents + &row.price_cents
        );
        assert_eq!(row.total_cents, &row.current_cents - &row.prior_cents);
    }
    assert_eq!(result.lines[0].line, "Assembly");
    assert_eq!(result.lines[1].line, "Repairs");
}

#[test]
fn rounds_every_stage_from_exact_revenue() {
    let input = "
lines:
  - {line: Assembly, prior_units: 2, current_units: 3, prior_price: '0.5025', current_price: '0.5025'}
";
    let result = serde_json::to_value(price_volume_mix(input).unwrap()).unwrap();
    assert_eq!(result["lines"][0]["prior"], "1.01");
    assert_eq!(result["lines"][0]["current"], "1.51");
    assert_eq!(result["volume"], "0.50");
    assert_eq!(result["mix"], "0.00");

    let input = "
lines:
  - {line: Assembly, prior_units: 1, current_units: 1, prior_price: 50, current_price: 50}
  - {line: Repairs, prior_units: 2, current_units: 0, prior_price: 25, current_price: 25}
";
    let result = serde_json::to_value(price_volume_mix(input).unwrap()).unwrap();
    assert_eq!(result["lines"][0]["volume"], "-33.33");
    assert_eq!(result["lines"][1]["volume"], "-33.33");
    assert_eq!(result["volume"], "-66.66");
    assert_eq!(result["total"], "-50.00");
}

#[test]
fn preserves_written_digits_at_large_and_small_scales() {
    let huge = "1".repeat(320);
    let tiny = format!("0.{}1", "0".repeat(340));
    let input = format!(
        "lines:
  - {{line: Assembly, prior_units: '١', current_units: 1, prior_price: '{huge}', current_price: '２.２５'}}
  - {{line: Repairs, prior_units: '{tiny}', current_units: 0, prior_price: 1, current_price: 1}}
"
    );
    let result = serde_json::to_value(price_volume_mix(&input).unwrap()).unwrap();
    assert_eq!(result["lines"][0]["prior"], format!("{huge}.00"));
    assert_eq!(result["lines"][0]["current"], "2.25");
    assert_eq!(result["lines"][1]["prior"], "0.00");
    assert_eq!(result["lines"][1]["current"], "0.00");
}

#[test]
fn reads_json_escaped_names_and_refuses_duplicate_keys() {
    let json = r#"{"lines":[{"line":"Assembly \ud83d\ude80","prior_units":1,
        "current_units":2,"prior_price":"1","current_price":"1"}]}"#;
    let result = price_volume_mix(json).unwrap();
    assert_eq!(result.lines[0].line, "Assembly \u{1f680}");
    assert_eq!(result.total_cents, BigInt::from(100));
    let duplicate = json.replace(r#""prior_units":1"#, r#""prior_units":1,"prior_units":2"#);
    assert!(price_volume_mix(&duplicate).is_err());

    for amount in ["1.0", "1e0", "-0"] {
        let config = json.replace(r#""prior_units":1"#, &format!(r#""prior_units":{amount}"#));
        let error = price_volume_mix(&config).unwrap_err();
        assert!(
            error.contains("must be a decimal string or integer"),
            "{error}"
        );
    }
    let duplicate = EXAMPLE.replace(
        "    prior_units: 100",
        "    prior_units: 100\n    prior_units: 101",
    );
    let error = price_volume_mix(&duplicate).unwrap_err();
    assert!(error.contains("duplicate"), "{error}");
}

#[test]
fn refuses_invalid_names_and_exact_amounts() {
    assert_eq!(
        price_volume_mix("lines: []").unwrap_err(),
        "At least one line is required"
    );
    let input = "
lines:
  - {line: Assembly, prior_units: 1, current_units: 2, prior_price: 3, current_price: 4}
";
    for (old, new, reason) in [
        ("line: Assembly", "line: 1", "unique non-empty name"),
        ("prior_units: 1", "prior_units: 0", "Prior units total zero"),
        ("prior_units: 1, ", "", "needs prior_units"),
        (
            "prior_units: 1",
            "prior_units: -1",
            "finite and non-negative",
        ),
        (
            "prior_units: 1",
            "prior_units: true",
            "decimal string or integer",
        ),
        (
            "prior_units: 1",
            "prior_units: 1.0",
            "decimal string or integer",
        ),
        ("prior_units: 1", "prior_units: '.1'", "plain digits"),
        ("prior_units: 1", "prior_units: '1.'", "plain digits"),
        ("prior_units: 1", "prior_units: '1e2'", "plain digits"),
    ] {
        let error = price_volume_mix(&input.replace(old, new)).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
    let error = price_volume_mix(&EXAMPLE.replace("Repairs", "Assembly")).unwrap_err();
    assert_eq!(error, "Each line needs a unique non-empty name");
}
