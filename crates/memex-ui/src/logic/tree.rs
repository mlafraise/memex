//! The explorer tree, built from the flat list returned by the API.

use super::paths;
use super::types::{Level, TreeEntry};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// One visible row of the explorer.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub depth: usize,
    pub level: Level,
    pub restricted: bool,
    pub expanded: bool,
    /// Files underneath (folders only).
    pub file_count: usize,
    /// A note that is archived or replaced by another.
    pub archived: bool,
    /// A pinned note.
    pub pinned: bool,
}

/// Adds the folders that are implied by a path but missing from the list
/// (a guest who can only see a deep folder still gets its ancestors).
pub fn with_implied_folders(mut entries: Vec<TreeEntry>) -> Vec<TreeEntry> {
    let known: HashSet<String> = entries.iter().map(|e| e.path.clone()).collect();
    let mut missing = BTreeSet::new();
    for e in &entries {
        let mut dir = paths::parent(&e.path);
        while !dir.is_empty() {
            if !known.contains(dir) {
                missing.insert(dir.to_string());
            }
            dir = paths::parent(dir);
        }
    }
    for path in missing {
        entries.push(TreeEntry { path, is_dir: true, ..Default::default() });
    }
    entries
}

fn sort_key(e: &TreeEntry) -> (bool, String, String) {
    let name = paths::file_name(&e.path);
    (!e.is_dir, name.to_lowercase(), name.to_string())
}

/// Children of every folder (`""` is the root): folders first, then files,
/// case-insensitive alphabetical order.
fn children(entries: &[TreeEntry]) -> BTreeMap<&str, Vec<&TreeEntry>> {
    let mut map: BTreeMap<&str, Vec<&TreeEntry>> = BTreeMap::new();
    for e in entries {
        map.entry(paths::parent(&e.path)).or_default().push(e);
    }
    for list in map.values_mut() {
        list.sort_by_cached_key(|e| sort_key(e));
    }
    map
}

/// Number of files inside each folder, recursively.
pub fn file_counts(entries: &[TreeEntry]) -> BTreeMap<String, usize> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for e in entries.iter().filter(|e| !e.is_dir) {
        let mut dir = paths::parent(&e.path);
        while !dir.is_empty() {
            *counts.entry(dir.to_string()).or_default() += 1;
            dir = paths::parent(dir);
        }
    }
    counts
}

/// The rows to display, depth first, hiding what is inside collapsed folders.
pub fn rows(entries: &[TreeEntry], expanded: &HashSet<String>) -> Vec<Row> {
    let map = children(entries);
    let counts = file_counts(entries);
    let mut out = Vec::new();
    fn walk(
        dir: &str,
        depth: usize,
        map: &BTreeMap<&str, Vec<&TreeEntry>>,
        counts: &BTreeMap<String, usize>,
        expanded: &HashSet<String>,
        out: &mut Vec<Row>,
    ) {
        let Some(list) = map.get(dir) else { return };
        for e in list {
            let open = e.is_dir && expanded.contains(&e.path);
            out.push(Row {
                path: e.path.clone(),
                name: if e.is_dir {
                    paths::file_name(&e.path).to_string()
                } else {
                    paths::title_of(&e.path).to_string()
                },
                is_dir: e.is_dir,
                depth,
                level: e.level,
                restricted: e.restricted,
                expanded: open,
                file_count: counts.get(&e.path).copied().unwrap_or(0),
                archived: e.archived,
                pinned: e.pinned,
            });
            if open {
                walk(&e.path, depth + 1, map, counts, expanded, out);
            }
        }
    }
    walk("", 0, &map, &counts, expanded, &mut out);
    out
}

/// Direct children of `dir`, sorted like the explorer.
pub fn list_dir<'a>(entries: &'a [TreeEntry], dir: &str) -> Vec<&'a TreeEntry> {
    let mut list: Vec<&TreeEntry> = entries.iter().filter(|e| paths::parent(&e.path) == dir).collect();
    list.sort_by_cached_key(|e| sort_key(e));
    list
}

/// Every ancestor folder of `path` (`a/b/c.md` -> `a`, `a/b`).
pub fn ancestors(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut dir = paths::parent(path);
    while !dir.is_empty() {
        out.push(dir.to_string());
        dir = paths::parent(dir);
    }
    out.reverse();
    out
}

/// The most recently changed notes inside `dir`, newest first.
pub fn recent<'a>(entries: &'a [TreeEntry], dir: &str, limit: usize) -> Vec<&'a TreeEntry> {
    let mut list: Vec<&TreeEntry> = entries
        .iter()
        .filter(|e| !e.is_dir && paths::is_markdown(&e.path) && paths::is_within(&e.path, dir))
        .collect();
    list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.path.cmp(&b.path)));
    list.truncate(limit);
    list
}

