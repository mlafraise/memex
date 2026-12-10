//! SQLite persistence for everything that is not note content.
//!
//! Note content lives on disk (see `memex-vault`); this crate stores users,
//! rights, the file index, the change log and OAuth state.
//!
//! All methods are synchronous and short. The connection is guarded by a
//! mutex, which is plenty for a self-hosted instance and keeps every
//! multi-statement operation trivially atomic.

mod schema;

pub mod embeddings;
pub mod files;
pub mod integrations;
pub mod keys;
pub mod notify;
pub mod oauth;
pub mod users;

pub use embeddings::*;
pub use files::*;
pub use integrations::*;
pub use keys::*;
pub use notify::*;
pub use oauth::*;
pub use users::*;

use memex_core::{Error, Result};
use rusqlite::hooks::Action;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

pub struct Store {
    conn: Mutex<Connection>,
    /// See [`Store::epochs`].
    epochs: Arc<EpochCounters>,
    /// Brain id → whether what is stored for it is encrypted.
    encrypted: RwLock<HashMap<String, bool>>,
    /// The ciphers of the encrypted brains that are open.
    ciphers: RwLock<HashMap<String, Arc<memex_crypt::BrainCipher>>>,
}

/// The database holds password hashes, token hashes and channel
/// credentials: only the service user may read it. The file is created
/// with mode 0600 (SQLite gives its `-wal` and `-shm` companions the same
/// mode), and files from older versions are tightened.
fn restrict_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // Only ever create the file here, never open an existing one:
        // closing any descriptor of a file releases every POSIX lock the
        // process holds on it, SQLite's included. A database that looks
        // unlocked has its write-ahead log deleted by the next process that
        // closes a connection to it (any `memex` command), and what the
        // server writes afterwards is lost.
        if !path.exists() {
            let _ = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path);
        }
        for suffix in ["", "-wal", "-shm"] {
            let file = std::path::PathBuf::from(format!("{}{suffix}", path.display()));
            if file.exists() {
                let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Counters telling a long-lived listener whether what it remembers about
/// a session and its rights may be out of date (see [`Store::epochs`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Epochs {
    /// Moves when a session is opened, closed or changed.
    pub sessions: u64,
    /// Moves when anything that decides who may see what changes: users,
    /// brains, grants, keys, settings.
    pub rights: u64,
}

#[derive(Default)]
struct EpochCounters {
    sessions: AtomicU64,
    rights: AtomicU64,
}

/// What a write to a table can change for someone already signed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableClass {
    /// Nothing: content, logs, and everything about OAuth clients. What an
    /// AI client may do is read from these tables at each of its requests;
    /// the listeners that remember anything are first-party sessions,
    /// which no consent restricts. (Each consent also records when it was
    /// last used: counting that would move the counter with the traffic.)
    Neutral,
    Sessions,
    Rights,
}

/// Tables whose rows decide nothing about a first-party session or its
/// rights. Every table must be named here or in [`RIGHTS_TABLES`] (a test
/// checks the schema against both lists); one that is not counts as rights.
const NEUTRAL_TABLES: &[&str] = &[
    "webhooks",
    "files",
    "file_reads",
    "changes",
    "links",
    "sealed_links",
    "embeddings",
    "audit_log",
    "devices",
    "oauth_clients",
    "oauth_authorizations",
    "oauth_authorization_scopes",
    "oauth_codes",
    "oauth_tokens",
    "notify_channels",
    "notify_prefs",
    "user_contacts",
    // API keys are read at each request they authenticate, like OAuth
    // tokens, and are refused on the event stream: no listener remembers
    // anything about them. A login link opens a session, which `sessions`
    // tells.
    "api_keys",
    "api_key_grants",
    "invitation_origins",
    "user_origins",
    "login_links",
];

#[cfg(test)]
const RIGHTS_TABLES: &[&str] = &[
    "users",
    "brains",
    "grants",
    "invitations",
    "password_resets",
    "email_verifications",
    "pending_shares",
    "settings",
    "brain_keys",
    "brain_key_requests",
];

