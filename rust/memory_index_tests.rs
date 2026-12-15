use std::{fs, num::NonZeroUsize, path::Path};

use au_fpa_pack::{
    CompanyWorkspace, MemoryIndex, build_context_pack, build_memory_index, load_memory_index,
    render_context_pack, save_memory_index, search_memory,
};

fn limit(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap()
}

fn write(folder: &Path, name: &str, body: &str) {
    fs::write(folder.join(name), body).unwrap();
}

fn check_document_contents(index: &MemoryIndex) {
    let first = &index.entries[0];
    assert_eq!(first.path, "notes/costs.MD");
    assert_eq!(first.category, "notes");
    assert_eq!(first.title, "2026-12-01");
    assert_eq!(first.text, "# 2026-12-01\nP&L\tß 01 on On\nCafe\u{85}✅");
    assert_eq!(
        first.tokens,
        [
            "01",
            "2026-12-01",
            "cafe",
            "costs",
            "l",
            "md",
            "notes",
            "on",
            "p",
            "ss"
        ]
    );
    assert_eq!(index.entries[1].category, "on");
}

#[test]
fn memory_index_preserves_documents_and_survives_source_changes() {
    let root = tempfile::tempdir().unwrap();
    let memory = root.path().join(".fpa");
    let saved = memory.join("index.yaml");
    assert_eq!(build_memory_index(&memory).unwrap(), MemoryIndex::default());
    assert!(
        load_memory_index(&saved)
            .unwrap_err()
            .contains("memory index not found")
    );
    save_memory_index(&MemoryIndex::default(), &saved).unwrap();
    assert_eq!(load_memory_index(&saved).unwrap(), MemoryIndex::default());

    let notes = memory.join("notes");
    fs::create_dir(&notes).unwrap();
    write(
        &notes,
        "costs.MD",
        "# 2026-12-01\r\nP&L\tß 01 on On\rCafe\u{85}✅",
    );
    write(&memory, "on.yml", "# Off\nNO");
    write(&memory, "context-pack.md", "generated");
    write(&notes, "index.yaml", "generated");
    write(&memory, "facts.txt", "ignored");
    fs::write(memory.join("broken.md"), [0xff]).unwrap();
    let index = build_memory_index(&memory).unwrap();
    assert_eq!(index.entries.len(), 2);
    check_document_contents(&index);
    save_memory_index(&index, &saved).unwrap();
    assert_eq!(build_memory_index(&memory).unwrap(), index);
    write(&notes, "costs.MD", "a later period");
    let frozen = load_memory_index(&saved).unwrap();
    assert_eq!(frozen, index);
    assert_ne!(build_memory_index(&memory).unwrap(), frozen);
    let hits = search_memory(&frozen, "P&L on", &["notes".into()], limit(8));
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].score, 1.);
    assert_eq!(hits[0].excerpt, "# 2026-12-01 P&L ß 01 on On Cafe ✅");
}

#[test]
fn memory_index_uses_platform_path_order_but_search_ties_use_original_spelling() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("a")).unwrap();
    for name in ["a.md", "Z.md", "a/note.md"] {
        write(root.path(), name, "# Cash");
    }
    let index = build_memory_index(root.path()).unwrap();
    let expected = if cfg!(windows) {
        ["a/note.md", "a.md", "Z.md"]
    } else {
        ["Z.md", "a/note.md", "a.md"]
    };
    assert_eq!(
        index
            .entries
            .iter()
            .map(|e| e.path.as_str())
            .collect::<Vec<_>>(),
        expected
    );
    let hits = search_memory(&index, "cash", &[], limit(3));
    assert_eq!(
        hits.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(),
        ["Z.md", "a.md", "a/note.md"]
    );
}

#[test]
fn memory_index_fallback_titles_follow_python_unicode_titlecase() {
    let root = tempfile::tempdir().unwrap();
    let stem = "ǆ-ǉ-ǌ-ǳ-ქ-ᾀ-ᾳ-ῃ-ῳ-ŉ-ᾲ-ᾴ-ᾷ-ῂ-ῄ-ῇ-ῲ-ῴ-ῷ-ß-ﬀ";
    write(root.path(), &format!("{stem}.md"), "No heading");
    let title = build_memory_index(root.path())
        .unwrap()
        .entries
        .remove(0)
        .title;
    assert_eq!(title, "ǅ ǈ ǋ ǲ ქ ᾈ ᾼ ῌ ῼ ʼN Ὰͅ Άͅ ᾼ͂ Ὴͅ Ήͅ ῌ͂ Ὼͅ Ώͅ ῼ͂ Ss Ff");
}

