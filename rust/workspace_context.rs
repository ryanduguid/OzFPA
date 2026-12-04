//! Retrieve bounded, source-linked context from canonical workspace files.

use std::{
    collections::HashSet, fmt::Write as _, io, num::NonZeroUsize, path::Path, sync::LazyLock,
};

use cap_std::fs::Dir;
use caseless::default_case_fold_str;
use regex::Regex;
use serde::Serialize;
use unicode_general_category::{GeneralCategory, get_general_category};

use crate::{
    workspace_admin::print_error, workspace_learning::universal_newlines,
    workspace_storage as storage,
};

static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("[a-z0-9][a-z0-9_-]*").expect("token pattern"));

/// A read-only context pack and its invocation's index and match counts.
#[derive(Debug, Serialize)]
pub struct MemoryContext {
    pub pack: String,
    pub hit_count: usize,
    pub entry_count: usize,
    pub writes_performed: bool,
}

struct Hit {
    path: String,
    category: String,
    title: String,
    excerpt: String,
    score: f64,
}

fn tokens(text: &str) -> HashSet<String> {
    TOKEN
        .find_iter(&default_case_fold_str(text))
        .map(|term| term.as_str().to_owned())
        .collect()
}

fn python_space(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\u{1c}'..='\u{1f}')
}

fn title_case(text: &str) -> String {
    let mut title = String::new();
    let mut preceded_by_cased = false;
    // String lowercasing applies the surrounding-text rule for Greek sigma.
    let lowercase = text.to_lowercase();
    let mut lowercase = lowercase.chars();
    for ch in text.chars() {
        let lower = lowercase.by_ref().take(ch.to_lowercase().count());
        if preceded_by_cased {
            title.extend(lower);
        } else {
            lower.for_each(drop);
            push_title_char(&mut title, ch);
        }
        preceded_by_cased = ch.is_lowercase()
            || ch.is_uppercase()
            || get_general_category(ch) == GeneralCategory::TitlecaseLetter;
    }
    title
}

fn push_title_char(title: &mut String, ch: char) {
    // Default Unicode titlecase usually starts with the uppercase form and
    // lowercases later characters in expansions such as sharp S and ligatures.
    // Digraphs, Georgian and Greek with ypogegrammeni have distinct mappings.
    let mapped = match ch as u32 {
        0x01c4..=0x01c6 => 0x01c5,
        0x01c7..=0x01c9 => 0x01c8,
        0x01ca..=0x01cc => 0x01cb,
        0x01f1..=0x01f3 => 0x01f2,
        0x10d0..=0x10ff => ch as u32,
        0x1f80..=0x1faf => ch as u32 | 8,
        0x1fb3 | 0x1fbc => 0x1fbc,
        0x1fc3 | 0x1fcc => 0x1fcc,
        0x1ff3 | 0x1ffc => 0x1ffc,
        _ => {
            let special = match ch {
                '\u{0149}' => "\u{02bc}N",
                '\u{1fb2}' => "\u{1fba}\u{0345}",
                '\u{1fb4}' => "\u{0386}\u{0345}",
                '\u{1fb7}' => "\u{0391}\u{0342}\u{0345}",
                '\u{1fc2}' => "\u{1fca}\u{0345}",
                '\u{1fc4}' => "\u{0389}\u{0345}",
                '\u{1fc7}' => "\u{0397}\u{0342}\u{0345}",
                '\u{1ff2}' => "\u{1ffa}\u{0345}",
                '\u{1ff4}' => "\u{038f}\u{0345}",
                '\u{1ff7}' => "\u{03a9}\u{0342}\u{0345}",
                _ => {
                    let mut upper = ch.to_uppercase();
                    title.push(
                        upper
                            .next()
                            .expect("uppercase always has a first character"),
                    );
                    title.extend(upper.flat_map(char::to_lowercase));
                    return;
                }
            };
            title.push_str(special);
            return;
        }
    };
    title.push(char::from_u32(mapped).expect("valid titlecase mapping"));
}

