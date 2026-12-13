use super::*;
use saphyr_parser::Marker;

fn span(start: usize, end: usize) -> Span {
    Span::new(Marker::new(start, 1, start), Marker::new(end, 1, end))
}

#[test]
fn multibyte_fields_keep_their_offsets_across_shared_and_adjacent_spans() {
    let text = "🧾: !!binary 0123\nréglé: yes\ncafé: off";
    let out = saved_yaml(text, Document::Snapshot).unwrap();
    assert_eq!(out, "🧾: !ozfpa-binary \"0123\"\nréglé: true\ncafé: false");
    let edits = vec![
        (span(0, 1), Target::Scalar("é".into()), "a".into()),
        (span(1, 2), Target::Scalar("日".into()), "b".into()),
    ];
    assert_eq!(apply_edits("é日", edits).unwrap(), "ab");
}

#[test]
fn resolve_only_explicitly_identified_scalar_ranges() {
    for target in [Target::Tag, Target::Styled, Target::Scalar("1".into())] {
        assert!(target.range("price").is_err());
    }
    assert!(Target::Styled.range("!!int 010").is_err());
    assert_eq!(
        Target::Scalar("010".into()).range("!!int 010").unwrap(),
        6..9
    );
}

#[test]
fn invalid_spans_and_overlapping_edits_do_not_produce_partial_records() {
    let edit = |range| (range, Target::Scalar("a".into()), Cow::Borrowed("b"));
    for edits in [
        vec![edit(span(0, 5))],
        vec![edit(span(5, 6))],
        vec![edit(span(1, 0))],
        vec![edit(span(0, 1)), edit(span(0, 1))],
        vec![edit(span(3, 4)), edit(span(0, 1))],
    ] {
        assert!(apply_edits("a: a", edits).is_err());
    }
}
