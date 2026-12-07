//! Semantic search: the search endpoint of a brain and its administration.

use crate::error::{invalid, ApiError, ApiResult};
use crate::extract::Caller;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use memex_core::Error;
use memex_service::{SearchMode, SearchOptions, SemanticStatus, Service};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/semantic", get(status).post(set_enabled))
        .route("/admin/semantic/reindex", post(reindex))
        .route("/admin/semantic/purge", post(purge))
}

#[derive(Deserialize)]
pub struct SearchQuery {
    q: String,
    limit: Option<usize>,
    mode: Option<String>,
    /// Also search archived notes and passages.
    include_archived: Option<String>,
    /// Only search this folder and below it; empty for the whole brain.
    folder: Option<String>,
}

/// `GET /brains/{brain}/search`: keyword, semantic or hybrid.
pub async fn search(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Query(q): Query<SearchQuery>,
) -> ApiResult<Json<Value>> {
    let mode = match q.mode.as_deref() {
        None | Some("") => None,
        Some("keyword") => Some(SearchMode::Keyword),
        Some("semantic") => Some(SearchMode::Semantic),
        Some("hybrid") => Some(SearchMode::Hybrid),
        Some(_) => return Err(invalid("mode must be keyword, semantic or hybrid")),
    };
    let include = super::brains::flag(q.include_archived.as_deref());
    let results = state
        .run(move |svc| {
            let options = SearchOptions {
                limit: q.limit.unwrap_or(20),
                mode,
                include_archived: include,
                folder: q.folder.as_deref().unwrap_or(""),
            };
            svc.search_within(&caller.principal, &brain, &q.q, &options)
        })
        .await?;
    Ok(Json(json!(results)))
}

/// Runs blocking service code that needs the shared handle (it may start
/// background work that outlives the request).
async fn run_shared<F>(state: &AppState, work: F) -> ApiResult<Json<Value>>
where
    F: FnOnce(&Arc<Service>) -> memex_core::Result<SemanticStatus> + Send + 'static,
{
    let svc = state.svc.clone();
    let status = tokio::task::spawn_blocking(move || work(&svc))
        .await
        .map_err(|e| ApiError(Error::internal(format!("task failed: {e}"))))?
        .map_err(ApiError)?;
    Ok(Json(json!(status)))
}

fn audit(state: &AppState, caller: &Caller, action: &str) {
    let _ = state.svc.store.audit(&memex_store::AuditEntry {
        user_id: Some(caller.user.id.clone()),
        actor: caller.user.name.clone(),
        action: action.to_string(),
        ..Default::default()
    });
}

async fn status(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    caller.admin()?;
    run_shared(&state, |svc| svc.semantic_status()).await
}

#[derive(Deserialize)]
struct EnableBody {
    enabled: bool,
}

async fn set_enabled(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<EnableBody>,
) -> ApiResult<Json<Value>> {
    let caller = caller.admin()?;
    audit(&state, &caller, if body.enabled { "semantic.enabled" } else { "semantic.disabled" });
    run_shared(&state, move |svc| svc.semantic_set_enabled(body.enabled)).await
}

async fn reindex(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.admin()?;
    audit(&state, &caller, "semantic.reindex");
    run_shared(&state, |svc| svc.semantic_reindex()).await
}

async fn purge(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.admin()?;
    audit(&state, &caller, "semantic.purge");
    run_shared(&state, |svc| svc.semantic_purge()).await
}
