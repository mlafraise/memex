//! Global state of the app: a handful of signals shared by every component.

use crate::api::{self, ApiError};
use crate::i18n;
use crate::logic::desktop::{self, AiState, AppInfo, DesktopState};
use crate::logic::paths;
use crate::logic::search::Mode as SearchMode;
use crate::logic::tree;
use crate::logic::types::*;
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq)]
pub enum Session {
    Loading,
    SignedOut,
    SignedIn(Me),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
}

impl Theme {
    pub fn as_str(self) -> &'static str {
        match self {
            Theme::Dark => "dark",
            Theme::Light => "light",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub id: u32,
    pub kind: ToastKind,
    pub text: String,
    /// Optional link (label, href) shown after the text.
    pub link: Option<(String, String)>,
    /// Optional text offered with a "Copy" button.
    pub copy: Option<String>,
}

/// Dialogs opened from several places (explorer, palette, folder views).
#[derive(Debug, Clone, PartialEq)]
pub enum Modal {
    NewNote {
        dir: String,
    },
    NewFolder {
        dir: String,
    },
    Rename {
        path: String,
    },
    Move {
        path: String,
    },
    Delete {
        path: String,
    },
    Share {
        path: String,
    },
    /// Say which note replaces the note `path`.
    Supersede {
        path: String,
    },
    NewBrain,
    /// Import existing notes; `into`: the folder of the current brain the
    /// dialog was opened on, if any.
    Import {
        into: Option<String>,
    },
    /// Encrypt the clear brain `slug`.
    EncryptBrain {
        slug: String,
        name: String,
    },
    /// Show and save a (new) recovery key.
    RecoveryKey,
    /// Desktop app: take a space off this device.
    RemoveSpace {
        space: String,
    },
    /// Desktop app: copy the brain `slug` to another space.
    MoveBrain {
        slug: String,
        name: String,
    },
}

/// Someone else recently changed a note.
#[derive(Debug, Clone, PartialEq)]
pub struct Presence {
    pub name: String,
    pub ai: bool,
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextMenu {
    pub x: i32,
    pub y: i32,
    /// Path of the entry (`""` for the brain root).
    pub path: String,
    pub is_dir: bool,
}

#[derive(Clone, Copy)]
pub struct AppState {
    pub status: RwSignal<Option<Status>>,
    pub session: RwSignal<Session>,
    pub brains: RwSignal<Vec<Brain>>,
    pub brains_loaded: RwSignal<bool>,
    /// Slug of the brain being shown.
    pub slug: RwSignal<String>,
    pub tree: RwSignal<Vec<TreeEntry>>,
    /// Slug the tree was loaded for (empty while loading).
    pub tree_for: RwSignal<String>,
    pub tree_missing: RwSignal<bool>,
    /// Why the brain being shown, an encrypted one, cannot be opened.
    pub tree_locked: RwSignal<Option<String>>,
    pub seq: RwSignal<i64>,
    pub expanded: RwSignal<HashSet<String>>,
    pub tabs: RwSignal<Vec<String>>,
    pub dirty: RwSignal<HashSet<String>>,
    pub online: RwSignal<bool>,
    pub toasts: RwSignal<Vec<Toast>>,
    pub theme: RwSignal<Theme>,
    pub modal: RwSignal<Option<Modal>>,
    pub menu: RwSignal<Option<ContextMenu>>,
    pub palette: RwSignal<bool>,
    pub presence: RwSignal<HashMap<String, Presence>>,
    /// UNIX seconds, refreshed regularly: relative times depend on it.
    pub now: RwSignal<i64>,
    pub edit_mode: RwSignal<bool>,
    /// The explorer leaves archived notes out (they are shown muted otherwise).
    pub hide_archived: RwSignal<bool>,
    pub right_open: RwSignal<bool>,
    pub explorer_open: RwSignal<bool>,
    pub explorer_width: RwSignal<f64>,
    pub public_url: RwSignal<String>,
    pub mobile: RwSignal<bool>,
    /// Last note shown (the graph highlights it).
    pub last_note: RwSignal<String>,
    /// Raw path and query string of the current URL.
    pub route: RwSignal<(String, String)>,
    /// Bumped when the list of connected AIs may have changed.
    pub auth_rev: RwSignal<u32>,
    /// Desktop app: state of the local instance (`None` on a plain server).
    pub desktop: RwSignal<Option<DesktopState>>,
    /// Desktop app, Local mode: access for AI assistants and the requests
    /// waiting for an answer (`None` anywhere else).
    pub ai: RwSignal<Option<AiState>>,
    /// Desktop app: a screen asked the server for something while offline.
    pub needs_connection: RwSignal<bool>,
    /// Whether the server offers semantic search (unknown until a search answered).
    pub semantic: RwSignal<Option<bool>>,
    pub search_mode: RwSignal<SearchMode>,
    /// Desktop app: the sync panel is open.
    pub sync_open: RwSignal<bool>,
    /// What the desktop/mobile shell says about itself (`None` in a browser).
    pub app_info: RwSignal<Option<AppInfo>>,
}

type Navigate = Rc<dyn Fn(&str, bool)>;

thread_local! {
    static APP: Cell<Option<AppState>> = const { Cell::new(None) };
    static NAVIGATE: RefCell<Option<Navigate>> = const { RefCell::new(None) };
    static TOAST_ID: Cell<u32> = const { Cell::new(0) };
    static TREE_TIMER: Cell<i32> = const { Cell::new(0) };
}

const K_THEME: &str = "memex.theme";
const K_SEARCH_MODE: &str = "memex.search.mode";
const K_BRAIN: &str = "memex.brain";
const K_EDIT: &str = "memex.edit";
const K_HIDE_ARCHIVED: &str = "memex.archived.hide";
const K_RIGHT: &str = "memex.right";
const K_EXPLORER: &str = "memex.explorer";
const K_EXPLORER_W: &str = "memex.explorer.width";

/// What the window remembers is kept per space: two spaces may hold a
/// brain of the same address.
fn scoped(key: String) -> String {
    let space = api::space();
    if space.is_empty() {
        key
    } else {
        format!("{key}@{space}")
    }
}

fn brain_key(slug: &str, what: &str) -> String {
    scoped(format!("memex.{what}.{slug}"))
}

/// Reads a key of the current space. What was stored before the app had
/// spaces belongs to the only space there was.
fn scoped_get(key: String) -> Option<String> {
    util::store_get(&scoped(key.clone())).or_else(|| {
        let alone =
            app().desktop.with_untracked(|d| d.as_ref().map(|d| d.spaces.len() == 1).unwrap_or(false));
        alone.then(|| util::store_get(&key)).flatten()
    })
}

fn brain_get(slug: &str, what: &str) -> Option<String> {
    scoped_get(format!("memex.{what}.{slug}"))
}

/// The app state. Panics only if called before `init` (a programming error).
pub fn app() -> AppState {
    APP.with(|a| a.get()).expect("state::init was not called")
}

pub fn init() -> AppState {
    let theme = match util::store_get(K_THEME).as_deref() {
        Some("light") => Theme::Light,
        // Dark is the default; light only when the user chose it.
        _ => Theme::Dark,
    };
    let state = AppState {
        status: RwSignal::new(None),
        session: RwSignal::new(Session::Loading),
        brains: RwSignal::new(Vec::new()),
        brains_loaded: RwSignal::new(false),
        slug: RwSignal::new(String::new()),
        tree: RwSignal::new(Vec::new()),
        tree_for: RwSignal::new(String::new()),
        tree_missing: RwSignal::new(false),
        tree_locked: RwSignal::new(None),
        seq: RwSignal::new(0),
        expanded: RwSignal::new(HashSet::new()),
        tabs: RwSignal::new(Vec::new()),
        dirty: RwSignal::new(HashSet::new()),
        online: RwSignal::new(false),
        toasts: RwSignal::new(Vec::new()),
        theme: RwSignal::new(theme),
        modal: RwSignal::new(None),
        menu: RwSignal::new(None),
        palette: RwSignal::new(false),
        presence: RwSignal::new(HashMap::new()),
        now: RwSignal::new(util::now()),
        edit_mode: RwSignal::new(util::store_get(K_EDIT).as_deref() == Some("1")),
        hide_archived: RwSignal::new(util::store_get(K_HIDE_ARCHIVED).as_deref() == Some("1")),
        right_open: RwSignal::new(util::store_get(K_RIGHT).as_deref() != Some("0")),
        explorer_open: RwSignal::new(util::store_get(K_EXPLORER).as_deref() != Some("0")),
        explorer_width: RwSignal::new(
            util::store_get(K_EXPLORER_W)
                .and_then(|w| w.parse::<f64>().ok())
                .unwrap_or(232.0)
                .clamp(180.0, 480.0),
        ),
        public_url: RwSignal::new(String::new()),
        mobile: RwSignal::new(util::media_matches("(max-width: 720px)")),
        last_note: RwSignal::new(String::new()),
        route: RwSignal::new((util::location_path(), util::location_search())),
        auth_rev: RwSignal::new(0),
        desktop: RwSignal::new(None),
        ai: RwSignal::new(None),
        needs_connection: RwSignal::new(false),
        semantic: RwSignal::new(None),
        search_mode: RwSignal::new(SearchMode::parse(&util::store_get(K_SEARCH_MODE).unwrap_or_default())),
        sync_open: RwSignal::new(false),
        app_info: RwSignal::new(None),
    };
    APP.with(|a| a.set(Some(state)));
    apply_theme(theme);
    state
}

pub fn set_navigate(f: Navigate) {
    NAVIGATE.with(|n| *n.borrow_mut() = Some(f));
}

/// Client-side navigation to an (already encoded) app URL.
pub fn nav(to: &str) {
    let f = NAVIGATE.with(|n| n.borrow().clone());
    if let Some(f) = f {
        f(to, false);
    }
}

pub fn nav_replace(to: &str) {
    let f = NAVIGATE.with(|n| n.borrow().clone());
    if let Some(f) = f {
        f(to, true);
    }
}

fn apply_theme(theme: Theme) {
    if let Some(root) = util::document().and_then(|d| d.document_element()) {
        let _ = root.set_attribute("data-theme", theme.as_str());
    }
}

impl AppState {
    // ----- session ---------------------------------------------------------------

