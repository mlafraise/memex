//! The service layer: every operation on brains goes through here.
//!
//! REST, MCP and sync are thin adapters over [`Service`]. Each method takes
//! the calling [`Principal`] and checks its rights before doing anything, so
//! the three interfaces cannot disagree about who may do what.
//!
//! The code is synchronous; async callers use `spawn_blocking`.

mod archive;
mod brains;
mod compact;
mod convert;
mod encryption;
mod events;
mod files;
mod grants;
mod graph;
mod import;
mod indexes;
mod maintenance;
mod private;
mod quota;
mod reads;
pub mod retrieve;
pub mod semantic;

pub use archive::{PassageSelector, ToSort, ToSortNote, TO_SORT_DAYS, TO_SORT_MAX};
pub use brains::{BrainInfo, TRASH_RETENTION_DAYS, WITH_ACCOUNT};
pub use compact::{CompactOptions, Compaction, HistoriesLock};
pub use encryption::{KeyState, ENCRYPTED_IDLE_SECS};
pub use events::Event;
pub use files::{redact_change, FileContent, TreeEntry, WriteMode, WriteOutcome, AUTOSAVE_WINDOW_SECS};
pub use grants::{GrantInfo, Shared, PENDING_SHARE_TTL};
pub use graph::{Graph, GraphEdge, GraphNode, LinkInfo};
pub use import::{
    ImportBrain, ImportFailure, ImportLimits, ImportReport, ImportState, ImportStatus, ImportTarget,
    RenamedFile, SkippedFile, SourceFile, SourceKind, IMPORT_IDLE,
};
pub use indexes::{IndexLimits, INDEX_IDLE_SECS, INDEX_WRITER_IDLE_SECS, MAX_OPEN_INDEXES};
pub use maintenance::{ReconcileReport, SyncedChange};
pub use quota::{OwnedBrain, Usage};
pub use reads::READ_FLUSH_SECS;
pub use retrieve::{Neighbor, Passage, Retrieval, RetrieveOptions};
pub use semantic::{SearchHit, SearchMode, SearchOptions, SearchResults, SemanticHit, SemanticStatus};

use memex_core::perm::Access;
use memex_core::{Brain, Error, Principal, Result};
use memex_search::SearchIndex;
use memex_store::{AuditEntry, Store};
use memex_vault::{Vault, VaultOptions};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// Where a [`Service`] keeps its files.
#[derive(Debug, Clone)]
pub struct ServiceOptions {
    /// Database, histories, search indexes and trash.
    pub data_dir: PathBuf,
    /// Brain folders. `None` keeps them in `data_dir/brains`. The desktop
    /// app points this at a user-visible folder while its internals stay in
    /// the application data directory.
    pub brains_dir: Option<PathBuf>,
}

/// File name of the database in the data directory.
pub(crate) const DATABASE: &str = "memex.db";

pub struct Service {
    pub store: Arc<Store>,
    data_dir: PathBuf,
    /// See [`Service::open`].
    private: bool,
    brains_dir: std::sync::RwLock<PathBuf>,
    vaults: Mutex<HashMap<String, Arc<Vault>>>,
    indexes: indexes::OpenIndexes,
    events: broadcast::Sender<Event>,
    semantic: Arc<semantic::Semantic>,
    /// Resolved links of recently searched brains (see [`retrieve`]).
    links: retrieve::LinkCache,
    /// One lock per brain, held by every operation that checks the state of
    /// a brain and then changes it.
    write_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Paths that reconciliation leaves out of the index (see
    /// [`Service::set_ignore`]).
    ignore: std::sync::RwLock<Option<IgnoreRule>>,
    /// See [`Service::scope_admins`].
    admins_scoped: AtomicBool,
    /// Encrypted brains whose keys are in memory.
    open_brains: encryption::OpenBrains,
    /// See [`Service::set_autosave_window`].
    autosave_window: std::sync::atomic::AtomicI64,
    /// Archived notes of recently used brains (see [`archive`]).
    archived: archive::ArchivedCache,
    /// Reads of notes not written to the database yet (see [`reads`]).
    reads: reads::ReadLog,
    /// Brains whose search index was seen to hold their notes.
    indexes_checked: std::sync::RwLock<std::collections::HashSet<String>>,
    /// Stored paths already reported as unusable (see
    /// [`Service::usable_path`]).
    bad_paths: Mutex<std::collections::HashSet<(String, String)>>,
    /// Imports under way (see [`import`]).
    imports: import::Imports,
    /// Called with each event at the moment it is emitted, so that a test
    /// can look at the state its listeners would find.
    #[cfg(test)]
    pub(crate) emit_observer: Mutex<Option<EmitObserver>>,
}

#[cfg(test)]
pub(crate) type EmitObserver = Box<dyn Fn(&Service, &Event) + Send + Sync>;

/// A brain in the list an administrator gets of the whole instance (see
/// [`Service::admin_brains`]).
#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct AdminBrain {
    pub id: String,
    pub name: String,
    /// The people owning its root; its creator when nobody does.
    pub owners: Vec<BrainOwner>,
    /// The administrator role does not open it: it was created while
    /// anyone could sign up, or by an account created then.
    pub private: bool,
}

