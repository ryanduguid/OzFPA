//! Fixture-backed connector bundles and their reconciliation contracts.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
};

use cap_std::fs::Dir;
use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    AccountColumns, AccountReconciliation, CompanyWorkspace, ReconciliationControls,
    cash13_exports::yaml_float,
    inputs::space,
    lineage_registry::check_source_id,
    source_reconciliation::reconcile_account_csv,
    workspace_admin::print_error,
    workspace_connector_templates as templates,
    workspace_entrypoints::normalise_path,
    workspace_learning::{finite_float, yaml_key, yaml_scalar},
    workspace_storage as storage,
    workspace_yaml::labelled_record,
    xero_csv::file_error,
};

#[path = "workspace_connector_install.rs"]
pub(crate) mod install;
use install::{install_bundle, write_new, write_text};

const GENERATED: &[&str] = &["connectors", "generated"];
const MANIFEST: &str = "connector.yaml";
const FIXTURE: &str = "fixtures/source.csv";
const ADAPTER: &str = "account-amount-csv";

fn version() -> i64 {
    2
}

fn adapter() -> String {
    ADAPTER.into()
}

/// The saved contract for one generated company connector.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectorManifest {
    #[serde(default = "version")]
    pub schema_version: i64,
    pub name: String,
    pub source_id: String,
    pub description: String,
    pub auth_method: String,
    pub source_account_column: String,
    pub source_amount_column: String,
    pub fixture_path: String,
    #[serde(default = "adapter")]
    pub fixture_adapter: String,
    #[serde(deserialize_with = "saved_totals")]
    pub expected_totals: BTreeMap<String, f64>,
}

fn saved_totals<'de, D: Deserializer<'de>>(input: D) -> Result<BTreeMap<String, f64>, D::Error> {
    #[derive(Deserialize)]
    struct Amount(#[serde(deserialize_with = "finite_float")] f64);

    Ok(BTreeMap::<String, Amount>::deserialize(input)?
        .into_iter()
        .map(|(key, amount)| (key, amount.0))
        .collect())
}

impl ConnectorManifest {
    pub const AUTH_METHODS: &[&str] = &["none", "host_environment", "mcp"];

    fn checked(mut self) -> Result<Self, String> {
        check_name(&self.name)?;
        check_source_id(&self.source_id)?;
        for text in [
            &mut self.description,
            &mut self.source_account_column,
            &mut self.source_amount_column,
        ] {
            *text = text.trim_matches(space).to_owned();
            if text.is_empty() {
                return Err("description and source column names must not be empty".into());
            }
        }
        if self.source_account_column == self.source_amount_column {
            return Err("source account and amount columns must differ".into());
        }
        if !Self::AUTH_METHODS.contains(&self.auth_method.as_str()) {
            return Err("invalid connector authentication method".into());
        }
        if self.schema_version != version() || self.fixture_adapter != ADAPTER {
            return Err("expected a version 2 account-amount-csv connector".into());
        }
        self.fixture_path = normalise_path(&self.fixture_path)?;
        if self.fixture_path.contains(['\\', ':', '\0']) {
            return Err(
                "fixture path must be portable and relative to the connector bundle".into(),
            );
        }
        if self.expected_totals.is_empty()
            || self
                .expected_totals
                .iter()
                .any(|(name, value)| name.trim_matches(space).is_empty() || !value.is_finite())
        {
            return Err("expected totals need non-empty names and finite values".into());
        }
        Ok(self)
    }

    fn write_bundle(
        &self,
        bundle: &Dir,
        bundle_path: &Path,
        raw: &[u8],
        columns: AccountColumns<'_>,
        order: &[String],
        mappings: &[crate::MappingRule],
    ) -> io::Result<()> {
        let fixtures = storage::folder(bundle, &["fixtures"], true)?;
        write_new(&fixtures, "source.csv", raw)?;
        write_text(bundle, MANIFEST, &self.yaml(order))?;
        let checked =
            check_bundle(bundle, bundle_path, &self.name, mappings).map_err(io::Error::other)?;
        if !checked.passed {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "fixture does not reconcile against the saved control totals",
            ));
        }
        write_text(
            bundle,
            "connector.py",
            &templates::module(columns.account, columns.amount),
        )?;
        write_text(bundle, "run.py", templates::RUNNER)?;
        write_text(bundle, "README.md", &templates::readme(self))
    }

    fn yaml(&self, target_order: &[String]) -> String {
        let mut yaml = format!("schema_version: {}\n", self.schema_version);
        for (key, value) in [
            ("name", &self.name),
            ("source_id", &self.source_id),
            ("description", &self.description),
            ("auth_method", &self.auth_method),
            ("source_account_column", &self.source_account_column),
            ("source_amount_column", &self.source_amount_column),
            ("fixture_path", &self.fixture_path),
            ("fixture_adapter", &self.fixture_adapter),
        ] {
            writeln!(yaml, "{key}: {}", yaml_scalar(value, key.len() + 2, "  "))
                .expect("write to String");
        }
        yaml.push_str("expected_totals:\n");
        for target in target_order {
            let value = yaml_float(self.expected_totals[target]);
            if target.chars().count() >= 128
                || target.contains(['\n', '\u{85}', '\u{2028}', '\u{2029}'])
            {
                writeln!(yaml, "  ? {}\n  : {value}", yaml_scalar(target, 4, "    "))
                    .expect("write to String");
            } else {
                writeln!(yaml, "  {}: {value}", yaml_key(target)).expect("write to String");
            }
        }
        yaml
    }
}

