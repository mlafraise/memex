//! Users, sessions, brains, grants, invitations, devices.

use crate::{db_err, Store};
use memex_core::{Brain, Error, Grant, Level, Result, Role, User};
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

fn user_from(r: &Row<'_>) -> rusqlite::Result<User> {
    Ok(User {
        id: r.get("id")?,
        email: r.get("email")?,
        name: r.get("name")?,
        role: Role::parse(&r.get::<_, String>("role")?).unwrap_or(Role::Guest),
        locale: r.get("locale")?,
        disabled: r.get::<_, i64>("disabled")? != 0,
        created_at: r.get("created_at")?,
    })
}

fn brain_from(r: &Row<'_>) -> rusqlite::Result<Brain> {
    Ok(Brain {
        id: r.get("id")?,
        slug: r.get("slug")?,
        name: r.get("name")?,
        created_by: r.get("created_by")?,
        created_at: r.get("created_at")?,
        seq: r.get("seq")?,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Invitation {
    pub id: String,
    pub role: Role,
    /// Grants handed to the new account: `(brain_id, path, level)`.
    pub grants: Vec<InvitationGrant>,
    pub email: Option<String>,
    pub created_by: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub max_uses: i64,
    pub uses: i64,
    pub revoked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InvitationGrant {
    pub brain_id: String,
    #[serde(default)]
    pub path: String,
    pub level: Level,
}

impl Invitation {
    pub fn is_valid(&self, now: i64) -> bool {
        !self.revoked && self.uses < self.max_uses && self.expires_at > now
    }
}

fn invitation_from(r: &Row<'_>) -> rusqlite::Result<Invitation> {
    let grants: String = r.get("grants")?;
    Ok(Invitation {
        id: r.get("id")?,
        role: Role::parse(&r.get::<_, String>("role")?).unwrap_or(Role::Guest),
        grants: serde_json::from_str(&grants).unwrap_or_default(),
        email: r.get("email")?,
        created_by: r.get("created_by")?,
        created_at: r.get("created_at")?,
        expires_at: r.get("expires_at")?,
        max_uses: r.get("max_uses")?,
        uses: r.get("uses")?,
        revoked: r.get::<_, i64>("revoked")? != 0,
    })
}

/// A folder shared with an e-mail address that has no confirmed account.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PendingShare {
    pub id: String,
    pub brain_id: String,
    pub path: String,
    pub email: String,
    pub level: Level,
    pub created_by: String,
    pub created_at: i64,
    pub expires_at: i64,
}

fn pending_share_from(r: &Row<'_>) -> rusqlite::Result<PendingShare> {
    Ok(PendingShare {
        id: r.get("id")?,
        brain_id: r.get("brain_id")?,
        path: r.get("path")?,
        email: r.get("email")?,
        level: Level::parse(&r.get::<_, String>("level")?).unwrap_or(Level::None),
        created_by: r.get("created_by")?,
        created_at: r.get("created_at")?,
        expires_at: r.get("expires_at")?,
    })
}

/// What a sign-up link confirms besides the address: the name, password
/// and language typed with it.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingCredentials {
    pub name: String,
    pub password_hash: String,
    pub locale: String,
}

/// A confirmation link: the account, the address it proves, and what was
/// typed with it when it comes from a sign-up.
#[derive(Debug, Clone, PartialEq)]
pub struct EmailVerification {
    pub user_id: String,
    pub email: String,
    pub credentials: Option<PendingCredentials>,
}

fn email_verification_from(r: &Row<'_>) -> rusqlite::Result<EmailVerification> {
    let typed: (Option<String>, Option<String>, Option<String>) =
        (r.get("name")?, r.get("password_hash")?, r.get("locale")?);
    Ok(EmailVerification {
        user_id: r.get("user_id")?,
        email: r.get("email")?,
        credentials: match typed {
            (Some(name), Some(password_hash), Some(locale)) => {
                Some(PendingCredentials { name, password_hash, locale })
            }
            _ => None,
        },
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub created_at: i64,
    pub last_seen: i64,
}

impl Store {
    // ----- users ------------------------------------------------------

    pub fn create_user(&self, user: &User, password_hash: &str) -> Result<()> {
        self.insert_user(user, password_hash, true)
    }

    /// Creates an account whose e-mail address is not confirmed yet: it
    /// cannot sign in until [`Store::confirm_email`] is called for it.
    pub fn create_unverified_user(&self, user: &User, password_hash: &str) -> Result<()> {
        self.insert_user(user, password_hash, false)
    }

    fn insert_user(&self, user: &User, password_hash: &str, verified: bool) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO users(id, email, name, password_hash, role, locale, disabled, created_at, verified)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    user.id,
                    user.email,
                    user.name,
                    password_hash,
                    user.role.as_str(),
                    user.locale,
                    user.disabled as i64,
                    user.created_at,
                    verified as i64
                ],
            )
            .map_err(|e| match db_err(e) {
                e if e.code == "error-exists" => {
                    Error::conflict("error-email-taken", "this e-mail address is already used")
                }
                e => e,
            })?;
        Ok(())
    }

    pub fn get_user(&self, id: &str) -> Result<Option<User>> {
        self.conn()
            .query_row("SELECT * FROM users WHERE id = ?1", params![id], user_from)
            .optional()
            .map_err(db_err)
    }

    /// Returns the user and its password hash.
    pub fn get_user_by_email(&self, email: &str) -> Result<Option<(User, String)>> {
        self.conn()
            .query_row("SELECT * FROM users WHERE email = ?1", params![email.trim()], |r| {
                Ok((user_from(r)?, r.get::<_, String>("password_hash")?))
            })
            .optional()
            .map_err(db_err)
    }

    pub fn list_users(&self) -> Result<Vec<User>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT * FROM users ORDER BY name COLLATE NOCASE").map_err(db_err)?;
        let rows = st.query_map([], user_from).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    pub fn count_users(&self) -> Result<i64> {
        self.conn().query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0)).map_err(db_err)
    }

    pub fn count_active_admins(&self) -> Result<i64> {
        self.conn()
            .query_row("SELECT COUNT(*) FROM users WHERE role = 'admin' AND disabled = 0", [], |r| r.get(0))
            .map_err(db_err)
    }

    pub fn update_user(&self, user: &User) -> Result<()> {
        self.conn()
            .execute(
                "UPDATE users SET email = ?2, name = ?3, role = ?4, locale = ?5, disabled = ?6 WHERE id = ?1",
                params![
                    user.id,
                    user.email,
                    user.name,
                    user.role.as_str(),
                    user.locale,
                    user.disabled as i64
                ],
            )
            .map_err(|e| match db_err(e) {
                e if e.code == "error-exists" => {
                    Error::conflict("error-email-taken", "this e-mail address is already used")
                }
                e => e,
            })?;
        Ok(())
    }

    pub fn set_password(&self, user_id: &str, password_hash: &str) -> Result<()> {
        self.conn()
            .execute("UPDATE users SET password_hash = ?2 WHERE id = ?1", params![user_id, password_hash])
            .map_err(db_err)?;
        Ok(())
    }

    pub fn get_password_hash(&self, user_id: &str) -> Result<Option<String>> {
        self.conn()
            .query_row("SELECT password_hash FROM users WHERE id = ?1", params![user_id], |r| r.get(0))
            .optional()
            .map_err(db_err)
    }

    pub fn delete_user(&self, id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM users WHERE id = ?1", params![id]).map_err(db_err)?;
        Ok(())
    }

    // ----- e-mail confirmation ----------------------------------------

    /// False for an account created by open registration whose address was
    /// never confirmed.
    pub fn is_verified(&self, user_id: &str) -> Result<bool> {
        let verified: Option<i64> = self
            .conn()
            .query_row("SELECT verified FROM users WHERE id = ?1", params![user_id], |r| r.get(0))
            .optional()
            .map_err(db_err)?;
        Ok(verified.unwrap_or(0) != 0)
    }

    /// Ids of the accounts whose address is not confirmed.
    pub fn unverified_user_ids(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT id FROM users WHERE verified = 0").map_err(db_err)?;
        let rows = st.query_map([], |r| r.get(0)).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Someone signed up again with an address that was never confirmed:
    /// the two days the pending account has to be confirmed start again.
    /// Nothing else of the account changes. Does nothing to a confirmed
    /// account.
    pub fn touch_unverified_user(&self, user_id: &str) -> Result<()> {
        self.conn()
            .execute(
                "UPDATE users SET created_at = ?2 WHERE id = ?1 AND verified = 0",
                params![user_id, memex_core::now()],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Remembers the invitation an unconfirmed account was created from.
    pub fn set_pending_invitation(&self, user_id: &str, invitation_id: &str) -> Result<()> {
        self.conn()
            .execute(
                "UPDATE users SET pending_invitation = ?2 WHERE id = ?1",
                params![user_id, invitation_id],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// The invitation whose grants wait for the address of `user_id` to be
    /// confirmed, forgotten by this call.
    pub fn take_pending_invitation(&self, user_id: &str) -> Result<Option<Invitation>> {
        self.tx(|c| {
            let found = c
                .query_row(
                    "SELECT i.* FROM users u JOIN invitations i ON i.id = u.pending_invitation
                     WHERE u.id = ?1",
                    params![user_id],
                    invitation_from,
                )
                .optional()?;
            c.execute("UPDATE users SET pending_invitation = NULL WHERE id = ?1", params![user_id])?;
            Ok(found)
        })
    }

    /// Stores the link that proves `user_id` reads `email`, and confirms
    /// nothing else. Earlier links of the account stop working: only the
    /// last message sent counts.
    pub fn create_email_verification(
        &self,
        token_hash: &str,
        user_id: &str,
        email: &str,
        expires_at: i64,
    ) -> Result<()> {
        self.tx(|c| {
            c.execute("DELETE FROM email_verifications WHERE user_id = ?1", params![user_id])?;
            c.execute(
                "INSERT INTO email_verifications(token_hash, user_id, email, expires_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![token_hash, user_id, email, expires_at, memex_core::now()],
            )?;
            Ok(())
        })
    }

    /// Stores the link of one sign-up: opening it confirms `email` and
    /// gives the pending account the name and password typed with it.
    /// Links of other sign-ups with the same address keep working, each
    /// for what was typed with it.
    pub fn create_signup_verification(
        &self,
        token_hash: &str,
        user_id: &str,
        email: &str,
        credentials: &PendingCredentials,
        expires_at: i64,
    ) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO email_verifications
                     (token_hash, user_id, email, expires_at, created_at, name, password_hash, locale)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    token_hash,
                    user_id,
                    email,
                    expires_at,
                    memex_core::now(),
                    credentials.name,
                    credentials.password_hash,
                    credentials.locale
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// "Send the link again": the most recent link of the account gets a
    /// new token and a new deadline, and confirms what it confirmed before.
    /// The token it had stops working. Returns what the link is about, or
    /// `None` when the account has no link at all.
    pub fn renew_email_verification(
        &self,
        user_id: &str,
        token_hash: &str,
        expires_at: i64,
    ) -> Result<Option<EmailVerification>> {
        self.tx(|c| {
            let latest: Option<i64> = c
                .query_row(
                    "SELECT rowid FROM email_verifications WHERE user_id = ?1
                     ORDER BY created_at DESC, rowid DESC LIMIT 1",
                    params![user_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(rowid) = latest else { return Ok(None) };
            c.execute(
                "UPDATE email_verifications SET token_hash = ?2, expires_at = ?3 WHERE rowid = ?1",
                params![rowid, token_hash, expires_at],
            )?;
            c.query_row(
                "SELECT * FROM email_verifications WHERE rowid = ?1",
                params![rowid],
                email_verification_from,
            )
            .optional()
        })
    }

    /// What a confirmation link confirms, without consuming it. `None` when
    /// it is unknown, used or expired.
    pub fn get_email_verification(&self, token_hash: &str) -> Result<Option<EmailVerification>> {
        self.conn()
            .query_row(
                "SELECT * FROM email_verifications WHERE token_hash = ?1 AND expires_at > ?2",
                params![token_hash, memex_core::now()],
                email_verification_from,
            )
            .optional()
            .map_err(db_err)
    }

    /// Atomically consumes a confirmation link and returns what it
    /// confirms. `None` when it is unknown, used or expired.
    pub fn take_email_verification(&self, token_hash: &str) -> Result<Option<EmailVerification>> {
        self.tx(|c| {
            let found = c
                .query_row(
                    "SELECT * FROM email_verifications WHERE token_hash = ?1 AND expires_at > ?2",
                    params![token_hash, memex_core::now()],
                    email_verification_from,
                )
                .optional()?;
            if found.is_some() {
                c.execute("DELETE FROM email_verifications WHERE token_hash = ?1", params![token_hash])?;
            }
            Ok(found)
        })
    }

    /// The password hash of the most recent sign-up that waits for
    /// `user_id` to be confirmed, if any.
    pub fn latest_pending_password_hash(&self, user_id: &str) -> Result<Option<String>> {
        self.conn()
            .query_row(
                "SELECT password_hash FROM email_verifications
                 WHERE user_id = ?1 AND password_hash IS NOT NULL AND expires_at > ?2
                 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![user_id, memex_core::now()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    /// The address a confirmation link was last sent to and not opened yet.
    pub fn pending_email(&self, user_id: &str) -> Result<Option<String>> {
        self.conn()
            .query_row(
                "SELECT email FROM email_verifications WHERE user_id = ?1 AND expires_at > ?2
                 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![user_id, memex_core::now()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    /// Records that `user_id` proved they read `email`: it becomes the
    /// address of the account, which may sign in from now on.
    ///
    /// `credentials` are those of the sign-up link that was opened: an
    /// account that was never confirmed takes them, a confirmed one never
    /// does. Every other link of the account stops working, and so do its
    /// password-reset links when the address changes: they were sent to
    /// the address it had.
    pub fn confirm_email(
        &self,
        user_id: &str,
        email: &str,
        credentials: Option<&PendingCredentials>,
    ) -> Result<()> {
        self.tx(|c| {
            if let Some(typed) = credentials {
                c.execute(
                    "UPDATE users SET name = ?2, password_hash = ?3, locale = ?4
                     WHERE id = ?1 AND verified = 0",
                    params![user_id, typed.name, typed.password_hash, typed.locale],
                )?;
            }
            c.execute(
                "DELETE FROM password_resets
                 WHERE user_id = ?1 AND EXISTS (SELECT 1 FROM users WHERE id = ?1 AND email <> ?2)",
                params![user_id, email],
            )?;
            c.execute("UPDATE users SET email = ?2, verified = 1 WHERE id = ?1", params![user_id, email])?;
            c.execute("DELETE FROM email_verifications WHERE user_id = ?1", params![user_id])?;
            Ok(())
        })
        .map_err(|e| match e {
            e if e.code == "error-exists" => {
                Error::conflict("error-email-taken", "this e-mail address is already used")
            }
            e => e,
        })
    }

    /// Forgets every confirmation link of an account: pending sign-ups and
    /// a pending change of address.
    pub fn delete_email_verifications(&self, user_id: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM email_verifications WHERE user_id = ?1", params![user_id])
            .map_err(db_err)?;
        Ok(())
    }

    /// Deletes the accounts created before `created_before` whose address
    /// was never confirmed. They never signed in, so they own nothing.
    /// Returns how many were removed.
    pub fn purge_unverified(&self, created_before: i64) -> Result<usize> {
        self.conn()
            .execute("DELETE FROM users WHERE verified = 0 AND created_at <= ?1", params![created_before])
            .map_err(db_err)
    }

    // ----- sessions ---------------------------------------------------

    pub fn create_session(
        &self,
        token_hash: &str,
        user_id: &str,
        expires_at: i64,
        user_agent: &str,
    ) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO sessions(token_hash, user_id, created_at, expires_at, user_agent)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![token_hash, user_id, memex_core::now(), expires_at, user_agent],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Returns the user owning a live session.
    pub fn get_session_user(&self, token_hash: &str) -> Result<Option<User>> {
        self.conn()
            .query_row(
                "SELECT u.* FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.token_hash = ?1 AND s.expires_at > ?2 AND u.disabled = 0",
                params![token_hash, memex_core::now()],
                user_from,
            )
            .optional()
            .map_err(db_err)
    }

    /// When a session ends by itself, if it exists.
    pub fn session_expires_at(&self, token_hash: &str) -> Result<Option<i64>> {
        self.conn()
            .query_row("SELECT expires_at FROM sessions WHERE token_hash = ?1", params![token_hash], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db_err)
    }

    pub fn delete_session(&self, token_hash: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM sessions WHERE token_hash = ?1", params![token_hash])
            .map_err(db_err)?;
        Ok(())
    }

    pub fn delete_user_sessions(&self, user_id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM sessions WHERE user_id = ?1", params![user_id]).map_err(db_err)?;
        Ok(())
    }

    /// Removes expired sessions, codes, reset tokens and confirmation links.
    pub fn purge_expired(&self) -> Result<()> {
        let now = memex_core::now();
        let conn = self.conn();
        conn.execute("DELETE FROM sessions WHERE expires_at <= ?1", params![now]).map_err(db_err)?;
        conn.execute("DELETE FROM oauth_codes WHERE expires_at <= ?1", params![now - 3600])
            .map_err(db_err)?;
        conn.execute("DELETE FROM oauth_tokens WHERE refresh_expires <= ?1", params![now]).map_err(db_err)?;
        conn.execute("DELETE FROM password_resets WHERE expires_at <= ?1", params![now]).map_err(db_err)?;
        // The links of an account that was never confirmed are kept until
        // the account itself is purged: "send it again" renews the last
        // one, with what was typed at sign-up.
        conn.execute(
            "DELETE FROM email_verifications WHERE expires_at <= ?1
             AND user_id IN (SELECT id FROM users WHERE verified = 1)",
            params![now],
        )
        .map_err(db_err)?;
        conn.execute("DELETE FROM pending_shares WHERE expires_at <= ?1", params![now]).map_err(db_err)?;
        // A day after they expired, so that a used link answers the same
        // as an unknown one only once nobody could confuse the two.
        conn.execute("DELETE FROM login_links WHERE expires_at <= ?1", params![now - 86_400])
            .map_err(db_err)?;
        Ok(())
    }

    // ----- password resets -------------------------------------------

    pub fn create_password_reset(&self, token_hash: &str, user_id: &str, expires_at: i64) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO password_resets(token_hash, user_id, expires_at) VALUES (?1, ?2, ?3)",
                params![token_hash, user_id, expires_at],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Makes every reset link of an account worthless, used or not.
    pub fn delete_password_resets(&self, user_id: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM password_resets WHERE user_id = ?1", params![user_id])
            .map_err(db_err)?;
        Ok(())
    }

    /// Atomically consumes a reset token and returns the user id it was for.
    pub fn take_password_reset(&self, token_hash: &str) -> Result<Option<String>> {
        self.tx(|c| {
            let user: Option<String> = c
                .query_row(
                    "SELECT user_id FROM password_resets WHERE token_hash = ?1 AND used = 0 AND expires_at > ?2",
                    params![token_hash, memex_core::now()],
                    |r| r.get(0),
                )
                .optional()?;
            if user.is_some() {
                c.execute("UPDATE password_resets SET used = 1 WHERE token_hash = ?1", params![token_hash])?;
            }
            Ok(user)
        })
    }

    /// Checks a reset token without consuming it.
    pub fn peek_password_reset(&self, token_hash: &str) -> Result<Option<String>> {
        self.conn()
            .query_row(
                "SELECT user_id FROM password_resets WHERE token_hash = ?1 AND used = 0 AND expires_at > ?2",
                params![token_hash, memex_core::now()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    // ----- brains -----------------------------------------------------

    pub fn create_brain(&self, brain: &Brain) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO brains(id, slug, name, created_by, created_at, seq) VALUES (?1, ?2, ?3, ?4, ?5, 0)",
                params![brain.id, brain.slug, brain.name, brain.created_by, brain.created_at],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn get_brain(&self, id: &str) -> Result<Option<Brain>> {
        self.conn()
            .query_row("SELECT * FROM brains WHERE id = ?1 OR slug = ?1", params![id], brain_from)
            .optional()
            .map_err(db_err)
    }

    pub fn list_brains(&self) -> Result<Vec<Brain>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT * FROM brains ORDER BY name COLLATE NOCASE").map_err(db_err)?;
        let rows = st.query_map([], brain_from).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Brains created by a user, with the size of their current files in
    /// bytes. This is what the per-account quotas count.
    pub fn brains_created_by(&self, user_id: &str) -> Result<Vec<(Brain, i64)>> {
        let conn = self.conn();
        let mut st = conn
            .prepare("SELECT * FROM brains WHERE created_by = ?1 ORDER BY name COLLATE NOCASE")
            .map_err(db_err)?;
        let rows =
            st.query_map(params![user_id], |r| Ok((brain_from(r)?, r.get("bytes")?))).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// `(number of brains, bytes of their current files)` for the brains a
    /// user created. Two indexed reads, whatever the number of files.
    pub fn usage_of(&self, user_id: &str) -> Result<(i64, i64)> {
        self.conn()
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(bytes), 0) FROM brains WHERE created_by = ?1",
                params![user_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(db_err)
    }

    pub fn rename_brain(&self, id: &str, name: &str) -> Result<()> {
        self.conn()
            .execute("UPDATE brains SET name = ?2 WHERE id = ?1", params![id, name])
            .map_err(db_err)?;
        Ok(())
    }

    pub fn delete_brain(&self, id: &str) -> Result<()> {
        self.tx(|c| {
            c.execute("DELETE FROM oauth_authorization_scopes WHERE brain_id = ?1", params![id])?;
            c.execute("DELETE FROM api_key_grants WHERE brain_id = ?1", params![id])?;
            c.execute("DELETE FROM webhooks WHERE brain_id = ?1", params![id])?;
            c.execute("DELETE FROM brains WHERE id = ?1", params![id])?;
            Ok(())
        })?;
        self.forget_encryption(id);
        Ok(())
    }

    // ----- grants -----------------------------------------------------

    pub fn set_grant(&self, g: &Grant) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO grants(brain_id, path, user_id, level) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(brain_id, path, user_id) DO UPDATE SET level = excluded.level",
                params![g.brain_id, g.path, g.user_id, g.level.as_str()],
            )
            .map_err(db_err)?;
        // A new member of an encrypted brain waits for a copy of its key
        // until a member who holds it is there to seal one.
        if g.level >= Level::Read
            && self.brain_encrypted(&g.brain_id)?
            && self.sealed_brain_key(&g.brain_id, &g.user_id)?.is_none()
        {
            self.request_brain_key(&g.brain_id, &g.user_id)?;
        }
        Ok(())
    }

    pub fn remove_grant(&self, brain_id: &str, path: &str, user_id: &str) -> Result<()> {
        self.conn()
            .execute(
                "DELETE FROM grants WHERE brain_id = ?1 AND path = ?2 AND user_id = ?3",
                params![brain_id, path, user_id],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn list_grants(&self, brain_id: &str) -> Result<Vec<Grant>> {
        let conn = self.conn();
        let mut st = conn
            .prepare("SELECT brain_id, path, user_id, level FROM grants WHERE brain_id = ?1 ORDER BY path, user_id")
            .map_err(db_err)?;
        let rows = st
            .query_map(params![brain_id], |r| {
                Ok(Grant {
                    brain_id: r.get(0)?,
                    path: r.get(1)?,
                    user_id: r.get(2)?,
                    level: Level::parse(&r.get::<_, String>(3)?).unwrap_or(Level::None),
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// `(path, level)` entries of one user on one brain.
    pub fn user_grants(&self, brain_id: &str, user_id: &str) -> Result<Vec<(String, Level)>> {
        let conn = self.conn();
        let mut st = conn
            .prepare("SELECT path, level FROM grants WHERE brain_id = ?1 AND user_id = ?2")
            .map_err(db_err)?;
        let rows = st
            .query_map(params![brain_id, user_id], |r| {
                Ok((r.get::<_, String>(0)?, Level::parse(&r.get::<_, String>(1)?).unwrap_or(Level::None)))
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Ids of the users holding at least one grant on the brain.
    pub fn brain_user_ids(&self, brain_id: &str) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut st =
            conn.prepare("SELECT DISTINCT user_id FROM grants WHERE brain_id = ?1").map_err(db_err)?;
        let rows = st.query_map(params![brain_id], |r| r.get(0)).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Ids of the administrators.
    pub fn admin_user_ids(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT id FROM users WHERE role = 'admin'").map_err(db_err)?;
        let rows = st.query_map([], |r| r.get(0)).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Ids of the users holding a grant on a brain `user_id` holds one on
    /// (themselves included, as soon as they hold any).
    pub fn users_sharing_a_brain_with(&self, user_id: &str) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut st = conn
            .prepare(
                "SELECT DISTINCT other.user_id FROM grants mine
                 JOIN grants other ON other.brain_id = mine.brain_id
                 WHERE mine.user_id = ?1",
            )
            .map_err(db_err)?;
        let rows = st.query_map(params![user_id], |r| r.get(0)).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Makes every grant located at or below `from` apply at the same place
    /// under `to`, in one transaction (OAuth caps included).
    ///
    /// Two rules keep a move from widening anyone's access:
    /// - a grant already present at the destination is kept as it is;
    /// - `none` grants are *copied*, not moved: the old path stays denied, so
    ///   its history remains hidden from the people it was hidden from.
    pub fn rebase_grants(&self, brain_id: &str, from: &str, to: &str) -> Result<()> {
        self.tx(|c| {
            let skip = from.len() as i64 + 1;
            c.execute(
                "INSERT OR IGNORE INTO grants(brain_id, path, user_id, level)
                 SELECT brain_id, ?3 || substr(path, ?4), user_id, level FROM grants
                 WHERE brain_id = ?1 AND (path = ?2 OR path LIKE ?5 ESCAPE '\\')",
                params![brain_id, from, to, skip, like_prefix(from)],
            )?;
            c.execute(
                "DELETE FROM grants WHERE brain_id = ?1 AND level != 'none'
                 AND (path = ?2 OR path LIKE ?3 ESCAPE '\\')",
                params![brain_id, from, like_prefix(from)],
            )?;
            c.execute(
                "INSERT OR IGNORE INTO oauth_authorization_scopes(authorization_id, brain_id, path, level)
                 SELECT authorization_id, brain_id, ?3 || substr(path, ?4), level FROM oauth_authorization_scopes
                 WHERE brain_id = ?1 AND (path = ?2 OR path LIKE ?5 ESCAPE '\\')",
                params![brain_id, from, to, skip, like_prefix(from)],
            )?;
            c.execute(
                "DELETE FROM oauth_authorization_scopes
                 WHERE brain_id = ?1 AND (path = ?2 OR path LIKE ?3 ESCAPE '\\')",
                params![brain_id, from, like_prefix(from)],
            )?;
            c.execute(
                "INSERT OR IGNORE INTO api_key_grants(key_id, brain_id, path, level)
                 SELECT key_id, brain_id, ?3 || substr(path, ?4), level FROM api_key_grants
                 WHERE brain_id = ?1 AND (path = ?2 OR path LIKE ?5 ESCAPE '\\')",
                params![brain_id, from, to, skip, like_prefix(from)],
            )?;
            c.execute(
                "DELETE FROM api_key_grants
                 WHERE brain_id = ?1 AND (path = ?2 OR path LIKE ?3 ESCAPE '\\')",
                params![brain_id, from, like_prefix(from)],
            )?;
            Ok(())
        })
    }

    /// First half of [`Store::rebase_grants`]: makes every grant located at
    /// or below `from` also apply at the same place under `to`, and leaves
    /// the grants of `from` alone. A grant already present at the
    /// destination is kept as it is.
    ///
    /// A folder move calls this before it records the moved files, so that
    /// nobody is ever told about a path whose rights are not in place yet,
    /// and [`Store::rebase_grants`] once the move is done. The returned
    /// value undoes the copy if the move fails in between.
    pub fn copy_grants(&self, brain_id: &str, from: &str, to: &str) -> Result<GrantsCopy> {
        self.tx(|c| {
            let before = grants_under(c, brain_id, to)?;
            let skip = from.len() as i64 + 1;
            for (table, key) in GRANT_TABLES {
                c.execute(
                    &format!(
                        "INSERT OR IGNORE INTO {table}({key}, brain_id, path, level)
                         SELECT {key}, brain_id, ?3 || substr(path, ?4), level FROM {table}
                         WHERE brain_id = ?1 AND (path = ?2 OR path LIKE ?5 ESCAPE '\\')"
                    ),
                    params![brain_id, from, to, skip, like_prefix(from)],
                )?;
            }
            Ok(GrantsCopy { brain_id: brain_id.to_string(), to: to.to_string(), before })
        })
    }

    /// Removes what [`Store::copy_grants`] added, and nothing else.
    pub fn undo_grants_copy(&self, copy: &GrantsCopy) -> Result<()> {
        self.tx(|c| {
            let now = grants_under(c, &copy.brain_id, &copy.to)?;
            for (table, key, holder, path) in now.into_iter().filter(|row| !copy.before.contains(row)) {
                c.execute(
                    &format!("DELETE FROM {table} WHERE brain_id = ?1 AND path = ?2 AND {key} = ?3"),
                    params![copy.brain_id, path, holder],
                )?;
            }
            Ok(())
        })
    }

    /// Ids of the users holding an owner grant on the root of a brain.
    pub fn root_owner_ids(&self, brain_id: &str) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut st = conn
            .prepare("SELECT user_id FROM grants WHERE brain_id = ?1 AND path = '' AND level = 'owner'")
            .map_err(db_err)?;
        let rows = st.query_map(params![brain_id], |r| r.get(0)).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// True for a brain created while anyone could sign up, or by an
    /// account created then: the administrator role never opens it,
    /// whatever the `registration` setting became since. Set once, when
    /// the brain is created.
    pub fn brain_private_from_admins(&self, brain_id: &str) -> Result<bool> {
        self.conn()
            .query_row("SELECT private_from_admins FROM brains WHERE id = ?1", params![brain_id], |r| {
                r.get::<_, i64>(0)
            })
            .optional()
            .map(|flag| flag.unwrap_or(0) != 0)
            .map_err(db_err)
    }

    /// True when the account `user_id` was created while anyone could sign
    /// up, or created or holds a grant on a brain that the administrator
    /// role does not open (see [`Store::brain_private_from_admins`]).
    pub fn user_has_private_brains(&self, user_id: &str) -> Result<bool> {
        self.conn()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM users WHERE id = ?1 AND joined_open = 1)
                     OR EXISTS(
                     SELECT 1 FROM brains b WHERE b.private_from_admins = 1 AND (
                         b.created_by = ?1
                         OR EXISTS(SELECT 1 FROM grants g WHERE g.brain_id = b.id AND g.user_id = ?1)))",
                params![user_id],
                |r| r.get::<_, i64>(0),
            )
            .map(|found| found != 0)
            .map_err(db_err)
    }

    /// True once the `registration` setting has been `open`, even if it
    /// was closed again since.
    pub fn registration_was_open(&self) -> bool {
        self.registration_open()
            || matches!(self.get_setting(REGISTRATION_WAS_OPEN), Ok(Some(v)) if v == "true")
    }

    /// Removes grants at or below `path` after a folder deletion — except
    /// `none` grants, which keep hiding the deleted folder's history.
    pub fn delete_grants_under(&self, brain_id: &str, path: &str) -> Result<()> {
        self.tx(|c| {
            c.execute(
                "DELETE FROM grants WHERE brain_id = ?1 AND level != 'none'
                 AND (path = ?2 OR path LIKE ?3 ESCAPE '\\')",
                params![brain_id, path, like_prefix(path)],
            )?;
            c.execute(
                "DELETE FROM oauth_authorization_scopes
                 WHERE brain_id = ?1 AND (path = ?2 OR path LIKE ?3 ESCAPE '\\')",
                params![brain_id, path, like_prefix(path)],
            )?;
            c.execute(
                "DELETE FROM api_key_grants
                 WHERE brain_id = ?1 AND (path = ?2 OR path LIKE ?3 ESCAPE '\\')",
                params![brain_id, path, like_prefix(path)],
            )?;
            Ok(())
        })
    }

    // ----- pending shares ---------------------------------------------

    /// Records (or replaces) a share waiting for `share.email` to get a
    /// confirmed account.
    pub fn upsert_pending_share(&self, share: &PendingShare) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO pending_shares(id, brain_id, path, email, level, created_by, created_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(brain_id, path, email) DO UPDATE SET
                    level = excluded.level, created_by = excluded.created_by,
                    created_at = excluded.created_at, expires_at = excluded.expires_at",
                params![
                    share.id,
                    share.brain_id,
                    share.path,
                    share.email,
                    share.level.as_str(),
                    share.created_by,
                    share.created_at,
                    share.expires_at
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Shares of a brain that still wait, oldest first.
    pub fn list_pending_shares(&self, brain_id: &str) -> Result<Vec<PendingShare>> {
        let conn = self.conn();
        let mut st = conn
            .prepare(
                "SELECT * FROM pending_shares WHERE brain_id = ?1 AND expires_at > ?2 ORDER BY created_at, id",
            )
            .map_err(db_err)?;
        let rows = st.query_map(params![brain_id, memex_core::now()], pending_share_from).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    pub fn delete_pending_share(&self, brain_id: &str, id: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM pending_shares WHERE brain_id = ?1 AND id = ?2", params![brain_id, id])
            .map_err(db_err)?;
        Ok(())
    }

    /// Atomically removes and returns the shares waiting for `email`.
    pub fn take_pending_shares(&self, email: &str) -> Result<Vec<PendingShare>> {
        self.tx(|c| {
            let shares = {
                let mut st =
                    c.prepare("SELECT * FROM pending_shares WHERE email = ?1 AND expires_at > ?2")?;
                let rows = st.query_map(params![email, memex_core::now()], pending_share_from)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            c.execute("DELETE FROM pending_shares WHERE email = ?1", params![email])?;
            Ok(shares)
        })
    }

    /// Revokes every pending invitation created by a user.
    pub fn revoke_invitations_by(&self, user_id: &str) -> Result<()> {
        self.conn()
            .execute("UPDATE invitations SET revoked = 1 WHERE created_by = ?1", params![user_id])
            .map_err(db_err)?;
        Ok(())
    }

    /// Number of devices registered by a user.
    pub fn count_devices(&self, user_id: &str) -> Result<i64> {
        self.conn()
            .query_row("SELECT COUNT(*) FROM devices WHERE user_id = ?1", params![user_id], |r| r.get(0))
            .map_err(db_err)
    }

    // ----- invitations ------------------------------------------------

    pub fn create_invitation(&self, inv: &Invitation, token_hash: &str) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO invitations(id, token_hash, role, grants, email, created_by, created_at, expires_at, max_uses)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    inv.id,
                    token_hash,
                    inv.role.as_str(),
                    serde_json::to_string(&inv.grants).unwrap_or_else(|_| "[]".into()),
                    inv.email,
                    inv.created_by,
                    inv.created_at,
                    inv.expires_at,
                    inv.max_uses
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Gives an invitation the token of the link the server sends to its
    /// address (see [`Store::get_invitation_by_mail_token`]).
    pub fn set_invitation_mail_token(&self, id: &str, token_hash: &str) -> Result<()> {
        self.conn()
            .execute("UPDATE invitations SET mail_token_hash = ?2 WHERE id = ?1", params![id, token_hash])
            .map_err(db_err)?;
        Ok(())
    }

    /// The invitation a link sent by the server itself leads to. Its
    /// author never saw this token: whoever comes with it reads the
    /// mailbox the invitation names.
    pub fn get_invitation_by_mail_token(&self, token_hash: &str) -> Result<Option<Invitation>> {
        self.conn()
            .query_row(
                "SELECT * FROM invitations WHERE mail_token_hash = ?1",
                params![token_hash],
                invitation_from,
            )
            .optional()
            .map_err(db_err)
    }

    pub fn get_invitation_by_token(&self, token_hash: &str) -> Result<Option<Invitation>> {
        self.conn()
            .query_row(
                "SELECT * FROM invitations WHERE token_hash = ?1",
                params![token_hash],
                invitation_from,
            )
            .optional()
            .map_err(db_err)
    }

    pub fn list_invitations(&self) -> Result<Vec<Invitation>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT * FROM invitations ORDER BY created_at DESC").map_err(db_err)?;
        let rows = st.query_map([], invitation_from).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    pub fn revoke_invitation(&self, id: &str) -> Result<()> {
        self.conn()
            .execute("UPDATE invitations SET revoked = 1 WHERE id = ?1", params![id])
            .map_err(db_err)?;
        Ok(())
    }

    /// Atomically consumes one use of a valid invitation. False when it is
    /// expired, revoked or exhausted.
    pub fn use_invitation(&self, id: &str) -> Result<bool> {
        let n = self
            .conn()
            .execute(
                "UPDATE invitations SET uses = uses + 1
                 WHERE id = ?1 AND revoked = 0 AND uses < max_uses AND expires_at > ?2",
                params![id, memex_core::now()],
            )
            .map_err(db_err)?;
        Ok(n == 1)
    }

    // ----- devices ----------------------------------------------------

    pub fn touch_device(&self, id: &str, user_id: &str, name: &str) -> Result<()> {
        let now = memex_core::now();
        self.conn()
            .execute(
                "INSERT INTO devices(id, user_id, name, created_at, last_seen) VALUES (?1, ?2, ?3, ?4, ?4)
                 ON CONFLICT(id) DO UPDATE SET last_seen = excluded.last_seen, name = excluded.name
                 WHERE devices.user_id = excluded.user_id",
                params![id, user_id, name, now],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn list_devices(&self, user_id: &str) -> Result<Vec<Device>> {
        let conn = self.conn();
        let mut st = conn
            .prepare("SELECT id, user_id, name, created_at, last_seen FROM devices WHERE user_id = ?1 ORDER BY last_seen DESC")
            .map_err(db_err)?;
        let rows = st
            .query_map(params![user_id], |r| {
                Ok(Device {
                    id: r.get(0)?,
                    user_id: r.get(1)?,
                    name: r.get(2)?,
                    created_at: r.get(3)?,
                    last_seen: r.get(4)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }
}

/// `LIKE` pattern matching everything strictly below `path`.
/// Setting that remembers that registration was open at some point.
pub const REGISTRATION_WAS_OPEN: &str = "registration_was_open";

/// The tables holding rights on folders, with the column naming who holds
/// them.
const GRANT_TABLES: [(&str, &str); 3] =
    [("grants", "user_id"), ("oauth_authorization_scopes", "authorization_id"), ("api_key_grants", "key_id")];

/// `(table, holder column, holder, path)` of one right on a folder.
type GrantRow = (&'static str, &'static str, String, String);

/// What [`Store::copy_grants`] found at the destination before it copied
/// anything there.
#[derive(Debug, Clone)]
pub struct GrantsCopy {
    brain_id: String,
    to: String,
    before: Vec<GrantRow>,
}

/// Every right located at or below `path`, in the three tables.
fn grants_under(c: &rusqlite::Connection, brain_id: &str, path: &str) -> rusqlite::Result<Vec<GrantRow>> {
    let mut out = Vec::new();
    for (table, key) in GRANT_TABLES {
        let mut st = c.prepare(&format!(
            "SELECT {key}, path FROM {table}
             WHERE brain_id = ?1 AND (path = ?2 OR path LIKE ?3 ESCAPE '\\')"
        ))?;
        let rows = st.query_map(params![brain_id, path, like_prefix(path)], |r| {
            Ok((table, key, r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            out.push(row?);
        }
    }
    Ok(out)
}

pub(crate) fn like_prefix(path: &str) -> String {
    let escaped = path.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    if escaped.is_empty() {
        "%".to_string()
    } else {
        format!("{escaped}/%")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use memex_core::{new_id, now};

    pub(crate) fn user(store: &Store, email: &str, role: Role) -> User {
        let u = User {
            id: new_id(),
            email: email.into(),
            name: email.split('@').next().unwrap().into(),
            role,
            locale: "en".into(),
            disabled: false,
            created_at: now(),
        };
        store.create_user(&u, "hash").unwrap();
        u
    }

    pub(crate) fn brain(store: &Store, slug: &str, by: &User) -> Brain {
        let b = Brain {
            id: new_id(),
            slug: slug.into(),
            name: slug.into(),
            created_by: by.id.clone(),
            created_at: now(),
            seq: 0,
        };
        store.create_brain(&b).unwrap();
        b
    }

    #[test]
    fn users_and_sessions() {
        let s = Store::memory().unwrap();
        let u = user(&s, "A@x.io", Role::Admin);
        assert_eq!(
            s.create_user(&User { id: new_id(), ..u.clone() }, "h").unwrap_err().code,
            "error-email-taken"
        );
        assert_eq!(s.get_user_by_email("a@X.io").unwrap().unwrap().0.id, u.id);
        s.create_session("t1", &u.id, now() + 100, "ua").unwrap();
        s.create_session("t2", &u.id, now() - 1, "ua").unwrap();
        assert!(s.get_session_user("t1").unwrap().is_some());
        assert!(s.get_session_user("t2").unwrap().is_none());
        let mut d = u.clone();
        d.disabled = true;
        s.update_user(&d).unwrap();
        assert!(s.get_session_user("t1").unwrap().is_none());
        assert_eq!(s.count_active_admins().unwrap(), 0);
    }

    #[test]
    fn grants_rebase_is_segment_aware() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Member);
        let b = brain(&s, "b", &u);
        for p in ["Clients", "Clients/Martin", "ClientsOld", "Other"] {
            s.set_grant(&Grant {
                brain_id: b.id.clone(),
                path: p.into(),
                user_id: u.id.clone(),
                level: Level::Read,
            })
            .unwrap();
        }
        s.rebase_grants(&b.id, "Clients", "Archive/Clients").unwrap();
        let mut paths: Vec<_> = s.user_grants(&b.id, &u.id).unwrap().into_iter().map(|(p, _)| p).collect();
        paths.sort();
        assert_eq!(paths, vec!["Archive/Clients", "Archive/Clients/Martin", "ClientsOld", "Other"]);
        s.delete_grants_under(&b.id, "Archive").unwrap();
        assert_eq!(s.user_grants(&b.id, &u.id).unwrap().len(), 2);
    }

    #[test]
    fn prefix_matching_is_case_sensitive_and_keeps_denies() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Member);
        let b = brain(&s, "b", &u);
        let g =
            |p: &str, level| Grant { brain_id: b.id.clone(), path: p.into(), user_id: u.id.clone(), level };
        s.set_grant(&g("", Level::Editor)).unwrap();
        s.set_grant(&g("Clients/Secret", Level::None)).unwrap();
        s.set_grant(&g("Clients/Open", Level::Read)).unwrap();
        // A lower-case look-alike must not touch `Clients/…`.
        s.rebase_grants(&b.id, "tmp", "clients").unwrap();
        s.delete_grants_under(&b.id, "clients").unwrap();
        assert_eq!(s.user_grants(&b.id, &u.id).unwrap().len(), 3);
        // Moving the real folder: the deny is copied and stays at the source.
        s.rebase_grants(&b.id, "Clients", "Archive").unwrap();
        let mut got = s.user_grants(&b.id, &u.id).unwrap();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("".to_string(), Level::Editor),
                ("Archive/Open".to_string(), Level::Read),
                ("Archive/Secret".to_string(), Level::None),
                ("Clients/Secret".to_string(), Level::None),
            ]
        );
        // A grant already at the destination is never overwritten by a move.
        s.set_grant(&g("Other/Secret", Level::Editor)).unwrap();
        s.rebase_grants(&b.id, "Other", "Archive").unwrap();
        assert!(s.user_grants(&b.id, &u.id).unwrap().contains(&("Archive/Secret".to_string(), Level::None)));
        // Deleting keeps denies only.
        s.delete_grants_under(&b.id, "Archive").unwrap();
        let mut got: Vec<_> = s.user_grants(&b.id, &u.id).unwrap().into_iter().map(|(p, _)| p).collect();
        got.sort();
        assert_eq!(got, vec!["", "Archive/Secret", "Clients/Secret"]);
        // Case-sensitive file listing too.
        assert_eq!(like_prefix("a_b%"), "a\\_b\\%/%");
    }

    #[test]
    fn invitations_are_consumed_atomically() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Admin);
        let inv = Invitation {
            id: new_id(),
            role: Role::Member,
            grants: vec![InvitationGrant { brain_id: "b".into(), path: "".into(), level: Level::Read }],
            email: None,
            created_by: u.id.clone(),
            created_at: now(),
            expires_at: now() + 1000,
            max_uses: 1,
            uses: 0,
            revoked: false,
        };
        s.create_invitation(&inv, "th").unwrap();
        let got = s.get_invitation_by_token("th").unwrap().unwrap();
        assert_eq!(got.grants, inv.grants);
        assert!(s.use_invitation(&inv.id).unwrap());
        assert!(!s.use_invitation(&inv.id).unwrap());
    }

    #[test]
    fn password_reset_single_use() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Member);
        s.create_password_reset("r", &u.id, now() + 100).unwrap();
        assert_eq!(s.peek_password_reset("r").unwrap().as_deref(), Some(u.id.as_str()));
        assert_eq!(s.take_password_reset("r").unwrap().as_deref(), Some(u.id.as_str()));
        assert!(s.take_password_reset("r").unwrap().is_none());
        // Every link of the account goes at once, used or not.
        s.create_password_reset("r2", &u.id, now() + 100).unwrap();
        s.create_password_reset("r3", &u.id, now() + 100).unwrap();
        s.delete_password_resets(&u.id).unwrap();
        assert!(s.peek_password_reset("r2").unwrap().is_none());
        assert!(s.peek_password_reset("r3").unwrap().is_none());
    }

    #[test]
    fn a_sign_up_link_carries_what_was_typed_with_it() {
        let s = Store::memory().unwrap();
        let pending = User {
            id: new_id(),
            email: "ada@x.io".into(),
            name: "First".into(),
            role: Role::Member,
            locale: "en".into(),
            disabled: false,
            created_at: now(),
        };
        s.create_unverified_user(&pending, "").unwrap();
        let typed = |name: &str, hash: &str| PendingCredentials {
            name: name.into(),
            password_hash: hash.into(),
            locale: "fr".into(),
        };
        s.create_signup_verification("one", &pending.id, "ada@x.io", &typed("One", "h1"), now() + 100)
            .unwrap();
        s.create_signup_verification("two", &pending.id, "ada@x.io", &typed("Two", "h2"), now() + 100)
            .unwrap();
        // Nothing typed reaches the account before a link is opened.
        assert_eq!(s.get_password_hash(&pending.id).unwrap().as_deref(), Some(""));
        assert_eq!(s.latest_pending_password_hash(&pending.id).unwrap().as_deref(), Some("h2"));

        // Renewing replaces the token of the last link, not what it confirms.
        let renewed = s.renew_email_verification(&pending.id, "two-again", now() + 100).unwrap().unwrap();
        assert_eq!(renewed.credentials, Some(typed("Two", "h2")));
        assert!(s.take_email_verification("two").unwrap().is_none());

        let link = s.take_email_verification("one").unwrap().unwrap();
        assert_eq!(link.credentials, Some(typed("One", "h1")));
        s.confirm_email(&link.user_id, &link.email, link.credentials.as_ref()).unwrap();
        let (user, hash) = s.get_user_by_email("ada@x.io").unwrap().unwrap();
        assert_eq!((user.name.as_str(), user.locale.as_str(), hash.as_str()), ("One", "fr", "h1"));
        assert!(s.is_verified(&user.id).unwrap());
        assert!(s.take_email_verification("two-again").unwrap().is_none(), "the other links are gone");

        // Credentials never reach an account that is already confirmed.
        s.confirm_email(&user.id, "ada@x.io", Some(&typed("Late", "h3"))).unwrap();
        assert_eq!(s.get_password_hash(&user.id).unwrap().as_deref(), Some("h1"));
    }

    #[test]
    fn expired_links_of_an_unconfirmed_account_wait_for_a_renewal() {
        let s = Store::memory().unwrap();
        let confirmed = user(&s, "a@x.io", Role::Member);
        let mut pending = confirmed.clone();
        pending.id = new_id();
        pending.email = "b@x.io".into();
        s.create_unverified_user(&pending, "").unwrap();
        let typed = PendingCredentials { name: "B".into(), password_hash: "h".into(), locale: "en".into() };
        s.create_signup_verification("old", &pending.id, "b@x.io", &typed, now() - 1).unwrap();
        s.create_email_verification("change", &confirmed.id, "new@x.io", now() - 1).unwrap();
        s.purge_expired().unwrap();
        assert!(s.take_email_verification("old").unwrap().is_none(), "expired all the same");
        assert!(s.renew_email_verification(&confirmed.id, "x", now() + 100).unwrap().is_none());
        let renewed = s.renew_email_verification(&pending.id, "new", now() + 100).unwrap().unwrap();
        assert_eq!(renewed.credentials, Some(typed));
        assert!(s.take_email_verification("new").unwrap().is_some());
    }

    #[test]
    fn an_invitation_has_a_second_token_for_the_mailbox() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Admin);
        let inv = Invitation {
            id: new_id(),
            role: Role::Guest,
            grants: vec![],
            email: Some("lin@x.io".into()),
            created_by: u.id.clone(),
            created_at: now(),
            expires_at: now() + 1000,
            max_uses: 1,
            uses: 0,
            revoked: false,
        };
        s.create_invitation(&inv, "shown").unwrap();
        assert!(s.get_invitation_by_mail_token("shown").unwrap().is_none());
        s.set_invitation_mail_token(&inv.id, "mailed").unwrap();
        assert_eq!(s.get_invitation_by_mail_token("mailed").unwrap().unwrap().id, inv.id);
        assert!(s.get_invitation_by_token("mailed").unwrap().is_none());

        // The invitation an unconfirmed account came from is told once.
        let guest = user(&s, "lin@x.io", Role::Guest);
        s.set_pending_invitation(&guest.id, &inv.id).unwrap();
        assert_eq!(s.take_pending_invitation(&guest.id).unwrap().unwrap().id, inv.id);
        assert!(s.take_pending_invitation(&guest.id).unwrap().is_none());
    }

    fn grant(store: &Store, brain: &Brain, path: &str, user: &User, level: Level) {
        let g = Grant { brain_id: brain.id.clone(), path: path.into(), user_id: user.id.clone(), level };
        store.set_grant(&g).unwrap();
    }

    #[test]
    fn grants_are_copied_ahead_of_a_move_and_the_copy_can_be_undone() {
        let s = Store::memory().unwrap();
        let owner = user(&s, "o@x.io", Role::Admin);
        let reader = user(&s, "r@x.io", Role::Member);
        let b = brain(&s, "b", &owner);
        grant(&s, &b, "", &reader, Level::Read);
        grant(&s, &b, "Hidden", &reader, Level::None);
        grant(&s, &b, "Hidden/Deep", &owner, Level::Owner);
        // Already at the destination: kept as it is, and never undone.
        grant(&s, &b, "Shown/Deep", &owner, Level::Read);
        let sorted = |user: &User| {
            let mut grants = s.user_grants(&b.id, &user.id).unwrap();
            grants.sort();
            grants
        };
        let before = (sorted(&reader), sorted(&owner));

        let copy = s.copy_grants(&b.id, "Hidden", "Shown").unwrap();
        assert_eq!(
            sorted(&reader),
            vec![("".into(), Level::Read), ("Hidden".into(), Level::None), ("Shown".into(), Level::None)]
        );
        assert_eq!(
            sorted(&owner),
            vec![("Hidden/Deep".into(), Level::Owner), ("Shown/Deep".into(), Level::Read)]
        );
        s.undo_grants_copy(&copy).unwrap();
        assert_eq!((sorted(&reader), sorted(&owner)), before);

        // Copy, then the second half of the move: the same as one rebase.
        s.copy_grants(&b.id, "Hidden", "Shown").unwrap();
        s.rebase_grants(&b.id, "Hidden", "Shown").unwrap();
        assert_eq!(
            sorted(&reader),
            vec![("".into(), Level::Read), ("Hidden".into(), Level::None), ("Shown".into(), Level::None)]
        );
        assert_eq!(sorted(&owner), vec![("Shown/Deep".into(), Level::Read)]);
        assert_eq!(s.root_owner_ids(&b.id).unwrap(), Vec::<String>::new());
        grant(&s, &b, "", &owner, Level::Owner);
        assert_eq!(s.root_owner_ids(&b.id).unwrap(), vec![owner.id.clone()]);
    }

    #[test]
    fn what_is_created_while_registration_is_open_is_marked_for_good() {
        let s = Store::memory().unwrap();
        let early = user(&s, "early@x.io", Role::Member);
        let team = brain(&s, "team", &early);
        assert!(!s.registration_was_open());

        s.set_setting("registration", "open").unwrap();
        let lin = user(&s, "lin@x.io", Role::Member);
        let journal = brain(&s, "journal", &lin);
        let shared = brain(&s, "shared", &early);
        s.set_setting("registration", "closed").unwrap();
        // Opened and closed more than once: remembered once.
        s.set_setting("registration", "open").unwrap();
        s.set_setting("registration", "closed").unwrap();
        let later = brain(&s, "later", &lin);
        let after = brain(&s, "after", &early);
        let late = user(&s, "late@x.io", Role::Member);

        assert!(s.registration_was_open() && !s.registration_open());
        let private = |b: &Brain| s.brain_private_from_admins(&b.id).unwrap();
        assert!(private(&journal) && private(&shared) && private(&later));
        assert!(!private(&team) && !private(&after));
        assert!(s.user_has_private_brains(&lin.id).unwrap());
        // Created the brain `shared` while registration was open.
        assert!(s.user_has_private_brains(&early.id).unwrap());
        assert!(!s.user_has_private_brains(&late.id).unwrap());
        grant(&s, &journal, "Notes", &late, Level::Read);
        assert!(s.user_has_private_brains(&late.id).unwrap());
        // A brain that does not exist is nobody's to open.
        assert!(!s.brain_private_from_admins("missing").unwrap());
    }

    /// An instance that is open when it is upgraded: everything it holds
    /// was out of the administrators' reach, and stays so.
    #[test]
    fn the_migration_marks_what_an_open_instance_holds() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for sql in &crate::schema::MIGRATIONS[..11] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 11).unwrap();
        conn.execute_batch(
            "INSERT INTO users(id, email, name, password_hash, role, created_at)
             VALUES ('u1', 'lin@x.io', 'lin', 'h', 'member', 1);
             INSERT INTO brains(id, slug, name, created_by, created_at) VALUES ('b1', 'journal', 'Journal', 'u1', 1);
             INSERT INTO settings(key, value) VALUES ('registration', 'open');",
        )
        .unwrap();
        let s = Store::init(conn).unwrap();
        assert_eq!(s.schema_version().unwrap() as usize, crate::schema::MIGRATIONS.len());
        s.set_setting("registration", "closed").unwrap();
        assert!(s.brain_private_from_admins("b1").unwrap());
        assert!(s.user_has_private_brains("u1").unwrap());
        assert!(s.registration_was_open());

        // Upgraded while closed: nothing is marked.
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for sql in &crate::schema::MIGRATIONS[..11] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 11).unwrap();
        conn.execute_batch(
            "INSERT INTO users(id, email, name, password_hash, role, created_at)
             VALUES ('u1', 'lin@x.io', 'lin', 'h', 'member', 1);
             INSERT INTO brains(id, slug, name, created_by, created_at) VALUES ('b1', 'journal', 'Journal', 'u1', 1);",
        )
        .unwrap();
        let s = Store::init(conn).unwrap();
        assert!(!s.brain_private_from_admins("b1").unwrap());
        assert!(!s.user_has_private_brains("u1").unwrap() && !s.registration_was_open());
    }
}