#[test]
fn memory_index_reports_non_directory_and_unreadable_destinations() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("note.md");
    write(root.path(), "note.md", "preserve");
    assert!(build_memory_index(&path).is_err());
    assert!(load_memory_index(root.path()).is_err());
    assert!(save_memory_index(&MemoryIndex::default(), &path.join("index.yaml")).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), "preserve");
}

#[cfg(unix)]
#[test]
fn memory_index_ignores_links_and_non_utf8_names_and_keeps_link_targets_intact() {
    use std::{
        ffi::OsStr,
        os::unix::{ffi::OsStrExt, fs::symlink},
    };
    let root = tempfile::tempdir().unwrap();
    let memory = root.path().join(".fpa");
    fs::create_dir(&memory).unwrap();
    write(root.path(), "original.md", "Outside the memory directory");
    write(&memory, "rent.md", "Inside");
    let source = root.path().join("original.md");
    symlink(&source, memory.join("linked.md")).unwrap();
    symlink(&source, memory.join("index.yaml")).unwrap();
    fs::write(memory.join(OsStr::from_bytes(b"bad\xff.md")), "Skip").unwrap();
    let index = build_memory_index(&memory).unwrap();
    assert_eq!(index.entries.len(), 1);
    assert_eq!(index.entries[0].path, "rent.md");
    assert!(save_memory_index(&index, &memory.join("index.yaml")).is_err());
    assert_eq!(
        fs::read_to_string(source).unwrap(),
        "Outside the memory directory"
    );
}

#[test]
fn memory_index_reads_python_defaults_and_preserves_explicit_tokens() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("index.yaml");
    write(
        root.path(),
        "index.yaml",
        "entries:\n- path: rent.md\n  category: rent\n  title: Rent\n  text: Rent\n  tokens: [rent, rent]\n- path: costs.md\n  category: costs\n  title: Rent\n  text: Rent\n",
    );
    let index = load_memory_index(&file).unwrap();
    assert_eq!(index.schema_version, 1);
    assert!(index.entries[1].tokens.is_empty());
    let hits = search_memory(&index, "rent", &[], limit(1));
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].score, 1.75);
    save_memory_index(&index, &file).unwrap();
    assert_eq!(load_memory_index(&file).unwrap(), index);
    for invalid in [
        "[]",
        "[1, []]",
        "entries: [[note.md, rent, Rent, Rent, [rent]]]",
        "entries: false",
        "entries: [{}]",
        "schema_version: nope",
        "[",
    ] {
        write(root.path(), "index.yaml", invalid);
        assert!(load_memory_index(&file).is_err(), "{invalid}");
    }
}

#[test]
fn memory_search_and_streaming_use_the_same_ranking_and_limit() {
    let root = tempfile::tempdir().unwrap();
    let memory = root.path().join(".fpa");
    fs::create_dir(&memory).unwrap();
    for i in (0..31).rev() {
        write(&memory, &format!("note-{i:02}.md"), "# Cash\nRent ratified");
    }
    write(&memory, "cash.md", "# Cash\nCash rent");
    write(&memory, "rent.md", "# Rent\nCash");
    let workspace = CompanyWorkspace::open(root.path()).unwrap().unwrap();
    let index = build_memory_index(&memory).unwrap();
    let hits = search_memory(&index, "cash rent", &[], limit(4));
    assert_eq!(
        hits.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(),
        ["cash.md", "rent.md", "note-00.md", "note-01.md"]
    );
    for query in ["cash rent", "CASH cash note-04", "...", "absent"] {
        for max in [1, 4, 8, 32, usize::MAX] {
            let hits = search_memory(&index, query, &[], limit(max));
            let actual = workspace.context_pack(query, &[], limit(max)).unwrap();
            assert_eq!(actual.entry_count, 33);
            assert!(!actual.writes_performed);
            assert_eq!(actual.hit_count, hits.len());
            assert_eq!(actual.pack, render_context_pack(query, &hits));
            assert_eq!(
                actual.pack,
                build_context_pack(&index, query, &[], limit(max))
            );
        }
    }
    assert!(!memory.join("index.yaml").exists());
}

#[test]
fn memory_excerpts_use_scalar_counts_and_collapse_python_whitespace() {
    let root = tempfile::tempdir().unwrap();
    let prefix = "€".repeat(316);
    for (suffix, expected) in [
        (" A🧾B", " A🧾B"),
        (" A🧾BC", "..."),
        ("Z      XY", "Z XY"),
        ("Z\u{1f}XYZ", "Z..."),
    ] {
        write(root.path(), "rent.md", &format!("\t{prefix}{suffix}\u{a0}"));
        let index = build_memory_index(root.path()).unwrap();
        let hits = search_memory(&index, "rent", &[], limit(1));
        assert_eq!(hits[0].excerpt, format!("{prefix}{expected}"));
    }
}