/// Someone a brain belongs to.
#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct BrainOwner {
    pub id: String,
    pub name: String,
    pub email: String,
}

/// Decides whether a brain-relative path is left out of the index.
pub type IgnoreRule = Arc<dyn Fn(&str) -> bool + Send + Sync>;

impl Service {
    /// Opens the data directory of a server, creating it and the database
    /// if needed.
    ///
    /// The directory is kept to the account running Memex (Unix): it and
    /// the folders made in it have mode 0700, notes and the database mode
    /// 0600, whatever the umask of the process. A directory that an earlier
    /// version left readable by others is closed here, once.
    pub fn open(data_dir: &Path) -> Result<Service> {
        Self::open_as(ServiceOptions { data_dir: data_dir.to_path_buf(), brains_dir: None }, true)
    }

    /// Like [`Service::open`], with the brain folders possibly kept outside
    /// the data directory, for the desktop app. Nothing is closed to other
    /// accounts here: the brain folders are the user's own, read by other
    /// programs, and files get the modes the user's umask gives.
    pub fn open_with(options: ServiceOptions) -> Result<Service> {
        Self::open_as(options, false)
    }

    fn open_as(options: ServiceOptions, private: bool) -> Result<Service> {
        let data_dir = options.data_dir.as_path();
        let brains_dir = options.brains_dir.unwrap_or_else(|| data_dir.join("brains"));
        let create_dir: fn(&Path) -> std::io::Result<()> =
            if private { private::create_dir_all } else { |dir| std::fs::create_dir_all(dir) };
        if private {
            private::close_data_dir(data_dir);
        }
        create_dir(&brains_dir)?;
        for sub in ["history", "index", "trash"] {
            create_dir(&data_dir.join(sub))?;
        }
        let store = Arc::new(Store::open(&data_dir.join(DATABASE))?);
        if private {
            // The database is created by its library, with the modes the
            // umask gives.
            for suffix in ["", "-wal", "-shm"] {
                private::close_one(&data_dir.join(format!("{DATABASE}{suffix}")));
            }
        }
        let (events, _) = broadcast::channel(1024);
        let semantic = Arc::new(semantic::Semantic::new(store.clone(), data_dir));
        let service = Service {
            store,
            data_dir: data_dir.to_path_buf(),
            private,
            brains_dir: std::sync::RwLock::new(brains_dir),
            vaults: Mutex::new(HashMap::new()),
            indexes: indexes::OpenIndexes::default(),
            events,
            semantic,
            links: retrieve::LinkCache::default(),
            write_locks: Mutex::default(),
            ignore: std::sync::RwLock::new(None),
            admins_scoped: AtomicBool::new(false),
            open_brains: encryption::OpenBrains::default(),
            autosave_window: std::sync::atomic::AtomicI64::new(AUTOSAVE_WINDOW_SECS),
            archived: archive::ArchivedCache::default(),
            reads: reads::ReadLog::default(),
            indexes_checked: std::sync::RwLock::default(),
            bad_paths: Mutex::default(),
            imports: import::Imports::default(),
            #[cfg(test)]
            emit_observer: Mutex::default(),
        };
        service.finish_conversions();
        Ok(service)
    }

    /// Changes for how long the saves of the editor join the entry of the
    /// history their first one opened ([`AUTOSAVE_WINDOW_SECS`] by default).
    /// With 0 every save is an entry of its own.
    pub fn set_autosave_window(&self, seconds: i64) {
        self.autosave_window.store(seconds.max(0), Ordering::Relaxed);
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Live stream of everything that happens. Receivers must filter by rights.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub fn emit(&self, event: Event) {
        #[cfg(test)]
        if let Some(observer) = self.emit_observer.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            observer(self, &event);
        }
        // No receiver is not an error.
        let _ = self.events.send(event);
    }

