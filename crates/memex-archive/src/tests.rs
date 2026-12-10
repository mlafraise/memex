use super::*;

const S: &str = START_MARKER;
const E: &str = END_MARKER;

#[test]
fn a_note_without_front_matter_gets_one_and_gives_it_back() {
    let note = "# Title\n\nBody\n";
    let archived = set_archived(note, true);
    assert_eq!(archived, "---\narchived: true\n---\n# Title\n\nBody\n");
    assert!(note_state(&archived).archived);
    assert_eq!(set_archived(&archived, false), note);
    assert_eq!(set_archived(note, false), note);
}

#[test]
fn other_properties_are_left_alone() {
    let note = "---\ntags: [a, b]\naliases:\n  - x\n---\nBody\n";
    let archived = set_archived(note, true);
    assert_eq!(archived, "---\ntags: [a, b]\naliases:\n  - x\narchived: true\n---\nBody\n");
    assert_eq!(set_archived(&archived, false), note);
    // Setting twice changes nothing.
    assert_eq!(set_archived(&archived, true), archived);
    let off = "---\narchived: false\ntags: [a]\n---\nBody\n";
    assert!(!note_state(off).archived);
    assert_eq!(set_archived(off, true), "---\narchived: true\ntags: [a]\n---\nBody\n");
}

#[test]
fn the_state_is_read_from_top_level_keys_only() {
    assert!(note_state("---\narchived: Yes\n---\n").archived);
    assert!(note_state("---\r\narchived: \"true\"\r\n---\r\nBody").archived);
    assert!(!note_state("---\narchived_at: true\n---\n").archived);
    assert!(!note_state("---\nmeta:\n  archived: true\n---\n").archived);
    assert!(!note_state("archived: true\n").archived);
    // Not closed: no front matter at all.
    assert!(!note_state("---\narchived: true\nBody\n").archived);
    assert!(!note_state("---").archived);
}

#[test]
fn line_ends_of_the_note_are_kept() {
    let note = "Body\r\nMore\r\n";
    let archived = set_archived(note, true);
    assert_eq!(archived, "---\r\narchived: true\r\n---\r\nBody\r\nMore\r\n");
    assert_eq!(set_archived(&archived, false), note);
}

#[test]
fn superseded_by_is_written_as_a_wiki_link() {
    let note = "# Old\n";
    let replaced = set_superseded_by(note, Some("Clients/New plan.md"));
    assert_eq!(replaced, "---\nsuperseded_by: \"[[Clients/New plan]]\"\n---\n# Old\n");
    let state = note_state(&replaced);
    assert_eq!(state.superseded_by.as_deref(), Some("Clients/New plan"));
    assert!(state.shelved() && !state.archived);
    assert_eq!(set_superseded_by(&replaced, None), note);
    let quoted = set_superseded_by(note, Some("A \"b\".md"));
    assert_eq!(note_state(&quoted).superseded_by.as_deref(), Some("A \"b\""));
}

#[test]
fn a_pin_is_a_key_set_and_removed_like_the_others() {
    let note = "# Title\n\nBody\n";
    let pinned = set_pinned(note, true);
    assert_eq!(pinned, "---\npinned: true\n---\n# Title\n\nBody\n");
    let state = note_state(&pinned);
    assert!(state.pinned && !state.archived && !state.shelved());
    assert_eq!(set_pinned(&pinned, true), pinned);
    assert_eq!(set_pinned(&pinned, false), note);
    assert_eq!(set_pinned(note, false), note);
    let crlf = set_pinned("Body\r\n", true);
    assert_eq!(crlf, "---\r\npinned: true\r\n---\r\nBody\r\n");
    assert_eq!(set_pinned(&crlf, false), "Body\r\n");
}

#[test]
fn a_pin_lives_beside_other_properties() {
    let note = "---\ntags: [a, b]\naliases:\n  - x\n---\nBody\n";
    let pinned = set_pinned(note, true);
    assert_eq!(pinned, "---\ntags: [a, b]\naliases:\n  - x\npinned: true\n---\nBody\n");
    assert_eq!(set_pinned(&pinned, false), note);
    // Each key is read and written on its own.
    let both = set_archived(&pinned, true);
    assert_eq!(note_state(&both), NoteState { archived: true, superseded_by: None, pinned: true });
    assert_eq!(set_archived(&both, false), pinned);
    assert!(note_state(&set_pinned(&both, false)).archived);
    let off = "---\npinned: no\ntags: [a]\n---\nBody\n";
    assert!(!note_state(off).pinned);
    assert_eq!(set_pinned(off, true), "---\npinned: true\ntags: [a]\n---\nBody\n");
    // Top-level keys only, in every usual spelling of true.
    assert!(note_state("---\npinned: Yes\n---\n").pinned);
    assert!(note_state("---\r\npinned: \"true\"\r\n---\r\nBody").pinned);
    assert!(!note_state("---\npinned_at: true\n---\n").pinned);
    assert!(!note_state("---\nmeta:\n  pinned: true\n---\n").pinned);
    assert!(!note_state("pinned: true\n").pinned);
}

