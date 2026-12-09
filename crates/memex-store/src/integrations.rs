//! API keys and one-time login links.

use crate::{db_err, Store};
use memex_core::{Restriction, Result};
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

/// A key of the REST API, without its secret (which is not stored).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiKey {
    pub id: String,
    pub name: String,
    /// The account the key acts as.
    pub created_by: String,
    pub scopes: Vec<String>,
    pub grants: Vec<Restriction>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

/// A link that signs one account in, once.
#[derive(Debug, Clone, PartialEq)]
pub struct LoginLink {
    pub id: String,
    pub user_id: String,
    pub redirect: String,
    pub created_by: String,
}

/// An outgoing webhook. `secret` signs its deliveries and is never
/// listed.
#[derive(Debug, Clone, PartialEq)]
pub struct Webhook {
    pub id: String,
    pub user_id: String,
    /// The API key it was created with, whose limits it then keeps.
    pub key_id: Option<String>,
    pub brain_id: String,
    pub path: String,
    pub url: String,
    pub secret: String,
    pub created_at: i64,
    /// Deliveries given up on in a row.
    pub failures: i64,
    pub disabled_at: Option<i64>,
    pub last_status: Option<String>,
    pub last_at: Option<i64>,
}

fn webhook_from(r: &Row<'_>) -> rusqlite::Result<Webhook> {
    Ok(Webhook {
        id: r.get("id")?,
        user_id: r.get("user_id")?,
        key_id: r.get("key_id")?,
        brain_id: r.get("brain_id")?,
        path: r.get("path")?,
        url: r.get("url")?,
        secret: r.get("secret")?,
        created_at: r.get("created_at")?,
        failures: r.get("failures")?,
        disabled_at: r.get("disabled_at")?,
        last_status: r.get("last_status")?,
        last_at: r.get("last_at")?,
    })
}

/// `last_used_at` is written at most this often per key, so that a busy
/// key does not cost a write per request.
const TOUCH_EVERY: i64 = 60;

fn key_from(r: &Row<'_>) -> rusqlite::Result<(ApiKey, String)> {
    let scopes: String = r.get("scopes")?;
    Ok((
        ApiKey {
            id: r.get("id")?,
            name: r.get("name")?,
            created_by: r.get("created_by")?,
            scopes: scopes.split_whitespace().map(str::to_string).collect(),
            grants: Vec::new(),
            created_at: r.get("created_at")?,
            last_used_at: r.get("last_used_at")?,
        },
        r.get("key_hash")?,
    ))
}

