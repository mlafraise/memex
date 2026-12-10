//! Importing existing notes: a folder sent file by file, or a `.zip`
//! archive (see `docs/import.md`).
//!
//! An import is a session: `POST /imports` opens it, the files or the
//! archive follow, `POST /imports/{id}/finish` closes it and answers with
//! the report. Every rule is in `memex-service`; the caller is whoever the
//! neighbouring routes accept, with the rights they have on the brain.

use crate::error::{ApiError, ApiResult};
use crate::extract::Caller;
use crate::state::AppState;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use futures_util::StreamExt;
use memex_core::{Error, ErrorKind};
use memex_service::{ImportStatus, ImportTarget, SourceFile};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;

/// One file may be a little larger than the 50 MB limit (the service
/// enforces the exact limit and leaves such a file out of the import).
const FILE_LIMIT: usize = 52 * 1024 * 1024;
/// The list of the files of a source: paths and sizes, no content.
const LIST_LIMIT: usize = 32 * 1024 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/imports", post(begin).layer(DefaultBodyLimit::max(LIST_LIMIT)))
        .route("/imports/{id}", get(status).delete(cancel))
        .route("/imports/{id}/files/{index}", put(file).layer(DefaultBodyLimit::max(FILE_LIMIT)))
        .route("/imports/{id}/zip", post(zip))
        .route("/imports/{id}/finish", post(finish))
}

#[derive(Deserialize)]
struct ListedFile {
    path: String,
    #[serde(default)]
    size: u64,
}

#[derive(Deserialize)]
struct BeginBody {
    /// Name of the source: the folder, or the archive without `.zip`.
    name: String,
    /// Id or slug of the brain to import into; a new brain when absent.
    brain: Option<String>,
    /// Folder of that brain (its root when absent).
    #[serde(default)]
    folder: String,
    /// What the source holds. Absent when an archive follows.
    files: Option<Vec<ListedFile>>,
    /// Hidden files the client already left out of `files`.
    #[serde(default)]
    hidden: usize,
}

fn answer(status: ImportStatus) -> Json<Value> {
    Json(json!({ "import": status }))
}

async fn begin(
    State(state): State<AppState>,
    caller: Caller,
    Json(b): Json<BeginBody>,
) -> ApiResult<Json<Value>> {
    let target = match b.brain {
        Some(brain) => ImportTarget::Folder { brain, folder: b.folder },
        None => ImportTarget::NewBrain,
    };
    let files = b.files.map(|files| files.into_iter().map(|f| SourceFile::new(f.path, f.size)).collect());
    let status =
        state.run(move |svc| svc.import_begin(&caller.principal, target, &b.name, files, b.hidden)).await?;
    Ok(answer(status))
}

async fn status(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    Ok(answer(state.run(move |svc| svc.import_status(&caller.principal, &id)).await?))
}

async fn cancel(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    state.run(move |svc| svc.import_cancel(&caller.principal, &id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn file(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, index)): Path<(String, usize)>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let status = state.run(move |svc| svc.import_file(&caller.principal, &id, index, body.to_vec())).await?;
    Ok(answer(status))
}

async fn finish(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    Ok(answer(state.run(move |svc| svc.import_finish(&caller.principal, &id)).await?))
}

/// Writes the body to `path` as it arrives, at most `limit` bytes of it.
async fn store(body: Body, path: &std::path::Path, limit: u64) -> Result<(), Error> {
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    // Notes of everyone may be in there: closed to other accounts.
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).await?;
    let mut stream = body.into_data_stream();
    let mut size: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| Error::invalid("error-invalid", "the upload was interrupted"))?;
        size += chunk.len() as u64;
        if size > limit {
            return Err(Error::new(
                ErrorKind::TooLarge,
                "error-import-too-large",
                format!("an import holds at most {} MiB", limit / (1024 * 1024)),
            ));
        }
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    Ok(())
}

/// Takes a `.zip` archive as the body, imports it and closes the import.
/// The archive goes to the disk as it arrives, never to memory.
async fn zip(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    body: Body,
) -> ApiResult<Json<Value>> {
    let (principal, wanted) = (caller.principal.clone(), id.clone());
    // Refusals come before a byte of the archive is read.
    let (path, limit) = state.run(move |svc| svc.import_zip_file(&principal, &wanted)).await?;
    if let Err(e) = store(body, &path, limit).await {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(ApiError(e));
    }
    Ok(answer(state.run(move |svc| svc.import_zip(&caller.principal, &id, &path)).await?))
}
