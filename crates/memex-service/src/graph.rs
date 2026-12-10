use crate::Service;
use memex_core::{Action, Error, NotePath, Principal, Result};
use memex_search::links::Resolver;
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GraphNode {
    pub path: String,
    pub title: String,
    /// Number of links from and to this note.
    pub degree: usize,
    /// The note is archived, or replaced by another note.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GraphEdge {
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Graph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

/// Links of one note.
#[derive(Debug, Clone, Serialize, Default)]
pub struct LinkInfo {
    /// Notes this note links to (resolved, readable).
    pub outgoing: Vec<String>,
    /// Notes linking to this note.
    pub incoming: Vec<String>,
    /// Link targets that match no file.
    pub unresolved: Vec<String>,
}

/// Readable notes, resolved readable links, and unresolved `(source, target)` pairs.
type ReadableLinks = (Vec<String>, Vec<(String, String)>, Vec<(String, String)>);

fn title_of(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.strip_suffix(".md").unwrap_or(name).to_string()
}

impl Service {
    /// Resolved `(source, target)` pairs where both ends are readable, plus
    /// the readable notes themselves.
    fn readable_links(&self, p: &Principal, brain_id: &str) -> Result<ReadableLinks> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        let mut files = self.store.list_files(&brain.id)?;
        // A link is resolved among the files the caller can read, as if the
        // others did not exist. Resolving among all of them and filtering
        // afterwards would let a hidden file show through: a link that
        // should reach a readable note, and reaches nothing, says that
        // something better placed exists where the caller cannot look.
        files.retain(|f| access.can_read(&f.path));
        let resolver = Resolver::new(files.iter().map(|f| f.path.as_str()));
        let notes: Vec<String> = files
            .iter()
            .filter(|f| f.path.to_ascii_lowercase().ends_with(".md"))
            .map(|f| f.path.clone())
            .collect();
        let mut edges = Vec::new();
        let mut unresolved = Vec::new();
        for (src, target) in self.store.all_links(&brain.id)? {
            if !access.can_read(&src) {
                continue;
            }
            match resolver.resolve(&src, &target) {
                Some(dst) if dst == src => {}
                Some(dst) => edges.push((src, dst)),
                // A link to a note the caller cannot read looks exactly like
                // a link to nothing.
                None => unresolved.push((src, target)),
            }
        }
        Ok((notes, edges, unresolved))
    }

    /// The link graph of the notes the principal can read. Links to notes it
    /// cannot read are omitted entirely, so nothing leaks through titles.
    ///
    /// Archived notes and notes replaced by another are left out, with the
    /// links from and to them: see [`Service::graph_with`].
    pub fn graph(&self, p: &Principal, brain_id: &str) -> Result<Graph> {
        self.graph_with(p, brain_id, false)
    }

    /// [`Service::graph`], with the archived notes when `include_archived`
    /// is set; their nodes are marked.
    pub fn graph_with(&self, p: &Principal, brain_id: &str, include_archived: bool) -> Result<Graph> {
        let (mut notes, mut edges, _) = self.readable_links(p, brain_id)?;
        let (brain, _) = self.open_brain(p, brain_id)?;
        let archived = self.archived_notes(&brain)?;
        if !include_archived {
            notes.retain(|path| !archived.contains(path));
            edges.retain(|(a, b)| !archived.contains(a) && !archived.contains(b));
        }
        let mut degree: HashMap<&str, usize> = HashMap::new();
        let unique: BTreeSet<(&str, &str)> = edges.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        for (a, b) in &unique {
            *degree.entry(a).or_default() += 1;
            *degree.entry(b).or_default() += 1;
        }
        Ok(Graph {
            nodes: notes
                .iter()
                .map(|path| GraphNode {
                    title: title_of(path),
                    degree: degree.get(path.as_str()).copied().unwrap_or(0),
                    archived: archived.contains(path),
                    path: path.clone(),
                })
                .collect(),
            edges: unique
                .into_iter()
                .map(|(a, b)| GraphEdge { source: a.to_string(), target: b.to_string() })
                .collect(),
        })
    }

    /// Outgoing links and backlinks of one note.
    pub fn links(&self, p: &Principal, brain_id: &str, path: &str) -> Result<LinkInfo> {
        let path = NotePath::parse(path)?;
        let (_, access) = self.open_brain(p, brain_id)?;
        if !access.can(&path, Action::Read) {
            return Err(Error::not_found("file"));
        }
        let (_, edges, unresolved) = self.readable_links(p, brain_id)?;
        let mut info = LinkInfo::default();
        for (src, dst) in edges {
            if src == path.as_str() && !info.outgoing.contains(&dst) {
                info.outgoing.push(dst);
            } else if dst == path.as_str() && !info.incoming.contains(&src) {
                info.incoming.push(src);
            }
        }
        info.unresolved =
            unresolved.into_iter().filter(|(s, _)| s == path.as_str()).map(|(_, t)| t).collect();
        info.outgoing.sort();
        info.incoming.sort();
        Ok(info)
    }
}