fn table_class(table: &str, action: Action) -> TableClass {
    match table {
        "sessions" => TableClass::Sessions,
        // Every save updates the sequence number and the size of its brain.
        // The columns of a brain that matter to rights are `enc_state` and
        // its existence: the former is reported by the methods that change
        // it (see [`Store::rights_changed`]), the latter is an insert or a
        // delete.
        "brains" if action == Action::SQLITE_UPDATE => TableClass::Neutral,
        t if NEUTRAL_TABLES.contains(&t) => TableClass::Neutral,
        _ => TableClass::Rights,
    }
}

pub(crate) fn db_err(e: rusqlite::Error) -> Error {
    if let rusqlite::Error::SqliteFailure(f, _) = &e {
        if f.code == rusqlite::ErrorCode::ConstraintViolation {
            return Error::conflict("error-exists", format!("constraint violation: {e}"));
        }
    }
    Error::internal(format!("database error: {e}"))
}

impl Store {
    /// Opens (and migrates) the database at `path`.
    pub fn open(path: &Path) -> Result<Store> {
        restrict_permissions(path);
        let conn = Connection::open(path).map_err(db_err)?;
        let store = Self::init(conn)?;
        restrict_permissions(path);
        Ok(store)
    }

    /// In-memory database, for tests.
    pub fn memory() -> Result<Store> {
        Self::init(Connection::open_in_memory().map_err(db_err)?)
    }