/// Inputs for scaffolding one connector from an explicit redacted CSV fixture.
pub struct ConnectorScaffold<'a> {
    pub name: &'a str,
    pub source_id: &'a str,
    pub description: &'a str,
    pub auth_method: &'a str,
    pub fixture: &'a Path,
    pub columns: AccountColumns<'a>,
    pub overwrite: bool,
}

pub(crate) fn read_fixture(fixture: &Path) -> Result<String, String> {
    let metadata = fs::metadata(fixture).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            format!("connector fixture not found: {}", fixture.display())
        } else {
            file_error(fixture, error)
        }
    })?;
    if !fixture
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("csv"))
    {
        return Err("connector scaffold currently requires a CSV fixture".into());
    }
    if !metadata.is_file() {
        return Err(format!(
            "connector fixture is not a regular file: {}",
            fixture.display()
        ));
    }
    let bytes = fs::read(fixture).map_err(|error| file_error(fixture, error))?;
    String::from_utf8(bytes).map_err(|error| format!("{}: {error}", fixture.display()))
}

impl ConnectorScaffold<'_> {
    fn reconcile(
        &self,
        text: &str,
        mappings: &[crate::MappingRule],
    ) -> Result<(AccountReconciliation, Vec<String>), String> {
        let (reconciliation, order) = reconcile_account_csv(
            self.fixture,
            Some(text),
            self.source_id,
            mappings,
            self.columns,
            ReconciliationControls::default(),
        )?;
        if !reconciliation.passed {
            return Err(
                "fixture must have no duplicate or unmapped accounts before scaffolding".into(),
            );
        }
        if reconciliation.mapped_totals.is_empty() {
            return Err("fixture must produce at least one mapped total".into());
        }
        Ok((reconciliation, order))
    }

    fn manifest(
        &self,
        reconciliation: &AccountReconciliation,
    ) -> Result<ConnectorManifest, String> {
        ConnectorManifest {
            schema_version: version(),
            name: self.name.into(),
            source_id: self.source_id.into(),
            description: self.description.into(),
            auth_method: self.auth_method.into(),
            source_account_column: self.columns.account.into(),
            source_amount_column: self.columns.amount.into(),
            fixture_path: FIXTURE.into(),
            fixture_adapter: adapter(),
            expected_totals: reconciliation.mapped_totals.clone(),
        }
        .checked()
    }
}

/// The new connector and the source evidence used to generate its contract.
#[derive(Debug, Serialize)]
pub struct ScaffoldedConnector {
    pub manifest: ConnectorManifest,
    pub bundle_path: PathBuf,
    pub fixture_reconciliation: AccountReconciliation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleanup_warning: Option<String>,
}

/// The result of validating a connector's saved fixture and expected totals.
#[derive(Debug, Serialize)]
pub struct ConnectorValidation {
    pub manifest: ConnectorManifest,
    pub adapter: &'static str,
    pub command: [&'static str; 1],
    pub returncode: u8,
    pub reconciliation: AccountReconciliation,
    pub passed: bool,
}

impl CompanyWorkspace {
    /// Read the generated connector contracts in directory-name order.
    ///
    /// # Errors
    ///
    /// Returns an error for an unreadable or invalid connector manifest.
    pub fn connectors(&self) -> Result<Vec<ConnectorManifest>, String> {
        self.storage().read_consistent(|| self.read_connectors())
    }

    fn read_connectors(&self) -> Result<Vec<ConnectorManifest>, String> {
        let storage = self.storage();
        let parent = match storage::folder(&storage.root, GENERATED, false) {
            Ok(parent) => parent,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(print_error(error)),
        };
        let mut names = Vec::new();
        for entry in parent.entries().map_err(print_error)? {
            let entry = entry.map_err(print_error)?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "connector name must be UTF-8")?;
            if name.starts_with('.') {
                continue;
            }
            let metadata = parent.symlink_metadata(&name).map_err(print_error)?;
            storage::check_plain(&metadata, &name).map_err(print_error)?;
            if metadata.is_dir() {
                names.push(name);
            }
        }
        names.sort();
        names
            .iter()
            .map(|name| {
                let bundle = storage::folder(&parent, &[name], false).map_err(print_error)?;
                read_manifest(&bundle, &self.connector_path(name), name)
            })
            .collect()
    }