pub(crate) fn context_pack(
    memory: &Dir,
    task: &str,
    categories: &[String],
    limit: NonZeroUsize,
) -> Result<MemoryContext, String> {
    let query = tokens(task);
    let mut pending = vec![Vec::<String>::new()];
    let mut entry_count = 0;
    let mut hits = Vec::new();
    while let Some(path) = pending.pop() {
        let parts = path.iter().map(String::as_str).collect::<Vec<_>>();
        let directory = storage::folder(memory, &parts, false).map_err(print_error)?;
        for entry in directory.entries().map_err(print_error)? {
            let entry = entry.map_err(print_error)?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let metadata = directory.symlink_metadata(&name).map_err(print_error)?;
            if storage::check_plain(&metadata, &name).is_err() {
                continue;
            }
            if metadata.is_dir() {
                let mut child = path.clone();
                child.push(name);
                pending.push(child);
                continue;
            }
            if !metadata.is_file()
                || matches!(name.as_str(), "index.yaml" | "context-pack.md")
                || Path::new(&name)
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_none_or(|ext| {
                        !matches!(ext.to_ascii_lowercase().as_str(), "md" | "yaml" | "yml")
                    })
            {
                continue;
            }
            let text = match storage::read(&directory, &[], &name) {
                Ok(Some(text)) => universal_newlines(&text),
                Ok(None) => continue,
                Err(error) if error.kind() == io::ErrorKind::InvalidData => continue,
                Err(error) => return Err(print_error(error)),
            };
            entry_count += 1;
            let stem = Path::new(&name)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or(&name);
            let category = path.first().map_or(stem, String::as_str);
            if query.is_empty()
                || !categories.is_empty() && !categories.iter().any(|item| item == category)
            {
                continue;
            }
            let relative = parts
                .iter()
                .copied()
                .chain([name.as_str()])
                .collect::<Vec<_>>()
                .join("/");
            let terms = tokens(&format!("{relative} {text}"));
            let overlap = query.intersection(&terms).count();
            if overlap == 0 {
                continue;
            }
            let title = text
                .split([
                    '\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}',
                    '\u{2028}', '\u{2029}',
                ])
                .find_map(|line| {
                    line.strip_prefix("# ")
                        .map(|heading| heading.trim_matches(python_space).to_owned())
                })
                .unwrap_or_else(|| title_case(&stem.replace(['-', '_'], " ")));
            let score = overlap as f64 / query.len() as f64
                + 0.5 * query.intersection(&tokens(&title)).count() as f64
                + 0.25 * query.intersection(&tokens(&relative)).count() as f64;
            let excerpt = text
                .split(python_space)
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let excerpt = if excerpt.chars().count() > 320 {
                let cut = excerpt
                    .char_indices()
                    .nth(317)
                    .expect("at least 321 characters")
                    .0;
                format!("{}...", excerpt[..cut].trim_end_matches(python_space))
            } else {
                excerpt
            };
            hits.push(Hit {
                path: relative,
                category: category.into(),
                title,
                excerpt,
                score,
            });
        }
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.path.cmp(&b.path)));
    hits.truncate(limit.get());
    let mut pack = format!(
        "# Task Memory Pack\n\n**Task:** {task}\n\n> Rebuildable retrieval output. Canonical memory remains in the linked files.\n\n"
    );
    if hits.is_empty() {
        pack.push_str("No relevant memory found.\n");
    } else {
        for hit in &hits {
            writeln!(pack, "## {}\n\n- **Source:** `{}`\n- **Category:** `{}`\n- **Relevance:** {:.3}\n- **Excerpt:** {}\n",
                hit.title, hit.path, hit.category, hit.score, hit.excerpt,
            ).expect("write to String");
        }
        pack.truncate(pack.trim_end_matches(python_space).len());
        pack.push('\n');
    }
    Ok(MemoryContext {
        pack,
        hit_count: hits.len(),
        entry_count,
        writes_performed: false,
    })
}