    pub fn me(&self) -> Option<Me> {
        match self.session.get() {
            Session::SignedIn(me) => Some(me),
            _ => None,
        }
    }

    pub fn me_untracked(&self) -> Option<Me> {
        match self.session.get_untracked() {
            Session::SignedIn(me) => Some(me),
            _ => None,
        }
    }

    pub fn is_admin(&self) -> bool {
        self.me().map(|m| m.user.is_admin()).unwrap_or(false)
    }

    pub fn instance_name(&self) -> String {
        self.status
            .with(|s| s.as_ref().map(|s| s.instance_name.clone()))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "Memex".into())
    }

    /// Called after login, setup, invitation…: stores the user and loads the brains.
    pub fn signed_in(&self, user: User) {
        if !i18n::has_stored_choice() && !user.locale.is_empty() {
            i18n::set_locale(&user.locale);
        }
        self.session.set(Session::SignedIn(Me { user, ..Default::default() }));
        let this = *self;
        spawn_local(async move {
            this.load_me().await;
            this.load_brains().await;
        });
        crate::realtime::connect();
    }

    pub async fn load_me(&self) -> bool {
        match api::get::<Me>("/me").await {
            Ok(me) => {
                self.session.set(Session::SignedIn(me));
                true
            }
            Err(e) => {
                if e.is_unauthorized() || self.session.get_untracked() == Session::Loading {
                    self.session.set(Session::SignedOut);
                }
                false
            }
        }
    }