    /// Stage and install one connector whose fixture maps to registered accounts.
    ///
    /// # Errors
    ///
    /// Returns an error for unmapped data, invalid contracts or an unsafe destination.
    pub fn scaffold_connector(
        &self,
        options: ConnectorScaffold<'_>,
    ) -> Result<ScaffoldedConnector, String> {
        let storage = self.storage();
        let _lock = storage.lock().map_err(print_error)?;
        if !self
            .sources()?
            .iter()
            .any(|source| source.source_id == options.source_id)
        {
            return Err(format!("source is not registered: {}", options.source_id));
        }
        check_name(options.name)?;
        let raw = read_fixture(options.fixture)?;
        let mappings = self.mappings()?;
        let (reconciliation, order) = options.reconcile(&raw, &mappings)?;
        let manifest = options.manifest(&reconciliation)?;
        let parent = storage::folder(&storage.root, GENERATED, true).map_err(print_error)?;
        let bundle_path = self.connector_path(options.name);
        let cleanup_warning = install_bundle(
            &parent,
            options.name,
            &bundle_path,
            options.overwrite,
            |bundle| {
                manifest.write_bundle(
                    bundle,
                    &bundle_path,
                    raw.as_bytes(),
                    options.columns,
                    &order,
                    &mappings,
                )
            },
        )?;
        Ok(ScaffoldedConnector {
            manifest,
            bundle_path,
            fixture_reconciliation: reconciliation,
            cleanup_warning,
        })
    }

    /// Reconcile a saved fixture using its connector's built-in CSV adapter.
    ///
    /// # Errors
    ///
    /// Returns an error for a missing connector or an invalid fixture or manifest.
    pub fn validate_connector(&self, name: &str) -> Result<ConnectorValidation, String> {
        self.storage()
            .read_consistent(|| self.reconcile_connector(name))
    }

    fn reconcile_connector(&self, name: &str) -> Result<ConnectorValidation, String> {
        let mappings = self.mappings()?;
        check_name(name)?;
        let path = self.connector_path(name);
        let bundle = storage::folder(
            &self.storage().root,
            &["connectors", "generated", name],
            false,
        )
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                format!("connector bundle not found: {}", path.display())
            } else {
                print_error(error)
            }
        })?;
        check_bundle(&bundle, &path, name, &mappings)
    }

    fn connector_path(&self, name: &str) -> PathBuf {
        self.root_path()
            .join("connectors")
            .join("generated")
            .join(name)
    }
}

fn check_name(name: &str) -> Result<(), String> {
    check_source_id(name)
        .map_err(|_| "connector name must use lowercase letters, numbers, and hyphens".into())
}

fn check_bundle(
    bundle: &Dir,
    path: &Path,
    name: &str,
    mappings: &[crate::MappingRule],
) -> Result<ConnectorValidation, String> {
    let manifest = read_manifest(bundle, path, name)?;
    let components: Vec<_> = manifest.fixture_path.split('/').collect();
    let fixture = components
        .iter()
        .fold(path.to_owned(), |path, part| path.join(part));
    let (filename, parents) = components
        .split_last()
        .expect("a manifest has a fixture name");
    let text = storage::read(bundle, parents, filename)
        .map_err(print_error)?
        .ok_or_else(|| format!("connector fixture not found: {}", fixture.display()))?;
    let (reconciliation, _) = reconcile_account_csv(
        &fixture,
        Some(&text),
        &manifest.source_id,
        mappings,
        AccountColumns {
            account: &manifest.source_account_column,
            amount: &manifest.source_amount_column,
        },
        ReconciliationControls {
            expected: Some(&manifest.expected_totals),
            ..ReconciliationControls::default()
        },
    )?;
    let passed = reconciliation.passed;
    Ok(ConnectorValidation {
        manifest,
        adapter: ADAPTER,
        command: ["builtin:account-amount-csv"],
        returncode: 0,
        reconciliation,
        passed,
    })
}

fn read_manifest(bundle: &Dir, path: &Path, name: &str) -> Result<ConnectorManifest, String> {
    let text = storage::read(bundle, &[], MANIFEST)
        .map_err(print_error)?
        .ok_or_else(|| {
            format!(
                "connector manifest not found: {}",
                path.join(MANIFEST).display()
            )
        })?;
    let manifest = labelled_record::<ConnectorManifest>(&text)
        .and_then(ConnectorManifest::checked)
        .map_err(|error| {
            format!(
                "invalid connector manifest {}: {error}",
                path.join(MANIFEST).display()
            )
        })?;
    if manifest.name != name {
        return Err(format!(
            "connector directory {} contains manifest for {}",
            crate::python_text::quote(name),
            crate::python_text::quote(&manifest.name),
        ));
    }
    Ok(manifest)
}
