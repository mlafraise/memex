//! Headless core of the Memex desktop app.
//!
//! The app holds *spaces*: accounts on Memex servers, and at most one
//! Local space whose notes exist on this device only. Each space is a
//! local, single-user Memex instance of its own:
//!
//! - the real stack (`memex-service` + `memex-api`) runs over a data folder
//!   of the space, with its brain folders in a place the user can see, so
//!   the web interface works unchanged and offline;
//! - for a server space, `memex-sync` keeps a replica of every brain the
//!   account can see on that server in step with it, with the token of
//!   that space and no other;
//! - in the Local space there is no server and no sync engine: the brains
//!   are the only copy, and a watcher records what other programs change
//!   in their folders. AI assistants reach them through a separate
//!   loopback endpoint, off until the user turns it on (see [`ai`]).
//!
//! A thin front on `127.0.0.1` guards the local API, signs the single
//! local user of the space a request is for in implicitly, relays account
//! and administration requests to the server of that space and exposes
//! the `desktop` endpoints. A brain is copied from one space to another by
//! [`transfer`].
//!
//! The shell (window, tray icon) only uses [`Desktop`]. See
//! `docs/desktop.md`.

mod adopt;
mod ai;
mod approvals;
mod front;
mod host;
mod import;
mod local;
mod remote;
pub mod secrets;
mod settings;
mod space;
mod transfer;
mod tunnel;

pub use memex_core::OFFICIAL_INSTANCE_URL;
pub use memex_sync::manager::{BrainSync, SyncOverview, SyncStatus, Tuning};
pub use secrets::SecretStoreKind;
pub use settings::Stage as MoveStage;

use anyhow::{Context, Result};
use memex_core::User;
use memex_service::{Service, ServiceOptions};
use remote::{Failure, Onboarding};
use serde::{Deserialize, Serialize};
use serde_json::json;
use settings::{Settings, SpaceSettings};
use space::Space;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::watch;

/// How to start the core.
#[derive(Debug, Clone)]
pub struct DesktopConfig {
    /// Folder for the app's internals: databases, histories, search
    /// indexes, sync state, settings (the OS application data folder).
    pub app_data_dir: PathBuf,
    /// The notes folder unless the user chose another one (`~/Memex`).
    pub default_brains_dir: PathBuf,
    /// Accept plain `http://` servers that are not on the local network.
    pub allow_insecure: bool,
    pub secret_store: SecretStoreKind,
    /// Version of the app, as shown in the interface.
    pub app_version: String,
    /// The instance offered as "Hosted by OpenMemex":
    /// [`OFFICIAL_INSTANCE_URL`], except in tests.
    pub hosted_url: String,
    /// The `cloudflared` to run for a tunnel, and no other. `None`: the
    /// one installed on the device (`PATH` and the usual places).
    pub cloudflared: Option<PathBuf>,
}

/// What a space works with: the official instance, a server whose address
/// the user typed, or nothing but this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerMode {
    Hosted,
    SelfHosted,
    /// No server and no account: the notes exist on this device only.
    Local,
}

impl ServerMode {
    /// The mode a server address stands for (never `Local`). The address
    /// alone decides, so that typing the official address by hand is the
    /// hosted mode too.
    pub fn of(server_url: &str, hosted_url: &str) -> ServerMode {
        if same_server(server_url, hosted_url) {
            ServerMode::Hosted
        } else {
            ServerMode::SelfHosted
        }
    }
}

/// Whether two addresses name the same server: scheme, host and port,
/// whatever the case of the host or a trailing slash.
fn same_server(a: &str, b: &str) -> bool {
    let origin = |text: &str| {
        url::Url::parse(text.trim())
            .ok()
            .filter(|u| u.host().is_some())
            .map(|u| (u.origin().ascii_serialization(), u.path().trim_end_matches('/').to_string()))
    };
    match (origin(a), origin(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Host (and port, when it is not the usual one) of a server address.
fn host_label(server_url: &str) -> String {
    match url::Url::parse(server_url.trim()) {
        Ok(u) => match (u.host_str(), u.port()) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_string(),
            _ => server_url.to_string(),
        },
        Err(_) => server_url.to_string(),
    }
}

/// The account of a space, as shown in the interface.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DesktopUser {
    pub name: String,
    pub email: String,
}

/// One space, as the switcher and the tray show it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SpaceState {
    pub id: String,
    pub name: String,
    pub mode: ServerMode,
    pub server_url: Option<String>,
    /// The account; for the Local space, the name this device signs its
    /// changes with (no e-mail address).
    pub user: Option<DesktopUser>,
    /// Signed in to its server. False for the Local space, and for a
    /// space whose session was closed.
    pub connected: bool,
    /// Where its brains are, one folder each.
    pub folder: String,
    pub status: SyncStatus,
    /// Local changes its server does not have yet.
    pub pending: usize,
    pub error: Option<String>,
}

/// A brain being copied to another space.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MoveState {
    pub id: String,
    pub name: String,
    pub from_space: String,
    pub to_space: String,
    /// Address of the copy in the target space.
    pub to_slug: String,
    /// The brain leaves the source space once the copy is verified.
    pub remove_source: bool,
    /// `copying`, `uploading`, `done` or `failed`.
    pub stage: MoveStage,
    pub error: Option<String>,
}