    pub async fn load_status(&self) {
        if let Ok(status) = api::get::<Status>("/status").await {
            let desktop = status.desktop;
            self.public_url.set(status.public_url.clone());
            self.status.set(Some(status));
            if desktop {
                self.load_desktop().await;
            }
        }
    }

    /// Desktop app: reads the state of the local instance. A plain server
    /// answers 404, which simply leaves the desktop features off.
    pub async fn load_desktop(&self) {
        if let Ok(state) = api::get::<DesktopState>("/desktop/state").await {
            self.set_desktop(state);
            // Requests of AI clients are answered from any space.
            self.load_ai().await;
        }
    }

    /// Local mode: reads what the core says about AI access. An older
    /// core answers 404, which leaves the feature off.
    pub async fn load_ai(&self) {
        let fresh = api::get::<AiState>("/desktop/ai").await.ok();
        if self.ai.with_untracked(|current| *current != fresh) {
            self.ai.set(fresh);
        }
    }

    pub fn set_desktop(&self, desktop: DesktopState) {
        let (connected, local) = (desktop.connected, desktop.is_local());
        api::set_space(desktop.space.as_deref().unwrap_or_default());
        self.status.update(|s| {
            if let Some(s) = s {
                s.connected = connected;
                s.local = local;
            }
        });
        if !desktop.sync.is_offline() {
            self.needs_connection.set(false);
        }
        self.desktop.set(Some(desktop));
    }

