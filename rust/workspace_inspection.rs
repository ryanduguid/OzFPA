//! Inventory likely data files without opening their contents.

use std::{
    collections::BTreeMap,
    io,
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

use cap_std::fs::DirEntry;
use caseless::default_case_fold_str;
use serde::Serialize;

use crate::mcp_workspace::Workspace;

const SKIP_DIRECTORIES: &[&str] = &["__pycache__", "build", "dist", "node_modules", "venv"];
const DATA_EXTENSIONS: &[&str] = &[
    "csv", "json", "parquet", "pdf", "tsv", "xls", "xlsm", "xlsx", "xml", "yaml", "yml",
];
const CLASSIFIERS: &[(&str, &[&str])] = &[
    (
        "profit_and_loss",
        &["pnl", "p l", "profit loss", "income statement"],
    ),
    (
        "balance_sheet",
        &[
            "balance sheet",
            "balance_sheet",
            "trial balance",
            "trial_balance",
        ],
    ),
    (
        "ar_aging",
        &[
            "ar aging",
            "ar_aging",
            "accounts receivable",
            "receivable aging",
        ],
    ),
    (
        "ap_aging",
        &["ap aging", "ap_aging", "accounts payable", "payable aging"],
    ),
    (
        "inventory",
        &[
            "inventory",
            "stock on hand",
            "stock_on_hand",
            "sku",
            "item detail",
        ],
    ),
    ("cash_and_bank", &["cash", "bank", "treasury"]),
    (
        "payroll_and_headcount",
        &["payroll", "headcount", "wages", "compensation"],
    ),
    (
        "sales_and_revenue",
        &["sales", "revenue", "bookings", "orders", "crm"],
    ),
    (
        "budget_and_forecast",
        &["budget", "forecast", "plan", "scenario"],
    ),
    (
        "operations",
        &[
            "operations",
            "operational",
            "production",
            "utilization",
            "fleet",
        ],
    ),
];
const CONTEXT_SIGNALS: &[&str] = &[
    "business", "board", "covenant", "finance", "model", "planning", "pricing", "strategy",
];
const PRIORITIES: &[&str] = &[
    "ap_aging",
    "ar_aging",
    "balance_sheet",
    "inventory",
    "profit_and_loss",
];

/// A candidate file, described by its relative path and filename signals.
#[derive(Debug, Serialize)]
pub struct DataFile {
    pub path: String,
    pub extension: String,
    pub bytes: u64,
    pub category: &'static str,
    pub signals: Vec<&'static str>,
}

/// Results from a bounded, read-only inventory.
#[derive(Debug, Serialize)]
pub struct DataInspection {
    pub files: Vec<DataFile>,
    pub file_count: usize,
    pub category_counts: BTreeMap<&'static str, usize>,
    pub missing_priority_categories: Vec<&'static str>,
    pub truncated: bool,
    pub max_files: usize,
}

/// Inventory candidate files in directory order, processing each directory's
/// files before its sorted subdirectories. Unreadable entries, hidden paths
/// and directory links are skipped. File links must resolve inside `root`.
/// On Windows, entries that lose a trailing dot or space are skipped.
///
/// # Errors
///
/// Returns an error if the selected root cannot be opened or verified.
pub fn inspect_data_files(root: &Path, max_files: NonZeroUsize) -> io::Result<DataInspection> {
    let workspace = Workspace::open(root)?;
    let mut pending = vec![(PathBuf::from("."), String::new())];
    let mut files = Vec::new();
    let mut category_counts = BTreeMap::new();
    let mut truncated = false;
    'walk: while let Some((folder, prefix)) = pending.pop() {
        let mut children = Vec::new();
        for (name, entry) in visible_entries(&workspace, &folder) {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if visit_directory(&name, &entry) {
                    children.push((folder.join(&name), format!("{prefix}{name}/")));
                }
                continue;
            }
            let Some(file) = data_file(
                &workspace,
                &folder,
                &prefix,
                &name,
                entry,
                kind.is_symlink(),
            ) else {
                continue;
            };
            if files.len() == max_files.get() {
                truncated = true;
                break 'walk;
            }
            *category_counts.entry(file.category).or_default() += 1;
            files.push(file);
        }
        pending.extend(children.into_iter().rev());
    }
    Ok(DataInspection {
        file_count: files.len(),
        missing_priority_categories: PRIORITIES
            .iter()
            .copied()
            .filter(|name| !category_counts.contains_key(name))
            .collect(),
        files,
        category_counts,
        truncated,
        max_files: max_files.get(),
    })
}

fn visible_entries(workspace: &Workspace, folder: &Path) -> Vec<(String, DirEntry)> {
    let Ok(entries) = workspace.directory().read_dir(folder) else {
        return Vec::new();
    };
    let mut entries: Vec<_> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            #[cfg(windows)]
            crate::workspace_windows::check_name(name.as_ref()).ok()?;
            (!name.starts_with('.')).then_some((name, entry))
        })
        .collect();
    entries.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
    entries
}

fn visit_directory(name: &str, _entry: &DirEntry) -> bool {
    if SKIP_DIRECTORIES.contains(&name) {
        return false;
    }
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        _entry
            .metadata()
            .is_ok_and(|m| m.file_attributes() & REPARSE_POINT == 0)
    }
    #[cfg(not(windows))]
    true
}

fn data_file(
    workspace: &Workspace,
    folder: &Path,
    prefix: &str,
    name: &str,
    entry: DirEntry,
    linked: bool,
) -> Option<DataFile> {
    let (extension, category, signals) = classify(name)?;
    let metadata = if linked {
        workspace.linked_metadata(&folder.join(name))
    } else {
        entry.metadata()
    }
    .ok()?;
    metadata.is_file().then(|| DataFile {
        path: format!("{prefix}{name}"),
        extension,
        bytes: metadata.len(),
        category,
        signals,
    })
}

fn classify(name: &str) -> Option<(String, &'static str, Vec<&'static str>)> {
    let file = Path::new(name);
    let extension = default_case_fold_str(file.extension()?.to_str()?);
    let context = matches!(extension.as_str(), "md" | "txt");
    if !context && !DATA_EXTENSIONS.contains(&extension.as_str()) {
        return None;
    }
    let folded = default_case_fold_str(file.file_stem()?.to_str()?);
    let normalized = folded
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if context
        && !CONTEXT_SIGNALS
            .iter()
            .any(|signal| normalized.contains(signal))
    {
        return None;
    }
    for &(category, signals) in CLASSIFIERS {
        let signals: Vec<_> = signals
            .iter()
            .copied()
            .filter(|signal| {
                if signal.contains('_') {
                    normalized.contains(&signal.replace('_', " "))
                } else {
                    normalized.contains(signal)
                }
            })
            .collect();
        if !signals.is_empty() {
            return Some((format!(".{extension}"), category, signals));
        }
    }
    Some((format!(".{extension}"), "unclassified", Vec::new()))
}
