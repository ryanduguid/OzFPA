//! Read-only discovery in the explicitly selected portfolio workspaces.

use std::{
    collections::HashMap,
    env,
    fmt::Write as _,
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use cap_std::{ambient_authority, fs::Dir};
use indexmap::IndexMap;
use num_bigint::{BigInt, BigUint, Sign};
use same_file::Handle;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use yaml_serde::Value;

use crate::{
    capital::precise_sum,
    python_text::quote,
    workspace_admin::print_error,
    workspace_learning::{
        SavedSnapshot, corrections, numeric_scalar, read_record, record_names, saved_record,
        saved_value,
    },
    workspace_storage::{self as storage, WorkspaceStorage},
    xero_csv::quoted_list,
};

const MIN_RECOVERY_DIVISOR: f64 = 1e-8;

#[path = "portfolio_validation.rs"]
mod validation;

pub use validation::PriorValidation;

/// Assumptions considered for a cross-workspace prior, in discovery order.
pub const MINEABLE_DRIVERS: [&str; 6] = [
    "working_capital.dso_days",
    "working_capital.dio_days",
    "working_capital.dpo_days",
    "tax_rate",
    "da_monthly",
    "capex_monthly",
];

type Drivers = [Option<f64>; MINEABLE_DRIVERS.len()];

/// Recover the scored actuals from a saved forecast snapshot in YAML or JSON.
///
/// Historical scores without actual signs are usable only when no second
/// negative actual fits. An unscored snapshot returns an empty map.
///
/// # Errors
///
/// Returns an error for invalid snapshots, missing operands or ambiguous recovery.
pub fn recover_snapshot_actuals(contents: &str) -> Result<IndexMap<String, f64>, String> {
    let snapshot: SavedSnapshot = saved_record(contents)?;
    recover_saved_actuals(&snapshot)
}

fn recover_saved_actuals(snapshot: &SavedSnapshot) -> Result<IndexMap<String, f64>, String> {
    let Some(score) = &snapshot.score else {
        return Ok(IndexMap::new());
    };
    let signs = &score.actual_signs;
    let sign = |line: &str| match signs {
        Some(signs) => signs.get(line).copied(),
        None => Some(1),
    };
    let missing: Vec<_> = score
        .per_line
        .iter()
        .filter_map(|(line, error)| {
            (!snapshot.predicted.contains_key(line)
                || sign(line).is_none_or(|s| error.0 == -f64::from(s)))
            .then_some(line.as_str())
        })
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "cannot recover actuals for lines: {}",
            quoted_list(missing)
        ));
    }
    let mut actuals = IndexMap::with_capacity(score.per_line.len());
    let mut refused = Vec::new();
    for (line, error) in &score.per_line {
        let error = error.0;
        let predicted = snapshot.predicted[line].0;
        let sign = sign(line).expect("all scored lines were checked");
        let divisor = 1.0 + f64::from(sign) * error;
        let actual = predicted / divisor;
        if !actual.is_finite() {
            return Err(format!(
                "recovered actual {} must have finite operands and result",
                quote(line)
            ));
        }
        if divisor.abs() < MIN_RECOVERY_DIVISOR {
            return Err(format!(
                "cannot recover actual {}: the forecast is too small relative to the actual for its stored error to fix it",
                quote(line)
            ));
        }
        let ambiguous = if signs.is_none() {
            (predicted > 0.0 && error > 1.0)
                || (predicted < 0.0 && error < 1.0 && error != 0.0)
                || error == 1.0
        } else {
            actual == 0.0 || (actual > 0.0) != (sign > 0)
        };
        if ambiguous {
            refused.push(line.as_str());
        }
        actuals.insert(line.clone(), actual);
    }
    if !refused.is_empty() {
        let reason = if signs.is_none() {
            "the score records no actual signs and each also fits a different negative actual; rescore the snapshot"
        } else {
            "the recovered value does not have the recorded sign"
        };
        return Err(format!(
            "cannot recover actuals for lines {}: {reason}",
            quoted_list(refused)
        ));
    }
    Ok(actuals)
}