    /// The address other people and AI clients reach this instance at. In
    /// the desktop app that is the server it is connected to, never the
    /// local instance behind the window.
    pub fn server_address(&self) -> String {
        self.desktop
            .with(|d| d.as_ref().and_then(|d| d.server_url.clone()))
            .unwrap_or_else(|| self.public_url.get())
    }

    pub fn is_desktop(&self) -> bool {
        self.status.with(|s| s.as_ref().map(|s| s.desktop).unwrap_or(false))
    }

    /// The app runs in Local mode: no server, no account, nothing that
    /// involves other people or other devices.
    pub fn is_local(&self) -> bool {
        self.status.with(|s| s.as_ref().map(|s| s.desktop && s.local).unwrap_or(false))
    }

    pub fn is_local_untracked(&self) -> bool {
        self.status.with_untracked(|s| s.as_ref().map(|s| s.desktop && s.local).unwrap_or(false))
    }

    pub fn is_desktop_untracked(&self) -> bool {
        self.status.with_untracked(|s| s.as_ref().map(|s| s.desktop).unwrap_or(false))
    }

    /// Addresses of the "report a bug" and "suggest an idea" forms, once
    /// the server has said where the project lives.
    pub fn feedback_urls(&self) -> Option<(String, String)> {
        use crate::logic::feedback;
        let (repository, server_version) =
            self.status.with(|s| s.as_ref().map(|s| (s.repository_url.clone(), s.version.clone())))?;
        if repository.is_empty() {
            return None;
        }
        let shell = self.app_info.get();
        let version =
            shell.as_ref().map(|i| i.version.clone()).filter(|v| !v.is_empty()).unwrap_or(server_version);
        let user_agent = util::window().and_then(|w| w.navigator().user_agent().ok()).unwrap_or_default();
        let platform =
            feedback::platform(shell.as_ref().map(|i| (i.platform.as_str(), i.arch.as_str())), &user_agent);
        Some((feedback::bug_url(&repository, &version, &platform), feedback::idea_url(&repository)))
    }

    /// Asks the shell what it is (once, at startup). Nothing happens in a browser.
    pub async fn load_app_info(&self) {
        if let Some(info) =
            util::shell_call_json::<AppInfo>("app_info", &wasm_bindgen::JsValue::UNDEFINED).await
        {
            self.app_info.set(Some(info));
        }
    }

    /// False on phones, where the notes folder is not something the user can open.
    pub fn has_visible_folder(&self) -> bool {
        self.app_info.with(|i| desktop::has_visible_folder(i.as_ref()))
    }

    pub fn has_visible_folder_untracked(&self) -> bool {
        self.app_info.with_untracked(|i| desktop::has_visible_folder(i.as_ref()))
    }

