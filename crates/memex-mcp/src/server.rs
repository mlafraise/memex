//! The MCP server handler: server info and the tools.
//!
//! Every tool is a thin adapter over [`Service`]: it resolves the caller from
//! the HTTP request, runs the (blocking) service call on the blocking pool and
//! turns the outcome into a tool result. Failures of the service are returned
//! as *tool errors* (`isError: true`) so the model can read them and react.

use axum::http::request::Parts;
use memex_core::{Error, ErrorKind, Principal};
use memex_service::retrieve::{self, estimate_tokens, RetrieveOptions};
use memex_service::{PassageSelector, Service, WriteMode, WriteOutcome};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, InitializeRequestParams, InitializeResult,
    ServerCapabilities, ServerConfig,
};
use rmcp::schemars::JsonSchema;
use rmcp::service::RequestContext;
use rmcp::{tool, tool_handler, tool_router, ErrorData, RoleServer, ServerHandler};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

/// Notes larger than this are not returned by `read_note`.
const MAX_READ_BYTES: usize = 1024 * 1024;

/// Path of the profile note of a brain: who the brain is about and how its
/// owner wants assistants to work. An ordinary note, created by the user.
pub(crate) const PROFILE_PATH: &str = "Profile.md";

/// Sent to every client in the `initialize` result, and paid for in tokens in
/// every conversation: keep it short.
const INSTRUCTIONS: &str = "\
Memex is the user's long-term memory: Markdown notes in \"brains\" (folder trees), limited to what \
the user shared with you.

Recall: before answering anything that may depend on the user's context, projects or past decisions, \
call `list_brains`, read each `profile` note it lists (who the user is, their preferences), then \
`search` the relevant brain.

Remember: when a decision, preference, fact or outcome is worth keeping, save it in the brain and \
folder where it belongs. Search first and update the existing note (`edit_note`, `append_note`) \
rather than creating a duplicate. Link related notes with [[wiki links]].

Outdated notes: use `archive_note`, with `superseded_by` when a newer note replaces it, rather than \
deleting. Pin a note (`pinned: true`) only when the user asks or says it is permanent; never unpin, \
archive or delete a pinned note on your own.

Some folders may be read-only: if a write is refused, tell the user instead of retrying.";

/// The same for a connection approved without write access.
const READ_ONLY_INSTRUCTIONS: &str = "\
Memex is the user's long-term memory: Markdown notes in \"brains\" (folder trees), limited to what \
the user shared with you.

Recall: before answering anything that may depend on the user's context, projects or past decisions, \
call `list_brains`, read each `profile` note it lists (who the user is, their preferences), then \
`search` the relevant brain.

This connection is read-only: do not call the writing tools. When something is worth remembering, \
tell the user so that they can save it.";

/// Why a tool call failed, as reported to the model.
enum Failure {
    /// The service refused or failed.
    Service(Error),
    /// The tool itself rejected the call (bad argument, no match, …).
    Tool(String),
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Failure::Service(e)
    }
}

fn fail<T>(message: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::Tool(message.into()))
}

type ToolResult = Result<CallToolResult, ErrorData>;

/// Refuses a change of text that would undo the pin of a note in passing:
/// drop `pinned: true` from its front matter, or archive it.
fn keeps_pin(path: &str, old: &str, new: &str) -> Result<(), Failure> {
    let now = memex_archive::note_state(new);
    if memex_archive::note_state(old).pinned && (!now.pinned || now.shelved()) {
        return fail(format!(
            "error-pinned: {path} is pinned: the user asked never to forget it. Nothing was written. Keep `pinned: true` in its front matter and do not archive it; to unpin it at the user's request, call `archive_note` with `pinned: false`."
        ));
    }
    Ok(())
}

/// MCP handler shared by all requests (one cheap clone per request).
#[derive(Clone)]
pub(crate) struct MemexServer {
    service: Arc<Service>,
    tool_router: Arc<ToolRouter<Self>>,
}

impl MemexServer {
    pub(crate) fn new(service: Arc<Service>) -> Self {
        Self { service, tool_router: Arc::new(Self::tool_router()) }
    }

    /// Runs `work` on the blocking pool with the caller's principal and turns
    /// its outcome into a tool result.
    async fn run<F>(&self, context: &RequestContext<RoleServer>, work: F) -> ToolResult
    where
        F: FnOnce(&Service, &Principal) -> Result<Value, Failure> + Send + 'static,
    {
        let principal = principal(context)
            .cloned()
            .ok_or_else(|| ErrorData::invalid_request("unauthenticated request", None))?;
        let service = self.service.clone();
        let outcome = tokio::task::spawn_blocking(move || work(&service, &principal))
            .await
            .map_err(|e| ErrorData::internal_error(format!("tool execution failed: {e}"), None))?;
        Ok(match outcome {
            Ok(value) => CallToolResult::structured(value),
            Err(failure) => CallToolResult::error(vec![ContentBlock::text(describe(failure))]),
        })
    }
}

