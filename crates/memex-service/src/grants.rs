use crate::{require_first_party, Event, Service};
use memex_core::{new_id, now, Brain, Error, Grant, Level, NotePath, Principal, Result, User};
use memex_store::PendingShare;
use serde::Serialize;

/// How long a share waits for its address to get an account.
pub const PENDING_SHARE_TTL: i64 = 30 * 24 * 3600;

/// What sharing a folder with an e-mail address did. The caller tells the
/// person who shared the same thing in every case, and writes to the
/// address accordingly: only its reader learns whether it had an account.
#[derive(Debug, Clone, PartialEq)]
pub enum Shared {
    /// The address belongs to this account, which now holds the grant.
    Granted(User),
    /// No confirmed account yet: the share waits for one.
    Pending { email: String },
    /// Nothing to do: the address is the caller's own, or that of someone
    /// who already owns the folder.
    Nothing,
}

/// A grant, with the name of the user it applies to.
#[derive(Debug, Clone, Serialize)]
pub struct GrantInfo {
    pub path: String,
    pub user_id: String,
    pub user_name: String,
    pub user_email: String,
    pub level: Level,
}

/// The folders someone owns in a brain, to answer what they manage.
///
/// Owning a folder is owning what is below it, for good: a `none`, or any
/// lower level, put on the owner somewhere deeper changes what they are
/// shown there, never who decides. Otherwise the person a sub-folder was
/// delegated to could lock the owner of the brain out of it, with no way
/// back short of deleting the brain.
struct Owned {
    /// Folders on which the person holds an owner grant.
    folders: Vec<String>,
    /// The administrator role makes them owner of everything here.
    all: bool,
}

impl Owned {
    /// True when the person decides who may see `path`.
    fn manages(&self, path: &str) -> bool {
        self.all || self.folders.iter().any(|owned| memex_core::path::is_prefix(owned, path))
    }

    /// True when an owner grant of the person covers `path` from above.
    fn owns_above(&self, path: &str) -> bool {
        self.folders.iter().any(|owned| owned != path && memex_core::path::is_prefix(owned, path))
    }
}

impl Service {
    /// The folders of `brain` that `user_id` owns by a grant.
    fn owned_folders(&self, brain: &Brain, user_id: &str) -> Result<Vec<String>> {
        let mut folders = Vec::new();
        for (path, level) in self.store.user_grants(&brain.id, user_id)? {
            if level == Level::Owner {
                folders.push(self.plain_path(&brain.id, path)?);
            }
        }
        Ok(folders)
    }

    /// What the caller, a person using the app directly, manages in `brain`.
    fn owned_by(&self, p: &Principal, brain: &Brain) -> Result<Owned> {
        let all = !self.is_encrypted(brain) && self.admin_reads(p, &brain.id);
        Ok(Owned { folders: self.owned_folders(brain, &p.user_id)?, all })
    }

    /// Refuses a change that would leave `brain` without anyone owning its
    /// root: `user_id` is about to lose that grant, or to hold a lower one.
    fn keep_a_root_owner(&self, brain: &Brain, user_id: &str) -> Result<()> {
        let owners = self.store.root_owner_ids(&brain.id)?;
        if owners.iter().any(|id| id == user_id) && owners.len() == 1 {
            return Err(Error::conflict(
                "error-last-owner",
                "a brain keeps at least one owner: make someone else owner first",
            ));
        }
        Ok(())
    }

    /// Grants on the folders the caller owns.
    pub fn list_grants(&self, p: &Principal, brain_id: &str) -> Result<Vec<GrantInfo>> {
        require_first_party(p)?;
        let (brain, _) = self.open_brain(p, brain_id)?;
        let owned = self.owned_by(p, &brain)?;
        let mut out = Vec::new();
        for g in self.store.list_grants(&brain.id)? {
            let path = self.plain_path(&brain.id, g.path)?;
            if !owned.manages(&path) {
                continue;
            }
            if let Some(u) = self.store.get_user(&g.user_id)? {
                out.push(GrantInfo {
                    path,
                    user_id: u.id,
                    user_name: u.name,
                    user_email: u.email,
                    level: g.level,
                });
            }
        }
        Ok(out)
    }

