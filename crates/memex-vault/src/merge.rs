//! Three-way merge of Markdown notes.

/// Outcome of merging two edits made from a common ancestor.
#[derive(Debug, Clone, PartialEq)]
pub enum MergeOutcome {
    /// Both edits were combined without overlap.
    Clean(String),
    /// The edits overlap; the caller must keep both versions.
    Conflict,
}

/// Largest version, in bytes, that [`merge3`] merges line by line.
pub const MERGE_MAX_BYTES: usize = 1024 * 1024;

/// Largest version, in lines, that [`merge3`] merges line by line.
pub const MERGE_MAX_LINES: usize = 5_000;

/// Merges `ours` and `theirs`, both derived from `base`.
///
/// Line-based, like `git merge-file`. Line endings are normalized to `\n`
/// before merging so that a CRLF/LF difference alone never conflicts.
///
/// The time a line merge takes grows with the square of the number of lines
/// when the versions have little in common, and the caller holds the lock
/// of a brain meanwhile. So a version over [`MERGE_MAX_BYTES`] or
/// [`MERGE_MAX_LINES`] is not merged: the outcome is a conflict, and both
/// versions are kept. Notes written by people are far below both bounds.
pub fn merge3(base: &str, ours: &str, theirs: &str) -> MergeOutcome {
    if ours == theirs {
        return MergeOutcome::Clean(ours.to_string());
    }
    if base == ours {
        return MergeOutcome::Clean(theirs.to_string());
    }
    if base == theirs {
        return MergeOutcome::Clean(ours.to_string());
    }
    if [base, ours, theirs].iter().any(|version| too_large_to_merge(version)) {
        return MergeOutcome::Conflict;
    }
    let norm = |s: &str| s.replace("\r\n", "\n");
    let (b, o, t) = (norm(base), norm(ours), norm(theirs));
    match diffy::merge(&b, &o, &t) {
        Ok(merged) => MergeOutcome::Clean(merged),
        Err(_) => MergeOutcome::Conflict,
    }
}

fn too_large_to_merge(version: &str) -> bool {
    version.len() > MERGE_MAX_BYTES
        || version.bytes().filter(|b| *b == b'\n').take(MERGE_MAX_LINES + 1).count() > MERGE_MAX_LINES
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// `count` lines that appear in no other version.
    fn distinct_lines(tag: &str, count: usize) -> String {
        (0..count).map(|i| format!("{tag} line {i}\n")).collect()
    }

    #[test]
    fn versions_with_nothing_in_common_do_not_stall_the_merge() {
        // 200 000 lines per version, none shared: a line merge of these
        // takes minutes. They are kept side by side instead.
        let (base, ours, theirs) = (
            distinct_lines("base", 200_000),
            distinct_lines("ours", 200_000),
            distinct_lines("theirs", 200_000),
        );
        let started = Instant::now();
        assert_eq!(merge3(&base, &ours, &theirs), MergeOutcome::Conflict);
        assert!(started.elapsed() < Duration::from_secs(2), "took {:?}", started.elapsed());

        // One line of several megabytes is over the byte bound.
        let long = |c: char| c.to_string().repeat(MERGE_MAX_BYTES + 1);
        assert_eq!(merge3(&long('a'), &long('b'), &long('c')), MergeOutcome::Conflict);

        // The worst case that is still merged stays short.
        let at = |tag: &str| distinct_lines(tag, MERGE_MAX_LINES);
        let started = Instant::now();
        assert_eq!(merge3(&at("base"), &at("ours"), &at("theirs")), MergeOutcome::Conflict);
        assert!(started.elapsed() < Duration::from_secs(20), "took {:?}", started.elapsed());
    }

    #[test]
    fn a_long_note_still_merges() {
        // 4 000 lines (a very long note), edited at both ends.
        let base = distinct_lines("note", 4_000);
        let ours = format!("mine\n{base}");
        let theirs = format!("{base}theirs\n");
        assert_eq!(merge3(&base, &ours, &theirs), MergeOutcome::Clean(format!("mine\n{base}theirs\n")));
        // The trivial cases need no line merge and have no bound.
        let huge = distinct_lines("huge", 100_000);
        assert_eq!(merge3(&huge, &huge, "new"), MergeOutcome::Clean("new".into()));
    }

    #[test]
    fn disjoint_edits_merge() {
        let base = "# Title\n\none\n\ntwo\n\nthree\n";
        let ours = "# Title\n\none (mine)\n\ntwo\n\nthree\n";
        let theirs = "# Title\n\none\n\ntwo\n\nthree (theirs)\n";
        assert_eq!(
            merge3(base, ours, theirs),
            MergeOutcome::Clean("# Title\n\none (mine)\n\ntwo\n\nthree (theirs)\n".into())
        );
    }

    #[test]
    fn overlapping_edits_conflict() {
        assert_eq!(merge3("a\n", "b\n", "c\n"), MergeOutcome::Conflict);
    }

    #[test]
    fn trivial_cases() {
        assert_eq!(merge3("a", "a", "b"), MergeOutcome::Clean("b".into()));
        assert_eq!(merge3("a", "b", "a"), MergeOutcome::Clean("b".into()));
        assert_eq!(merge3("a", "b", "b"), MergeOutcome::Clean("b".into()));
    }

    #[test]
    fn both_append_at_different_places() {
        let base = "top\nmid\nend\n";
        let ours = "new top\ntop\nmid\nend\n";
        let theirs = "top\nmid\nend\nnew end\n";
        assert_eq!(
            merge3(base, ours, theirs),
            MergeOutcome::Clean("new top\ntop\nmid\nend\nnew end\n".into())
        );
    }
}