/// A name that does not exist yet in `dir`: `Untitled.md`, `Untitled 2.md`, …
pub fn free_name(entries: &[TreeEntry], dir: &str, base: &str, ext: &str) -> String {
    let taken: HashSet<String> = entries
        .iter()
        .filter(|e| paths::parent(&e.path) == dir)
        .map(|e| paths::file_name(&e.path).to_lowercase())
        .collect();
    let mut n = 1;
    loop {
        let name = if n == 1 { format!("{base}{ext}") } else { format!("{base} {n}{ext}") };
        if !taken.contains(&name.to_lowercase()) {
            return name;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, is_dir: bool) -> TreeEntry {
        TreeEntry { path: path.into(), is_dir, level: Level::Editor, ..Default::default() }
    }

    fn sample() -> Vec<TreeEntry> {
        vec![
            entry("Clients", true),
            entry("Clients/Boulangerie Martin", true),
            entry("Clients/Boulangerie Martin/brief.md", false),
            entry("Clients/Boulangerie Martin/contrat.md", false),
            entry("Clients/zeta.md", false),
            entry("Finance", true),
            entry("alpha.md", false),
            entry("Zoo.md", false),
            entry("logo.png", false),
        ]
    }

    #[test]
    fn collapsed_by_default_folders_first() {
        let rows = rows(&sample(), &HashSet::new());
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Clients", "Finance", "alpha", "logo.png", "Zoo"]);
        assert_eq!(rows[0].file_count, 3);
        assert_eq!(rows[1].file_count, 0);
        assert!(rows.iter().all(|r| r.depth == 0));
    }

    #[test]
    fn expanding_shows_children_with_depth() {
        let expanded: HashSet<String> =
            ["Clients".to_string(), "Clients/Boulangerie Martin".to_string()].into();
        let rows = rows(&sample(), &expanded);
        let shape: Vec<(usize, &str)> = rows.iter().map(|r| (r.depth, r.name.as_str())).collect();
        assert_eq!(
            shape,
            [
                (0, "Clients"),
                (1, "Boulangerie Martin"),
                (2, "brief"),
                (2, "contrat"),
                (1, "zeta"),
                (0, "Finance"),
                (0, "alpha"),
                (0, "logo.png"),
                (0, "Zoo")
            ]
        );
        assert!(rows[0].expanded && rows[1].expanded);
        // Expanding a child of a collapsed folder shows nothing more.
        let only_child: HashSet<String> = ["Clients/Boulangerie Martin".to_string()].into();
        assert_eq!(super::rows(&sample(), &only_child).len(), 5);
    }

    #[test]
    fn implied_folders_are_added() {
        let entries = with_implied_folders(vec![entry("Clients/Boulangerie Martin/brief.md", false)]);
        let mut paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        paths.sort();
        assert_eq!(paths, ["Clients", "Clients/Boulangerie Martin", "Clients/Boulangerie Martin/brief.md"]);
        assert!(entries.iter().filter(|e| e.is_dir).all(|e| e.level == Level::None));
        assert_eq!(with_implied_folders(sample()).len(), sample().len());
    }

    #[test]
    fn helpers() {
        assert_eq!(ancestors("a/b/c.md"), ["a", "a/b"]);
        assert!(ancestors("c.md").is_empty());
        let s = sample();
        assert_eq!(
            list_dir(&s, "Clients").iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
            ["Clients/Boulangerie Martin", "Clients/zeta.md"]
        );
        assert_eq!(free_name(&s, "", "alpha", ".md"), "alpha 2.md");
        assert_eq!(free_name(&s, "", "ZOO", ".md"), "ZOO 2.md");
        assert_eq!(free_name(&s, "Clients", "Untitled", ".md"), "Untitled.md");
    }

    #[test]
    fn recent_notes() {
        let mut s = sample();
        for (i, e) in s.iter_mut().enumerate() {
            e.updated_at = i as i64;
        }
        let r: Vec<&str> = recent(&s, "", 2).iter().map(|e| e.path.as_str()).collect();
        assert_eq!(r, ["Zoo.md", "alpha.md"]);
        let r: Vec<&str> = recent(&s, "Clients", 10).iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            r,
            [
                "Clients/zeta.md",
                "Clients/Boulangerie Martin/contrat.md",
                "Clients/Boulangerie Martin/brief.md"
            ]
        );
    }
}