#[test]
fn link_values_are_read_in_every_usual_spelling() {
    assert_eq!(wiki_target("\"[[A/B|label]]\"").as_deref(), Some("A/B"));
    assert_eq!(wiki_target("[[B#Heading]]").as_deref(), Some("B"));
    assert_eq!(wiki_target("'A/B.md'").as_deref(), Some("A/B.md"));
    assert_eq!(wiki_target("\"[[]]\""), None);
    assert_eq!(wiki_target(""), None);
}

#[test]
fn a_passage_is_the_lines_between_two_markers() {
    let note = format!("one\n{S}\ntwo\nthree\n{E}\nfour\n");
    let found = passages(&note);
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].start_line, found[0].end_line), (1, 4));
    assert_eq!(&note[found[0].inner.clone()], "two\nthree\n");
    assert_eq!(visible(&note), "one\nfour\n");
    assert_eq!(visible("plain\n"), "plain\n");
}

#[test]
fn markers_in_code_blocks_and_front_matter_are_text() {
    let note = format!("---\nx: 1\n{S}\n---\n```\n{S}\ncode\n{E}\n```\ntext\n");
    assert!(passages(&note).is_empty());
    assert_eq!(visible(&note), note);
    // A passage may hold a whole code block, markers in it included.
    let note = format!("{S}\n~~~md\n{E}\n~~~\n{E}\nafter\n");
    assert_eq!(visible(&note), "after\n");
}

#[test]
fn nested_passages_count_once_and_restore_from_the_outside_in() {
    let note = format!("a\n{S}\nb\n{S}\nc\n{E}\nd\n{E}\ne\n");
    let found = passages(&note);
    assert_eq!(found.len(), 1);
    assert_eq!(visible(&note), "a\ne\n");
    let outer_gone = restore_at(&note, found[0].inner.start).unwrap();
    assert_eq!(outer_gone, format!("a\nb\n{S}\nc\n{E}\nd\ne\n"));
    assert_eq!(visible(&outer_gone), "a\nb\nd\ne\n");
    assert_eq!(restore_all(&note), "a\nb\nc\nd\ne\n");
}

#[test]
fn malformed_markers_never_hide_text() {
    // An end without a start, a start without an end.
    let stray_end = format!("a\n{E}\nb\n");
    assert!(passages(&stray_end).is_empty());
    assert_eq!(visible(&stray_end), stray_end);
    let open = format!("a\n{S}\nb\nc\n");
    assert_eq!(visible(&open), open);
    // A start left open before a well-formed passage: only the pair counts.
    let mixed = format!("{S}\na\n{S}\nb\n{E}\nc\n");
    assert_eq!(visible(&mixed), format!("{S}\na\nc\n"));
    // A code block left open inside a passage swallows the end marker.
    let fenced = format!("{S}\n```\nb\n{E}\nc\n");
    assert_eq!(visible(&fenced), fenced);
    // Whatever the markers, restoring everything only removes marker lines.
    for note in [&stray_end, &open, &mixed, &fenced] {
        let restored = restore_all(note);
        for line in note.lines().filter(|l| *l != S && *l != E) {
            assert!(restored.lines().any(|l| l == line), "{line:?} lost from {note:?}");
        }
    }
}

#[test]
fn archiving_lines_wraps_them_and_restoring_gives_the_note_back() {
    let note = "# T\n\nkeep\nold one\nold two\nkeep too\n";
    let archived = archive_lines(note, 3, 4).unwrap();
    assert_eq!(archived, format!("# T\n\nkeep\n{S}\nold one\nold two\n{E}\nkeep too\n"));
    assert_eq!(visible(&archived), "# T\n\nkeep\nkeep too\n");
    let offset = archived.find("old two").unwrap();
    assert_eq!(restore_at(&archived, offset).unwrap(), note);
    assert_eq!(restore_at(&archived, 0), None);
}

#[test]
fn the_last_line_without_a_line_end_round_trips() {
    let note = "a\nb";
    let archived = archive_lines(note, 1, 1).unwrap();
    assert_eq!(archived, format!("a\n{S}\nb\n{E}"));
    assert_eq!(restore_all(&archived), note);
    let crlf = "a\r\nb\r\n";
    let archived = archive_lines(crlf, 0, 0).unwrap();
    assert_eq!(archived, format!("{S}\r\na\r\n{E}\r\nb\r\n"));
    assert_eq!(restore_all(&archived), crlf);
}