    fn init(mut conn: Connection) -> Result<Store> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;
             -- Paths are case-sensitive everywhere else (filesystem, grant
             -- resolution): prefix matches must be too, or `clients/%` would
             -- also hit `Clients/…`.
             PRAGMA case_sensitive_like = ON;",
        )
        .map_err(db_err)?;
        let epochs = Arc::new(EpochCounters::default());
        let counters = epochs.clone();
        // SQLite calls this for every row inserted, updated or deleted
        // through this connection, the only one that writes. It does not
        // for `WITHOUT ROWID` tables (the schema has none: a test checks)
        // nor for a `DELETE` without `WHERE` (only `embeddings` gets one).
        // Rows removed by a foreign-key cascade follow a delete in `users`
        // or `brains`, which is reported.
        conn.update_hook(Some(move |action: Action, _db: &str, table: &str, _row: i64| {
            match table_class(table, action) {
                TableClass::Neutral => {}
                TableClass::Sessions => {
                    counters.sessions.fetch_add(1, Ordering::SeqCst);
                }
                TableClass::Rights => {
                    counters.rights.fetch_add(1, Ordering::SeqCst);
                }
            }
        }))
        .map_err(db_err)?;
        let store = Store {
            conn: Mutex::new(conn),
            epochs,
            encrypted: RwLock::default(),
            ciphers: RwLock::default(),
        };
        store.migrate()?;
        Ok(store)
    }

    /// Where the counters of sessions and rights stand.
    ///
    /// A listener that outlives a request (the event stream) may remember
    /// what it found about its session and its rights for as long as these
    /// counters do not move: every write that could change either moves
    /// one, before the write is visible to any reader. Read the counters
    /// *before* reading what is to be remembered, never after: a change
    /// that lands in between is then seen as one more reason to look again.
    ///
    /// The counters move more often than strictly needed (a write that is
    /// rolled back, a setting that has nothing to do with rights); they
    /// never fail to move.
    pub fn epochs(&self) -> Epochs {
        Epochs {
            sessions: self.epochs.sessions.load(Ordering::SeqCst),
            rights: self.epochs.rights.load(Ordering::SeqCst),
        }
    }

    /// Records a change of rights that no row tells: one that SQLite does
    /// not report as such, or state held in memory.
    pub fn rights_changed(&self) {
        self.epochs.rights.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Runs `f` inside a transaction; rolls back if it fails.
    pub(crate) fn tx<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let mut guard = self.conn();
        let tx = guard.transaction().map_err(db_err)?;
        let out = f(&tx).map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(out)
    }

    /// Applies pending migrations. Returns the resulting schema version.
    pub fn migrate(&self) -> Result<usize> {
        let mut guard = self.conn();
        let current: usize =
            guard.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).map_err(db_err)? as usize;
        if current > schema::MIGRATIONS.len() {
            return Err(Error::internal(format!(
                "database schema v{current} is newer than this binary (v{}); upgrade Memex",
                schema::MIGRATIONS.len()
            )));
        }
        for (i, sql) in schema::MIGRATIONS.iter().enumerate().skip(current) {
            let tx = guard.transaction().map_err(db_err)?;
            tx.execute_batch(sql).map_err(db_err)?;
            tx.pragma_update(None, "user_version", (i + 1) as i64).map_err(db_err)?;
            tx.commit().map_err(db_err)?;
        }
        Ok(schema::MIGRATIONS.len())
    }

    pub fn schema_version(&self) -> Result<i64> {
        self.conn().query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(db_err)
    }

    /// Writes a consistent copy of the database to `dest` (used by backups).
    pub fn backup_to(&self, dest: &Path) -> Result<()> {
        let dest = dest.to_str().ok_or_else(|| Error::internal("non UTF-8 backup path"))?;
        self.conn().execute("VACUUM INTO ?1", params![dest]).map_err(db_err)?;
        Ok(())
    }

    // ----- settings ---------------------------------------------------

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        self.conn()
            .query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0))
            .optional()
            .map_err(db_err)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn delete_setting(&self, key: &str) -> Result<()> {
        self.conn().execute("DELETE FROM settings WHERE key = ?1", params![key]).map_err(db_err)?;
        Ok(())
    }

    /// True when the `registration` setting is `open`: anyone may create an
    /// account, and the people on the instance are strangers to each other.
    pub fn registration_open(&self) -> bool {
        matches!(self.get_setting("registration"), Ok(Some(v)) if v == "open")
    }

    pub fn all_settings(&self) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT key, value FROM settings ORDER BY key").map_err(db_err)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    // ----- audit log --------------------------------------------------

    pub fn audit(&self, e: &AuditEntry) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO audit_log(at, user_id, actor, client, action, target, detail)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![memex_core::now(), e.user_id, e.actor, e.client, e.action, e.target, e.detail],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn list_audit(&self, before_id: Option<i64>, limit: i64) -> Result<Vec<AuditEntry>> {
        let conn = self.conn();
        let mut st = conn
            .prepare(
                "SELECT id, at, user_id, actor, client, action, target, detail FROM audit_log
                 WHERE id < ?1 ORDER BY id DESC LIMIT ?2",
            )
            .map_err(db_err)?;
        let rows = st
            .query_map(params![before_id.unwrap_or(i64::MAX), limit], |r| {
                Ok(AuditEntry {
                    id: r.get(0)?,
                    at: r.get(1)?,
                    user_id: r.get(2)?,
                    actor: r.get(3)?,
                    client: r.get(4)?,
                    action: r.get(5)?,
                    target: r.get(6)?,
                    detail: r.get(7)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct AuditEntry {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub at: i64,
    pub user_id: Option<String>,
    pub actor: String,
    pub client: Option<String>,
    pub action: String,
    pub target: String,
    pub detail: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_and_stores_settings() {
        let s = Store::memory().unwrap();
        assert_eq!(s.schema_version().unwrap() as usize, schema::MIGRATIONS.len());
        // Idempotent.
        s.migrate().unwrap();
        assert_eq!(s.get_setting("x").unwrap(), None);
        s.set_setting("x", "1").unwrap();
        s.set_setting("x", "2").unwrap();
        assert_eq!(s.get_setting("x").unwrap().as_deref(), Some("2"));
    }

    /// Every table is classified on purpose, and none escapes the hook.
    #[test]
    fn every_table_is_classified_for_epochs() {
        let s = Store::memory().unwrap();
        let conn = s.conn();
        let mut st = conn
            .prepare("SELECT name, sql FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
            .unwrap();
        let tables: Vec<(String, String)> =
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect();
        assert!(tables.len() > 20);
        for (name, sql) in tables {
            assert!(
                !sql.to_uppercase().contains("WITHOUT ROWID"),
                "{name}: the update hook would not see it"
            );
            let known = name == "sessions"
                || NEUTRAL_TABLES.contains(&name.as_str())
                || RIGHTS_TABLES.contains(&name.as_str());
            assert!(known, "{name}: say whether its rows can change a session or its rights");
            assert!(
                !(NEUTRAL_TABLES.contains(&name.as_str()) && RIGHTS_TABLES.contains(&name.as_str())),
                "{name} is in both lists"
            );
        }
    }

    #[test]
    fn epochs_move_with_sessions_and_rights_only() {
        use memex_core::{Brain, Grant, Level, Role, User};
        let s = Store::memory().unwrap();
        let user = |id: &str| User {
            id: id.into(),
            email: format!("{id}@example.test"),
            name: id.into(),
            role: Role::Member,
            locale: "en".into(),
            disabled: false,
            created_at: 0,
        };
        let moved = |before: Epochs| {
            let now = s.epochs();
            (now.sessions != before.sessions, now.rights != before.rights)
        };

        let e = s.epochs();
        s.create_user(&user("u1"), "hash").unwrap();
        s.create_user(&user("u2"), "hash").unwrap();
        assert_eq!(moved(e), (false, true));

        let e = s.epochs();
        s.create_session("t1", "u1", memex_core::now() + 60, "").unwrap();
        s.create_session("t2", "u2", memex_core::now() + 60, "").unwrap();
        assert_eq!(moved(e), (true, false));
        let e = s.epochs();
        s.delete_session("t1").unwrap();
        assert_eq!(moved(e), (true, false));
        let e = s.epochs();
        s.delete_user_sessions("u2").unwrap();
        assert_eq!(moved(e), (true, false));

        let e = s.epochs();
        let brain = Brain {
            id: "b1".into(),
            slug: "b".into(),
            name: "B".into(),
            created_by: "u1".into(),
            created_at: 0,
            seq: 0,
        };
        s.create_brain(&brain).unwrap();
        assert_eq!(moved(e), (false, true));
        let grant = |level| Grant { brain_id: "b1".into(), path: String::new(), user_id: "u1".into(), level };
        let e = s.epochs();
        s.set_grant(&grant(Level::Read)).unwrap();
        assert_eq!(moved(e), (false, true));
        let e = s.epochs();
        s.set_grant(&grant(Level::Editor)).unwrap();
        assert_eq!(moved(e), (false, true), "an existing grant changed level");
        let e = s.epochs();
        s.set_enc_state("b1", "converting").unwrap();
        assert_eq!(moved(e), (false, true));
        let e = s.epochs();
        s.set_setting("registration", "open").unwrap();
        assert_eq!(moved(e), (false, true));
        let e = s.epochs();
        let mut disabled = user("u1");
        disabled.disabled = true;
        s.update_user(&disabled).unwrap();
        assert_eq!(moved(e), (false, true));

        // What every save writes moves nothing.
        let e = s.epochs();
        s.audit(&AuditEntry { actor: "a".into(), action: "x".into(), ..Default::default() }).unwrap();
        s.conn().execute("UPDATE brains SET seq = seq + 1, bytes = bytes + 10 WHERE id = 'b1'", []).unwrap();
        assert_eq!(moved(e), (false, false));

        // Deleting a user closes their sessions by cascade: the delete tells.
        s.create_session("t3", "u2", memex_core::now() + 60, "").unwrap();
        let e = s.epochs();
        s.delete_user("u2").unwrap();
        assert!(moved(e).1);
        let e = s.epochs();
        s.delete_brain("b1").unwrap();
        assert!(moved(e).1);
    }

    #[test]
    fn audit_roundtrip() {
        let s = Store::memory().unwrap();
        s.audit(&AuditEntry { actor: "a".into(), action: "login".into(), ..Default::default() }).unwrap();
        s.audit(&AuditEntry { actor: "b".into(), action: "logout".into(), ..Default::default() }).unwrap();
        let l = s.list_audit(None, 10).unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].action, "logout");
        assert_eq!(s.list_audit(Some(l[0].id), 10).unwrap().len(), 1);
    }
}
