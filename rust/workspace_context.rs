//! Retrieve bounded, source-linked context from canonical workspace files.

use std::{collections::HashSet, fmt::Write as _, num::NonZeroUsize, sync::LazyLock};

use cap_std::fs::Dir;
use caseless::default_case_fold_str;
use regex::Regex;
use serde::Serialize;
use unicode_general_category::{GeneralCategory, get_general_category};

use crate::workspace_index::{MemoryIndex, visit};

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

/// One ranked excerpt linked to its source document.
#[derive(Debug, PartialEq, Serialize)]
pub struct MemoryHit {
    pub path: String,
    pub category: String,
    pub title: String,
    pub excerpt: String,
    pub score: f64,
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
            push_title_expansion(title, ch);
            return;
        }
    };
    title.push(char::from_u32(mapped).expect("valid titlecase mapping"));
}

fn push_title_expansion(title: &mut String, ch: char) {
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
}

pub(super) fn title(stem: &str, text: &str) -> String {
    text.split([
        '\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}',
        '\u{2029}',
    ])
    .find_map(|line| {
        line.strip_prefix("# ")
            .map(|heading| heading.trim_matches(python_space).to_owned())
    })
    .unwrap_or_else(|| title_case(&stem.replace(['-', '_'], " ")))
}

/// Render previously ranked results in the Python workbench's Markdown format.
pub fn render_context_pack(task: &str, hits: &[MemoryHit]) -> String {
    let mut pack = format!(
        "# Task Memory Pack\n\n**Task:** {task}\n\n> Rebuildable retrieval output. Canonical memory remains in the linked files.\n\n"
    );
    if hits.is_empty() {
        pack.push_str("No relevant memory found.\n");
    } else {
        for hit in hits {
            writeln!(pack, "## {}\n\n- **Source:** `{}`\n- **Category:** `{}`\n- **Relevance:** {:.3}\n- **Excerpt:** {}\n",
                hit.title, hit.path, hit.category, hit.score, hit.excerpt,
            ).expect("write to String");
        }
        pack.truncate(pack.trim_end_matches(python_space).len());
        pack.push('\n');
    }
    pack
}

fn words(folded: &str) -> impl Iterator<Item = &str> {
    TOKEN.find_iter(folded).map(|term| term.as_str())
}

pub(super) fn entry_tokens(path: &str, text: &str) -> Vec<String> {
    let path = default_case_fold_str(path);
    let text = default_case_fold_str(text);
    let unique: HashSet<_> = words(&path).chain(words(&text)).collect();
    let mut tokens: Vec<_> = unique.into_iter().map(str::to_owned).collect();
    tokens.sort_unstable();
    tokens
}