    pub fn download_method(&self) -> desktop::Download {
        self.app_info.with(|i| desktop::download_method(i.as_ref()))
    }

    /// The account no longer exists: leave for the sign-in screen (or the
    /// onboarding, in the app) without treating it as an expired session.
    pub fn account_closed(&self) {
        crate::realtime::disconnect();
        self.brains.set(Vec::new());
        self.brains_loaded.set(false);
        self.tree.set(Vec::new());
        self.tree_for.set(String::new());
        if self.is_desktop_untracked() {
            self.status.update(|s| {
                if let Some(s) = s {
                    s.connected = false;
                }
            });
            self.desktop.set(None);
            nav_replace("/connect");
            let this = *self;
            spawn_local(async move {
                this.load_status().await;
            });
        } else {
            SIGNING_OUT.with(|flag| flag.set(true));
            self.session.set(Session::SignedOut);
            nav("/login");
        }
    }

    pub fn set_search_mode(&self, mode: SearchMode) {
        self.search_mode.set(mode);
        util::store_set(K_SEARCH_MODE, mode.as_str());
    }

    pub async fn load_brains(&self) {
        match api::get::<Brains>("/brains").await {
            Ok(list) => {
                self.brains.set(list.brains);
                self.brains_loaded.set(true);
            }
            Err(e) => self.error(&e),
        }
    }

    pub fn sign_out(&self) {
        // The app: the session to close is the one of the current space
        // with its server. The space stays, with its notes on this device.
        if self.is_desktop_untracked() {
            spawn_local(async move {
                let body = serde_json::json!({ "space": api::space(), "remove_local_data": false });
                match api::exec("POST", "/desktop/disconnect", Some(&body)).await {
                    Ok(()) => {
                        api::set_space("");
                        util::assign("/");
                    }
                    Err(e) => app().error(&e),
                }
            });
            return;
        }
        // The route guard reacts to the signed-out state before any
        // navigation issued here: tell it this is a deliberate sign-out, so it
        // goes to `/login` instead of `/login?next=…` (which is for expired
        // sessions and would bring the next user back to this page).
        SIGNING_OUT.with(|flag| flag.set(true));
        crate::realtime::disconnect();
        self.session.set(Session::SignedOut);
        nav("/login");
        let this = *self;
        spawn_local(async move {
            let _ = api::exec::<()>("POST", "/auth/logout", None).await;
            this.brains.set(Vec::new());
            this.brains_loaded.set(false);
            this.tree.set(Vec::new());
            this.tree_for.set(String::new());
        });
    }

    // ----- brains and tree -----------------------------------------------------------

    pub fn brain(&self) -> Option<Brain> {
        let slug = self.slug.get();
        self.brains.with(|list| list.iter().find(|b| b.slug == slug || b.id == slug).cloned())
    }

    pub fn brain_untracked(&self) -> Option<Brain> {
        let slug = self.slug.get_untracked();
        self.brains.with_untracked(|list| list.iter().find(|b| b.slug == slug || b.id == slug).cloned())
    }

    pub fn last_brain(&self) -> Option<String> {
        scoped_get(K_BRAIN.to_string())
    }

    /// Switches the brain being shown (called by the router).
    pub fn open_brain(&self, slug: &str) {
        if self.slug.get_untracked() == slug {
            return;
        }
        self.slug.set(slug.to_string());
        util::store_set(&scoped(K_BRAIN.to_string()), slug);
        self.tree.set(Vec::new());
        self.tree_for.set(String::new());
        self.tree_missing.set(false);
        self.tree_locked.set(None);
        self.seq.set(0);
        self.dirty.set(HashSet::new());
        self.tabs
            .set(brain_get(slug, "tabs").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default());
        self.last_note.set(brain_get(slug, "last").unwrap_or_default());
        self.expanded.set(
            brain_get(slug, "expanded")
                .and_then(|v| serde_json::from_str::<Vec<String>>(&v).ok())
                .unwrap_or_default()
                .into_iter()
                .collect(),
        );
        let this = *self;
        spawn_local(async move { this.load_tree().await });
    }