    /// Sets the level of `user_id` on `path` (and everything below it,
    /// unless a deeper grant says otherwise). Requires owning `path`.
    pub fn set_grant(
        &self,
        p: &Principal,
        brain_id: &str,
        path: &str,
        user_id: &str,
        level: Level,
    ) -> Result<()> {
        require_first_party(p)?;
        let (brain, _) = self.open_brain(p, brain_id)?;
        let path = NotePath::parse(path)?;
        if !self.owned_by(p, &brain)?.manages(path.as_str()) {
            return Err(Error::forbidden());
        }
        let user = self.store.get_user(user_id)?.ok_or_else(|| Error::not_found("user"))?;
        // Where strangers share the instance, an account id is only good
        // for people already in the brain; newcomers are reached through
        // their e-mail address (`share_by_email`).
        if self.registration_open()
            && !p.is_admin()
            && self.store.user_grants(&brain.id, &user.id)?.is_empty()
        {
            return Err(Error::not_found("user"));
        }
        if level < Level::Owner {
            // An owner of a folder above keeps what is below it.
            let theirs = Owned { folders: self.owned_folders(&brain, &user.id)?, all: false };
            if theirs.owns_above(path.as_str()) {
                return Err(Error::conflict(
                    "error-grant-owner-above",
                    "this person owns a folder above this one: an owner cannot be restricted below what they own",
                ));
            }
            if path.is_root() {
                self.keep_a_root_owner(&brain, &user.id)?;
            }
        }
        self.store.set_grant(&Grant {
            brain_id: brain.id.clone(),
            path: self.stored_path(&brain.id, path.as_str())?,
            user_id: user.id.clone(),
            level,
        })?;
        self.settle_member(p, &brain, &user.id)?;
        self.audit(
            p,
            "grant.set",
            &self.audit_target(&brain, path.as_str()),
            &format!("{} → {}", user.email, level.as_str()),
        );
        self.emit(Event::ScopeChanged { brain_id: brain.id, user_id: Some(user.id) });
        Ok(())
    }

    /// Removes an explicit grant; the user falls back to what is inherited.
    pub fn remove_grant(&self, p: &Principal, brain_id: &str, path: &str, user_id: &str) -> Result<()> {
        require_first_party(p)?;
        let (brain, _) = self.open_brain(p, brain_id)?;
        let path = NotePath::parse(path)?;
        if !self.owned_by(p, &brain)?.manages(path.as_str()) {
            return Err(Error::forbidden());
        }
        if path.is_root() {
            self.keep_a_root_owner(&brain, user_id)?;
        }
        self.store.remove_grant(&brain.id, &self.stored_path(&brain.id, path.as_str())?, user_id)?;
        self.settle_member(p, &brain, user_id)?;
        self.audit(p, "grant.removed", &self.audit_target(&brain, path.as_str()), user_id);
        self.emit(Event::ScopeChanged { brain_id: brain.id, user_id: Some(user_id.to_string()) });
        Ok(())
    }