#[test]
fn a_range_is_adjusted_to_whole_blocks() {
    // Blank lines at the ends are left out, the indentation is followed.
    let note = "- a\n\n  - b\n  - c\n\n- d\n";
    let archived = archive_lines(note, 1, 4).unwrap();
    assert_eq!(archived, format!("- a\n\n  {S}\n  - b\n  - c\n  {E}\n\n- d\n"));
    // A code block that is cut through is taken whole.
    let note = "x\n```\none\ntwo\n```\ny\n";
    let archived = archive_lines(note, 2, 2).unwrap();
    assert_eq!(archived, format!("x\n{S}\n```\none\ntwo\n```\n{E}\ny\n"));
    assert_eq!(visible(&archived), "x\ny\n");
    // So is an archived passage, which then nests.
    let note = format!("a\n{S}\nb\n{E}\nc\n");
    let archived = archive_lines(&note, 0, 2).unwrap();
    assert_eq!(visible(&archived), "c\n");
    assert_eq!(restore_all(&archived), "a\nb\nc\n");
}

#[test]
fn ranges_that_cannot_be_archived_are_refused() {
    let note = format!("---\nx: 1\n---\na\n{S}\nb\n{E}\n\n\n");
    assert_eq!(archive_lines(&note, 0, 1), Err(RangeError::FrontMatter));
    assert_eq!(archive_lines(&note, 5, 5), Err(RangeError::AlreadyArchived));
    assert_eq!(archive_lines(&note, 4, 6), Err(RangeError::AlreadyArchived));
    assert_eq!(archive_lines(&note, 7, 8), Err(RangeError::Empty));
    assert_eq!(archive_lines("", 0, 0), Err(RangeError::Empty));
    // A range starting in the front matter keeps to the body.
    let archived = archive_lines(&note, 1, 3).unwrap();
    assert!(archived.starts_with(&format!("---\nx: 1\n---\n{S}\na\n{E}\n")));
    // A stray end marker in the range would close the new passage early.
    let stray = format!("a\n{E}\nb\n");
    assert_eq!(archive_lines(&stray, 0, 2), Err(RangeError::Unbalanced));
}

#[test]
fn byte_ranges_are_widened_to_whole_lines() {
    let note = "alpha\nbeta gamma\ndelta\n";
    let at = note.find("gamma").unwrap();
    assert_eq!(archive_bytes(note, at..at + 5).unwrap(), format!("alpha\n{S}\nbeta gamma\n{E}\ndelta\n"));
    let whole = note.find("beta").unwrap()..note.len();
    assert_eq!(archive_bytes(note, whole).unwrap(), format!("alpha\n{S}\nbeta gamma\ndelta\n{E}\n"));
    assert_eq!(line_of(note, note.len()), 3);
}

/// Two people archive and edit around the same lines; whatever a line
/// merge makes of the markers, every line of text is still there.
#[test]
fn any_arrangement_of_markers_keeps_every_line() {
    let words = ["a", "b", S, E, "```", "c"];
    // Every sequence of five lines drawn from the above.
    for n in 0..words.len().pow(5) {
        let mut k = n;
        let mut note = String::new();
        for _ in 0..5 {
            note.push_str(words[k % words.len()]);
            note.push('\n');
            k /= words.len();
        }
        let shown = visible(&note);
        let restored = restore_all(&note);
        for passage in passages(&note) {
            assert!(note[passage.outer.clone()].starts_with(S), "{note:?}");
        }
        let text_lines = |s: &str| s.lines().filter(|l| *l != S && *l != E).count();
        assert_eq!(text_lines(&restored), text_lines(&note), "{note:?}");
        assert!(text_lines(&shown) <= text_lines(&note), "{note:?}");
        assert!(passages(&restored).is_empty(), "{note:?}");
    }
}

#[test]
fn a_rewrite_that_drops_archived_passages_is_noticed() {
    let old = format!("a\n{S}\nb\n{E}\nc\n{S}\nd\n{E}\n");
    assert_eq!(missing_passages(&old, "a\nc\n"), 2);
    assert_eq!(missing_passages(&old, &format!("a2\n{S}\nb\n{E}\nc\n")), 1);
    // Kept as plain text (restored by hand) counts as kept.
    assert_eq!(missing_passages(&old, "a\nb\nc\nd\n"), 0);
    assert_eq!(missing_passages("plain\n", ""), 0);
}