/// Everything the interface and the shell need to know about the app.
/// Same shape as `GET /api/v1/desktop/state`. The fields that describe a
/// connection describe the current space.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DesktopState {
    /// Always true: tells the interface it runs in the desktop app.
    pub desktop: bool,
    /// The current space is signed in to its server. False in the Local
    /// space.
    pub connected: bool,
    pub server_url: Option<String>,
    /// What the current space is; `None` while there is no space.
    pub mode: Option<ServerMode>,
    /// Address of the official instance, for the connection screen.
    pub hosted_url: String,
    pub user: Option<DesktopUser>,
    /// The folder of the current space, holding one sub-folder per brain.
    pub local_folder: String,
    /// The notes folder, holding the folders of the spaces.
    pub notes_folder: String,
    pub version: String,
    /// Language of the current space's account (`en`, `fr`), for the
    /// shell's own texts (tray menu, dialogs). `en` until there is one.
    pub language: String,
    pub sync: SyncOverview,
    /// Identifier of the current space.
    pub space: Option<String>,
    pub spaces: Vec<SpaceState>,
    pub moves: Vec<MoveState>,
}

pub(crate) struct Core {
    config: DesktopConfig,
    tuning: Tuning,
    /// An instance that holds nothing: it serves the interface while
    /// there is no space to show.
    idle: axum::Router,
    spaces: RwLock<Vec<Arc<Space>>>,
    settings: Mutex<Settings>,
    http: reqwest::Client,
    state: watch::Sender<DesktopState>,
    /// Serializes connect, disconnect, space and settings changes.
    ops: tokio::sync::Mutex<()>,
    /// Held shared by every local request and exclusively while folders
    /// of notes are moved, so that nothing reads or writes a folder that
    /// is changing place.
    layout: tokio::sync::RwLock<()>,
    /// Per-launch secret every request to the local API must carry.
    secret: String,
    addr: SocketAddr,
    /// The Local space: the endpoint for AI clients.
    ai: Arc<ai::Ai>,
    /// Copies of brains being carried out by a task.
    transfers: Mutex<std::collections::HashSet<String>>,
    /// Set when the core shuts down: background work stops.
    stopping: std::sync::atomic::AtomicBool,
}

/// Body of `POST /api/v1/desktop/connect`.
#[derive(Debug, Deserialize)]
pub(crate) struct ConnectRequest {
    /// `hosted`: the official instance, whatever `server_url` says.
    /// `self_hosted` or absent: the address in `server_url`.
    /// `local`: no server; only `name` and `locale` are read.
    mode: Option<ServerMode>,
    /// Sign in again to this space, on its server, instead of adding one.
    space: Option<String>,
    #[serde(default)]
    server_url: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    password: String,
    name: Option<String>,
    /// Language of the interface, for the Local space (`en`, `fr`).
    locale: Option<String>,
    /// Invitation token, or the whole invitation link.
    invitation: Option<String>,
    setup_key: Option<String>,
}

fn device_name() -> String {
    let host = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default();
    let host = host.trim();
    if host.is_empty() {
        "Memex Desktop".to_string()
    } else {
        format!("Memex Desktop ({host})")
    }
}

fn conflict(code: &str, message: &str) -> Failure {
    Failure::new(axum::http::StatusCode::CONFLICT, code, message)
}