/// Identifies the lowest-fitness scored snapshot without returning its assumptions.
#[derive(Debug, Serialize)]
pub struct BestSnapshot {
    pub file: String,
    pub label: String,
    pub created: String,
    pub fitness: f64,
}

fn assumption(record: &Value, driver: &str) -> Option<f64> {
    let value = driver
        .split('.')
        .try_fold(record, |node, field| node.get(field))?;
    numeric_scalar(value)
}

struct SelectedSnapshot {
    file: String,
    saved: SavedSnapshot,
    assumptions: Value,
}

impl SelectedSnapshot {
    fn fitness(&self) -> f64 {
        self.saved
            .score
            .as_ref()
            .expect("selected scored snapshot")
            .fitness
            .0
    }

    fn summary(self) -> BestSnapshot {
        BestSnapshot {
            fitness: self.fitness(),
            file: self.file,
            label: self.saved.label,
            created: self.saved.created,
        }
    }
}

fn best_saved(memory: &Dir) -> Result<Option<SelectedSnapshot>, String> {
    let Some(directory) = storage::existing_folder(memory, &["forecasts"]).map_err(print_error)?
    else {
        return Ok(None);
    };
    let mut best: Option<SelectedSnapshot> = None;
    for file in record_names(&directory, ".snapshot.yaml")? {
        let record = read_record(&directory, &file)
            .and_then(|contents| saved_value(&contents))
            .map_err(|error| format!("{file}: {error}"))?;
        let assumptions = record.get("assumptions").cloned();
        let saved =
            SavedSnapshot::from_saved_value(record).map_err(|error| format!("{file}: {error}"))?;
        if let Some(score) = &saved.score
            && score.fitness.0 >= 0.0
            && best
                .as_ref()
                .is_none_or(|best| score.fitness.0 < best.fitness())
        {
            best = Some(SelectedSnapshot {
                file,
                saved,
                assumptions: assumptions.expect("saved snapshot has assumptions"),
            });
        }
    }
    Ok(best)
}

/// Pick the workspace's lowest non-negative fitness. Filename order breaks ties.
///
/// # Errors
///
/// Returns an error for unreadable or invalid snapshots and unsafe workspace paths.
pub fn best_portfolio_snapshot(root: &Path) -> Result<Option<BestSnapshot>, String> {
    let root = if root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root
    };
    let Some(workspace) = WorkspaceStorage::open(&expand_home(root)).map_err(print_error)? else {
        return Ok(None);
    };
    workspace.read_consistent(|| Ok(best_saved(&workspace.memory)?.map(SelectedSnapshot::summary)))
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(rename = "library")]
    _library: String,
    clients: Vec<ClientReference>,
}

#[derive(Deserialize)]
struct ClientReference {
    path: String,
    #[serde(rename = "type")]
    kind: String,
}

struct Client {
    reference: ClientReference,
    root: PathBuf,
    directory: Option<Dir>,
}

#[derive(PartialEq, Eq, Hash)]
enum ClientIdentity {
    Present(Handle),
    Missing(PathBuf),
}

/// A manifest of distinct local workspaces labelled by business type.
pub struct Portfolio {
    clients: Vec<Client>,
}

fn expand_home(path: &Path) -> PathBuf {
    path.strip_prefix("~")
        .ok()
        .and_then(|rest| env::home_dir().map(|home| home.join(rest)))
        .unwrap_or_else(|| path.to_owned())
}

fn client_root(path: &Path) -> io::Result<PathBuf> {
    let path = expand_home(path);
    match path.canonicalize() {
        Ok(path) => return Ok(path),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) => {}
        Err(error) => return Err(error),
    }
    // Resolve existing ancestors before collapsing missing components and "..".
    let mut resolved = PathBuf::new();
    let mut missing = 0_usize;
    for part in std::path::absolute(path)?.components() {
        match part {
            Component::ParentDir => {
                resolved.pop();
                missing = missing.saturating_sub(1);
            }
            Component::Normal(name) => {
                resolved.push(name);
                if missing == 0 {
                    match resolved.canonicalize() {
                        Ok(canonical) => resolved = canonical,
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                            ) =>
                        {
                            missing = 1
                        }
                        Err(error) => return Err(error),
                    }
                } else {
                    missing += 1;
                }
            }
            component => resolved.push(component.as_os_str()),
        }
    }
    Ok(resolved)
}

