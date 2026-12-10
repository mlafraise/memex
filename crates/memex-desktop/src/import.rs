//! Importing a folder of this computer into a brain.
//!
//! The window only names the folder (chosen with the system's dialog):
//! the core reads it from the disk, through the same import as a server
//! (`memex-service`), as the local user of the space. The folder is
//! copied into the brain; it is never changed or moved.
//!
//! In the Local space a new brain is made here, like any brain of that
//! space. In a server space a brain can only be born on the server: it is
//! created there first, attached, and the import fills its replica, which
//! the sync engine then sends like any other local change.
//!
//! The answer comes at once, with the identifier of the import: its
//! progress and its report are read from the local instance
//! (`GET /api/v1/imports/{id}`), like those of an import made in a browser.

use crate::remote::Failure;
use crate::space::Space;
use crate::{adopt, conflict, Core};
use memex_auth::accounts;
use memex_core::{Level, Principal, Via};
use memex_service::{ImportStatus, ImportTarget};
use memex_sync::manager::{RemoteBrain, ReplicaHost};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Body of `POST /api/v1/desktop/import`.
#[derive(Debug, Deserialize)]
pub(crate) struct ImportRequest {
    /// The folder to import, or a `.zip` archive: an absolute path on
    /// this computer.
    path: String,
    /// The space to import into; the current one when absent.
    space: Option<String>,
    /// Id or slug of the brain to import into; a new brain, named after
    /// the folder, when absent.
    brain: Option<String>,
    /// Folder of that brain (its root when absent).
    #[serde(default)]
    folder: String,
}

fn bad_source(message: &str) -> Failure {
    Failure::new(axum::http::StatusCode::BAD_REQUEST, "error-import-source", message)
}

/// What the brain or the folder made by the import is called: the name of
/// the folder, or of the archive without its extension.
fn source_name(path: &Path, archive: bool) -> String {
    let name = if archive { path.file_stem() } else { path.file_name() };
    name.map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Core {
    fn import_principal(&self, space: &Space) -> Option<Principal> {
        space.session()?;
        self.space_settings(&space.id)?.user.map(|user| accounts::first_party(&user, Via::Web))
    }

    /// Starts importing a folder of this computer and answers as soon as
    /// the import is open. Every refusal that can be known beforehand
    /// comes before anything is created.
    pub(crate) async fn start_import(self: &Arc<Self>, req: ImportRequest) -> Result<ImportStatus, Failure> {
        let space = match req.space.as_deref() {
            Some(id) => {
                self.space(id).ok_or_else(|| conflict("error-space-gone", "this space no longer exists"))?
            }
            None => self
                .current()
                .ok_or_else(|| conflict("error-not-connected", "the app is not connected to a server"))?,
        };
        let principal = self
            .import_principal(&space)
            .ok_or_else(|| conflict("error-not-connected", "sign in to this space first"))?;
        let source = PathBuf::from(req.path.trim());
        if !source.is_absolute() {
            return Err(bad_source("the folder to import is named by its full path"));
        }
        let archive =
            source.is_file() && source.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
        if !archive {
            let listed = source.clone();
            let holds_files =
                tokio::task::spawn_blocking(move || listed.is_dir() && crate::host::has_files(&listed))
                    .await
                    .map_err(Failure::internal)?;
            if !holds_files {
                return Err(if source.is_dir() {
                    Failure::new(
                        axum::http::StatusCode::BAD_REQUEST,
                        "error-import-empty",
                        "there is nothing to import here",
                    )
                } else {
                    bad_source("this folder cannot be read")
                });
            }
        }
        let name = source_name(&source, archive);

        let svc = space.svc.clone();
        let target = match req.brain {
            Some(brain) => {
                let found = tokio::task::spawn_blocking(move || svc.store.get_brain(&brain))
                    .await
                    .map_err(Failure::internal)??
                    .ok_or_else(|| Failure::from(memex_core::Error::not_found("brain")))?;
                ImportTarget::Folder { brain: found.id, folder: req.folder }
            }
            None if space.local => ImportTarget::NewBrain,
            None => {
                let active = space
                    .active()
                    .ok_or_else(|| conflict("error-not-connected", "sign in to this space first"))?;
                let server = crate::remote::Onboarding {
                    http: &self.http,
                    base: active.server_url.clone(),
                    patience: self.tuning.connect_timeout * 2,
                };
                let wanted: String = name.trim().chars().filter(|c| !c.is_control()).take(80).collect();
                let wanted = if wanted.trim().is_empty() { "Import".to_string() } else { wanted };
                let (id, slug) = adopt::create(&server, &active.token, wanted.trim()).await?;
                // Shown at once, before the next sync pass hears of it.
                let brain = RemoteBrain {
                    id: id.clone(),
                    slug,
                    name: wanted.trim().to_string(),
                    level: Level::Owner,
                };
                let host = space.host.clone();
                tokio::task::spawn_blocking(move || host.attach(&brain).map(|_| ()))
                    .await
                    .map_err(Failure::internal)?
                    .map_err(Failure::internal)?;
                ImportTarget::Root { brain: id }
            }
        };
        let written = match &target {
            ImportTarget::Folder { brain, .. } | ImportTarget::Root { brain } => Some(brain.clone()),
            ImportTarget::NewBrain => None,
        };

        let (svc, p, source_name) = (space.svc.clone(), principal.clone(), name);
        let begun = tokio::task::spawn_blocking(move || svc.import_begin(&p, target, &source_name, None, 0))
            .await
            .map_err(Failure::internal)??;

        let (core, id) = (self.clone(), begun.id.clone());
        tokio::spawn(async move {
            // Folders of notes do not change place while one is filled.
            let _shared = core.layout.read().await;
            // A write and a sync pass never touch the same file at the
            // same time.
            let _guard = match &written {
                Some(brain) => Some(space.host.lock_of(brain).lock_owned().await),
                None => None,
            };
            let svc = space.svc.clone();
            let ran = tokio::task::spawn_blocking(move || {
                if archive {
                    svc.import_zip(&principal, &id, &source)
                } else {
                    svc.import_folder(&principal, &id, &source)
                }
            })
            .await;
            drop(_guard);
            match ran {
                Ok(Ok(done)) => {
                    // Sent now rather than when the watcher notices.
                    if let (Some(active), Some(brain)) = (space.active(), done.brain) {
                        active.manager.nudge(Some(&brain.id));
                    }
                }
                // The failure is in the status of the import, for the page.
                Ok(Err(e)) => tracing::warn!("import failed: {}", e.message),
                Err(e) => tracing::error!("import task failed: {e}"),
            }
        });
        Ok(begun)
    }
}