    pub async fn load_tree(&self) {
        let slug = self.slug.get_untracked();
        if slug.is_empty() {
            return;
        }
        match api::get::<Tree>(&format!("/brains/{}/tree", paths::encode_segment(&slug))).await {
            Ok(t) => {
                if self.slug.get_untracked() != slug {
                    return;
                }
                let entries = tree::with_implied_folders(t.entries);
                if self.tree.with_untracked(|old| *old != entries) {
                    // Tabs of files that no longer exist (deleted elsewhere) go away.
                    let gone =
                        self.tabs.with_untracked(|t| t.iter().any(|p| !entries.iter().any(|e| e.path == *p)));
                    if gone {
                        self.tabs.update(|t| t.retain(|p| entries.iter().any(|e| e.path == *p)));
                        self.save_tabs();
                    }
                    self.tree.set(entries);
                }
                if self.seq.get_untracked() != t.seq {
                    self.seq.set(t.seq);
                }
                self.tree_missing.set(false);
                self.tree_locked.set(None);
                if self.tree_for.get_untracked() != slug {
                    self.tree_for.set(slug);
                }
            }
            Err(e) => {
                if e.is_not_found() {
                    self.tree_missing.set(true);
                    self.tree_for.set(slug);
                } else if e.code.starts_with("error-brain-") || e.code == "error-decrypt" {
                    // An encrypted brain this session cannot open: said in
                    // place of its content.
                    self.tree_locked.set(Some(e.text()));
                    self.tree_for.set(slug);
                } else if !e.is_unauthorized() && e.status != 0 {
                    self.error(&e);
                }
            }
        }
    }

    /// Refetches the tree soon; bursts of events cause a single request.
    pub fn refresh_tree_soon(&self) {
        let this = *self;
        util::clear_timeout(TREE_TIMER.with(|t| t.get()));
        let id = util::set_timeout(move || spawn_local(async move { this.load_tree().await }), 120);
        TREE_TIMER.with(|t| t.set(id));
    }

    pub fn refresh_tree(&self) {
        let this = *self;
        spawn_local(async move { this.load_tree().await });
    }

    pub fn tree_ready(&self) -> bool {
        let slug = self.slug.get();
        !slug.is_empty() && self.tree_for.get() == slug
    }

    pub fn entry(&self, path: &str) -> Option<TreeEntry> {
        self.tree.with(|t| t.iter().find(|e| e.path == path).cloned())
    }

    pub fn entry_untracked(&self, path: &str) -> Option<TreeEntry> {
        self.tree.with_untracked(|t| t.iter().find(|e| e.path == path).cloned())
    }

    /// Level of the caller on a folder (`""` is the brain root).
    pub fn dir_level(&self, dir: &str) -> Level {
        if dir.is_empty() {
            self.brain().map(|b| b.level).unwrap_or_default()
        } else {
            self.entry(dir).map(|e| e.level).unwrap_or_default()
        }
    }

    pub fn dir_level_untracked(&self, dir: &str) -> Level {
        if dir.is_empty() {
            self.brain_untracked().map(|b| b.level).unwrap_or_default()
        } else {
            self.entry_untracked(dir).map(|e| e.level).unwrap_or_default()
        }
    }

    pub fn toggle_folder(&self, path: &str) {
        self.expanded.update(|set| {
            if !set.remove(path) {
                set.insert(path.to_string());
            }
        });
        self.save_expanded();
    }

    pub fn expand_to(&self, path: &str) {
        let missing: Vec<String> = tree::ancestors(path)
            .into_iter()
            .filter(|a| self.expanded.with_untracked(|s| !s.contains(a)))
            .collect();
        if !missing.is_empty() {
            self.expanded.update(|set| set.extend(missing));
            self.save_expanded();
        }
    }

    fn save_expanded(&self) {
        let slug = self.slug.get_untracked();
        let list: Vec<String> = self.expanded.with_untracked(|s| s.iter().cloned().collect());
        util::store_set_json(&brain_key(&slug, "expanded"), &list);
    }

    // ----- tabs ----------------------------------------------------------------------