fn open_canonical_directory(path: &Path) -> io::Result<Dir> {
    let anchor = path.ancestors().last().expect("absolute path has a root");
    let mut directory = Dir::open_ambient_dir(anchor, ambient_authority())?;
    for name in path.strip_prefix(anchor).expect("root is a prefix") {
        directory = storage::open_directory(&directory, Path::new(name))?;
    }
    Ok(directory)
}

fn directory_identity(directory: &Dir) -> io::Result<Handle> {
    Handle::from_file(directory.try_clone()?.into_std_file())
}

/// Read an existing YAML portfolio manifest. Relative roots use the current directory.
///
/// # Errors
///
/// Returns an error for invalid manifests, unresolved paths or repeated workspaces.
pub fn load_portfolio(path: &Path) -> Result<Portfolio, String> {
    let path = expand_home(path);
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let manifest: Manifest =
        saved_record(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut seen = HashMap::new();
    let mut clients = Vec::with_capacity(manifest.clients.len());
    for reference in manifest.clients {
        if reference.path.is_empty() {
            return Err("portfolio client path must not be empty".into());
        }
        let path_error = |error| format!("{}: {error}", quote(&reference.path));
        let root = client_root(Path::new(&reference.path)).map_err(path_error)?;
        let directory = match open_canonical_directory(&root) {
            Ok(directory) => Some(directory),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                None
            }
            Err(error) => return Err(path_error(error)),
        };
        let identity = match &directory {
            Some(directory) => {
                ClientIdentity::Present(directory_identity(directory).map_err(path_error)?)
            }
            None => ClientIdentity::Missing(root.clone()),
        };
        if let Some(first) = seen.insert(identity, reference.path.clone()) {
            return Err(format!(
                "portfolio lists the same workspace twice: {} and {}",
                quote(&first),
                quote(&reference.path)
            ));
        }
        clients.push(Client {
            reference,
            root,
            directory,
        });
    }
    Ok(Portfolio { clients })
}

/// A candidate prior and the manifest clients that support it.
#[derive(Debug, Serialize)]
pub struct PriorCandidate {
    pub business_type: String,
    pub driver: &'static str,
    pub value: f64,
    pub support: Vec<String>,
    pub dispersion: f64,
}

/// A generated skill whose recorded SKILL.md is identical across its support.
#[derive(Debug, Serialize)]
pub struct SkillCandidate {
    pub business_type: String,
    pub name: String,
    pub support: Vec<String>,
    /// Where the matching skill was read.
    pub source: PathBuf,
    /// SHA-256 of the agreed SKILL.md bytes.
    pub source_sha256: String,
}

const SKILL: &str = "SKILL.md";

fn read_skill(directory: &Dir) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    storage::open_regular(directory, SKILL, false)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn verify_skill_source(source: &Path, directory: &Dir, agreed: &[u8]) -> Result<(), String> {
    let recorded =
        open_canonical_directory(source).and_then(|current| directory_identity(&current));
    let expected = directory_identity(directory).map_err(print_error)?;
    if !recorded.is_ok_and(|current| current == expected) {
        return Err(format!(
            "skill source directory changed: {}",
            source.display()
        ));
    }
    if !read_skill(directory).is_ok_and(|bytes| bytes == agreed) {
        return Err(format!(
            "skill source file changed: {}",
            source.join(SKILL).display()
        ));
    }
    Ok(())
}

impl Portfolio {
    fn of_type<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a Client> {
        self.clients
            .iter()
            .filter(move |client| client.reference.kind == kind)
    }