/// The caller of a request. The auth middleware stored it in the HTTP request
/// extensions; rmcp hands the request parts over to the handler.
fn principal(context: &RequestContext<RoleServer>) -> Option<&Principal> {
    context.extensions.get::<Parts>().and_then(|parts| parts.extensions.get::<Principal>())
}

/// Text shown to the model for a failed call.
fn describe(failure: Failure) -> String {
    match failure {
        Failure::Tool(message) => message,
        Failure::Service(e) => match e.kind {
            ErrorKind::Internal => {
                // Internal details (paths, SQL) are for the server log only.
                tracing::error!("mcp tool failed: {}", e.message);
                "error-internal: the server failed to process this request".to_string()
            }
            ErrorKind::Conflict if e.code == "error-conflict" => format!(
                "{}: {}. Nothing was written: read the note again and redo your change on its current content.",
                e.code, e.message
            ),
            _ => format!("{}: {}", e.code, e.message),
        },
    }
}

// ----- parameters ------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ListDirectoryParams {
    /// Brain id or slug, as returned by `list_brains`.
    brain: String,
    /// Folder to list, relative to the brain root (for example `Clients/Martin`). Omit or pass an
    /// empty string for the root.
    #[serde(default)]
    path: Option<String>,
    /// When true, list everything below the folder, at any depth. Default: false (direct children
    /// only).
    #[serde(default)]
    recursive: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct CreateBrainParams {
    /// Name of the new brain, as people will see it (for example
    /// `Agency`). Its slug is derived from it.
    name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct PathParams {
    /// Brain id or slug, as returned by `list_brains`.
    brain: String,
    /// Path relative to the brain root, with `/` as separator (for example
    /// `Clients/Martin/brief.md`).
    path: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ReadNoteParams {
    /// Brain id or slug, as returned by `list_brains`.
    brain: String,
    /// Path of the note relative to the brain root (for example `Clients/Martin/brief.md`).
    path: String,
    /// When true, return the headings of the note with their sizes instead of its content.
    #[serde(default)]
    outline: Option<bool>,
    /// Return only the section under this heading (with its sub-sections): a heading title, or a
    /// path such as `Travel > Expenses` when several headings share the title.
    #[serde(default)]
    section: Option<String>,
    /// When true, also return the archived passages of the note, between their marker lines.
    /// Default: false.
    #[serde(default)]
    include_archived: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ArchiveNoteParams {
    /// Brain id or slug, as returned by `list_brains`.
    brain: String,
    /// Path of the note relative to the brain root (for example `Clients/Martin/brief.md`).
    path: String,
    /// True to archive (the default), false to restore.
    #[serde(default)]
    archived: Option<bool>,
    /// Instead of archiving: true to pin the note (the user asked never to forget it), false to
    /// unpin it. A pinned note cannot be archived or superseded. Pass it alone, with `brain` and
    /// `path`.
    #[serde(default)]
    pinned: Option<bool>,
    /// Path of the note of the same brain that replaces this one. Whoever reads the old note is
    /// pointed to it. Restoring the note removes the mark.
    #[serde(default)]
    superseded_by: Option<String>,
    /// Act on one section instead of the whole note: a heading title, or a path such as
    /// `Travel > Expenses`. The section is archived with its sub-sections.
    #[serde(default)]
    section: Option<String>,
    /// Act on a passage instead of the whole note: exact text that occurs once in the note. The
    /// lines holding it are archived; to restore, any text of the archived passage will do.
    #[serde(default)]
    text: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct WriteNoteParams {
    /// Brain id or slug, as returned by `list_brains`.
    brain: String,
    /// Path of the note relative to the brain root (for example `Clients/Martin/brief.md`).
    /// Missing parent folders are created.
    path: String,
    /// The full new content of the note (Markdown).
    content: String,
    /// Hash of the version you read (from `read_note`). When given, the write only succeeds if
    /// the note still has that hash; otherwise a conflict error is returned and nothing is
    /// written. Omit to create a new note or to overwrite unconditionally.
    #[serde(default)]
    expected_hash: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct EditNoteParams {
    /// Brain id or slug, as returned by `list_brains`.
    brain: String,
    /// Path of the note relative to the brain root.
    path: String,
    /// Exact text to find in the note (case and whitespace sensitive). It must occur exactly
    /// once unless `replace_all` is true; include enough surrounding context to make it unique.
    old_text: String,
    /// Text that replaces `old_text`. May be empty to delete the text.
    new_text: String,
    /// Replace every occurrence of `old_text` instead of requiring a single one. Default: false.
    #[serde(default)]
    replace_all: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct AppendNoteParams {
    /// Brain id or slug, as returned by `list_brains`.
    brain: String,
    /// Path of the note relative to the brain root. The note is created if it does not exist.
    path: String,
    /// Markdown to add at the end of the note. A line break is inserted before it when the note
    /// does not already end with one.
    content: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct MoveParams {
    /// Brain id or slug, as returned by `list_brains`.
    brain: String,
    /// Current path of the note or folder, relative to the brain root.
    from: String,
    /// New path, relative to the brain root. Nothing may exist there yet.
    to: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct SearchParams {
    /// Brain id or slug, as returned by `list_brains`.
    brain: String,
    /// Keywords, or a question in natural language. In `keyword` mode a note must contain every
    /// word (the last one as a prefix; `"quoted words"` as a phrase): use few, specific words.
    query: String,
    /// Maximum number of results (default 10, at most 50).
    #[serde(default)]
    limit: Option<u32>,
    /// Token budget of the results (default 2000, from 200 to 20000).
    #[serde(default)]
    max_tokens: Option<u32>,
    /// For each of the first 3 results, list up to this many notes linked to or from it (default
    /// 0, at most 5).
    #[serde(default)]
    neighbors: Option<u32>,
    /// When true, also search archived notes, notes replaced by another, and archived passages.
    /// Default: false.
    #[serde(default)]
    include_archived: Option<bool>,
    /// Only search this folder and its sub-folders, for example `Clients/Martin`.
    #[serde(default)]
    folder: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct RecentChangesParams {
    /// Brain id or slug, as returned by `list_brains`.
    brain: String,
    /// Maximum number of changes (default 20, at most 100).
    #[serde(default)]
    limit: Option<u32>,
}

// ----- tools -----------------------------------------------------------

#[tool_router]
impl MemexServer {
    #[tool(
        description = "List the brains (shared Markdown knowledge bases) you can access, with their id, slug, name, your permission level on the brain root (none, read, editor or owner; with `none` only some folders are visible) and the number of files you can read. `profile` is the path of the brain's profile note, when it has one you can read: read it before working in the brain. Call this first.",
        annotations(
            title = "List brains",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn list_brains(&self, context: RequestContext<RoleServer>) -> ToolResult {
        self.run(&context, |service, p| {
            let brains: Vec<Value> = service
                .list_brains(p)?
                .into_iter()
                .map(|b| {
                    let mut brain = json!({
                        "id": b.brain.id,
                        "slug": b.brain.slug,
                        "name": b.brain.name,
                        "level": b.level.as_str(),
                        "file_count": b.file_count,
                    });
                    // Listed only when the note exists and the caller may
                    // read it: `stat` answers "not found" otherwise.
                    if b.locked.is_none() && service.stat(p, &b.brain.id, PROFILE_PATH).is_ok() {
                        brain["profile"] = json!(PROFILE_PATH);
                    }
                    brain
                })
                .collect();
            Ok(json!({ "brains": brains }))
        })
        .await
    }

    #[tool(
        description = "Create a new, empty brain owned by the user you act for, and get read and write access to it. Only works when the user allowed it while connecting you; otherwise it answers that you do not have permission, and the user has to create the brain themselves. Returns the id, slug and name of the new brain.",
        annotations(
            title = "Create brain",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn create_brain(
        &self,
        Parameters(args): Parameters<CreateBrainParams>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.run(&context, move |service, p| {
            let brain = service.create_brain(p, &args.name)?;
            Ok(json!({ "id": brain.id, "slug": brain.slug, "name": brain.name, "level": "editor" }))
        })
        .await
    }

    #[tool(
        description = "List the folders and files under a folder of a brain. Files come with their size in bytes, content hash, last modification time and author, and your permission level on them; archived notes are marked `archived`, pinned notes `pinned`.",
        annotations(
            title = "List directory",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn list_directory(
        &self,
        Parameters(args): Parameters<ListDirectoryParams>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.run(&context, move |service, p| {
            let dir = memex_core::NotePath::parse(args.path.as_deref().unwrap_or(""))?;
            let dir = dir.as_str();
            let recursive = args.recursive.unwrap_or(false);
            let tree = service.tree(p, &args.brain)?;
            if !dir.is_empty() {
                match tree.iter().find(|e| e.path == dir) {
                    Some(e) if e.is_dir => {}
                    Some(_) => return fail(format!("error-not-a-folder: {dir} is a file, not a folder")),
                    None => return Err(Error::not_found("folder").into()),
                }
            }
            let entries: Vec<Value> = tree
                .iter()
                .filter(|e| {
                    let rest = if dir.is_empty() {
                        Some(e.path.as_str())
                    } else {
                        e.path.strip_prefix(dir).and_then(|r| r.strip_prefix('/'))
                    };
                    rest.is_some_and(|r| !r.is_empty() && (recursive || !r.contains('/')))
                })
                .map(|e| {
                    if e.is_dir {
                        json!({ "path": e.path, "type": "folder", "level": e.level.as_str() })
                    } else {
                        let mut entry = json!({
                            "path": e.path,
                            "type": "file",
                            "size": e.size,
                            "hash": e.hash,
                            "updated_at": iso8601(e.updated_at),
                            "updated_by": e.updated_by,
                            "level": e.level.as_str(),
                        });
                        if e.archived {
                            entry["archived"] = json!(true);
                        }
                        if e.pinned {
                            entry["pinned"] = json!(true);
                        }
                        entry
                    }
                })
                .collect();
            Ok(json!({ "path": dir, "entries": entries }))
        })
        .await
    }

    #[tool(
        description = "Read a note: its text, its content hash (pass it as `expected_hash` to `write_note`), and when and by whom it was last changed. For a long note, set `outline` to get only its headings with their size in tokens, then `section` to read one of them. Archived passages are left out and counted in `archived_passages` (pass `include_archived` to get them); `archived` and `superseded_by` tell when the note itself is outdated, `pinned` that the user asked never to forget it.",
        annotations(
            title = "Read note",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn read_note(
        &self,
        Parameters(args): Parameters<ReadNoteParams>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.run(&context, move |service, p| {
            let file = service.read(p, &args.brain, &args.path)?;
            let size = file.bytes.len();
            let Ok(full) = String::from_utf8(file.bytes) else {
                return fail(format!(
                    "error-binary-file: {} is a binary file ({size} bytes) and cannot be read as text",
                    file.meta.path
                ));
            };
            let is_note = is_markdown(&file.meta.path);
            let state = if is_note { memex_archive::note_state(&full) } else { Default::default() };
            let left_out = if is_note && !args.include_archived.unwrap_or(false) {
                memex_archive::passages(&full).len()
            } else {
                0
            };
            let replaced_by = match &state.superseded_by {
                Some(_) => service.superseding_note(p, &args.brain, &file.meta.path, &full)?,
                None => None,
            };
            let content = if left_out > 0 { memex_archive::visible(&full).into_owned() } else { full };
            let wanted = args.section.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let mut result = json!({
                "path": file.meta.path,
                "hash": file.meta.hash,
                "size": size,
                "updated_at": iso8601(file.meta.updated_at),
                "updated_by": file.meta.updated_by,
            });
            // A replaced note is archived as far as a reader is concerned.
            if state.shelved() {
                result["archived"] = json!(true);
                result["notice"] = json!("This note is archived: it may be outdated.");
            }
            if state.pinned {
                result["pinned"] = json!(true);
            }
            if let Some(by) = replaced_by {
                result["superseded_by"] = json!(by);
                result["notice"] =
                    json!(format!("This note is outdated: it was replaced by {by}. Read that note instead."));
            }
            if left_out > 0 {
                result["archived_passages"] = json!(left_out);
                result["archived_notice"] = json!(format!(
                    "{left_out} archived passage(s) of this note were left out. Pass `include_archived` to read them; change the note with `edit_note` or `append_note`, not `write_note`."
                ));
            }
            if args.outline.unwrap_or(false) {
                if wanted.is_some() {
                    return fail("error-invalid: pass `outline` or `section`, not both");
                }
                let headings: Vec<Value> = retrieve::outline(&content)
                    .iter()
                    .map(|h| {
                        json!({
                            "level": h.level,
                            "heading": h.path.last(),
                            "tokens": estimate_tokens(&content[h.range.clone()]),
                        })
                    })
                    .collect();
                result["tokens"] = json!(estimate_tokens(&content));
                result["outline"] = json!(headings);
                return Ok(result);
            }
            let text = match wanted {
                Some(wanted) => {
                    let headings = retrieve::outline(&content);
                    let found = retrieve::find_sections(&headings, wanted);
                    let Some(first) = found.first() else {
                        return fail(format!(
                            "error-no-section: no heading of {} matches `{wanted}`. Call `read_note` with `outline` set to list its headings.",
                            file.meta.path
                        ));
                    };
                    result["section"] = json!(first.path.join(" > "));
                    if found.len() > 1 {
                        // The first one is returned; the caller can ask for another by its path.
                        let others: Vec<String> = found[1..].iter().map(|h| h.path.join(" > ")).collect();
                        result["other_matches"] = json!(others);
                    }
                    &content[first.range.clone()]
                }
                None => content.as_str(),
            };
            if text.len() > MAX_READ_BYTES {
                return fail(format!(
                    "error-too-large: {} is too large to read in one call ({} bytes, the limit is {MAX_READ_BYTES}). Call `read_note` with `outline` set, then read one `section`, or use `search` to find the relevant passages.",
                    file.meta.path,
                    text.len()
                ));
            }
            result["content"] = json!(text);
            Ok(result)
        })
        .await
    }

    #[tool(
        description = "Create a note or replace its whole content. For small changes to an existing note prefer `edit_note` or `append_note`. Pass `expected_hash` (from `read_note`) when replacing a note so that a concurrent edit is not overwritten. Returns the new hash and whether the note was created, updated or left unchanged.",
        annotations(
            title = "Write note",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn write_note(
        &self,
        Parameters(args): Parameters<WriteNoteParams>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.run(&context, move |service, p| {
            let existed = match service.stat(p, &args.brain, &args.path) {
                Ok(_) => true,
                Err(e) if e.kind == ErrorKind::NotFound => false,
                Err(e) => return Err(e.into()),
            };
            let mode = match args.expected_hash.filter(|h| !h.trim().is_empty()) {
                Some(hash) => WriteMode::IfMatch(hash.trim().to_string()),
                None if existed => WriteMode::Overwrite,
                // Should someone create the note at this very moment, fail
                // rather than silently replace their version.
                None => WriteMode::Create,
            };
            if existed && is_markdown(&args.path) {
                // `read_note` leaves archived passages out: a rewrite made
                // from what it returned would delete them without a word.
                let current = service.read(p, &args.brain, &args.path)?;
                let lost = std::str::from_utf8(&current.bytes)
                    .map_or(0, |old| memex_archive::missing_passages(old, &args.content));
                if lost > 0 {
                    return fail(format!(
                        "error-archived-passages: this would delete {lost} archived passage(s) of {} that `read_note` left out. Nothing was written. Change the note with `edit_note` or `append_note`, or read it with `include_archived` and keep the passages between their marker lines; to remove one for good, restore it first with `archive_note`.",
                        current.meta.path
                    ));
                }
                if let Ok(old) = std::str::from_utf8(&current.bytes) {
                    keeps_pin(&current.meta.path, old, &args.content)?;
                }
            }
            let outcome = service.write(p, &args.brain, &args.path, args.content.into_bytes(), mode)?;
            Ok(written(&outcome, if existed { "updated" } else { "created" }))
        })
        .await
    }

    #[tool(
        description = "Edit a note by replacing an exact piece of text with another. `old_text` must match exactly and occur once (or set `replace_all`). This is the preferred way to change part of a note: it never touches the rest and is safe against concurrent edits.",
        annotations(
            title = "Edit note",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn edit_note(
        &self,
        Parameters(args): Parameters<EditNoteParams>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.run(&context, move |service, p| {
            if args.old_text.is_empty() {
                return fail("error-invalid: old_text must not be empty");
            }
            let replace_all = args.replace_all.unwrap_or(false);
            retry_on_conflict(|| {
                let file = service.read(p, &args.brain, &args.path)?;
                let size = file.bytes.len();
                let Ok(text) = String::from_utf8(file.bytes) else {
                    return fail(format!(
                        "error-binary-file: {} is a binary file ({size} bytes) and cannot be edited as text",
                        file.meta.path
                    ));
                };
                let count = text.matches(args.old_text.as_str()).count();
                if count == 0 {
                    return fail(format!(
                        "error-no-match: old_text was not found in {}. It must match the note exactly, including whitespace and line breaks; read the note again to copy the exact text.",
                        file.meta.path
                    ));
                }
                if count > 1 && !replace_all {
                    return fail(format!(
                        "error-ambiguous-match: old_text occurs {count} times in {}. Add surrounding context to make it unique, or set replace_all to true.",
                        file.meta.path
                    ));
                }
                let edited = text.replace(args.old_text.as_str(), &args.new_text);
                if is_markdown(&file.meta.path) {
                    keeps_pin(&file.meta.path, &text, &edited)?;
                }
                let outcome = service.write(
                    p,
                    &args.brain,
                    &args.path,
                    edited.into_bytes(),
                    WriteMode::IfMatch(file.meta.hash),
                )?;
                let mut result = written(&outcome, "updated");
                result["replacements"] = json!(count);
                Ok(result)
            })
        })
        .await
    }

    #[tool(
        description = "Append Markdown at the end of a note, creating the note if it does not exist. Use it for logs, journals and lists that only grow.",
        annotations(
            title = "Append to note",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn append_note(
        &self,
        Parameters(args): Parameters<AppendNoteParams>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.run(&context, move |service, p| {
            retry_on_conflict(|| {
                let file = match service.read(p, &args.brain, &args.path) {
                    Ok(file) => file,
                    Err(e) if e.kind == ErrorKind::NotFound => {
                        // Missing (or invisible) note: try to create it. The
                        // service decides whether the caller may, and answers
                        // exactly as it would for any other write.
                        let outcome = service.write(
                            p,
                            &args.brain,
                            &args.path,
                            args.content.clone().into_bytes(),
                            WriteMode::Create,
                        )?;
                        return Ok(written(&outcome, "created"));
                    }
                    Err(e) => return Err(e.into()),
                };
                let size = file.bytes.len();
                let Ok(mut text) = String::from_utf8(file.bytes) else {
                    return fail(format!(
                        "error-binary-file: {} is a binary file ({size} bytes); text cannot be appended to it",
                        file.meta.path
                    ));
                };
                let old = text.clone();
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&args.content);
                if is_markdown(&file.meta.path) {
                    keeps_pin(&file.meta.path, &old, &text)?;
                }
                let outcome = service.write(
                    p,
                    &args.brain,
                    &args.path,
                    text.into_bytes(),
                    WriteMode::IfMatch(file.meta.hash),
                )?;
                Ok(written(&outcome, "updated"))
            })
        })
        .await
    }

    #[tool(
        description = "Move or rename a note or a folder (with everything in it) inside a brain. Fails if something already exists at the destination. Wiki links pointing to the moved notes are not rewritten.",
        annotations(
            title = "Move or rename",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn move_path(
        &self,
        Parameters(args): Parameters<MoveParams>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.run(&context, move |service, p| {
            service.rename(p, &args.brain, &args.from, &args.to)?;
            Ok(json!({ "moved": true, "from": clean(&args.from), "to": clean(&args.to) }))
        })
        .await
    }

    #[tool(
        description = "Delete a note, or a folder and everything in it. Returns the number of files deleted. Deleted notes stay in the brain's history and can be restored by the user. A pinned note, or a folder holding one, is not deleted until the note is unpinned.",
        annotations(
            title = "Delete",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn delete_path(
        &self,
        Parameters(args): Parameters<PathParams>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.run(&context, move |service, p| {
            let deleted = service.delete(p, &args.brain, &args.path, None)?;
            Ok(json!({ "path": clean(&args.path), "deleted_files": deleted }))
        })
        .await
    }

    #[tool(
        description = "Create an empty folder (and its missing parents). Not needed before `write_note`, which creates parent folders itself.",
        annotations(
            title = "Create folder",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn create_folder(
        &self,
        Parameters(args): Parameters<PathParams>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.run(&context, move |service, p| {
            service.mkdir(p, &args.brain, &args.path)?;
            Ok(json!({ "path": clean(&args.path), "created": true }))
        })
        .await
    }

    #[tool(
        description = "Archive a note that is outdated, or restore it (`archived: false`). Nothing is deleted: an archived note stays readable and editable, but `search` leaves it out unless asked. With `superseded_by`, readers are pointed to the note that replaces it. With `section` or `text`, only that passage of the note is archived or restored. With `pinned: true` instead, the note is pinned: it is never proposed for sorting and cannot be archived or superseded until unpinned (`pinned: false`); do this only when the user asks.",
        annotations(
            title = "Archive, restore or pin",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn archive_note(
        &self,
        Parameters(args): Parameters<ArchiveNoteParams>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.run(&context, move |service, p| {
            let given = |value: &Option<String>| {
                value.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(String::from)
            };
            if let Some(pinned) = args.pinned {
                let alone = args.archived.is_none()
                    && given(&args.superseded_by).is_none()
                    && given(&args.section).is_none()
                    && given(&args.text).is_none();
                if !alone {
                    return fail(
                        "error-invalid: `pinned` goes alone: leave `archived`, `superseded_by`, `section` and `text` out",
                    );
                }
                let metas = service.set_pinned(p, &args.brain, std::slice::from_ref(&args.path), pinned)?;
                let Some(meta) = metas.into_iter().next() else {
                    return Err(Error::not_found("file").into());
                };
                return Ok(json!({ "path": meta.path, "hash": meta.hash, "pinned": pinned, "scope": "note" }));
            }
            let archived = args.archived.unwrap_or(true);
            let by = given(&args.superseded_by);
            let selector = match (given(&args.section), args.text.filter(|t| !t.trim().is_empty())) {
                (Some(_), Some(_)) => return fail("error-invalid: pass `section` or `text`, not both"),
                (Some(section), None) => Some(PassageSelector::Section(section)),
                (None, Some(text)) => Some(PassageSelector::Text(text)),
                (None, None) => None,
            };
            let (meta, what) = match (selector, by) {
                (Some(_), Some(_)) => {
                    return fail(
                        "error-invalid: only a whole note can be superseded; leave `section` and `text` out",
                    )
                }
                (Some(selector), None) if archived => {
                    (service.archive_passage(p, &args.brain, &args.path, &selector, None)?, "passage")
                }
                (Some(selector), None) => {
                    (service.restore_passage(p, &args.brain, &args.path, &selector, None)?, "passage")
                }
                (None, Some(_)) if !archived => return fail(
                    "error-invalid: `superseded_by` goes with archiving; restoring a note removes the mark",
                ),
                (None, Some(by)) => {
                    (service.set_superseded_by(p, &args.brain, &args.path, Some(&by))?, "note")
                }
                (None, None) => {
                    let metas =
                        service.set_archived(p, &args.brain, std::slice::from_ref(&args.path), archived)?;
                    match metas.into_iter().next() {
                        Some(meta) => (meta, "note"),
                        None => return Err(Error::not_found("file").into()),
                    }
                }
            };
            let mut result =
                json!({ "path": meta.path, "hash": meta.hash, "archived": archived, "scope": what });
            if what == "note" {
                let text = service.read(p, &args.brain, &meta.path)?.bytes;
                let text = String::from_utf8_lossy(&text);
                if let Some(by) = service.superseding_note(p, &args.brain, &meta.path, &text)? {
                    result["superseded_by"] = json!(by);
                }
            }
            Ok(result)
        })
        .await
    }

    #[tool(
        description = "Find the passages of a brain that best answer a query, among the notes you can read. Full-text search, combined with search by meaning (any wording, any language) on servers that have it: `mode` in the answer is `hybrid` then, `keyword` otherwise. Each result is one passage of a note: path, title, heading path, excerpt, day of last change. Archived notes and passages are left out unless `include_archived` is set. The answer stops at `max_tokens` and says so with `truncated`; read more with `read_note` and its `section`.",
        annotations(
            title = "Search notes",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn search(
        &self,
        Parameters(args): Parameters<SearchParams>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.run(&context, move |service, p| {
            let defaults = RetrieveOptions::default();
            // Out-of-range values are clamped by the service.
            let options = RetrieveOptions {
                limit: args.limit.map_or(defaults.limit, |n| n as usize),
                max_tokens: args.max_tokens.map_or(defaults.max_tokens, |n| n as usize),
                neighbors: args.neighbors.map_or(defaults.neighbors, |n| n as usize),
                now: defaults.now,
                include_archived: args.include_archived.unwrap_or(false),
                folder: args.folder.as_deref().unwrap_or(""),
            };
            let found = service.retrieve(p, &args.brain, &args.query, &options)?;
            Ok(json!({
                "mode": found.mode,
                "results": found.results,
                "truncated": found.truncated,
                "tokens": found.tokens,
            }))
        })
        .await
    }

    #[tool(
        description = "Show how a note is connected: `outgoing` are the notes it links to, `incoming` are the notes linking to it (backlinks), `unresolved` are its wiki links that point to no existing note.",
        annotations(
            title = "Get links",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn get_links(
        &self,
        Parameters(args): Parameters<PathParams>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.run(&context, move |service, p| {
            // `links` answers for any readable path; make sure the note exists.
            let meta = service.stat(p, &args.brain, &args.path)?;
            let links = service.links(p, &args.brain, &args.path)?;
            Ok(json!({
                "path": meta.path,
                "outgoing": links.outgoing,
                "incoming": links.incoming,
                "unresolved": links.unresolved,
            }))
        })
        .await
    }

    #[tool(
        description = "List the latest changes made in a brain, most recent first: which path, what happened (put = created or modified, delete), who did it, through which interface (web, mcp, sync, cli) and AI client, and when (UTC).",
        annotations(
            title = "Recent changes",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn recent_changes(
        &self,
        Parameters(args): Parameters<RecentChangesParams>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.run(&context, move |service, p| {
            let limit = args.limit.unwrap_or(20).clamp(1, 100) as usize;
            let changes: Vec<Value> = service
                .recent_changes(p, &args.brain, limit)?
                .into_iter()
                .map(|c| {
                    json!({
                        "path": c.path,
                        "op": c.op.as_str(),
                        "author": c.author_name,
                        "via": c.via,
                        "client": c.client,
                        "time": iso8601(c.at),
                    })
                })
                .collect();
            Ok(json!({ "changes": changes }))
        })
        .await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for MemexServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("memex", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    /// The endpoint is stateless and every request carries its token, so the
    /// rights of the connection are known here: one that cannot write is not
    /// told to.
    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, ErrorData> {
        context.peer.set_peer_info(request.clone());
        let mut result = self.negotiate_initialize(&request)?;
        if principal(&context).is_some_and(|p| !p.can_write) {
            result.instructions = Some(READ_ONLY_INSTRUCTIONS.to_string());
        }
        Ok(result)
    }
}

// ----- helpers ---------------------------------------------------------

/// Runs a read-modify-write cycle, once more if the note changed in between.
fn retry_on_conflict(mut attempt: impl FnMut() -> Result<Value, Failure>) -> Result<Value, Failure> {
    match attempt() {
        Err(Failure::Service(e)) if e.kind == ErrorKind::Conflict => attempt(),
        other => other,
    }
}

/// JSON result of a write. `stored_as` is the status to report when the
/// content was stored as given ("created" or "updated").
fn written(outcome: &WriteOutcome, stored_as: &str) -> Value {
    let meta = outcome.meta();
    let mut result = json!({ "path": meta.path, "hash": meta.hash, "size": meta.size });
    match outcome {
        WriteOutcome::Written { .. } => result["status"] = json!(stored_as),
        WriteOutcome::Unchanged { .. } => result["status"] = json!("unchanged"),
        // The two outcomes below only exist for the merge mode used by sync;
        // they are mapped for completeness.
        WriteOutcome::Merged { .. } => result["status"] = json!("merged"),
        WriteOutcome::Conflict { conflict_path, .. } => {
            result["status"] = json!("conflict");
            result["conflict_path"] = json!(conflict_path);
        }
    }
    result
}

/// True for the path of a Markdown note.
fn is_markdown(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown")
}

/// A path as the service normalizes it, for echoing back to the caller.
fn clean(path: &str) -> &str {
    path.trim_matches('/')
}

/// Formats a UNIX timestamp (seconds) as ISO 8601 in UTC, for example
/// `2026-03-09T14:05:00Z`.
fn iso8601(timestamp: i64) -> String {
    let days = timestamp.div_euclid(86_400);
    let secs = timestamp.rem_euclid(86_400);
    // Civil date from a day count (proleptic Gregorian calendar), after
    // Howard Hinnant's `civil_from_days`.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", secs / 3_600, secs % 3_600 / 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_iso8601_utc() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso8601(1_796_169_599), "2026-12-01T23:59:59Z");
        assert_eq!(iso8601(-1), "1969-12-31T23:59:59Z");
    }

    /// docs/mcp.md quotes the instructions in full.
    #[test]
    fn the_documentation_quotes_the_instructions() {
        let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let docs = words(include_str!("../../../docs/mcp.md"));
        assert!(docs.contains(&words(INSTRUCTIONS)), "docs/mcp.md does not quote INSTRUCTIONS");
        let ending = READ_ONLY_INSTRUCTIONS.rsplit("\n\n").next().unwrap();
        assert!(docs.contains(&words(ending)), "docs/mcp.md does not quote READ_ONLY_INSTRUCTIONS");
        // The two texts start the same way.
        let shared = READ_ONLY_INSTRUCTIONS.strip_suffix(ending).unwrap();
        assert!(INSTRUCTIONS.starts_with(shared));
    }

    #[test]
    fn conflicts_are_retried_once() {
        let mut calls = 0;
        let result = retry_on_conflict(|| {
            calls += 1;
            Err(Failure::Service(Error::conflict("error-conflict", "changed")))
        });
        assert!(result.is_err());
        assert_eq!(calls, 2);
        let mut calls = 0;
        let result = retry_on_conflict(|| {
            calls += 1;
            fail("error-no-match: nope")
        });
        assert!(result.is_err());
        assert_eq!(calls, 1);
    }
}