impl Store {
    fn api_key_grants(&self, key_id: &str) -> Result<Vec<Restriction>> {
        let conn = self.conn();
        let mut st = conn
            .prepare(
                "SELECT brain_id, path, level FROM api_key_grants WHERE key_id = ?1 ORDER BY brain_id, path",
            )
            .map_err(db_err)?;
        let rows = st
            .query_map(params![key_id], |r| {
                let level: String = r.get(2)?;
                Ok(Restriction {
                    brain_id: r.get(0)?,
                    path: r.get(1)?,
                    level: memex_core::Level::parse(&level).unwrap_or(memex_core::Level::None),
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Stores a key with its grants, in one transaction.
    pub fn create_api_key(&self, key: &ApiKey, key_hash: &str) -> Result<()> {
        self.tx(|c| {
            c.execute(
                "INSERT INTO api_keys(id, key_hash, name, created_by, scopes, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![key.id, key_hash, key.name, key.created_by, key.scopes.join(" "), key.created_at],
            )?;
            for g in &key.grants {
                c.execute(
                    "INSERT OR REPLACE INTO api_key_grants(key_id, brain_id, path, level) VALUES (?1, ?2, ?3, ?4)",
                    params![key.id, g.brain_id, g.path, g.level.as_str()],
                )?;
            }
            Ok(())
        })
    }

    /// The key stored under this hash, with the hash as stored.
    pub fn get_api_key_by_hash(&self, key_hash: &str) -> Result<Option<(ApiKey, String)>> {
        let found = self
            .conn()
            .query_row("SELECT * FROM api_keys WHERE key_hash = ?1", params![key_hash], key_from)
            .optional()
            .map_err(db_err)?;
        let Some((mut key, hash)) = found else { return Ok(None) };
        key.grants = self.api_key_grants(&key.id)?;
        Ok(Some((key, hash)))
    }

    pub fn get_api_key(&self, id: &str) -> Result<Option<ApiKey>> {
        let found = self
            .conn()
            .query_row("SELECT * FROM api_keys WHERE id = ?1", params![id], key_from)
            .optional()
            .map_err(db_err)?;
        let Some((mut key, _)) = found else { return Ok(None) };
        key.grants = self.api_key_grants(&key.id)?;
        Ok(Some(key))
    }

    /// Keys of one account, or of every account, newest first.
    pub fn list_api_keys(&self, owner: Option<&str>) -> Result<Vec<ApiKey>> {
        let mut keys: Vec<ApiKey> = {
            let conn = self.conn();
            let mut st = conn
                .prepare(
                    "SELECT * FROM api_keys WHERE ?1 IS NULL OR created_by = ?1
                     ORDER BY created_at DESC, id",
                )
                .map_err(db_err)?;
            let rows = st.query_map(params![owner], |r| key_from(r).map(|(k, _)| k)).map_err(db_err)?;
            rows.collect::<rusqlite::Result<_>>().map_err(db_err)?
        };
        for key in &mut keys {
            key.grants = self.api_key_grants(&key.id)?;
        }
        Ok(keys)
    }

    pub fn count_api_keys(&self, owner: &str) -> Result<i64> {
        self.conn()
            .query_row("SELECT COUNT(*) FROM api_keys WHERE created_by = ?1", params![owner], |r| r.get(0))
            .map_err(db_err)
    }

    /// Revokes a key: it is deleted, with its grants.
    pub fn delete_api_key(&self, id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM api_keys WHERE id = ?1", params![id]).map_err(db_err)?;
        Ok(())
    }

    /// Notes that a key was used now (at most once a minute).
    pub fn touch_api_key(&self, id: &str) -> Result<()> {
        let now = memex_core::now();
        self.conn()
            .execute(
                "UPDATE api_keys SET last_used_at = ?2
                 WHERE id = ?1 AND (last_used_at IS NULL OR last_used_at <= ?3)",
                params![id, now, now - TOUCH_EVERY],
            )
            .map_err(db_err)?;
        Ok(())
    }

    // ----- accounts made through a key --------------------------------

    /// Records that the invitation was made with the API key `key_id`.
    pub fn set_invitation_origin(&self, invitation_id: &str, key_id: &str) -> Result<()> {
        self.conn()
            .execute(
                "INSERT OR REPLACE INTO invitation_origins(invitation_id, key_id) VALUES (?1, ?2)",
                params![invitation_id, key_id],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Records, for an account just created from the invitation, the key
    /// that made the invitation (if one did).
    pub fn inherit_user_origin(&self, invitation_id: &str, user_id: &str) -> Result<()> {
        self.conn()
            .execute(
                "INSERT OR IGNORE INTO user_origins(user_id, key_id)
                 SELECT ?2, key_id FROM invitation_origins WHERE invitation_id = ?1",
                params![invitation_id, user_id],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// The API key whose invitation the account was created from.
    pub fn user_origin(&self, user_id: &str) -> Result<Option<String>> {
        self.conn()
            .query_row("SELECT key_id FROM user_origins WHERE user_id = ?1", params![user_id], |r| r.get(0))
            .optional()
            .map_err(db_err)
    }

    // ----- login links ------------------------------------------------

    pub fn create_login_link(&self, link: &LoginLink, token_hash: &str, expires_at: i64) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO login_links(token_hash, id, user_id, redirect, created_by, created_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    token_hash,
                    link.id,
                    link.user_id,
                    link.redirect,
                    link.created_by,
                    memex_core::now(),
                    expires_at
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Whether a link could still be used, without using it.
    pub fn login_link_is_live(&self, token_hash: &str) -> Result<bool> {
        self.conn()
            .query_row(
                "SELECT 1 FROM login_links WHERE token_hash = ?1 AND used_at IS NULL AND expires_at > ?2",
                params![token_hash, memex_core::now()],
                |_| Ok(()),
            )
            .optional()
            .map(|found| found.is_some())
            .map_err(db_err)
    }

    /// Atomically consumes a link: of any number of concurrent calls, one
    /// gets it.
    pub fn take_login_link(&self, token_hash: &str) -> Result<Option<LoginLink>> {
        let now = memex_core::now();
        self.tx(|c| {
            let used = c.execute(
                "UPDATE login_links SET used_at = ?2
                 WHERE token_hash = ?1 AND used_at IS NULL AND expires_at > ?2",
                params![token_hash, now],
            )?;
            if used != 1 {
                return Ok(None);
            }
            c.query_row(
                "SELECT id, user_id, redirect, created_by FROM login_links WHERE token_hash = ?1",
                params![token_hash],
                |r| {
                    Ok(LoginLink {
                        id: r.get(0)?,
                        user_id: r.get(1)?,
                        redirect: r.get(2)?,
                        created_by: r.get(3)?,
                    })
                },
            )
            .optional()
        })
    }
}

impl Store {
    pub fn create_webhook(&self, hook: &Webhook) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO webhooks(id, user_id, key_id, brain_id, path, url, secret, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    hook.id,
                    hook.user_id,
                    hook.key_id,
                    hook.brain_id,
                    hook.path,
                    hook.url,
                    hook.secret,
                    hook.created_at
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    fn webhooks_where(&self, clause: &str, value: &str) -> Result<Vec<Webhook>> {
        let conn = self.conn();
        let mut st = conn
            .prepare(&format!("SELECT * FROM webhooks WHERE {clause} ORDER BY created_at, id"))
            .map_err(db_err)?;
        let rows = st.query_map(params![value], webhook_from).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// The webhooks of one account.
    pub fn list_webhooks(&self, user_id: &str) -> Result<Vec<Webhook>> {
        self.webhooks_where("user_id = ?1", user_id)
    }

    /// The webhooks of a brain that are still delivered to.
    pub fn live_webhooks(&self, brain_id: &str) -> Result<Vec<Webhook>> {
        self.webhooks_where("brain_id = ?1 AND disabled_at IS NULL", brain_id)
    }

    pub fn get_webhook(&self, id: &str) -> Result<Option<Webhook>> {
        Ok(self.webhooks_where("id = ?1", id)?.into_iter().next())
    }

    pub fn delete_webhook(&self, id: &str) -> Result<bool> {
        Ok(self.conn().execute("DELETE FROM webhooks WHERE id = ?1", params![id]).map_err(db_err)? > 0)
    }

    /// Notes how a delivery ended. A success clears the count of failures;
    /// the `limit`-th failure in a row disables the webhook. Returns
    /// whether this call disabled it.
    pub fn record_webhook_delivery(&self, id: &str, ok: bool, status: &str, limit: i64) -> Result<bool> {
        let now = memex_core::now();
        if ok {
            self.conn()
                .execute(
                    "UPDATE webhooks SET failures = 0, last_status = ?2, last_at = ?3 WHERE id = ?1",
                    params![id, status, now],
                )
                .map_err(db_err)?;
            return Ok(false);
        }
        self.tx(|c| {
            c.execute(
                "UPDATE webhooks SET failures = failures + 1, last_status = ?2, last_at = ?3 WHERE id = ?1",
                params![id, status, now],
            )?;
            let disabled = c.execute(
                "UPDATE webhooks SET disabled_at = ?2 WHERE id = ?1 AND disabled_at IS NULL AND failures >= ?3",
                params![id, now, limit],
            )?;
            Ok(disabled > 0)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memex_core::{Brain, Level, Role, User};

    fn store() -> Store {
        let s = Store::memory().unwrap();
        let user = User {
            id: "u1".into(),
            email: "u1@example.test".into(),
            name: "U".into(),
            role: Role::Member,
            locale: "en".into(),
            disabled: false,
            created_at: 0,
        };
        s.create_user(&user, "hash").unwrap();
        s.create_brain(&Brain {
            id: "b1".into(),
            slug: "b".into(),
            name: "B".into(),
            created_by: "u1".into(),
            created_at: 0,
            seq: 0,
        })
        .unwrap();
        s
    }

    fn key(id: &str, grants: &[(&str, Level)]) -> ApiKey {
        ApiKey {
            id: id.into(),
            name: "CI".into(),
            created_by: "u1".into(),
            scopes: vec!["notes:read".into()],
            grants: grants
                .iter()
                .map(|(p, l)| Restriction { brain_id: "b1".into(), path: (*p).into(), level: *l })
                .collect(),
            created_at: 5,
            last_used_at: None,
        }
    }

    #[test]
    fn keys_roundtrip_and_follow_their_owner_and_folders() {
        let s = store();
        s.create_api_key(&key("k1", &[("Clients", Level::Editor), ("Clients/Martin", Level::Read)]), "h1")
            .unwrap();
        let (found, hash) = s.get_api_key_by_hash("h1").unwrap().unwrap();
        assert_eq!((found.id.as_str(), hash.as_str(), found.grants.len()), ("k1", "h1", 2));
        assert!(s.get_api_key_by_hash("other").unwrap().is_none());
        assert_eq!(s.count_api_keys("u1").unwrap(), 1);

        // A folder move takes the grants of keys along; a deletion ends them.
        s.rebase_grants("b1", "Clients", "Archive/Clients").unwrap();
        let paths: Vec<String> =
            s.get_api_key("k1").unwrap().unwrap().grants.into_iter().map(|g| g.path).collect();
        assert_eq!(paths, ["Archive/Clients", "Archive/Clients/Martin"]);
        s.delete_grants_under("b1", "Archive/Clients/Martin").unwrap();
        assert_eq!(s.get_api_key("k1").unwrap().unwrap().grants.len(), 1);

        // Used: written once, then not again within the minute.
        s.touch_api_key("k1").unwrap();
        let first = s.get_api_key("k1").unwrap().unwrap().last_used_at;
        assert!(first.is_some());

        // Deleting the brain ends the grants; deleting the owner, the key.
        s.delete_brain("b1").unwrap();
        assert!(s.get_api_key("k1").unwrap().unwrap().grants.is_empty());
        s.delete_user("u1").unwrap();
        assert!(s.get_api_key("k1").unwrap().is_none());
    }

    #[test]
    fn a_login_link_is_taken_once_and_not_after_it_expired() {
        let s = store();
        let link = LoginLink {
            id: "l1".into(),
            user_id: "u1".into(),
            redirect: "/".into(),
            created_by: "u1".into(),
        };
        s.create_login_link(&link, "t1", memex_core::now() + 60).unwrap();
        assert!(s.login_link_is_live("t1").unwrap());
        assert_eq!(s.take_login_link("t1").unwrap(), Some(link.clone()));
        assert!(!s.login_link_is_live("t1").unwrap());
        assert_eq!(s.take_login_link("t1").unwrap(), None);
        assert_eq!(s.take_login_link("unknown").unwrap(), None);
        s.create_login_link(&LoginLink { id: "l2".into(), ..link }, "t2", memex_core::now()).unwrap();
        assert!(!s.login_link_is_live("t2").unwrap());
        assert_eq!(s.take_login_link("t2").unwrap(), None);
    }

    #[test]
    fn a_webhook_is_disabled_after_failures_in_a_row_and_follows_its_brain() {
        let s = store();
        let hook = Webhook {
            id: "w1".into(),
            user_id: "u1".into(),
            key_id: None,
            brain_id: "b1".into(),
            path: "Clients".into(),
            url: "https://hooks.example/in".into(),
            secret: "s".into(),
            created_at: 1,
            failures: 0,
            disabled_at: None,
            last_status: None,
            last_at: None,
        };
        s.create_webhook(&hook).unwrap();
        assert_eq!(s.live_webhooks("b1").unwrap(), vec![hook.clone()]);
        assert!(!s.record_webhook_delivery("w1", false, "500", 3).unwrap());
        assert!(!s.record_webhook_delivery("w1", true, "200", 3).unwrap());
        assert_eq!(s.get_webhook("w1").unwrap().unwrap().failures, 0);
        assert!(!s.record_webhook_delivery("w1", false, "500", 3).unwrap());
        assert!(!s.record_webhook_delivery("w1", false, "timeout", 3).unwrap());
        assert!(s.record_webhook_delivery("w1", false, "500", 3).unwrap());
        assert!(s.live_webhooks("b1").unwrap().is_empty());
        let listed = s.list_webhooks("u1").unwrap();
        assert!(listed[0].disabled_at.is_some() && listed[0].last_status.as_deref() == Some("500"));
        s.delete_brain("b1").unwrap();
        assert!(s.get_webhook("w1").unwrap().is_none());
    }
}