    /// Mine the median and population dispersion of each supported assumption.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid limits, inaccessible records or unsupported arithmetic.
    pub fn mine_priors(
        &self,
        kind: &str,
        min_support: usize,
        dispersion_max: f64,
    ) -> Result<Vec<PriorCandidate>, String> {
        support_limit(min_support)?;
        if !dispersion_max.is_finite() || dispersion_max < 0.0 {
            return Err("dispersion-max must be finite and non-negative".into());
        }
        let mut support: [Vec<(&str, f64)>; MINEABLE_DRIVERS.len()] = Default::default();
        for client in self.of_type(kind) {
            let Some(directory) = &client.directory else {
                continue;
            };
            let values = client_drivers(directory)
                .map_err(|error| format!("{}: {error}", quote(&client.reference.path)))?;
            for (group, value) in support.iter_mut().zip(values) {
                if let Some(value) = value {
                    group.push((&client.reference.path, value));
                }
            }
        }
        let mut priors = Vec::new();
        for (driver, observations) in MINEABLE_DRIVERS.into_iter().zip(support) {
            if observations.len() < min_support {
                continue;
            }
            let mut values: Vec<_> = observations.iter().map(|(_, value)| *value).collect();
            if values.iter().any(|value| !value.is_finite()) {
                return Err(format!("{driver}: observed values must be finite"));
            }
            let total = precise_sum(values.iter().copied(), "portfolio driver total")?;
            if !total.is_finite() {
                return Err("portfolio driver total must be finite".into());
            }
            let mean = total / values.len() as f64;
            let spread = population_deviation(&values);
            let dispersion = if spread == 0.0 {
                0.0
            } else {
                spread / mean.abs()
            };
            if dispersion <= dispersion_max {
                values
                    .sort_by(|left, right| left.partial_cmp(right).expect("finite driver values"));
                let centre = values.len() / 2;
                let value = if values.len().is_multiple_of(2) {
                    (values[centre - 1] + values[centre]) / 2.0
                } else {
                    values[centre]
                };
                if !value.is_finite() {
                    return Err(format!("{driver}: median must be finite"));
                }
                priors.push(PriorCandidate {
                    business_type: kind.into(),
                    driver,
                    value,
                    dispersion,
                    support: observations
                        .into_iter()
                        .map(|(path, _)| path.into())
                        .collect(),
                });
            }
        }
        Ok(priors)
    }

