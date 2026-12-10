//! Importing existing notes: what the server answers, and what the page
//! decides before sending anything (see `docs/import.md`).

use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct ImportBrain {
    pub id: String,
    pub slug: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct ImportFailure {
    pub code: String,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct SkippedFile {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct RenamedFile {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct ImportReport {
    pub imported: usize,
    pub skipped: usize,
    pub renamed: usize,
    pub links_rewritten: usize,
    pub links_left: usize,
    pub notion: bool,
    /// The folder of the brain the files went to.
    pub folder: String,
    pub skipped_reasons: BTreeMap<String, usize>,
    pub skipped_files: Vec<SkippedFile>,
    pub renamed_files: Vec<RenamedFile>,
    pub links_left_in: Vec<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct ImportStatus {
    pub id: String,
    /// `open`, `running`, `done` or `failed`.
    pub state: String,
    pub total: usize,
    pub done: usize,
    pub brain: Option<ImportBrain>,
    /// Positions of the files to send, in the list that was announced.
    pub upload: Vec<usize>,
    pub error: Option<ImportFailure>,
    pub report: Option<ImportReport>,
}

impl ImportStatus {
    pub fn is_over(&self) -> bool {
        self.state == "done" || self.state == "failed"
    }
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct ImportAnswer {
    pub import: ImportStatus,
}

/// One file of a chosen folder that is worth announcing.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedFile {
    /// Position among the files the browser handed over.
    pub picked: usize,
    /// Path below the chosen folder.
    pub path: String,
    pub size: u64,
}

/// A chosen folder, as it is announced to the server.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Listed {
    /// Name of the folder that was chosen.
    pub name: String,
    pub files: Vec<ListedFile>,
    /// Hidden files left out here: a `.git` folder can hold more files
    /// than the notes around it, and none of them is ever imported.
    pub hidden: usize,
}

/// Sorts out the files of a folder chosen in the browser. Each comes with
/// its path from the chosen folder included (`Vault/Notes/a.md`): the
/// folder gives its name to the import and leaves the paths.
pub fn list_folder(picked: &[(String, u64)]) -> Listed {
    let mut listed = Listed::default();
    for (index, (path, size)) in picked.iter().enumerate() {
        let (root, rest) = path.split_once('/').unwrap_or(("", path.as_str()));
        if listed.name.is_empty() {
            listed.name = root.to_string();
        }
        if rest.split('/').any(|segment| segment.starts_with('.')) {
            listed.hidden += 1;
        } else {
            listed.files.push(ListedFile { picked: index, path: rest.to_string(), size: *size });
        }
    }
    listed
}

pub fn is_zip(file_name: &str) -> bool {
    file_name.to_ascii_lowercase().ends_with(".zip")
}

/// The name an archive gives to its import: its own, without `.zip`.
pub fn zip_name(file_name: &str) -> String {
    if is_zip(file_name) {
        file_name[..file_name.len() - 4].to_string()
    } else {
        file_name.to_string()
    }
}

/// Translation key of the reason why a file was left out.
pub fn reason_key(reason: &str) -> &'static str {
    match reason {
        "hidden" => "ui-import-reason-hidden",
        "system" => "ui-import-reason-system",
        "unsafe-path" => "ui-import-reason-unsafe-path",
        "symlink" => "ui-import-reason-symlink",
        "encrypted" => "ui-import-reason-encrypted",
        "too-large" => "ui-import-reason-too-large",
        "invalid-name" => "ui-import-reason-invalid-name",
        "exists" => "ui-import-reason-exists",
        "identical" => "ui-import-reason-identical",
        "forbidden" => "ui-import-reason-forbidden",
        "unreadable" => "ui-import-reason-unreadable",
        "not-received" => "ui-import-reason-not-received",
        _ => "ui-import-reason-other",
    }
}

/// A size in megabytes, with one decimal ("0.1" at least for a file that
/// is not empty).
pub fn megabytes(bytes: f64) -> String {
    let mb = bytes / (1024.0 * 1024.0);
    if bytes > 0.0 && mb < 0.1 {
        "0.1".to_string()
    } else {
        format!("{mb:.1}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chosen_folder_gives_its_name_and_keeps_hidden_files_back() {
        let picked: Vec<(String, u64)> = [
            ("My vault/Home.md", 10),
            ("My vault/.obsidian/app.json", 2),
            ("My vault/Notes/Idea?.md", 5),
            ("My vault/Notes/.trash/old.md", 5),
            ("My vault/.DS_Store", 1),
            ("My vault/img/Thumbs.db", 1),
        ]
        .iter()
        .map(|(p, s)| (p.to_string(), *s))
        .collect();
        let listed = list_folder(&picked);
        assert_eq!(listed.name, "My vault");
        assert_eq!(listed.hidden, 3);
        let files: Vec<(usize, &str, u64)> =
            listed.files.iter().map(|f| (f.picked, f.path.as_str(), f.size)).collect();
        // What else is left out, and why, is for the server to say.
        assert_eq!(files, [(0, "Home.md", 10), (2, "Notes/Idea?.md", 5), (5, "img/Thumbs.db", 1)]);
        assert_eq!(list_folder(&[]), Listed::default());
    }

    #[test]
    fn archives_are_named_without_their_extension() {
        assert!(is_zip("Export.ZIP") && !is_zip("notes.tar.gz"));
        assert_eq!(zip_name("My export.zip"), "My export");
        assert_eq!(zip_name("plain"), "plain");
        assert_eq!(
            (megabytes(0.0), megabytes(10.0), megabytes(5.0 * 1024.0 * 1024.0)),
            ("0.0".into(), "0.1".into(), "5.0".into())
        );
    }

    #[test]
    fn the_answer_of_the_server_is_read() {
        let answer: ImportAnswer = serde_json::from_str(
            r#"{"import":{"id":"i1","state":"done","total":2,"done":2,
                "brain":{"id":"b","slug":"vault","name":"Vault"},
                "report":{"imported":1,"skipped":2,"renamed":1,"links_rewritten":3,"links_left":0,
                  "bytes":12,"history_entries":1,"notion":false,"folder":"",
                  "skipped_reasons":{"hidden":1,"exists":1},
                  "skipped_files":[{"path":"a.md","reason":"exists"}],
                  "renamed_files":[{"from":"b?.md","to":"b-.md"}],"links_left_in":[],"truncated":false}}}"#,
        )
        .unwrap();
        let import = answer.import;
        assert!(import.is_over() && import.upload.is_empty() && import.error.is_none());
        let report = import.report.unwrap();
        assert_eq!((report.imported, report.skipped, report.renamed), (1, 2, 1));
        assert_eq!(report.skipped_reasons["hidden"], 1);
        assert_eq!(reason_key(&report.skipped_files[0].reason), "ui-import-reason-exists");
        assert_eq!(reason_key("something new"), "ui-import-reason-other");
        let begun: ImportAnswer = serde_json::from_str(
            r#"{"import":{"id":"i2","state":"open","total":2,"done":0,"upload":[0,3]}}"#,
        )
        .unwrap();
        assert_eq!((begun.import.is_over(), begun.import.upload), (false, vec![0, 3]));
    }

    /// Every reason has its words in every language.
    #[test]
    fn reasons_are_translated() {
        for reason in [
            "hidden",
            "system",
            "unsafe-path",
            "symlink",
            "encrypted",
            "too-large",
            "invalid-name",
            "exists",
            "identical",
            "forbidden",
            "unreadable",
            "not-received",
            "",
        ] {
            assert!(memex_i18n::has(reason_key(reason)), "{reason}");
        }
    }
}