    fn save_tabs(&self) {
        let slug = self.slug.get_untracked();
        self.tabs.with_untracked(|t| util::store_set_json(&brain_key(&slug, "tabs"), t));
    }

    pub fn open_tab(&self, path: &str) {
        if self.tabs.with_untracked(|t| t.iter().any(|p| p == path)) {
            return;
        }
        self.tabs.update(|t| {
            t.push(path.to_string());
            if t.len() > 12 {
                t.remove(0);
            }
        });
        self.save_tabs();
    }

    /// Remembers the note being read (the graph highlights it).
    pub fn set_last_note(&self, path: &str) {
        if self.last_note.get_untracked() != path {
            self.last_note.set(path.to_string());
            util::store_set(&brain_key(&self.slug.get_untracked(), "last"), path);
        }
    }

    /// Closes a tab; returns the path to show next when it was the active one.
    pub fn close_tab(&self, path: &str, active: &str) -> Option<String> {
        let index = self.tabs.with_untracked(|t| t.iter().position(|p| p == path))?;
        self.tabs.update(|t| {
            t.remove(index);
        });
        self.dirty.update(|d| {
            d.remove(path);
        });
        self.save_tabs();
        if path != active {
            return None;
        }
        let next = self.tabs.with_untracked(|t| t.get(index).or_else(|| t.last()).cloned());
        Some(next.unwrap_or_default())
    }

    /// A file was renamed or moved: follow it in tabs and folders.
    pub fn path_moved(&self, from: &str, to: &str) {
        let rewrite = |p: &String| -> String {
            if p == from {
                to.to_string()
            } else if paths::is_within(p, from) {
                format!("{to}{}", &p[from.len()..])
            } else {
                p.clone()
            }
        };
        self.tabs.update(|t| t.iter_mut().for_each(|p| *p = rewrite(p)));
        self.expanded.update(|set| *set = set.iter().map(rewrite).collect());
        self.save_tabs();
        self.save_expanded();
    }

    pub fn path_deleted(&self, path: &str) {
        self.tabs.update(|t| t.retain(|p| !paths::is_within(p, path)));
        self.save_tabs();
    }

    // ----- URLs ----------------------------------------------------------------------

    pub fn note_url(&self, path: &str) -> String {
        url_for(&self.slug.get_untracked(), path)
    }

    pub fn go(&self, path: &str) {
        nav(&self.note_url(path));
    }

    // ----- appearance ----------------------------------------------------------------

    pub fn set_theme(&self, theme: Theme) {
        self.theme.set(theme);
        util::store_set(K_THEME, theme.as_str());
        apply_theme(theme);
    }

    pub fn toggle_theme(&self) {
        self.set_theme(if self.theme.get_untracked() == Theme::Dark { Theme::Light } else { Theme::Dark });
    }

    pub fn set_edit_mode(&self, edit: bool) {
        self.edit_mode.set(edit);
        util::store_set(K_EDIT, if edit { "1" } else { "0" });
    }

    pub fn set_hide_archived(&self, hide: bool) {
        self.hide_archived.set(hide);
        util::store_set(K_HIDE_ARCHIVED, if hide { "1" } else { "0" });
    }

    /// Archives notes or restores them, as one entry of the history.
    pub fn archive_notes(&self, paths: Vec<String>, archived: bool) {
        let this = *self;
        let slug = self.slug.get_untracked();
        spawn_local(async move {
            let count = paths.len().to_string();
            let body = serde_json::json!({ "paths": paths, "archived": archived });
            let url = format!("/brains/{}/archive", crate::logic::paths::encode_segment(&slug));
            match api::exec("POST", &url, Some(&body)).await {
                Ok(()) => {
                    let key = if archived { "ui-toast-archived" } else { "ui-toast-restored" };
                    this.success(crate::i18n::tua(key, &[("n", &count)]));
                    this.load_tree().await;
                }
                Err(e) => this.error(&e),
            }
        });
    }