    /// Discover recurring generated skills by name and exact SKILL.md bytes.
    ///
    /// # Errors
    ///
    /// Returns an error for unsafe paths, unreadable records or conflicting content.
    pub fn find_recurring_skills(
        &self,
        kind: &str,
        min_support: usize,
    ) -> Result<Vec<SkillCandidate>, String> {
        support_limit(min_support)?;
        let mut generated = Vec::new();
        let mut groups = IndexMap::<String, Vec<usize>>::new();
        for client in self.of_type(kind) {
            let Some(root) = &client.directory else {
                continue;
            };
            let Some(directory) =
                storage::existing_folder(root, &["skills", "generated"]).map_err(print_error)?
            else {
                continue;
            };
            for name in record_names(&directory, "")? {
                let metadata = directory.symlink_metadata(&name).map_err(print_error)?;
                storage::check_plain(&metadata, &name).map_err(print_error)?;
                if !metadata.is_dir() {
                    continue;
                }
                let skill = storage::folder(&directory, &[&name], false).map_err(print_error)?;
                match skill.symlink_metadata(SKILL) {
                    Ok(metadata) => {
                        storage::check_plain(&metadata, SKILL).map_err(print_error)?;
                        if !metadata.is_file() {
                            return Err(format!("{name}/{SKILL} is not a regular file"));
                        }
                        groups.entry(name).or_default().push(generated.len());
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(print_error(error)),
                }
            }
            generated.push((client, directory));
        }
        let mut candidates = Vec::new();
        for (name, clients) in groups {
            if clients.len() < min_support {
                continue;
            }
            let mut source_record = None;
            let mut support = Vec::with_capacity(clients.len());
            for &index in &clients {
                let (client, directory) = &generated[index];
                let skill = storage::folder(directory, &[&name], false).map_err(print_error)?;
                let bytes = read_skill(&skill).map_err(|error| {
                    format!("{}: {name}/{SKILL}: {error}", quote(&client.reference.path))
                })?;
                if let Some((_, _, first)) = &source_record {
                    if first != &bytes {
                        return Err(format!(
                            "recurring skill name has different content: {name}"
                        ));
                    }
                } else {
                    let source = client.root.join("skills").join("generated").join(&name);
                    source_record = Some((source, skill, bytes));
                }
                support.push(client.reference.path.clone());
            }
            let (source, directory, agreed) = source_record.expect("minimum support is positive");
            verify_skill_source(&source, &directory, &agreed)?;
            let mut source_sha256 = String::with_capacity(64);
            for byte in Sha256::digest(agreed) {
                write!(source_sha256, "{byte:02x}").expect("write to String");
            }
            candidates.push(SkillCandidate {
                business_type: kind.into(),
                name,
                support,
                source,
                source_sha256,
            });
        }
        Ok(candidates)
    }
}

fn support_limit(min_support: usize) -> Result<(), String> {
    if min_support == 0 {
        Err("min-support must be at least 1".into())
    } else {
        Ok(())
    }
}

fn with_client_snapshot<T>(
    root: &Dir,
    read: impl Fn(&Dir, SelectedSnapshot) -> Result<T, String>,
) -> Result<Option<T>, String> {
    let root = root.try_clone().map_err(print_error)?;
    let Some(workspace) = WorkspaceStorage::from_root(root).map_err(print_error)? else {
        return Ok(None);
    };
    let memory = &workspace.memory;
    workspace.read_consistent(|| {
        best_saved(memory)?
            .map(|snapshot| read(memory, snapshot))
            .transpose()
    })
}

fn applied_overrides(
    memory: &Dir,
) -> Result<impl Iterator<Item = crate::CorrectionOverride>, String> {
    Ok(corrections(memory)?
        .into_iter()
        .filter(|correction| correction.status == "applied" && correction.kind == "parametric")
        .filter_map(|correction| correction.change))
}

fn client_drivers(root: &Dir) -> Result<Drivers, String> {
    let values = with_client_snapshot(root, |memory, snapshot| {
        let mut values = MINEABLE_DRIVERS.map(|driver| assumption(&snapshot.assumptions, driver));
        let mut overridden = [false; MINEABLE_DRIVERS.len()];
        for change in applied_overrides(memory)? {
            if let Some(index) = MINEABLE_DRIVERS
                .iter()
                .position(|&driver| driver == change.path)
                && !overridden[index]
            {
                values[index] = Some(change.value);
                overridden[index] = true;
            }
        }
        Ok(values)
    })?;
    Ok(values.unwrap_or_default())
}

// Use exact binary64 units (2^-1074) for the variance numerator. Round the
// square root itself so neither squaring nor subtracting a large mean loses data.
fn population_deviation(values: &[f64]) -> f64 {
    if values.iter().all(|value| *value == values[0]) {
        return 0.0;
    }
    let mut sum = BigInt::default();
    let mut squares = BigUint::default();
    for value in values {
        let bits = value.to_bits();
        let exponent = ((bits >> 52) & 0x7ff) as usize;
        let fraction = bits & ((1 << 52) - 1);
        let significand = if exponent == 0 {
            fraction
        } else {
            fraction | (1 << 52)
        };
        let units = BigUint::from(significand) << exponent.saturating_sub(1);
        squares += &units * &units;
        let sign = if value.is_sign_negative() {
            Sign::Minus
        } else {
            Sign::Plus
        };
        sum += BigInt::from_biguint(sign, units);
    }
    let count = BigUint::from(values.len());
    let numerator = &count * squares - sum.magnitude().pow(2);
    let denominator = count.pow(2);
    let floor = (&numerator / &denominator).sqrt();
    let shift = floor.bits().saturating_sub(53);
    let mut top = u64::try_from(&floor >> shift).expect("at most 53 bits");
    let midpoint = BigUint::from(2 * top + 1) << shift;
    let squared_midpoint = midpoint.pow(2) * denominator;
    let scaled_variance = numerator << 2_usize;
    if scaled_variance > squared_midpoint || (scaled_variance == squared_midpoint && top & 1 == 1) {
        top += 1;
    }
    // For a subnormal the exponent is zero. For a normal, adding the hidden
    // bit to the fraction also carries into the exponent when top rounded up.
    f64::from_bits((shift << 52) + top)
}

#[cfg(test)]
#[path = "portfolio_unit_tests.rs"]
mod tests;