impl Core {
    fn settings(&self) -> Settings {
        self.settings.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn update_settings(&self, change: impl FnOnce(&mut Settings)) -> Result<()> {
        let mut settings = self.settings.lock().unwrap_or_else(|p| p.into_inner());
        change(&mut settings);
        settings.save(&self.config.app_data_dir.join("desktop.json"))
    }

    fn update_space(&self, id: &str, change: impl FnOnce(&mut SpaceSettings)) -> Result<()> {
        self.update_settings(|s| {
            if let Some(space) = s.space_mut(id) {
                change(space);
            }
        })
    }

    fn space_settings(&self, id: &str) -> Option<SpaceSettings> {
        self.settings.lock().unwrap_or_else(|p| p.into_inner()).space(id).cloned()
    }

    /// The notes folder: the folders of the spaces are in it.
    fn notes_dir(&self) -> PathBuf {
        let chosen = self.settings.lock().unwrap_or_else(|p| p.into_inner()).local_folder.clone();
        chosen.unwrap_or_else(|| self.config.default_brains_dir.clone())
    }

    fn spaces(&self) -> Vec<Arc<Space>> {
        self.spaces.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn space(&self, id: &str) -> Option<Arc<Space>> {
        self.spaces.read().unwrap_or_else(|p| p.into_inner()).iter().find(|s| s.id == id).cloned()
    }

    /// The space the window shows.
    fn current(&self) -> Option<Arc<Space>> {
        let wanted = self.settings.lock().unwrap_or_else(|p| p.into_inner()).current.clone();
        let spaces = self.spaces.read().unwrap_or_else(|p| p.into_inner());
        wanted.and_then(|id| spaces.iter().find(|s| s.id == id)).or(spaces.first()).cloned()
    }

    /// The Local space, while it runs.
    fn local_space(&self) -> Option<Arc<Space>> {
        self.spaces().into_iter().find(|s| s.local && s.is_running_local())
    }

    /// The name a new space gets: what its server is.
    fn space_name(hosted_url: &str, server_url: Option<&str>) -> String {
        match server_url {
            None => "Local".to_string(),
            Some(url) if same_server(url, hosted_url) => "OpenMemex".to_string(),
            Some(url) => host_label(url),
        }
    }

    fn space_state(&self, settings: &SpaceSettings, notes: &std::path::Path) -> SpaceState {
        let space = self.space(&settings.id);
        let active = space.as_ref().and_then(|s| s.active());
        let sync = active.as_ref().map(|a| a.manager.state()).unwrap_or_default();
        let mode = match &settings.server_url {
            Some(url) => ServerMode::of(url, &self.config.hosted_url),
            None => ServerMode::Local,
        };
        SpaceState {
            id: settings.id.clone(),
            name: settings.name.clone(),
            mode,
            server_url: settings.server_url.clone(),
            user: settings
                .user
                .as_ref()
                .map(|u| DesktopUser { name: u.name.clone(), email: u.email.clone() }),
            connected: active.is_some(),
            folder: settings.brains_dir(notes).display().to_string(),
            status: sync.status,
            pending: sync.brains.iter().map(|b| b.pending).sum(),
            // A space whose data cannot be opened says so rather than
            // looking empty.
            error: if space.is_none() { Some("error-space-unavailable".into()) } else { sync.error },
        }
    }

    fn compute_state(&self) -> DesktopState {
        let settings = self.settings();
        let notes = settings.local_folder.clone().unwrap_or_else(|| self.config.default_brains_dir.clone());
        let current = self.current();
        let described = current.as_ref().and_then(|c| settings.space(&c.id));
        let active = current.as_ref().and_then(|c| c.active());
        // A space nobody is signed in to has an account, but none that is
        // connected: the fields about the connection stay empty for it.
        let live = active.is_some() || current.as_ref().is_some_and(|c| c.is_running_local());
        let mode = described.filter(|_| live).map(|s| match &s.server_url {
            Some(url) => ServerMode::of(url, &self.config.hosted_url),
            None => ServerMode::Local,
        });
        let user = described.and_then(|s| s.user.clone());
        DesktopState {
            desktop: true,
            connected: active.is_some(),
            mode,
            server_url: active.as_ref().map(|a| a.server_url.clone()),
            hosted_url: self.config.hosted_url.clone(),
            language: user.as_ref().map(|u| u.locale.clone()).unwrap_or_else(|| "en".into()),
            user: user.filter(|_| live).map(|u| DesktopUser { name: u.name, email: u.email }),
            local_folder: match described {
                Some(s) => s.brains_dir(&notes).display().to_string(),
                None => notes.display().to_string(),
            },
            notes_folder: notes.display().to_string(),
            version: self.config.app_version.clone(),
            sync: active.as_ref().map(|a| a.manager.state()).unwrap_or_default(),
            space: current.as_ref().map(|c| c.id.clone()),
            spaces: settings
                .spaces
                .iter()
                .filter(|s| s.removing.is_none())
                .map(|s| self.space_state(s, &notes))
                .collect(),
            moves: settings.transfers.iter().map(transfer::describe).collect(),
        }
    }

    fn publish(&self) {
        let state = self.compute_state();
        self.state.send_if_modified(|current| {
            let changed = *current != state;
            if changed {
                *current = state;
            }
            changed
        });
    }

    /// Makes `id` the space the window shows.
    async fn set_current(&self, id: &str) -> Result<DesktopState, Failure> {
        let _op = self.ops.lock().await;
        if self.space(id).is_none() {
            return Err(Failure::new(
                axum::http::StatusCode::NOT_FOUND,
                "error-not-found",
                "space not found",
            ));
        }
        self.update_settings(|s| s.current = Some(id.to_string())).map_err(Failure::internal)?;
        self.publish();
        Ok(self.compute_state())
    }

    /// Adds a space to the settings, opens it and shows it.
    fn add_space(self: &Arc<Self>, server_url: Option<&str>, user: User) -> Result<Arc<Space>> {
        let settings = self.settings();
        let notes = self.notes_dir();
        std::fs::create_dir_all(&notes)?;
        // Names are compared as a file system that ignores case would.
        let mut used: Vec<String> = settings.spaces.iter().map(|s| s.folder.to_lowercase()).collect();
        used.extend(settings.spaces.iter().filter_map(|s| s.removing.as_ref().map(|r| r.to_lowercase())));
        if let Ok(entries) = std::fs::read_dir(&notes) {
            used.extend(entries.flatten().map(|e| e.file_name().to_string_lossy().to_lowercase()));
        }
        let wanted = match server_url {
            None => "Local".to_string(),
            Some(url) => host_label(url),
        };
        let beside_brains = settings.spaces.iter().any(|s| s.is_flat());
        let folder =
            settings::folder_name(&wanted, beside_brains, &|name| used.contains(&name.to_lowercase()));
        let described = SpaceSettings {
            id: memex_core::new_id(),
            name: Core::space_name(&self.config.hosted_url, server_url),
            folder,
            server_url: server_url.map(str::to_string),
            user: Some(user),
            connected: false,
            adopting: Vec::new(),
            removing: None,
        };
        let space = self.open_space(&described)?;
        self.update_settings(|s| {
            s.spaces.push(described.clone());
            s.current = Some(described.id.clone());
        })?;
        self.spaces.write().unwrap_or_else(|p| p.into_inner()).push(space.clone());
        Ok(space)
    }

    /// The Local space: creates it with the identity of this device the
    /// first time, and shows it afterwards.
    async fn enter_local(
        self: &Arc<Self>,
        name: Option<&str>,
        locale: Option<&str>,
    ) -> Result<DesktopState, Failure> {
        let existing = self.spaces().into_iter().find(|s| s.local);
        let space = match existing {
            Some(space) => {
                self.update_settings(|s| s.current = Some(space.id.clone())).map_err(Failure::internal)?;
                space
            }
            None => {
                let name = name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Local");
                let locale = match locale.map(str::trim) {
                    Some(code @ ("en" | "fr")) => code.to_string(),
                    _ => self.compute_state().language,
                };
                let user = User {
                    id: memex_core::new_id(),
                    email: String::new(),
                    name: name.chars().take(100).collect(),
                    // Owner of what it creates, administrator of nothing.
                    role: memex_core::Role::Member,
                    locale,
                    disabled: false,
                    created_at: memex_core::now(),
                };
                self.add_space(None, user).map_err(Failure::internal)?
            }
        };
        if !space.is_running_local() {
            self.activate_local(&space).await.map_err(Failure::internal)?;
        }
        self.publish();
        Ok(self.compute_state())
    }

    /// The Local space: changes the name or the language of this device's
    /// identity. There is no address and no password to change.
    async fn update_local_profile(
        &self,
        space: &Arc<Space>,
        name: Option<&str>,
        locale: Option<&str>,
    ) -> Result<User, Failure> {
        let Some(mut user) = self.space_settings(&space.id).and_then(|s| s.user) else {
            return Err(Failure::internal("no local identity"));
        };
        if let Some(name) = name {
            let name = name.trim();
            if name.is_empty() || name.chars().count() > 100 {
                return Err(Failure::invalid("the name must have 1 to 100 characters"));
            }
            user.name = name.to_string();
        }
        if let Some(code @ ("en" | "fr")) = locale.map(str::trim) {
            user.locale = code.to_string();
        }
        let (svc, wanted) = (space.svc.clone(), user.clone());
        tokio::task::spawn_blocking(move || svc.store.update_user(&wanted))
            .await
            .map_err(Failure::internal)??;
        self.update_space(&space.id, |s| s.user = Some(user.clone())).map_err(Failure::internal)?;
        self.publish();
        Ok(user)
    }

    /// The Local space: deletes a brain. Its folder is the only copy, so
    /// it is moved to the quarantine folder rather than destroyed.
    async fn delete_local_brain(&self, space: &Arc<Space>, name: &str) -> Result<(), Failure> {
        let _shared = self.layout.read().await;
        let (host, name) = (space.host.clone(), name.to_string());
        tokio::task::spawn_blocking(move || -> memex_core::Result<()> {
            let brain =
                host.svc.store.get_brain(&name)?.ok_or_else(|| memex_core::Error::not_found("brain"))?;
            host.retire(&brain, true)
        })
        .await
        .map_err(Failure::internal)??;
        Ok(())
    }

    /// Finds the address that answers like a Memex server.
    async fn find_server(&self, address: &str) -> Result<Onboarding<'_>, Failure> {
        let mut last = Failure::offline();
        for base in remote::candidate_urls(address, self.config.allow_insecure)? {
            let candidate = Onboarding { http: &self.http, base, patience: self.tuning.connect_timeout * 2 };
            match candidate.check().await {
                Ok(()) => return Ok(candidate),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Adds a space, or signs in again to one whose session was closed.
    /// A space only ever takes the account and the server it was made
    /// for; any other account gets a space of its own.
    async fn connect(self: &Arc<Self>, req: ConnectRequest) -> Result<DesktopState, Failure> {
        let _op = self.ops.lock().await;
        if req.mode == Some(ServerMode::Local) {
            return self.enter_local(req.name.as_deref(), req.locale.as_deref()).await;
        }
        let name = || match req.name.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => Ok(name.to_string()),
            _ => Err(Failure::invalid("a name is required to create the account")),
        };
        // Signing in again happens on the server of the space, whatever
        // else the request says.
        let named = match req.space.as_deref() {
            Some(id) => {
                let described = self
                    .space_settings(id)
                    .filter(|s| s.removing.is_none() && !s.is_local())
                    .ok_or_else(|| conflict("error-space-gone", "this space no longer exists"))?;
                if self.space(id).is_some_and(|s| s.active().is_some()) {
                    return Err(conflict("error-already-connected", "this space is already signed in"));
                }
                Some(described)
            }
            None => None,
        };
        let address = match (&named, req.mode) {
            (Some(space), _) => space.server_url.clone().unwrap_or_default(),
            (None, Some(ServerMode::Hosted)) => self.config.hosted_url.clone(),
            (None, _) => req.server_url.clone(),
        };
        let server = self.find_server(&address).await?;

        match req.method.as_str() {
            "password" => {}
            "invitation" if named.is_none() => {
                let token = remote::invitation_token(req.invitation.as_deref().unwrap_or_default());
                if token.is_empty() {
                    return Err(Failure::invalid("an invitation link or token is required"));
                }
                let body = json!({ "email": req.email, "name": name()?, "password": req.password });
                server.post(&format!("/invite/{token}"), &body).await?;
            }
            "setup_key" if named.is_none() => {
                let key = req.setup_key.as_deref().map(str::trim).unwrap_or_default();
                if key.is_empty() {
                    return Err(Failure::invalid("the setup key is required"));
                }
                let body =
                    json!({ "key": key, "email": req.email, "name": name()?, "password": req.password });
                server.post("/auth/bootstrap", &body).await?;
            }
            _ => return Err(Failure::invalid("unknown connection method")),
        }
        let (user, token) = server.login(&req.email, &req.password, &device_name()).await?;

        // The space this account already has on this server, if any.
        let settings = self.settings();
        let same_account = |s: &&SpaceSettings| {
            s.removing.is_none()
                && s.server_url.as_deref().is_some_and(|url| same_server(url, &server.base))
                && s.user.as_ref().is_some_and(|u| u.id == user.id)
        };
        let target = match &named {
            Some(space) if same_account(&space) => Some(space.clone()),
            Some(_) => {
                // The replicas of a space belong to its account: another
                // one never takes them over.
                server.logout(&token).await;
                return Err(conflict(
                    "error-space-account",
                    "this space belongs to another account; add a space for this one",
                ));
            }
            None => settings.spaces.iter().find(same_account).cloned(),
        };
        let space = match target {
            Some(described) => {
                let space = match self.space(&described.id) {
                    Some(space) => space,
                    None => {
                        server.logout(&token).await;
                        return Err(Failure::internal("the data of this space cannot be opened"));
                    }
                };
                if space.active().is_some() {
                    server.logout(&token).await;
                    return Err(conflict(
                        "error-already-connected",
                        "this account is already connected on this device",
                    ));
                }
                // The address may have gained its scheme since.
                let url = server.base.clone();
                self.update_space(&space.id, |s| {
                    s.server_url = Some(url);
                    s.user = Some(user.clone());
                })
                .map_err(Failure::internal)?;
                space
            }
            None => match self.add_space(Some(&server.base), user.clone()) {
                Ok(space) => space,
                Err(e) => {
                    server.logout(&token).await;
                    return Err(Failure::internal(e));
                }
            },
        };
        space.secrets.set(&token).map_err(Failure::internal)?;
        self.update_settings(|s| {
            if let Some(described) = s.space_mut(&space.id) {
                described.connected = true;
            }
            s.current = Some(space.id.clone());
        })
        .map_err(Failure::internal)?;
        self.finish_adoption(&space).await.map_err(Failure::internal)?;
        self.activate(&space, token).await.map_err(Failure::internal)?;
        // Give the first pass a moment, so the answer already lists the
        // brains; a large first sync simply continues in the background.
        if let Some(active) = space.active() {
            let _ = tokio::time::timeout(Duration::from_secs(5), active.manager.sync_now()).await;
        }
        transfer::resume(self);
        Ok(self.compute_state())
    }

    /// Turns the local brains listed in the settings of a space into
    /// replicas of the brains created for them: the end of a hand-over
    /// started by a version of the app without spaces. Safe to repeat:
    /// each step looks at what is already done.
    async fn finish_adoption(&self, space: &Arc<Space>) -> Result<()> {
        let Some(described) = self.space_settings(&space.id) else { return Ok(()) };
        let (Some(user), false) = (described.user, described.adopting.is_empty()) else { return Ok(()) };
        {
            let _exclusive = self.layout.write().await;
            let (host, items) = (space.host.clone(), described.adopting);
            tokio::task::spawn_blocking(move || adopt::finish(&host, &user, &items)).await??;
        }
        self.update_space(&space.id, |s| s.adopting.clear())
    }

    /// Closes the session of a space. Its replicas stay where they are,
    /// and only the same account can sign in to it again.
    async fn sign_out(&self, space: &Arc<Space>) -> Result<(), Failure> {
        if let Some(active) = self.deactivate(space).await {
            // Closing the session on the server is a courtesy: offline, the
            // token is forgotten here all the same.
            let logout = self
                .http
                .post(format!("{}/api/v1/auth/logout", active.server_url))
                .bearer_auth(&active.token)
                .timeout(Duration::from_secs(5))
                .send();
            let _ = logout.await;
        }
        space.secrets.clear().map_err(Failure::internal)?;
        let svc = space.svc.clone();
        tokio::task::spawn_blocking(move || -> memex_core::Result<()> {
            for user in svc.store.list_users()? {
                svc.store.delete_user_sessions(&user.id)?;
            }
            Ok(())
        })
        .await
        .map_err(Failure::internal)??;
        self.update_space(&space.id, |s| s.connected = false).map_err(Failure::internal)?;
        Ok(())
    }

    /// `POST desktop/disconnect`: signs a space out; with `remove`, also
    /// takes it off the device (see [`Core::remove_space`]).
    async fn disconnect(self: &Arc<Self>, id: Option<&str>, remove: bool) -> Result<DesktopState, Failure> {
        let space = match id {
            Some(id) => self.space(id),
            None => self.current(),
        };
        let Some(space) = space else { return Ok(self.compute_state()) };
        if space.local {
            // There is no server to leave, and the brains are the only
            // copy: taking them off the device is asked for by name.
            return Err(conflict(
                "error-local-mode",
                "there is no server to disconnect from in the Local space",
            ));
        }
        if remove {
            return self.remove_space(&space.id).await;
        }
        let _op = self.ops.lock().await;
        self.sign_out(&space).await?;
        self.publish();
        Ok(self.compute_state())
    }

    /// Takes a space off the device. Nothing is deleted from the notes
    /// folder: the folders of its brains are moved, whole, to a folder
    /// named after the space and the date, which the app never touches
    /// again. The intent is written down first, so that a removal cut
    /// short is finished at the next start.
    async fn remove_space(self: &Arc<Self>, id: &str) -> Result<DesktopState, Failure> {
        let _op = self.ops.lock().await;
        let Some(described) = self.space_settings(id).filter(|s| s.removing.is_none()) else {
            return Err(Failure::new(
                axum::http::StatusCode::NOT_FOUND,
                "error-not-found",
                "space not found",
            ));
        };
        if self.settings().transfers.iter().any(|t| transfer::involves(t, id) && transfer::is_running(t)) {
            return Err(conflict(
                "error-move-unfinished",
                "a brain is being copied from or to this space; wait for it or cancel it first",
            ));
        }
        let notes = self.notes_dir();
        let label = if described.is_flat() { described.name.clone() } else { described.folder.clone() };
        let stamp = {
            let fmt = time::macros::format_description!("[year]-[month]-[day] [hour][minute]");
            time::OffsetDateTime::now_utc().format(&fmt).unwrap_or_else(|_| memex_core::now().to_string())
        };
        let aside = settings::folder_name(&format!("{label} (removed {stamp})"), false, &|name| {
            notes.join(name).exists()
        });
        self.update_settings(|s| {
            if let Some(space) = s.space_mut(id) {
                space.removing = Some(aside.clone());
            }
            s.transfers.retain(|t| !transfer::involves(t, id));
        })
        .map_err(Failure::internal)?;
        self.finish_removal(id).await.map_err(Failure::internal)?;
        self.publish();
        Ok(self.compute_state())
    }

    /// Carries out the removal written in the settings of a space. Every
    /// step looks at what is already done.
    async fn finish_removal(self: &Arc<Self>, id: &str) -> Result<()> {
        let Some(described) = self.space_settings(id) else { return Ok(()) };
        let Some(aside) = described.removing.clone() else { return Ok(()) };
        let notes = self.notes_dir();
        let app = self.config.app_data_dir.clone();
        let space = self.space(id);
        if let Some(space) = &space {
            if let Some(active) = self.deactivate(space).await {
                // Best effort, tried twice: a connection kept from before
                // the server was last unreachable fails on first use.
                for _ in 0..2 {
                    let logout = self
                        .http
                        .post(format!("{}/api/v1/auth/logout", active.server_url))
                        .bearer_auth(&active.token)
                        .timeout(Duration::from_secs(5))
                        .send();
                    if logout.await.is_ok() {
                        break;
                    }
                }
            }
            if space.local {
                // What AI clients were given concerned this space alone.
                self.ai_forget(space).await?;
                self.deactivate_local(space).await;
            }
        }
        {
            let _exclusive = self.layout.write().await;
            let (described, notes, space, app) =
                (described.clone(), notes.clone(), space.clone(), app.clone());
            tokio::task::spawn_blocking(move || -> Result<()> {
                let target = notes.join(&aside);
                if !described.is_flat() {
                    let folder = notes.join(&described.folder);
                    if folder.is_dir() && !target.exists() {
                        if std::fs::read_dir(&folder)?.next().is_some() {
                            host::move_dir(&folder, &target)?;
                        } else {
                            std::fs::remove_dir(&folder)?;
                        }
                    }
                    return Ok(());
                }
                // Brains kept directly in the notes folder: each folder
                // moves on its own; one that already moved is skipped.
                let svc = match space {
                    Some(space) => space.svc.clone(),
                    None => Arc::new(Service::open_with(ServiceOptions {
                        data_dir: described.data_dir(&app),
                        brains_dir: Some(notes.clone()),
                    })?),
                };
                for brain in svc.store.list_brains()? {
                    let from = notes.join(&brain.slug);
                    if from.is_dir() {
                        std::fs::create_dir_all(&target)?;
                        host::move_dir(&from, &target.join(&brain.slug))?;
                    }
                }
                Ok(())
            })
            .await??;
        }
        // The folders are safe: the internals of the space can go.
        self.spaces.write().unwrap_or_else(|p| p.into_inner()).retain(|s| s.id != id);
        secrets::open(self.config.secret_store, &described.secrets_dir(&app)).clear()?;
        drop(space);
        let internals = if described.is_flat() {
            vec![described.data_dir(&app), described.sync_dir(&app)]
        } else {
            vec![described.secrets_dir(&app)]
        };
        let mut gone = true;
        for dir in internals {
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                // Still open somewhere (an event stream): the next start
                // finishes, the space is already out of sight.
                Err(e) => {
                    tracing::warn!("cannot remove {} yet: {e}", dir.display());
                    gone = false;
                }
            }
        }
        if !described.is_flat() {
            // Work that was ending when the space left may have made its
            // folder again. Only ever an empty one is removed.
            let _ = std::fs::remove_dir(notes.join(&described.folder));
        }
        self.update_settings(|s| {
            if gone {
                s.spaces.retain(|space| space.id != id);
            }
            if s.current.as_deref() == Some(id) {
                s.current =
                    s.spaces.iter().find(|space| space.removing.is_none()).map(|space| space.id.clone());
            }
        })
    }

    /// Moves the notes folder: every space, with what it keeps aside.
    async fn move_local_folder(self: &Arc<Self>, wanted: &str) -> Result<DesktopState, Failure> {
        let _op = self.ops.lock().await;
        let target = PathBuf::from(wanted.trim());
        if !target.is_absolute() {
            return Err(Failure::invalid("the folder must be an absolute path"));
        }
        let current = self.notes_dir();
        if target == current {
            return Ok(self.compute_state());
        }
        if target.starts_with(&current) {
            return Err(Failure::invalid("the new folder cannot be inside the current one"));
        }
        if target.is_file() {
            return Err(conflict("error-exists", "a file with this name already exists"));
        }
        // Syncing stops while folders change place, and resumes after.
        let spaces = self.spaces();
        let mut stopped = Vec::new();
        for space in &spaces {
            let token = self.deactivate(space).await.map(|active| active.token.clone());
            let was_local = self.deactivate_local(space).await;
            stopped.push((space.clone(), token, was_local));
        }
        let described = self.settings().spaces;
        let moved = {
            let _exclusive = self.layout.write().await;
            let (spaces, target, current) = (spaces.clone(), target.clone(), current.clone());
            tokio::task::spawn_blocking(move || -> Result<(), Failure> {
                std::fs::create_dir_all(&target)
                    .map_err(|e| Failure::invalid(format!("cannot use this folder: {e}")))?;
                let mut names: Vec<String> = Vec::new();
                for space in &described {
                    if !space.is_flat() {
                        names.push(space.folder.clone());
                    } else if let Some(open) = spaces.iter().find(|s| s.id == space.id) {
                        names.extend(open.svc.store.list_brains()?.into_iter().map(|b| b.slug));
                        names.push(host::QUARANTINE.to_string());
                    }
                }
                names.retain(|name| current.join(name).exists());
                if let Some(taken) = names.iter().find(|name| target.join(name).exists()) {
                    return Err(Failure::new(
                        axum::http::StatusCode::CONFLICT,
                        "error-exists",
                        format!("the new folder already contains {taken:?}"),
                    ));
                }
                let mut done: Vec<&String> = Vec::new();
                for name in &names {
                    if let Err(e) = host::move_dir(&current.join(name), &target.join(name)) {
                        // Put back what already moved: all or nothing.
                        for name in done {
                            let _ = host::move_dir(&target.join(name), &current.join(name));
                        }
                        return Err(Failure::invalid(format!("cannot move {name:?}: {e}")));
                    }
                    done.push(name);
                }
                for space in &described {
                    if let Some(open) = spaces.iter().find(|s| s.id == space.id) {
                        open.svc.set_brains_dir(&space.brains_dir(&target))?;
                    }
                }
                Ok(())
            })
            .await
            .map_err(Failure::internal)?
        };
        if moved.is_ok() {
            self.update_settings(|s| s.local_folder = Some(target)).map_err(Failure::internal)?;
        }
        for (space, token, was_local) in stopped {
            if let Some(token) = token {
                self.activate(&space, token).await.map_err(Failure::internal)?;
            }
            if was_local {
                self.activate_local(&space).await.map_err(Failure::internal)?;
            }
        }
        self.publish();
        moved.map(|_| self.compute_state())
    }

    /// The server issued a new session for this device (password change):
    /// it replaces the token of the space, and of no other.
    async fn adopt_token(self: &Arc<Self>, space: &Arc<Space>, token: String) -> Result<()> {
        let _op = self.ops.lock().await;
        space.secrets.set(&token)?;
        if self.deactivate(space).await.is_some() {
            self.activate(space, token).await?;
        }
        Ok(())
    }

    /// Runs a pass in every signed-in space and waits for them to end.
    async fn sync_all(&self) {
        let passes = self.spaces().into_iter().filter_map(|s| s.active()).map(|active| async move {
            active.manager.sync_now().await;
        });
        let mut running: Vec<_> = passes.map(tokio::spawn).collect();
        for pass in running.drain(..) {
            let _ = pass.await;
        }
    }
}

/// The running core of the desktop app.
pub struct Desktop {
    core: Arc<Core>,
    stop: tokio::sync::oneshot::Sender<()>,
    server: tokio::task::JoinHandle<()>,
}

impl Desktop {
    /// Starts the local API front and every space: its local instance
    /// and, if signed in, its sync engine. Must be called inside a Tokio
    /// runtime.
    pub async fn start(config: DesktopConfig) -> Result<Desktop> {
        Self::start_with(config, Tuning::default()).await
    }

    /// Like [`Desktop::start`], with other timings for the sync engine.
    #[doc(hidden)]
    pub async fn start_with(config: DesktopConfig, tuning: Tuning) -> Result<Desktop> {
        std::fs::create_dir_all(&config.app_data_dir)
            .with_context(|| format!("cannot create {}", config.app_data_dir.display()))?;
        let settings_path = config.app_data_dir.join("desktop.json");
        let hosted = config.hosted_url.clone();
        let (mut settings, converted) =
            Settings::load(&settings_path, &|server| Core::space_name(&hosted, server));
        if settings.device_id.is_empty() || converted {
            if settings.device_id.is_empty() {
                settings.device_id = memex_core::new_id();
            }
            // An install made before spaces becomes one space by this
            // write alone: no file of notes or of the app changes place.
            settings.save(&settings_path)?;
        }
        let idle_svc = Arc::new(
            Service::open_with(ServiceOptions {
                data_dir: config.app_data_dir.join("idle"),
                brains_dir: None,
            })
            .with_context(|| format!("cannot open the local data in {}", config.app_data_dir.display()))?,
        );
        let idle = memex_api::app(memex_api::AppState::new(
            idle_svc,
            memex_api::ApiOptions { desktop: Some(Default::default()), ..Default::default() },
        ));
        let ai = Arc::new(ai::Ai::new(&config.app_data_dir));

        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let http = tuning
            .http_client()?
            .timeout(Duration::from_secs(120))
            // Tokens travel in headers: never follow a redirect with them.
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let notes = settings.local_folder.clone().unwrap_or_else(|| config.default_brains_dir.clone());
        let (state, _) = watch::channel(DesktopState {
            desktop: true,
            connected: false,
            server_url: None,
            mode: None,
            hosted_url: config.hosted_url.clone(),
            user: None,
            local_folder: notes.display().to_string(),
            notes_folder: notes.display().to_string(),
            version: config.app_version.clone(),
            language: "en".into(),
            sync: SyncOverview::default(),
            space: None,
            spaces: Vec::new(),
            moves: Vec::new(),
        });
        let core = Arc::new(Core {
            config,
            tuning,
            idle,
            spaces: RwLock::new(Vec::new()),
            settings: Mutex::new(settings),
            http,
            state,
            ops: tokio::sync::Mutex::new(()),
            layout: tokio::sync::RwLock::new(()),
            secret: hex::encode(rand::random::<[u8; 32]>()),
            addr,
            ai,
            transfers: Mutex::default(),
            stopping: std::sync::atomic::AtomicBool::new(false),
        });

        // Resume every space; offline, the replicas are usable and
        // syncing starts when the server answers. A space that cannot be
        // opened does not keep the others from starting.
        for described in core.settings().spaces {
            if described.removing.is_some() {
                if let Err(e) = core.finish_removal(&described.id).await {
                    tracing::error!("cannot finish removing the space {}: {e}", described.name);
                }
                continue;
            }
            let space = match core.open_space(&described) {
                Ok(space) => space,
                Err(e) => {
                    tracing::error!("cannot open the space {}: {e:#}", described.name);
                    continue;
                }
            };
            core.spaces.write().unwrap_or_else(|p| p.into_inner()).push(space.clone());
            let started = async {
                if described.is_local() {
                    return core.activate_local(&space).await;
                }
                if !described.connected {
                    return Ok(());
                }
                // A hand-over of local brains that was cut short is
                // finished before anything syncs.
                core.finish_adoption(&space).await.context("cannot finish moving the local brains")?;
                match space.secrets.get() {
                    Ok(Some(token)) => core.activate(&space, token).await,
                    Ok(None) => {
                        tracing::warn!("no stored token: the space {} starts signed out", described.name);
                        Ok(())
                    }
                    Err(e) => {
                        tracing::warn!(
                            "cannot read the stored token ({e}): {} starts signed out",
                            described.name
                        );
                        Ok(())
                    }
                }
            };
            if let Err(e) = started.await {
                tracing::error!("cannot start the space {}: {e:#}", described.name);
            }
        }
        transfer::resume(&core);
        core.publish();

        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let router = front::router(core.clone());
        let server = tokio::spawn(async move {
            let serving = axum::serve(listener, router).with_graceful_shutdown(async {
                let _ = stopped.await;
            });
            if let Err(e) = serving.await {
                tracing::error!("the local API stopped: {e}");
            }
        });
        Ok(Desktop { core, stop, server })
    }

    /// URL the shell must open: `http://127.0.0.1:<port>/desktop/enter?secret=…`.
    pub fn entry_url(&self) -> String {
        format!("http://{}/desktop/enter?secret={}", self.core.addr, self.core.secret)
    }

    /// Address of the local API.
    pub fn local_addr(&self) -> SocketAddr {
        self.core.addr
    }

    /// The current state, as `GET /api/v1/desktop/state` reports it.
    pub fn state(&self) -> DesktopState {
        self.core.compute_state()
    }

    /// Follows state changes (tray icon, badges).
    pub fn subscribe(&self) -> watch::Receiver<DesktopState> {
        self.core.state.subscribe()
    }

    /// Runs a sync pass in every space now and waits for them to end.
    pub async fn sync_now(&self) {
        self.core.sync_all().await;
    }

    /// Lets the passes in flight finish and save their state, then stops
    /// the sync engines and the local API.
    pub async fn shutdown(self) {
        self.core.stopping.store(true, std::sync::atomic::Ordering::Relaxed);
        let _op = self.core.ops.lock().await;
        for space in self.core.spaces() {
            self.core.deactivate(&space).await;
            self.core.deactivate_local(&space).await;
        }
        let _ = self.stop.send(());
        // Open connections (the interface's event stream) would keep a
        // graceful stop waiting for ever.
        let mut server = self.server;
        if tokio::time::timeout(Duration::from_secs(2), &mut server).await.is_err() {
            server.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_decides_the_mode() {
        let official = OFFICIAL_INSTANCE_URL;
        assert_eq!(official, "https://app.openmemex.dev");
        for same in [
            official,
            "https://app.openmemex.dev/",
            "HTTPS://App.OpenMemex.dev",
            "https://app.openmemex.dev:443",
        ] {
            assert_eq!(ServerMode::of(same, official), ServerMode::Hosted, "{same}");
        }
        for other in [
            "https://memex.example.org",
            "http://app.openmemex.dev",
            "https://app.openmemex.dev:8443",
            "https://app.openmemex.dev.example.org",
            "https://app.openmemex.dev/other",
            "app.openmemex.dev",
            "",
        ] {
            assert_eq!(ServerMode::of(other, official), ServerMode::SelfHosted, "{other:?}");
        }
        // A test instance under a path, as a self-hosted server can be.
        assert_eq!(
            ServerMode::of("http://127.0.0.1:8080/memex/", "http://127.0.0.1:8080/memex"),
            ServerMode::Hosted
        );
    }

    #[test]
    fn modes_travel_as_snake_case() {
        assert_eq!(serde_json::to_string(&ServerMode::SelfHosted).unwrap(), "\"self_hosted\"");
        assert_eq!(serde_json::from_str::<ServerMode>("\"hosted\"").unwrap(), ServerMode::Hosted);
        assert_eq!(serde_json::from_str::<ServerMode>("\"local\"").unwrap(), ServerMode::Local);
        assert!(serde_json::from_str::<ServerMode>("\"cloud\"").is_err());
        // An address never stands for Local mode.
        assert_ne!(ServerMode::of("", OFFICIAL_INSTANCE_URL), ServerMode::Local);
    }
}
