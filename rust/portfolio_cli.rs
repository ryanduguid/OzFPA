use std::{error::Error, ffi::OsString, path::Path};

use au_fpa_pack::{
    CompanyWorkspace, PromotionApproval, best_portfolio_snapshot, load_library, load_portfolio,
    load_promotion_approval, record_promotion_approval, recover_snapshot_actuals, saved_record,
    seed_from_library, withdraw_prior,
};

const COMMANDS: &[(&str, &str)] = &[
    ("snapshot-capture", "ROOT SLUG INPUT.yaml [--overwrite]"),
    ("snapshot-score", "ROOT SLUG ACTUALS.yaml [--overwrite]"),
    ("snapshot-recover", "SNAPSHOT.yaml"),
    ("snapshot-best", "ROOT"),
    (
        "portfolio-mine",
        "MANIFEST.yaml BUSINESS_TYPE [--min-support COUNT] [--dispersion-max VALUE]",
    ),
    (
        "portfolio-validate",
        "MANIFEST.yaml BUSINESS_TYPE DRIVER [--tolerance VALUE]",
    ),
    (
        "portfolio-skills",
        "MANIFEST.yaml BUSINESS_TYPE [--min-support COUNT]",
    ),
    ("portfolio-library", "LIBRARY"),
    ("portfolio-approval-record", "LIBRARY APPROVAL.yaml"),
    ("portfolio-approval-load", "LIBRARY DIGEST"),
    (
        "portfolio-seed",
        "LIBRARY BUSINESS_TYPE CONFIG.yaml COMPANY_ROOT --seeded-at TIMESTAMP",
    ),
    ("portfolio-withdraw", "LIBRARY DIGEST"),
];

pub(crate) fn supports(command: &str) -> bool {
    COMMANDS.iter().any(|&(name, _)| name == command)
}

fn run_snapshot(
    command: &str,
    root: &OsString,
    slug: &OsString,
    file: &OsString,
    flags: &[OsString],
    usage: &dyn Fn() -> String,
) -> Result<String, Box<dyn Error>> {
    let overwrite = match flags {
        [] => false,
        [flag] if flag == "--overwrite" => true,
        _ => return Err(usage().into()),
    };
    let slug = slug.to_str().ok_or("snapshot slug must be UTF-8")?;
    let workspace = CompanyWorkspace::open(Path::new(root))?.ok_or("workspace not initialised")?;
    let input = crate::read(Path::new(file))?;
    if command == "snapshot-capture" {
        let captured = workspace.capture_snapshot(slug, &input, overwrite)?;
        Ok(serde_json::to_string(&captured)?)
    } else {
        let scored = workspace.score_snapshot(slug, &input, overwrite)?;
        Ok(serde_json::to_string(&scored)?)
    }
}

fn run_validate(
    manifest: &OsString,
    kind: &OsString,
    driver: &OsString,
    rest: &[OsString],
    usage: &dyn Fn() -> String,
) -> Result<String, Box<dyn Error>> {
    let kind = kind.to_str().ok_or("business type must be UTF-8")?;
    let driver = driver.to_str().ok_or("driver must be UTF-8")?;
    let tolerance = match rest {
        [] => 0.0,
        [flag, value] if flag == "--tolerance" => value
            .to_str()
            .and_then(|value| value.parse::<f64>().ok())
            .ok_or("tolerance must be a number")?,
        _ => return Err(usage().into()),
    };
    let portfolio = load_portfolio(Path::new(manifest))?;
    let validated = portfolio.validate_prior(kind, driver, tolerance)?;
    Ok(serde_json::to_string(&validated)?)
}