fn excerpt(text: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    let mut length = 0;
    for ch in text.chars() {
        if python_space(ch) {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            length += 1;
            space = false;
        }
        length += 1;
        if length > 320 {
            let (cut, _) = out
                .char_indices()
                .nth(317)
                .expect("at least 320 characters");
            out.truncate(out[..cut].trim_end().len());
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

struct Search<'a> {
    query: HashSet<String>,
    query_sorted: Vec<String>,
    categories: &'a [String],
    limit: usize,
    hits: Vec<MemoryHit>,
}

impl<'a> Search<'a> {
    fn new(task: &str, categories: &'a [String], limit: NonZeroUsize) -> Self {
        let mut query_sorted: Vec<String> = words(&default_case_fold_str(task))
            .map(str::to_owned)
            .collect();
        query_sorted.sort_unstable();
        query_sorted.dedup();
        let query = if query_sorted.len() > 64 {
            query_sorted.iter().cloned().collect()
        } else {
            HashSet::new()
        };
        Self {
            query,
            query_sorted,
            categories,
            limit: limit.get(),
            hits: Vec::new(),
        }
    }

    fn includes(&self, category: &str) -> bool {
        !self.query_sorted.is_empty()
            && (self.categories.is_empty() || self.categories.iter().any(|item| item == category))
    }

    fn overlap<'b>(&self, terms: impl Iterator<Item = &'b str>) -> usize {
        if self.query_sorted.len() <= 64 {
            let mut matched = 0_u64;
            for term in terms {
                if let Ok(index) = self.query_sorted.binary_search_by(|q| q.as_str().cmp(term)) {
                    matched |= 1_u64 << index;
                    if matched.count_ones() as usize == self.query_sorted.len() {
                        break;
                    }
                }
            }
            matched.count_ones() as usize
        } else {
            terms
                .filter(|term| self.query.contains(*term))
                .collect::<HashSet<_>>()
                .len()
        }
    }

    fn sorted_overlap(&self, tokens: &[String]) -> usize {
        if self.query_sorted.len() * 16 < tokens.len() && tokens.is_sorted() {
            self.query_sorted
                .iter()
                .filter(|term| {
                    tokens
                        .binary_search_by(|token| token.as_str().cmp(term.as_str()))
                        .is_ok()
                })
                .count()
        } else {
            self.overlap(tokens.iter().map(String::as_str))
        }
    }

    fn add(&mut self, path: &str, category: &str, title: &str, text: &str, overlap: usize) {
        let score = overlap as f64 / self.query_sorted.len() as f64
            + 0.5 * self.overlap(words(&default_case_fold_str(title))) as f64
            + 0.25 * self.overlap(words(&default_case_fold_str(path))) as f64;
        self.hits.push(MemoryHit {
            path: path.into(),
            category: category.into(),
            title: title.into(),
            excerpt: excerpt(text),
            score,
        });
        // Keep only the best batch between scans. Never reserve a caller-supplied limit.
        if self.hits.len() == self.limit.saturating_mul(2) {
            self.rank();
        }
    }

    fn rank(&mut self) {
        self.hits
            .sort_by(|a, b| b.score.total_cmp(&a.score).then(a.path.cmp(&b.path)));
        self.hits.truncate(self.limit);
    }
}

/// Search an index without opening its source files. Empty categories select all entries.
pub fn search_memory(
    index: &MemoryIndex,
    query: &str,
    categories: &[String],
    limit: NonZeroUsize,
) -> Vec<MemoryHit> {
    let mut search = Search::new(query, categories, limit);
    for entry in &index.entries {
        if search.includes(&entry.category) {
            let overlap = search.sorted_overlap(&entry.tokens);
            if overlap != 0 {
                search.add(
                    &entry.path,
                    &entry.category,
                    &entry.title,
                    &entry.text,
                    overlap,
                );
            }
        }
    }
    search.rank();
    search.hits
}

/// Build a Markdown context pack from a snapshot without reading or writing files.
pub fn build_context_pack(
    index: &MemoryIndex,
    task: &str,
    categories: &[String],
    limit: NonZeroUsize,
) -> String {
    render_context_pack(task, &search_memory(index, task, categories, limit))
}

pub(crate) fn context_pack(
    memory: &Dir,
    task: &str,
    categories: &[String],
    limit: NonZeroUsize,
) -> Result<MemoryContext, String> {
    let mut search = Search::new(task, categories, limit);
    let entry_count = visit(memory, |path, category, stem, text| {
        if search.includes(category) {
            let path_terms = default_case_fold_str(&path);
            let body = default_case_fold_str(&text);
            let overlap = search.overlap(words(&path_terms).chain(words(&body)));
            if overlap != 0 {
                search.add(&path, category, &title(stem, &text), &text, overlap);
            }
        }
    })?;
    search.rank();
    Ok(MemoryContext {
        pack: render_context_pack(task, &search.hits),
        hit_count: search.hits.len(),
        entry_count,
        writes_performed: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_overlap(query: &str, tokens: &[String]) -> usize {
        let folded = default_case_fold_str(query);
        let set: HashSet<_> = words(&folded).collect();
        tokens
            .iter()
            .filter(|token| set.contains(token.as_str()))
            .collect::<HashSet<_>>()
            .len()
    }

    #[test]
    fn sorted_overlap_matches_reference_for_sorted_unsorted_and_large_queries() {
        let limit = NonZeroUsize::new(5).unwrap();
        let mut sorted: Vec<String> = (0..64).map(|i| format!("term{i:02}")).collect();
        sorted.push("term05".into());
        sorted.sort();
        let unsorted: Vec<String> = (0..64)
            .rev()
            .map(|i| format!("term{i:02}"))
            .chain(["term05".into()])
            .collect();
        let small = Search::new("term05 term39 missing", &[], limit);
        assert_eq!(
            small.sorted_overlap(&sorted),
            reference_overlap("term05 term39 missing", &sorted)
        );
        assert_eq!(
            small.sorted_overlap(&unsorted),
            reference_overlap("term05 term39 missing", &unsorted)
        );
        assert_eq!(
            small.sorted_overlap(&sorted[..4]),
            reference_overlap("term05 term39 missing", &sorted[..4])
        );
        let hit_all = Search::new("term05 term39", &[], limit);
        assert_eq!(hit_all.sorted_overlap(&unsorted), 2);

        let large_query: String = (0..70)
            .map(|i| format!("term{i:02}"))
            .collect::<Vec<_>>()
            .join(" ");
        let large = Search::new(&large_query, &[], limit);
        assert_eq!(
            large.sorted_overlap(&sorted),
            reference_overlap(&large_query, &sorted)
        );
        assert_eq!(
            large.sorted_overlap(&unsorted),
            reference_overlap(&large_query, &unsorted)
        );
    }
}