    /// Pins notes or unpins them, as one entry of the history.
    pub fn pin_notes(&self, paths: Vec<String>, pinned: bool) {
        let this = *self;
        let slug = self.slug.get_untracked();
        spawn_local(async move {
            let body = serde_json::json!({ "paths": paths, "pinned": pinned });
            let url = format!("/brains/{}/pin", crate::logic::paths::encode_segment(&slug));
            match api::exec("POST", &url, Some(&body)).await {
                Ok(()) => {
                    this.success(crate::i18n::tu(if pinned {
                        "ui-toast-pinned"
                    } else {
                        "ui-toast-unpinned"
                    }));
                    this.load_tree().await;
                }
                Err(e) => this.error(&e),
            }
        });
    }

    pub fn toggle_right(&self) {
        let open = !self.right_open.get_untracked();
        self.right_open.set(open);
        util::store_set(K_RIGHT, if open { "1" } else { "0" });
    }

    pub fn toggle_explorer(&self) {
        let open = !self.explorer_open.get_untracked();
        self.explorer_open.set(open);
        util::store_set(K_EXPLORER, if open { "1" } else { "0" });
    }

    pub fn set_explorer_width(&self, width: f64) {
        let width = width.clamp(180.0, 480.0);
        self.explorer_width.set(width);
        util::store_set(K_EXPLORER_W, &format!("{width:.0}"));
    }

    // ----- toasts --------------------------------------------------------------------

    pub fn push_toast(
        &self,
        kind: ToastKind,
        text: String,
        link: Option<(String, String)>,
        copy: Option<String>,
    ) {
        let id = TOAST_ID.with(|c| {
            c.set(c.get() + 1);
            c.get()
        });
        let sticky = link.is_some() || copy.is_some();
        let ms = if sticky {
            15_000
        } else if kind == ToastKind::Error {
            7_000
        } else {
            3_500
        };
        self.toasts.update(|t| {
            // The same message twice in a row is noise.
            t.retain(|x| x.text != text);
            t.push(Toast { id, kind, text, link, copy });
            if t.len() > 4 {
                t.remove(0);
            }
        });
        let toasts = self.toasts;
        util::set_timeout(move || toasts.update(|t| t.retain(|x| x.id != id)), ms);
    }

    pub fn info(&self, text: impl Into<String>) {
        self.push_toast(ToastKind::Info, text.into(), None, None);
    }

    pub fn success(&self, text: impl Into<String>) {
        self.push_toast(ToastKind::Success, text.into(), None, None);
    }

    pub fn error_text(&self, text: impl Into<String>) {
        self.push_toast(ToastKind::Error, text.into(), None, None);
    }

    /// Shows an API error (a lost session is handled by the redirect to login).
    pub fn error(&self, e: &ApiError) {
        // Desktop app, offline: screens that need the server show one inline
        // notice instead of a toast per failed request.
        if e.status == 503 && e.code == "error-network" && self.is_desktop_untracked() {
            if !self.needs_connection.get_untracked() {
                self.needs_connection.set(true);
            }
            return;
        }
        if !e.is_unauthorized() {
            self.error_text(e.text());
        }
    }
}

pub fn url_for(slug: &str, path: &str) -> String {
    if path.is_empty() {
        format!("/b/{}", paths::encode_segment(slug))
    } else {
        format!("/b/{}/{}", paths::encode_segment(slug), paths::encode_path(path))
    }
}

thread_local! {
    static SIGNING_OUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// True once, right after the user chose to sign out.
pub fn take_signing_out() -> bool {
    SIGNING_OUT.with(|flag| flag.replace(false))
}

/// Desktop app: the space this window shows no longer exists. Start again
/// from the space the app is in now.
pub fn on_space_gone() {
    api::set_space("");
    util::assign("/");
}

/// The session expired: show the login screen (keeping where we were).
pub fn on_unauthorized() {
    let Some(state) = APP.with(|a| a.get()) else { return };
    if matches!(state.session.get_untracked(), Session::SignedIn(_)) {
        state.session.set(Session::SignedOut);
        crate::realtime::disconnect();
    }
}