    /// The lock serializing writers of one brain. Checking what a file holds
    /// and then replacing it are two steps; without the lock another writer
    /// could slip between them and its change would be judged against, or
    /// overwritten by, a decision made on stale information.
    pub(crate) fn write_lock(&self, brain_id: &str) -> Arc<Mutex<()>> {
        self.write_locks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(brain_id.to_string())
            .or_default()
            .clone()
    }

    /// Sets which files found on disk are not Memex content: reconciliation
    /// neither indexes them nor records them in the history, and drops
    /// those it indexed earlier. The desktop app passes the rules of its
    /// sync engine, so that what never syncs never shows either. A server
    /// has no rule: everything in a brain folder is content.
    pub fn set_ignore(&self, rule: IgnoreRule) {
        *self.ignore.write().unwrap_or_else(|p| p.into_inner()) = Some(rule);
    }

    pub(crate) fn is_ignored(&self, path: &str) -> bool {
        self.ignore.read().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|rule| rule(path))
    }

    /// The folder holding one sub-folder per brain.
    pub fn brains_dir(&self) -> PathBuf {
        self.brains_dir.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Points the service at another brains folder. The caller has already
    /// moved the brain folders there and guarantees that no operation is in
    /// flight: open vaults are dropped so that none keeps writing to the old
    /// location.
    pub fn set_brains_dir(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        *self.brains_dir.write().unwrap_or_else(|p| p.into_inner()) = dir.to_path_buf();
        self.vaults.lock().unwrap_or_else(|p| p.into_inner()).clear();
        Ok(())
    }

    /// Forgets a brain without touching its folder: index, history and
    /// database rows go, the files stay where they are. Used for local
    /// replicas, whose files the caller disposes of itself.
    pub fn detach_brain(&self, brain_id: &str) -> Result<()> {
        let Some(brain) = self.store.get_brain(brain_id)? else { return Ok(()) };
        self.forget(&brain.id);
        let _ = std::fs::remove_dir_all(self.index_dir(&brain));
        let _ = std::fs::remove_dir_all(self.history_dir(&brain));
        let event = self.brains_changed_around(&brain.id);
        self.store.delete_brain(&brain.id)?;
        self.emit(event);
        Ok(())
    }

    pub(crate) fn brain_dir(&self, brain: &Brain) -> PathBuf {
        self.brains_dir().join(&brain.slug)
    }

    pub(crate) fn history_dir(&self, brain: &Brain) -> PathBuf {
        self.data_dir.join("history").join(format!("{}.git", brain.id))
    }

    pub(crate) fn index_dir(&self, brain: &Brain) -> PathBuf {
        self.data_dir.join("index").join(&brain.id)
    }

    pub(crate) fn vault(&self, brain: &Brain) -> Result<Arc<Vault>> {
        let mut vaults = self.vaults.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(v) = vaults.get(&brain.id) {
            return Ok(v.clone());
        }
        let v = Arc::new(Vault::open_with(
            &self.brain_dir(brain),
            &self.history_dir(brain),
            self.store.cipher(&brain.id)?,
            self.vault_options(),
        )?);
        vaults.insert(brain.id.clone(), v.clone());
        Ok(v)
    }

    /// How this service opens its vaults: closed to other accounts on a
    /// server, with the user's own modes in the desktop app.
    pub(crate) fn vault_options(&self) -> VaultOptions {
        VaultOptions { private: self.private }
    }

    /// The search index of a brain, opened if it is not. Opening prepares
    /// it for searches only; it is closed again once idle (see
    /// [`Service::close_idle_indexes`]).
    pub(crate) fn index(&self, brain: &Brain) -> Result<Arc<SearchIndex>> {
        self.indexes.get_or_open(&brain.id, || {
            let index = match self.store.cipher(&brain.id)? {
                None => SearchIndex::open(&self.index_dir(brain))?,
                Some(cipher) => SearchIndex::open_encrypted(&self.index_dir(brain), cipher.index_key())?,
            };
            if self.private {
                private::close_one(&self.index_dir(brain));
            }
            Ok(index)
        })
    }

    pub(crate) fn forget(&self, brain_id: &str) {
        self.vaults.lock().unwrap_or_else(|p| p.into_inner()).remove(brain_id);
        self.indexes.forget(brain_id);
        self.links.forget(brain_id);
        self.archived.forget(brain_id);
    }

    /// Feeds the search index of `brain` again when it was recreated empty
    /// (its format changed with a new version of Memex, or it was damaged).
    /// Looked at once per brain and per run; a brain being written to is
    /// left for the next request.
    fn ensure_index(&self, brain: &Brain) {
        if self.indexes_checked.read().unwrap_or_else(|p| p.into_inner()).contains(&brain.id) {
            return;
        }
        let lock = self.write_lock(&brain.id);
        let Ok(_guard) = lock.try_lock() else { return };
        // Opening is what finds an unusable index and marks it.
        let fed = self.index(brain).and_then(|_| {
            if memex_search::needs_rebuild(&self.index_dir(brain)) {
                tracing::info!("rebuilding the search index of {}", brain.slug);
                self.reindex(brain)?;
            }
            Ok(())
        });
        match fed {
            Ok(()) => {
                self.indexes_checked.write().unwrap_or_else(|p| p.into_inner()).insert(brain.id.clone());
            }
            Err(e) => tracing::warn!("cannot rebuild the search index of {}: {e}", brain.slug),
        }
    }

    /// True when being an administrator gives `p` every brain.
    ///
    /// That is the rule of an instance whose accounts come from
    /// invitations. Where anyone can sign up (`registration` is `open`)
    /// administrators run the instance without being given what people
    /// keep on it: they hold the rights of their grants, like a member.
    /// The setting is read at each call, so changing it applies at once.
    ///
    /// "Every brain" leaves out those created while anyone could sign up:
    /// see [`Service::admin_reads`], which is what decides for one brain.
    pub fn admin_reads_all(&self, p: &Principal) -> bool {
        p.is_admin() && self.admins_read_all()
    }

    fn admins_read_all(&self) -> bool {
        !self.admins_scoped.load(Ordering::Relaxed) && !self.registration_open()
    }

    /// True when being an administrator gives `p` the brain `brain_id`.
    ///
    /// On top of [`Service::admin_reads_all`], a brain created while
    /// registration was open stays out of the role's reach for good:
    /// closing registration later must not hand an administrator what
    /// strangers stored when they were promised it would not. The role
    /// still lets them see that such a brain exists and whose it is
    /// ([`Service::admin_brains`]), and delete it.
    pub fn admin_reads(&self, p: &Principal, brain_id: &str) -> bool {
        self.admin_reads_all(p) && !self.private_from_admins(brain_id)
    }

    /// See [`memex_store::Store::brain_private_from_admins`]. A brain whose
    /// flag cannot be read counts as private.
    pub fn private_from_admins(&self, brain_id: &str) -> bool {
        self.store.brain_private_from_admins(brain_id).unwrap_or(true)
    }

    /// Every brain of the instance as an administrator may know it: its
    /// name and whose it is, nothing of what it holds. This is all the
    /// role shows of a brain it does not open ([`Service::admin_reads`]),
    /// and enough to answer for what the instance hosts; such a brain is
    /// marked `private`. Encrypted brains are listed to their members only.
    pub fn admin_brains(&self, p: &Principal) -> Result<Vec<AdminBrain>> {
        require_first_party(p)?;
        if !p.is_admin() {
            return Err(Error::forbidden());
        }
        let mut out = Vec::new();
        for brain in self.store.list_brains()? {
            if self.is_encrypted(&brain) && !self.is_member(p, &brain)?.any() {
                continue;
            }
            let mut owner_ids = self.store.root_owner_ids(&brain.id)?;
            if owner_ids.is_empty() {
                owner_ids.push(brain.created_by.clone());
            }
            let mut owners = Vec::new();
            for id in owner_ids {
                if let Some(user) = self.store.get_user(&id)? {
                    owners.push(BrainOwner { id: user.id, name: user.name, email: user.email });
                }
            }
            owners.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
            out.push(AdminBrain {
                private: !self.is_encrypted(&brain) && self.private_from_admins(&brain.id),
                id: brain.id,
                name: brain.name,
                owners,
            });
        }
        Ok(out)
    }

    /// True when the account `user_id` holds something the administrator
    /// role must not open: handing that account to an administrator (a
    /// reset link, a login link) would open it all the same.
    pub fn account_is_private(&self, user_id: &str) -> Result<bool> {
        Ok(self.registration_open() || self.store.user_has_private_brains(user_id)?)
    }

    /// Ids of the users who may see something of a brain: those holding a
    /// grant on it and, where the role opens every brain, the
    /// administrators. Never smaller than the set of users for whom
    /// [`Service::access`] finds a right; it may be larger (a grant that
    /// denies, an encrypted brain an administrator cannot open), so it
    /// says who is worth asking, not who may read.
    pub fn brain_audience(&self, brain_id: &str) -> Result<Vec<String>> {
        let mut users = self.store.brain_user_ids(brain_id)?;
        if self.admins_read_all() && !self.private_from_admins(brain_id) {
            users.extend(self.store.admin_user_ids()?);
        }
        users.sort();
        users.dedup();
        Ok(users)
    }

    /// Ids of the users whose list of brains or of members may change with
    /// the account of `user_id`: the user, everyone sharing a brain with
    /// them, and the administrators.
    pub fn people_around(&self, user_id: &str) -> Result<Vec<String>> {
        let mut users = self.store.users_sharing_a_brain_with(user_id)?;
        users.push(user_id.to_string());
        users.extend(self.store.admin_user_ids()?);
        users.sort();
        users.dedup();
        Ok(users)
    }

    /// The event telling the people who may see `brain_id` that their list
    /// of brains changed. Call it while the brain and its grants exist.
    pub(crate) fn brains_changed_around(&self, brain_id: &str) -> Event {
        match self.brain_audience(brain_id) {
            Ok(users) => Event::brains_changed_for(users),
            // Too many people told is harmless; someone not told is not.
            Err(_) => Event::brains_changed(),
        }
    }

    /// Makes the administrator role give no right on brains, whatever the
    /// `registration` setting. The desktop app sets it: its local account
    /// holds exactly the levels the server computed, folder by folder.
    pub fn scope_admins(&self) {
        self.admins_scoped.store(true, Ordering::Relaxed);
        self.store.rights_changed();
    }

    /// The rights of `p` on `brain`.
    pub fn access(&self, p: &Principal, brain: &Brain) -> Result<Access> {
        if self.is_encrypted(brain) {
            return self.encrypted_access(p, brain);
        }
        if self.admin_reads(p, &brain.id) {
            return Ok(Access::new(p, &brain.id, Vec::new()));
        }
        let grants = self.store.user_grants(&brain.id, &p.user_id)?;
        Ok(Access::new(p, &brain.id, grants).without_admin_rights())
    }

    /// Loads a brain the principal can see at least part of. A brain the
    /// caller has no right on is reported as missing, not as forbidden, so
    /// its existence does not leak.
    pub fn open_brain(&self, p: &Principal, brain_id: &str) -> Result<(Brain, Access)> {
        let brain = self.store.get_brain(brain_id)?.ok_or_else(|| Error::not_found("brain"))?;
        if self.is_encrypted(&brain) {
            // Membership first, which needs no key: to anyone else the
            // brain does not exist. A member without the key is told why.
            if !self.is_member(p, &brain)?.any() {
                return Err(Error::not_found("brain"));
            }
            self.unlock(p, &brain)?;
        }
        let access = self.access(p, &brain)?;
        if !access.any() {
            return Err(Error::not_found("brain"));
        }
        self.ensure_index(&brain);
        Ok((brain, access))
    }

    pub(crate) fn audit(&self, p: &Principal, action: &str, target: &str, detail: &str) {
        let _ = self.store.audit(&AuditEntry {
            user_id: Some(p.user_id.clone()),
            actor: p.user_name.clone(),
            client: p.client.clone(),
            action: action.to_string(),
            target: target.to_string(),
            detail: detail.to_string(),
            ..Default::default()
        });
    }

    /// Reads a whole-number instance setting; anything else counts as 0,
    /// which every such setting reads as "no limit".
    pub fn setting_int(&self, key: &str) -> i64 {
        self.store.get_setting(key).ok().flatten().and_then(|v| v.trim().parse().ok()).unwrap_or(0).max(0)
    }

    /// True when anyone may create an account on this instance. Strangers
    /// then share it, and a few rules get stricter so that they learn
    /// nothing about each other.
    pub fn registration_open(&self) -> bool {
        self.store.registration_open()
    }

    /// Reads a boolean instance setting.
    pub fn setting_bool(&self, key: &str, default: bool) -> bool {
        match self.store.get_setting(key) {
            Ok(Some(v)) => v == "true",
            _ => default,
        }
    }
}

/// Operations that change who can see what are reserved to people using the
/// app directly; an OAuth client acting for them cannot perform them.
pub(crate) fn require_first_party(p: &Principal) -> Result<()> {
    if p.is_first_party() {
        Ok(())
    } else {
        Err(Error::forbidden())
    }
}

#[cfg(test)]
pub(crate) mod tests;

// The service is shared between request threads.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Service>();
};