fn run_mine_or_skills(
    command: &str,
    manifest: &OsString,
    kind: &OsString,
    flags: &[OsString],
    usage: &dyn Fn() -> String,
) -> Result<String, Box<dyn Error>> {
    let kind = kind.to_str().ok_or("business type must be UTF-8")?;
    let mut min_support = None;
    let mut dispersion = None;
    for pair in flags.chunks(2) {
        let [name, value] = pair else {
            return Err(usage().into());
        };
        let value = value.to_str().ok_or("option value must be UTF-8")?;
        match name.to_str() {
            Some("--min-support") if min_support.is_none() => {
                min_support = Some(
                    value
                        .parse::<usize>()
                        .map_err(|_| "min-support must be a positive integer")?,
                );
            }
            Some("--dispersion-max") if command == "portfolio-mine" && dispersion.is_none() => {
                dispersion = Some(
                    value
                        .parse::<f64>()
                        .map_err(|_| "dispersion-max must be a number")?,
                );
            }
            _ => return Err(usage().into()),
        }
    }
    let portfolio = load_portfolio(Path::new(manifest))?;
    let min_support = min_support.unwrap_or(3);
    if command == "portfolio-mine" {
        let mined = portfolio.mine_priors(kind, min_support, dispersion.unwrap_or(0.15))?;
        Ok(serde_json::to_string(&mined)?)
    } else {
        let skills = portfolio.find_recurring_skills(kind, min_support)?;
        Ok(serde_json::to_string(&skills)?)
    }
}

fn run_library_command(
    command: &str,
    args: &[OsString],
    usage: &dyn Fn() -> String,
) -> Result<String, Box<dyn Error>> {
    match (command, args) {
        ("portfolio-library", [library]) => {
            Ok(serde_json::to_string(&load_library(Path::new(library))?)?)
        }
        ("portfolio-approval-record", [library, file]) => {
            let text = crate::read(Path::new(file))?;
            let approval: PromotionApproval = saved_record(&text)?;
            let path = record_promotion_approval(Path::new(library), approval)?;
            Ok(serde_json::to_string(&path)?)
        }
        ("portfolio-approval-load", [library, digest]) => {
            let digest = digest.to_str().ok_or("digest must be UTF-8")?;
            let approval = load_promotion_approval(Path::new(library), digest)?;
            Ok(serde_json::to_string(&approval)?)
        }
        ("portfolio-seed", [library, kind, config, root, flag, seeded_at])
            if flag == "--seeded-at" =>
        {
            let kind = kind.to_str().ok_or("business type must be UTF-8")?;
            let seeded_at = seeded_at.to_str().ok_or("seeded-at must be UTF-8")?;
            let yaml = crate::read(Path::new(config))?;
            let seeded =
                seed_from_library(Path::new(library), kind, &yaml, Path::new(root), seeded_at)?;
            Ok(serde_json::to_string(&seeded)?)
        }
        ("portfolio-withdraw", [library, digest]) => {
            let digest = digest.to_str().ok_or("digest must be UTF-8")?;
            let seeded = withdraw_prior(Path::new(library), digest)?;
            Ok(serde_json::to_string(&seeded)?)
        }
        _ => Err(usage().into()),
    }
}

pub(crate) fn run(command: &str, args: &[OsString]) -> Result<String, Box<dyn Error>> {
    let syntax = COMMANDS
        .iter()
        .find(|&&(name, _)| name == command)
        .expect("known command")
        .1;
    let usage = || format!("Usage: au-fpa-pack {command} {syntax}");
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        return Ok(usage());
    }
    match (command, args) {
        ("snapshot-capture" | "snapshot-score", [root, slug, file, flags @ ..]) => {
            run_snapshot(command, root, slug, file, flags, &usage)
        }
        ("snapshot-recover", [file]) => {
            let recovered = recover_snapshot_actuals(&crate::read(Path::new(file))?)?;
            Ok(serde_json::to_string(&recovered)?)
        }
        ("snapshot-best", [root]) => {
            let best = best_portfolio_snapshot(Path::new(root))?;
            Ok(serde_json::to_string(&best)?)
        }
        ("portfolio-validate", [manifest, kind, driver, rest @ ..]) => {
            run_validate(manifest, kind, driver, rest, &usage)
        }
        ("portfolio-mine" | "portfolio-skills", [manifest, kind, flags @ ..]) => {
            run_mine_or_skills(command, manifest, kind, flags, &usage)
        }
        _ => run_library_command(command, args, &usage),
    }
}