    /// Shares `path` with whoever reads `email`, as reader or editor.
    ///
    /// A confirmed account gets the grant at once. Otherwise, on an
    /// instance with open registration, the share waits (30 days) for an
    /// account to confirm that address. Requires owning `path`.
    pub fn share_by_email(
        &self,
        p: &Principal,
        brain_id: &str,
        path: &str,
        email: &str,
        level: Level,
    ) -> Result<Shared> {
        require_first_party(p)?;
        let (brain, _) = self.open_brain(p, brain_id)?;
        let path = NotePath::parse(path)?;
        if !self.owned_by(p, &brain)?.manages(path.as_str()) {
            return Err(Error::forbidden());
        }
        if !matches!(level, Level::Read | Level::Editor) {
            return Err(Error::invalid("error-invalid", "a folder is shared by e-mail as reader or editor"));
        }
        let email = email.trim().to_lowercase();
        let plausible = email.len() <= 254
            && email.split_once('@').is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'))
            && !email.chars().any(|c| c.is_whitespace() || c.is_control());
        if !plausible {
            return Err(Error::invalid("error-invalid", "invalid e-mail address"));
        }
        // Only an account whose address is confirmed is the person the
        // owner means. Where anyone can sign up, "confirmed" is never a
        // claim: a link sent to the address was opened, whether the
        // account comes from a sign-up, an invitation or a change of
        // address. An account that still waits for its link gets nothing:
        // the share waits with it, for whoever reads that mailbox.
        let account = match self.store.get_user_by_email(&email)? {
            Some((user, _)) if !user.disabled && self.store.is_verified(&user.id)? => Some(user),
            _ => None,
        };
        match account {
            Some(user) if user.id == p.user_id => Ok(Shared::Nothing),
            Some(user) => {
                // Sharing never lowers what an owner holds (see
                // `set_grant`). Answered like any other share, so that the
                // answer says nothing about the address.
                let theirs = Owned { folders: self.owned_folders(&brain, &user.id)?, all: false };
                if theirs.manages(path.as_str()) {
                    return Ok(Shared::Nothing);
                }
                self.store.set_grant(&Grant {
                    brain_id: brain.id.clone(),
                    path: self.stored_path(&brain.id, path.as_str())?,
                    user_id: user.id.clone(),
                    level,
                })?;
                self.settle_member(p, &brain, &user.id)?;
                self.audit(
                    p,
                    "grant.set",
                    &self.audit_target(&brain, path.as_str()),
                    &format!("{} → {}", user.email, level.as_str()),
                );
                self.emit(Event::ScopeChanged { brain_id: brain.id, user_id: Some(user.id.clone()) });
                Ok(Shared::Granted(user))
            }
            // Nobody can sign up on a closed instance: nothing to wait for.
            None if !self.registration_open() => Err(Error::not_found("user")),
            None => {
                self.store.upsert_pending_share(&PendingShare {
                    id: new_id(),
                    brain_id: brain.id.clone(),
                    path: self.stored_path(&brain.id, path.as_str())?,
                    email: email.clone(),
                    level,
                    created_by: p.user_id.clone(),
                    created_at: now(),
                    expires_at: now() + PENDING_SHARE_TTL,
                })?;
                self.audit(
                    p,
                    "share.pending",
                    &self.audit_target(&brain, path.as_str()),
                    &format!("{email} → {}", level.as_str()),
                );
                Ok(Shared::Pending { email })
            }
        }
    }

    /// Shares still waiting on the folders the caller owns.
    pub fn list_pending_shares(&self, p: &Principal, brain_id: &str) -> Result<Vec<PendingShare>> {
        require_first_party(p)?;
        let (brain, _) = self.open_brain(p, brain_id)?;
        let owned = self.owned_by(p, &brain)?;
        let mut shares = self.store.list_pending_shares(&brain.id)?;
        for share in &mut shares {
            share.path = self.plain_path(&brain.id, std::mem::take(&mut share.path))?;
        }
        shares.retain(|share| owned.manages(&share.path));
        Ok(shares)
    }

    /// Cancels a waiting share. Requires owning the folder it is about.
    pub fn cancel_pending_share(&self, p: &Principal, brain_id: &str, id: &str) -> Result<()> {
        let share = self
            .list_pending_shares(p, brain_id)?
            .into_iter()
            .find(|share| share.id == id)
            .ok_or_else(|| Error::not_found("share"))?;
        self.store.delete_pending_share(&share.brain_id, &share.id)?;
        let target = if self.store.brain_encrypted(&share.brain_id)? { "" } else { share.path.as_str() };
        self.audit(p, "share.cancelled", target, &share.email);
        Ok(())
    }
}
