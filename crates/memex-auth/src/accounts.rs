//! First-run bootstrap, login, sessions, open registration, invitations and
//! password resets.

use crate::crypto::{check_password_strength, hash_password, hash_token, new_token, verify_password};
use crate::keys::{self, ResetKeys};
use memex_core::{new_id, now, Error, Grant, Principal, Result, Role, User, Via};
use memex_store::{AuditEntry, Invitation, InvitationGrant, PendingCredentials, Store};

pub const SESSION_TTL: i64 = 30 * 24 * 3600;
pub const RESET_TTL: i64 = 24 * 3600;
/// How long a link confirming an e-mail address works.
pub const VERIFY_TTL: i64 = 24 * 3600;
/// How long an account may stay unconfirmed before it is removed.
pub const UNVERIFIED_TTL: i64 = 48 * 3600;
const ADMIN_KEY_SETTING: &str = "admin_key_hash";
/// Password hash of an account created by a sign-up until one of its
/// confirmation links is opened: no password matches it. What was typed
/// waits with each link (see [`register`]).
const NO_PASSWORD_YET: &str = "";

/// Hash verified when the e-mail is unknown, so that response time does not
/// reveal whether an account exists.
fn dummy_hash() -> &'static str {
    use std::sync::OnceLock;
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| hash_password("memex-dummy-password").unwrap_or_default())
}

fn clean_email(email: &str) -> Result<String> {
    let email = email.trim().to_lowercase();
    let ok = email.len() <= 254
        && email
            .split_once('@')
            .map(|(l, d)| !l.is_empty() && d.contains('.') && !d.starts_with('.'))
            .unwrap_or(false)
        && !email.chars().any(|c| c.is_whitespace() || c.is_control());
    if ok {
        Ok(email)
    } else {
        Err(Error::invalid("error-invalid", "invalid e-mail address"))
    }
}

fn clean_name(name: &str) -> Result<String> {
    let name: String = name.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(Error::invalid("error-invalid", "name must be 1 to 80 characters long"));
    }
    Ok(name)
}

/// True until the first administrator has been created.
pub fn setup_required(store: &Store) -> Result<bool> {
    Ok(store.count_users()? == 0)
}

/// Generates the one-time admin key printed by the installer. Any previous
/// key stops working.
pub fn create_admin_key(store: &Store) -> Result<String> {
    let key = new_token();
    store.set_setting(ADMIN_KEY_SETTING, &hash_token(&key))?;
    Ok(key)
}

pub fn admin_key_is_valid(store: &Store, key: &str) -> Result<bool> {
    Ok(match store.get_setting(ADMIN_KEY_SETTING)? {
        Some(hash) => crate::crypto::constant_time_eq(&hash, &hash_token(key.trim())),
        None => false,
    })
}

/// Creates the first administrator. Requires the admin key, which is
/// destroyed on success.
pub fn bootstrap(
    store: &Store,
    key: &str,
    email: &str,
    name: &str,
    password: &str,
    locale: &str,
) -> Result<User> {
    if !setup_required(store)? {
        return Err(Error::conflict("error-setup-done", "this instance is already set up"));
    }
    if !admin_key_is_valid(store, key)? {
        return Err(Error::new(memex_core::ErrorKind::Forbidden, "error-token-invalid", "invalid admin key"));
    }
    let user = new_user(store, email, name, password, Role::Admin, locale)?;
    store.delete_setting(ADMIN_KEY_SETTING)?;
    audit(store, &user, "setup.bootstrap", &user.email);
    Ok(user)
}

fn new_user(
    store: &Store,
    email: &str,
    name: &str,
    password: &str,
    role: Role,
    locale: &str,
) -> Result<User> {
    check_password_strength(password)?;
    let user = User {
        id: new_id(),
        email: clean_email(email)?,
        name: clean_name(name)?,
        role,
        locale: locale.to_string(),
        disabled: false,
        created_at: now(),
    };
    store.create_user(&user, &hash_password(password)?)?;
    Ok(user)
}

/// Creates an account directly (CLI and tests).
pub fn create_user(
    store: &Store,
    email: &str,
    name: &str,
    password: &str,
    role: Role,
    locale: &str,
) -> Result<User> {
    new_user(store, email, name, password, role, locale)
}

/// Opens a session for `user`. Returns the session token (to put in a cookie).
pub fn open_session(store: &Store, user: &User, user_agent: &str) -> Result<String> {
    let token = new_token();
    let ua: String = user_agent.chars().take(200).collect();
    store.create_session(&hash_token(&token), &user.id, now() + SESSION_TTL, &ua)?;
    Ok(token)
}

/// Opens a session for someone whose password was just given: besides
/// signing them in, it carries what opens their encrypted brains.
pub fn open_session_with_password(
    store: &Store,
    user: &User,
    password: &str,
    user_agent: &str,
) -> Result<String> {
    let token = open_session(store, user, user_agent)?;
    if let Some(handle) = keys::unlock(store, user, password)? {
        keys::bind_session(store, &token, &handle)?;
    }
    Ok(token)
}

pub fn login(store: &Store, email: &str, password: &str, user_agent: &str) -> Result<(User, String)> {
    let bad =
        || Error::new(memex_core::ErrorKind::Unauthorized, "error-credentials", "wrong e-mail or password");
    match store.get_user_by_email(email)? {
        Some((user, hash)) => {
            let verified = store.is_verified(&user.id)?;
            // A sign-up that waits for its link has no password of its
            // own: the one typed last is checked, only to tell its author
            // why they cannot sign in yet. One hash is verified whatever
            // the state of the account.
            let hash = if !verified && hash == NO_PASSWORD_YET {
                store.latest_pending_password_hash(&user.id)?
            } else {
                Some(hash)
            };
            let right = match &hash {
                Some(hash) => verify_password(password, hash),
                None => {
                    let _ = verify_password(password, dummy_hash());
                    false
                }
            };
            if !right || user.disabled {
                return Err(bad());
            }
            // Said only to someone who knows the password, so it tells
            // nothing about the account to anyone else.
            if !verified {
                return Err(Error::new(
                    memex_core::ErrorKind::Forbidden,
                    "error-email-unverified",
                    "confirm your e-mail address with the link you received before signing in",
                ));
            }
            let token = open_session_with_password(store, &user, password, user_agent)?;
            audit(store, &user, "auth.login", "");
            Ok((user, token))
        }
        None => {
            let _ = verify_password(password, dummy_hash());
            Err(bad())
        }
    }
}

pub fn logout(store: &Store, session_token: &str) -> Result<()> {
    store.delete_session(&hash_token(session_token))
}

/// Resolves a session cookie to its user.
pub fn session_user(store: &Store, session_token: &str) -> Result<Option<User>> {
    store.get_session_user(&hash_token(session_token))
}

/// When a session ends by itself (seconds since the epoch), if it exists.
pub fn session_expires_at(store: &Store, session_token: &str) -> Result<Option<i64>> {
    store.session_expires_at(&hash_token(session_token))
}

/// The principal of a first-party (web or app) session.
pub fn first_party(user: &User, via: Via) -> Principal {
    Principal {
        user_id: user.id.clone(),
        user_name: user.name.clone(),
        role: user.role,
        via,
        client: None,
        restrictions: None,
        authorization: None,
        can_write: true,
        keys: None,
    }
}

/// Refuses anyone who does not know the password of `user`.
pub fn check_password(store: &Store, user: &User, password: &str) -> Result<()> {
    let hash = store.get_password_hash(&user.id)?.ok_or_else(|| Error::not_found("user"))?;
    if !verify_password(password, &hash) {
        return Err(Error::new(memex_core::ErrorKind::Forbidden, "error-credentials", "wrong password"));
    }
    Ok(())
}

/// Changes a password after checking the current one. Every session of the
/// user is closed; the caller should open a new one.
pub fn change_password(store: &Store, user: &User, current: &str, new: &str) -> Result<()> {
    let hash = store.get_password_hash(&user.id)?.ok_or_else(|| Error::not_found("user"))?;
    if !verify_password(current, &hash) {
        return Err(Error::new(memex_core::ErrorKind::Forbidden, "error-credentials", "wrong password"));
    }
    check_password_strength(new)?;
    let hash = hash_password(new)?;
    // The account key follows the password, in the same write.
    match keys::rewrapped(store, user, current, new)? {
        Some(rewrapped) => store.set_password_and_keys(&user.id, &hash, &rewrapped)?,
        None => store.set_password(&user.id, &hash)?,
    }
    password_was_set(store, user)
}

/// What follows any new password, typed by its owner or set from a reset
/// link. Whoever held the account until then keeps nothing that could
/// open it again: no session, no link that would change its address (a
/// change asked with the old password must not be confirmed afterwards),
/// and no other password-reset link.
fn password_was_set(store: &Store, user: &User) -> Result<()> {
    store.delete_user_sessions(&user.id)?;
    store.delete_email_verifications(&user.id)?;
    store.delete_password_resets(&user.id)?;
    audit(store, user, "auth.password_changed", "");
    Ok(())
}

/// Updates name, e-mail and locale of an account. Changing the e-mail
/// address (where reset links are sent) requires the current password.
pub fn update_profile(
    store: &Store,
    user: &User,
    name: &str,
    email: &str,
    locale: &str,
    current_password: Option<&str>,
) -> Result<User> {
    let mut updated = user.clone();
    updated.name = clean_name(name)?;
    updated.email = clean_email(email)?;
    if updated.email != user.email {
        let hash = store.get_password_hash(&user.id)?.unwrap_or_default();
        if !current_password.map(|pw| verify_password(pw, &hash)).unwrap_or(false) {
            return Err(Error::new(memex_core::ErrorKind::Forbidden, "error-credentials", "wrong password"));
        }
    }
    updated.locale = locale.to_string();
    store.update_user(&updated)?;
    if updated.email != user.email {
        // Reset links were sent to the address the account had, and a
        // change that waited for its link is replaced by this one.
        store.delete_password_resets(&user.id)?;
        store.delete_email_verifications(&user.id)?;
    }
    Ok(updated)
}

/// Admin action: change role and/or disabled flag. Refuses to leave the
/// instance without an active administrator.
pub fn admin_update_user(
    store: &Store,
    admin: &User,
    target_id: &str,
    role: Role,
    disabled: bool,
) -> Result<User> {
    let mut target = store.get_user(target_id)?.ok_or_else(|| Error::not_found("user"))?;
    let was_active_admin = target.role == Role::Admin && !target.disabled;
    let stays_active_admin = role == Role::Admin && !disabled;
    if was_active_admin && !stays_active_admin && store.count_active_admins()? <= 1 {
        return Err(Error::conflict(
            "error-last-admin",
            "the last administrator cannot be removed or demoted",
        ));
    }
    target.role = role;
    target.disabled = disabled;
    store.update_user(&target)?;
    if disabled {
        store.revoke_invitations_by(&target.id)?;
        store.delete_user_sessions(&target.id)?;
        for a in store.list_oauth_authorizations(&target.id)? {
            store.revoke_oauth_authorization(&a.id)?;
        }
        for key in store.list_api_keys(Some(&target.id))? {
            store.delete_api_key(&key.id)?;
        }
    }
    audit(
        store,
        admin,
        "user.updated",
        &format!("{} role={} disabled={}", target.email, role.as_str(), disabled),
    );
    Ok(target)
}

/// The account an administrator asked to delete, if that is allowed: the
/// last active administrator stays.
pub fn check_admin_deletion(store: &Store, target_id: &str) -> Result<User> {
    let target = store.get_user(target_id)?.ok_or_else(|| Error::not_found("user"))?;
    if target.role == Role::Admin && !target.disabled && store.count_active_admins()? <= 1 {
        return Err(Error::conflict(
            "error-last-admin",
            "the last administrator cannot be removed or demoted",
        ));
    }
    Ok(target)
}

pub fn admin_delete_user(store: &Store, admin: &User, target_id: &str) -> Result<()> {
    let target = check_admin_deletion(store, target_id)?;
    store.revoke_invitations_by(&target.id)?;
    store.delete_user(&target.id)?;
    audit(store, admin, "user.deleted", &target.email);
    Ok(())
}

/// Whether `user` may delete their own account: the password must be
/// right, and the last active administrator cannot leave, since nobody
/// could administer the instance afterwards.
pub fn check_own_account_deletion(store: &Store, user: &User, password: &str) -> Result<()> {
    let hash = store.get_password_hash(&user.id)?.ok_or_else(|| Error::not_found("user"))?;
    if !verify_password(password, &hash) {
        return Err(Error::new(memex_core::ErrorKind::Forbidden, "error-credentials", "wrong password"));
    }
    if user.role == Role::Admin && !user.disabled && store.count_active_admins()? <= 1 {
        return Err(Error::conflict(
            "error-last-admin",
            "the last administrator cannot be removed or demoted",
        ));
    }
    Ok(())
}

/// Removes an account whose deletion was allowed by
/// [`check_own_account_deletion`].
///
/// Everything attached to the account goes with it: sessions, AI
/// connections and their tokens, grants, devices and notification
/// preferences are removed with the row, and the invitations they created
/// are revoked. What they wrote in other people's brains stays, and the
/// history keeps their name. The brains they created are not touched
/// here: the service moves them to the trash first.
pub fn remove_own_account(store: &Store, user: &User) -> Result<()> {
    store.revoke_invitations_by(&user.id)?;
    store.delete_user(&user.id)?;
    audit(store, user, "user.deleted_own_account", &user.email);
    Ok(())
}

/// Deletes the caller's own account after checking their password.
pub fn delete_own_account(store: &Store, user: &User, password: &str) -> Result<()> {
    check_own_account_deletion(store, user, password)?;
    remove_own_account(store, user)
}

// ----- open registration ------------------------------------------------

/// What a sign-up did. The caller answers the same way in both cases and
/// sends a different message to the address, so that only the person who
/// reads the mailbox learns whether it already had an account.
#[derive(Debug)]
pub enum SignUp {
    /// The account waits for its address to be confirmed with `token`.
    Pending { user: User, token: String },
    /// The address already has a confirmed account. Nothing was changed.
    Exists { user: User },
}

fn new_verification(store: &Store, user_id: &str, email: &str) -> Result<String> {
    let token = new_token();
    store.create_email_verification(&hash_token(&token), user_id, email, now() + VERIFY_TTL)?;
    Ok(token)
}

/// Open registration: creates a member account that cannot sign in until
/// its address is confirmed. `max_accounts` caps the size of the instance
/// (0: no cap).
///
/// Nothing proves that the person signing up reads the address, so what
/// they type never touches the account: the name and the password stay
/// with the confirmation link sent for this sign-up, and become those of
/// the account when *that* link is opened. Signing up again with an
/// address that was never confirmed adds a link and replaces nothing:
/// earlier links keep working, each for what was typed with it. Whoever
/// opens link N gets the password typed with link N, and the first link
/// opened makes all the others worthless.
pub fn register(
    store: &Store,
    email: &str,
    name: &str,
    password: &str,
    locale: &str,
    max_accounts: i64,
) -> Result<SignUp> {
    check_password_strength(password)?;
    let email = clean_email(email)?;
    let name = clean_name(name)?;
    if max_accounts > 0 && store.count_users()? >= max_accounts {
        return Err(Error::conflict(
            "error-registration-full",
            "this instance does not accept new accounts at the moment",
        ));
    }
    // Hashed before the address is looked up: the time a sign-up takes
    // must not depend on whether the address already has an account.
    let typed =
        PendingCredentials { name, password_hash: hash_password(password)?, locale: locale.to_string() };
    let signup_link = |user: User| -> Result<SignUp> {
        let token = new_token();
        store.create_signup_verification(
            &hash_token(&token),
            &user.id,
            &user.email,
            &typed,
            now() + VERIFY_TTL,
        )?;
        // The message greets the person by the name they just typed.
        let user = User { name: typed.name.clone(), locale: typed.locale.clone(), ..user };
        Ok(SignUp::Pending { user, token })
    };
    let existing = |store: &Store| -> Result<Option<SignUp>> {
        let Some((user, own_hash)) = store.get_user_by_email(&email)? else { return Ok(None) };
        if store.is_verified(&user.id)? {
            return Ok(Some(SignUp::Exists { user }));
        }
        store.touch_unverified_user(&user.id)?;
        if own_hash != NO_PASSWORD_YET {
            // The account was created from an invitation and waits for its
            // address: it keeps the password typed there. The address gets
            // a new link, which confirms nothing else.
            let token = new_verification(store, &user.id, &user.email)?;
            return Ok(Some(SignUp::Pending { user, token }));
        }
        signup_link(user).map(Some)
    };
    if let Some(outcome) = existing(store)? {
        return Ok(outcome);
    }
    let user = User {
        id: new_id(),
        email: email.clone(),
        name: typed.name.clone(),
        role: Role::Member,
        locale: locale.to_string(),
        disabled: false,
        created_at: now(),
    };
    match store.create_unverified_user(&user, NO_PASSWORD_YET) {
        Ok(()) => {}
        // Two sign-ups for the same address at the same moment: the second
        // one finds the account the first one just created.
        Err(e) if e.code == "error-email-taken" => {
            return existing(store)?.ok_or_else(|| Error::internal("account vanished during sign-up"));
        }
        Err(e) => return Err(e),
    }
    audit(store, &user, "user.registered", &user.email);
    signup_link(user)
}

/// A new confirmation link for an account that still waits for one. `None`
/// when there is nothing to send: unknown address, address already
/// confirmed, account disabled.
///
/// The link replaces the last one sent and confirms what that one did:
/// the name and password of the most recent sign-up.
pub fn renew_verification(store: &Store, email: &str) -> Result<Option<(User, String)>> {
    let Some((user, own_hash)) = store.get_user_by_email(email)? else { return Ok(None) };
    if user.disabled || store.is_verified(&user.id)? {
        return Ok(None);
    }
    let token = new_token();
    match store.renew_email_verification(&user.id, &hash_token(&token), now() + VERIFY_TTL)? {
        Some(link) => {
            let user = match link.credentials {
                Some(typed) => User { name: typed.name, locale: typed.locale, ..user },
                None => user,
            };
            Ok(Some((user, token)))
        }
        // Nothing was typed that a link could confirm.
        None if own_hash == NO_PASSWORD_YET => Ok(None),
        None => Ok(Some((user.clone(), new_verification(store, &user.id, &user.email)?))),
    }
}

/// What opening a confirmation link did.
#[derive(Debug)]
pub struct Confirmed {
    pub user: User,
    /// The address the account had until now, when the link changed it.
    pub previous_email: Option<String>,
}

/// The account a live confirmation link belongs to: what wrong passwords
/// typed with the link are counted against.
pub fn verification_account(store: &Store, token: &str) -> Result<Option<String>> {
    Ok(store.get_email_verification(&hash_token(token.trim()))?.map(|link| link.user_id))
}

/// Consumes a confirmation link: the address it was sent to becomes the
/// confirmed address of the account. The link of a sign-up also gives the
/// account the name and password typed with it.
///
/// Reading the mailbox is not enough: `password` must be the one the link
/// stands for, the password typed with that very sign-up, or the password
/// of the account for a link that only confirms an address. Someone who
/// signs up with an address they do not read cannot use the link, and the
/// person who reads it cannot confirm, by picking the wrong message, a
/// password they did not choose. A wrong password leaves the link as it
/// was.
pub fn confirm_email(store: &Store, token: &str, password: &str) -> Result<Confirmed> {
    let invalid =
        || Error::new(memex_core::ErrorKind::NotFound, "error-token-invalid", "this link is no longer valid");
    let token_hash = hash_token(token.trim());
    let link = store.get_email_verification(&token_hash)?.ok_or_else(invalid)?;
    let before = store.get_user(&link.user_id)?.ok_or_else(invalid)?;
    let first = !store.is_verified(&before.id)?;
    // An account must not come out of this confirmed and without a password.
    if first
        && link.credentials.is_none()
        && store.get_password_hash(&before.id)?.as_deref() == Some(NO_PASSWORD_YET)
    {
        return Err(invalid());
    }
    let expected = match &link.credentials {
        Some(typed) => typed.password_hash.clone(),
        None => store.get_password_hash(&before.id)?.unwrap_or_default(),
    };
    if !verify_password(password, &expected) {
        return Err(Error::new(memex_core::ErrorKind::Forbidden, "error-credentials", "wrong password"));
    }
    // Used or replaced while the password was being checked.
    if store.take_email_verification(&token_hash)?.as_ref() != Some(&link) {
        return Err(invalid());
    }
    // The address may have been taken by another account since the link
    // was sent; the link is then worth nothing.
    store.confirm_email(&before.id, &link.email, link.credentials.as_ref()).map_err(|e| {
        if e.code == "error-email-taken" {
            invalid()
        } else {
            e
        }
    })?;
    let user = store.get_user(&before.id)?.ok_or_else(invalid)?;
    audit(store, &user, if first { "user.email_confirmed" } else { "user.email_changed" }, &user.email);
    if first {
        apply_pending_invitation(store, &user)?;
    }
    apply_pending_shares(store, &user)?;
    let previous_email = (!first && before.email != user.email).then_some(before.email);
    Ok(Confirmed { user, previous_email })
}

/// Whether the role of `user` alone makes them owner of every folder: true
/// for an administrator, except where anyone can sign up.
fn owns_as_admin(store: &Store, user: &User, brain_id: &str) -> bool {
    // The role opens no encrypted brain: only a grant does.
    // Nor a brain made while registration was open.
    user.role == Role::Admin
        && !store.registration_open()
        && !store.brain_encrypted(brain_id).unwrap_or(true)
        && !store.brain_private_from_admins(brain_id).unwrap_or(true)
}

/// Turns the shares that waited for the address `user` just confirmed into
/// grants. Like an invitation, a share is only as good as its author is
/// now: it is dropped when they are gone, disabled, or no longer own the
/// folder. A grant the person already holds there is left as it is.
fn apply_pending_shares(store: &Store, user: &User) -> Result<()> {
    for share in store.take_pending_shares(&user.email)? {
        let Some(author) = store.get_user(&share.created_by)?.filter(|u| !u.disabled) else { continue };
        let still_owner = owns_as_admin(store, &author, &share.brain_id) || {
            let grants = store.user_grants(&share.brain_id, &author.id)?;
            memex_core::perm::resolve(grants.iter().map(|(p, l)| (p.as_str(), *l)), &share.path)
                >= memex_core::Level::Owner
        };
        let already =
            store.user_grants(&share.brain_id, &user.id)?.iter().any(|(path, _)| *path == share.path);
        if still_owner && !already && author.id != user.id {
            store.set_grant(&Grant {
                brain_id: share.brain_id.clone(),
                path: share.path.clone(),
                user_id: user.id.clone(),
                level: share.level,
            })?;
            audit(
                store,
                &author,
                "grant.set",
                &format!("{} → {} (pending share)", user.email, share.level.as_str()),
            );
        }
    }
    Ok(())
}

/// True when `author` still owns the folder `grant` is about, in a brain
/// that still exists.
fn may_still_grant(store: &Store, author: &User, grant: &InvitationGrant) -> Result<bool> {
    let still_owner = owns_as_admin(store, author, &grant.brain_id) || {
        let grants = store.user_grants(&grant.brain_id, &author.id)?;
        memex_core::perm::resolve(grants.iter().map(|(p, l)| (p.as_str(), *l)), &grant.path)
            >= memex_core::Level::Owner
    };
    Ok(still_owner && store.get_brain(&grant.brain_id)?.is_some())
}

/// Hands `user` the grants of the invitation their account was created
/// from. The brain may have been deleted since the invitation was created,
/// and the author may no longer own the folder.
fn apply_invitation_grants(store: &Store, author: &User, inv: &Invitation, user: &User) -> Result<()> {
    for g in &inv.grants {
        if may_still_grant(store, author, g)? {
            store.set_grant(&Grant {
                brain_id: g.brain_id.clone(),
                path: g.path.clone(),
                user_id: user.id.clone(),
                level: g.level,
            })?;
        }
    }
    Ok(())
}

/// Hands out the grants of the invitation that waited for `user` to
/// confirm their address. They are dropped when the invitation was revoked
/// meanwhile, or when its author is gone or disabled.
fn apply_pending_invitation(store: &Store, user: &User) -> Result<()> {
    let Some(inv) = store.take_pending_invitation(&user.id)?.filter(|inv| !inv.revoked) else {
        return Ok(());
    };
    let Some(author) = store.get_user(&inv.created_by)?.filter(|u| !u.disabled && u.role != Role::Guest)
    else {
        return Ok(());
    };
    apply_invitation_grants(store, &author, &inv, user)
}

/// Starts changing the address of an account to one that must be
/// confirmed first (instances with open registration). Returns the cleaned
/// address and the token to send there, or no token when the address
/// belongs to another account: the caller answers the same way, so the
/// request cannot be used to test which addresses have an account.
pub fn request_email_change(
    store: &Store,
    user: &User,
    new_email: &str,
    current_password: Option<&str>,
) -> Result<(String, Option<String>)> {
    let email = clean_email(new_email)?;
    let hash = store.get_password_hash(&user.id)?.unwrap_or_default();
    if !current_password.map(|pw| verify_password(pw, &hash)).unwrap_or(false) {
        return Err(Error::new(memex_core::ErrorKind::Forbidden, "error-credentials", "wrong password"));
    }
    if store.get_user_by_email(&email)?.is_some() {
        return Ok((email, None));
    }
    let token = new_verification(store, &user.id, &email)?;
    Ok((email, Some(token)))
}

/// Removes the accounts that were never confirmed within
/// [`UNVERIFIED_TTL`]. Returns how many.
pub fn purge_unverified(store: &Store) -> Result<usize> {
    store.purge_unverified(now() - UNVERIFIED_TTL)
}

// ----- invitations ------------------------------------------------------

pub struct NewInvitation {
    pub role: Role,
    pub grants: Vec<InvitationGrant>,
    pub email: Option<String>,
    /// Lifetime in seconds.
    pub ttl: i64,
    pub max_uses: i64,
}

/// Creates an invitation link token. Rights of `creator` to hand out the
/// listed grants must have been checked by the caller.
pub fn create_invitation(store: &Store, creator: &User, new: NewInvitation) -> Result<(Invitation, String)> {
    if creator.role == Role::Guest {
        return Err(Error::forbidden());
    }
    if new.role == Role::Admin && creator.role != Role::Admin {
        return Err(Error::forbidden());
    }
    let email = match new.email.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        Some(e) => Some(clean_email(e)?),
        None => None,
    };
    let inv = Invitation {
        id: new_id(),
        role: new.role,
        grants: new.grants,
        email,
        created_by: creator.id.clone(),
        created_at: now(),
        expires_at: now() + new.ttl.clamp(600, 90 * 24 * 3600),
        max_uses: new.max_uses.clamp(1, 1000),
        uses: 0,
        revoked: false,
    };
    let token = new_token();
    store.create_invitation(&inv, &hash_token(&token))?;
    audit(store, creator, "invitation.created", &format!("role={}", inv.role.as_str()));
    Ok((inv, token))
}

/// Makes the token of the link the server itself sends to the address
/// the invitation names. Unlike the token returned by
/// [`create_invitation`], the author of the invitation never sees it:
/// whoever comes with it reads that mailbox.
pub fn invitation_mail_token(store: &Store, inv: &Invitation) -> Result<String> {
    let token = new_token();
    store.set_invitation_mail_token(&inv.id, &hash_token(&token))?;
    Ok(token)
}

fn invitation_invalid() -> Error {
    Error::new(
        memex_core::ErrorKind::NotFound,
        "error-invitation-invalid",
        "this invitation is no longer valid",
    )
}

/// A still-valid invitation, and whether `token` is the one the server
/// sent to its address.
fn find_invitation(store: &Store, token: &str) -> Result<(Invitation, bool)> {
    let hash = hash_token(token.trim());
    let (inv, mailed) = match store.get_invitation_by_token(&hash)? {
        Some(inv) => (inv, false),
        None => (store.get_invitation_by_mail_token(&hash)?.ok_or_else(invitation_invalid)?, true),
    };
    if !inv.is_valid(now()) {
        return Err(invitation_invalid());
    }
    Ok((inv, mailed))
}

/// Looks up a still-valid invitation by its token.
pub fn peek_invitation(store: &Store, token: &str) -> Result<Invitation> {
    Ok(find_invitation(store, token)?.0)
}

/// What accepting an invitation did.
#[derive(Debug)]
pub enum Accepted {
    /// The account exists and may sign in.
    Joined(User),
    /// Open registration, and nothing proves that the person reads the
    /// address they typed: like a sign-up, the account (if one was
    /// created) waits for its address to be confirmed. The caller answers
    /// the same way in every case and writes to the address.
    Unconfirmed(SignUp),
}

/// Creates the invited account and applies the invitation's grants.
///
/// Where registration is closed, the people of the instance know each
/// other and the account is trusted at once with the address typed. Where
/// anyone can sign up and create invitations, an address is only trusted
/// once a link sent to it was opened: the account is created unconfirmed
/// and receives the grants of the invitation when it confirms, unless the
/// person came with the link the server itself sent to the address the
/// invitation names and typed that same address.
pub fn accept_invitation(
    store: &Store,
    token: &str,
    email: &str,
    name: &str,
    password: &str,
    locale: &str,
) -> Result<Accepted> {
    let (inv, mailed) = find_invitation(store, token)?;
    // An invitation is only as good as its author is *now*: it dies with
    // the account, and with the rights it was allowed to hand out.
    let creator = store.get_user(&inv.created_by)?.filter(|u| !u.disabled).ok_or_else(invitation_invalid)?;
    if creator.role == Role::Guest || (inv.role == Role::Admin && creator.role != Role::Admin) {
        return Err(invitation_invalid());
    }
    // Validate the account data before consuming a use.
    check_password_strength(password)?;
    let email = clean_email(email)?;
    let name = clean_name(name)?;
    let proven = mailed && inv.email.as_deref() == Some(email.as_str());
    if store.registration_open() && !proven {
        return accept_unconfirmed(store, &inv, &email, &name, password, locale);
    }
    if store.get_user_by_email(&email)?.is_some() {
        return Err(Error::conflict("error-email-taken", "this e-mail address is already used"));
    }
    if !store.use_invitation(&inv.id)? {
        return Err(invitation_invalid());
    }
    let user = new_user(store, &email, &name, password, inv.role, locale)?;
    store.inherit_user_origin(&inv.id, &user.id)?;
    apply_invitation_grants(store, &creator, &inv, &user)?;
    audit(store, &user, "invitation.accepted", &inv.id);
    Ok(Accepted::Joined(user))
}

/// The invitation of an instance with open registration, accepted with an
/// address nobody proved.
///
/// Whether the address already has an account must not show, to the
/// person or to the author of the invitation: the password is hashed and
/// a use of the invitation is consumed in every case, and no grant is
/// handed out before the address is confirmed.
fn accept_unconfirmed(
    store: &Store,
    inv: &Invitation,
    email: &str,
    name: &str,
    password: &str,
    locale: &str,
) -> Result<Accepted> {
    let hash = hash_password(password)?;
    if !store.use_invitation(&inv.id)? {
        return Err(invitation_invalid());
    }
    let existing = |store: &Store| -> Result<Option<SignUp>> {
        let Some((user, _)) = store.get_user_by_email(email)? else { return Ok(None) };
        // An account that waits for its own link is sent it again.
        Ok(Some(match renew_verification(store, email)? {
            Some((user, token)) => SignUp::Pending { user, token },
            None => SignUp::Exists { user },
        }))
    };
    if let Some(outcome) = existing(store)? {
        return Ok(Accepted::Unconfirmed(outcome));
    }
    let user = User {
        id: new_id(),
        email: email.to_string(),
        name: name.to_string(),
        role: inv.role,
        locale: locale.to_string(),
        disabled: false,
        created_at: now(),
    };
    match store.create_unverified_user(&user, &hash) {
        Ok(()) => {}
        Err(e) if e.code == "error-email-taken" => {
            let outcome = existing(store)?;
            return outcome
                .map(Accepted::Unconfirmed)
                .ok_or_else(|| Error::internal("account vanished during sign-up"));
        }
        Err(e) => return Err(e),
    }
    // Only the account this call created belongs to the invitation: one
    // that already waited for the same address stays what it was.
    store.inherit_user_origin(&inv.id, &user.id)?;
    store.set_pending_invitation(&user.id, &inv.id)?;
    let token = new_verification(store, &user.id, &user.email)?;
    audit(store, &user, "invitation.accepted", &inv.id);
    Ok(Accepted::Unconfirmed(SignUp::Pending { user, token }))
}

// ----- password resets --------------------------------------------------

/// Creates a single-use reset token for `user_id`.
pub fn create_password_reset(store: &Store, user_id: &str) -> Result<String> {
    store.get_user(user_id)?.ok_or_else(|| Error::not_found("user"))?;
    let token = new_token();
    store.create_password_reset(&hash_token(&token), user_id, now() + RESET_TTL)?;
    Ok(token)
}

pub fn peek_password_reset(store: &Store, token: &str) -> Result<User> {
    let invalid =
        || Error::new(memex_core::ErrorKind::NotFound, "error-token-invalid", "this link is no longer valid");
    let id = store.peek_password_reset(&hash_token(token.trim()))?.ok_or_else(invalid)?;
    store.get_user(&id)?.ok_or_else(invalid)
}

pub fn reset_password(store: &Store, token: &str, new: &str) -> Result<User> {
    reset_password_with(store, token, new, &ResetKeys::Unspecified)
}

/// What the person behind a reset link stands to lose: the number of
/// encrypted brains their account holds the key of.
pub fn reset_stakes(store: &Store, user: &User) -> Result<i64> {
    store.count_brain_keys(&user.id)
}

/// Resets a password, saying what becomes of the account key. An account
/// that holds the keys of encrypted brains keeps them only with its
/// recovery key; without it the reset must say that losing them is
/// accepted, and is refused, the link still valid, otherwise.
pub fn reset_password_with(store: &Store, token: &str, new: &str, account_key: &ResetKeys) -> Result<User> {
    check_password_strength(new)?;
    let invalid =
        || Error::new(memex_core::ErrorKind::NotFound, "error-token-invalid", "this link is no longer valid");
    // Looked at before the link is consumed: a mistyped recovery key must
    // not cost the link.
    let candidate = peek_password_reset(store, token)?;
    keys::check_reset(store, &candidate, account_key)?;
    let id = store.take_password_reset(&hash_token(token.trim()))?.ok_or_else(invalid)?;
    let user = store.get_user(&id)?.ok_or_else(invalid)?;
    keys::reset(store, &user, new, &hash_password(new)?, account_key)?;
    password_was_set(store, &user)?;
    // The link was sent to the account's address, or handed over by an
    // administrator: either way the account is vouched for.
    if !store.is_verified(&user.id)? {
        store.confirm_email(&user.id, &user.email, None)?;
        apply_pending_invitation(store, &user)?;
        // A share names an address, and only a link sent to it proves who
        // reads it. Where registration is open no reset link is handed
        // over by an administrator: this one came by e-mail.
        if store.registration_open() {
            apply_pending_shares(store, &user)?;
        }
    }
    // A reset means the account may have been in someone else's hands:
    // AI connections authorized meanwhile must not outlive it.
    for a in store.list_oauth_authorizations(&user.id)? {
        store.revoke_oauth_authorization(&a.id)?;
    }
    // Nor must the API keys made meanwhile.
    for key in store.list_api_keys(Some(&user.id))? {
        store.delete_api_key(&key.id)?;
    }
    Ok(user)
}

fn audit(store: &Store, user: &User, action: &str, detail: &str) {
    let _ = store.audit(&AuditEntry {
        user_id: Some(user.id.clone()),
        actor: user.name.clone(),
        action: action.to_string(),
        detail: detail.to_string(),
        ..Default::default()
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use memex_core::Level;

    const PW: &str = "a-long-password";

    fn setup() -> (Store, User) {
        let store = Store::memory().unwrap();
        let key = create_admin_key(&store).unwrap();
        let admin = bootstrap(&store, &key, "Admin@Example.test", "Admin", PW, "en").unwrap();
        (store, admin)
    }

    /// The account an invitation created at once.
    fn joined(accepted: Accepted) -> User {
        match accepted {
            Accepted::Joined(user) => user,
            other => panic!("the account should not wait for its address: {other:?}"),
        }
    }

    fn brain(store: &Store, creator: &User) -> memex_core::Brain {
        let brain = memex_core::Brain {
            id: new_id(),
            slug: "b".into(),
            name: "B".into(),
            created_by: creator.id.clone(),
            created_at: now(),
            seq: 0,
        };
        store.create_brain(&brain).unwrap();
        brain
    }

    #[test]
    fn bootstrap_is_single_use() {
        let store = Store::memory().unwrap();
        assert!(setup_required(&store).unwrap());
        let key = create_admin_key(&store).unwrap();
        assert_eq!(
            bootstrap(&store, "wrong", "a@b.io", "A", PW, "en").unwrap_err().code,
            "error-token-invalid"
        );
        assert_eq!(
            bootstrap(&store, &key, "a@b.io", "A", "short", "en").unwrap_err().code,
            "error-password-weak"
        );
        let admin = bootstrap(&store, &key, "a@b.io", "A", PW, "en").unwrap();
        assert_eq!(admin.role, Role::Admin);
        assert_eq!(bootstrap(&store, &key, "c@b.io", "C", PW, "en").unwrap_err().code, "error-setup-done");
        assert!(!admin_key_is_valid(&store, &key).unwrap());
    }

    #[test]
    fn login_logout() {
        let (store, admin) = setup();
        assert_eq!(admin.email, "admin@example.test");
        assert_eq!(
            login(&store, "admin@example.test", "nope-nope-nope", "").unwrap_err().code,
            "error-credentials"
        );
        assert_eq!(login(&store, "ghost@example.test", PW, "").unwrap_err().code, "error-credentials");
        let (_, token) = login(&store, "ADMIN@example.test", PW, "ua").unwrap();
        assert_eq!(session_user(&store, &token).unwrap().unwrap().id, admin.id);
        logout(&store, &token).unwrap();
        assert!(session_user(&store, &token).unwrap().is_none());
    }

    #[test]
    fn password_change_closes_sessions() {
        let (store, admin) = setup();
        let (_, token) = login(&store, &admin.email, PW, "").unwrap();
        assert!(change_password(&store, &admin, "wrong-wrong-wrong", "another-long-one").is_err());
        change_password(&store, &admin, PW, "another-long-one").unwrap();
        assert!(session_user(&store, &token).unwrap().is_none());
        assert!(login(&store, &admin.email, "another-long-one", "").is_ok());
    }

    #[test]
    fn invitation_flow() {
        let (store, admin) = setup();
        let brain = memex_core::Brain {
            id: new_id(),
            slug: "b".into(),
            name: "B".into(),
            created_by: admin.id.clone(),
            created_at: now(),
            seq: 0,
        };
        store.create_brain(&brain).unwrap();
        let (inv, token) = create_invitation(
            &store,
            &admin,
            NewInvitation {
                role: Role::Guest,
                grants: vec![InvitationGrant {
                    brain_id: brain.id.clone(),
                    path: "Clients".into(),
                    level: Level::Read,
                }],
                email: None,
                ttl: 3600,
                max_uses: 1,
            },
        )
        .unwrap();
        assert_eq!(peek_invitation(&store, &token).unwrap().id, inv.id);
        // A failed attempt (weak password) does not burn the invitation.
        assert!(accept_invitation(&store, &token, "g@x.io", "Guest", "short", "fr").is_err());
        let guest = joined(accept_invitation(&store, &token, "g@x.io", "Guest", PW, "fr").unwrap());
        assert_eq!(guest.role, Role::Guest);
        assert!(store.is_verified(&guest.id).unwrap(), "a closed instance trusts the people it invites");
        assert_eq!(
            store.user_grants(&brain.id, &guest.id).unwrap(),
            vec![("Clients".to_string(), Level::Read)]
        );
        assert_eq!(
            accept_invitation(&store, &token, "h@x.io", "H", PW, "en").unwrap_err().code,
            "error-invitation-invalid"
        );

        // Guests cannot invite; members cannot invite admins.
        let n = |role| NewInvitation { role, grants: vec![], email: None, ttl: 3600, max_uses: 1 };
        assert!(create_invitation(&store, &guest, n(Role::Guest)).is_err());
        let member = create_user(&store, "m@x.io", "M", PW, Role::Member, "en").unwrap();
        assert!(create_invitation(&store, &member, n(Role::Admin)).is_err());
        assert!(create_invitation(&store, &member, n(Role::Member)).is_ok());
    }

    #[test]
    fn invitation_dies_with_its_author_or_their_rights() {
        let (store, admin) = setup();
        let brain = memex_core::Brain {
            id: new_id(),
            slug: "b".into(),
            name: "B".into(),
            created_by: admin.id.clone(),
            created_at: now(),
            seq: 0,
        };
        store.create_brain(&brain).unwrap();
        let member = create_user(&store, "m@x.io", "M", PW, Role::Member, "en").unwrap();
        let own = Grant {
            brain_id: brain.id.clone(),
            path: "Team".into(),
            user_id: member.id.clone(),
            level: Level::Owner,
        };
        store.set_grant(&own).unwrap();
        let invite = || {
            create_invitation(
                &store,
                &member,
                NewInvitation {
                    role: Role::Member,
                    grants: vec![InvitationGrant {
                        brain_id: brain.id.clone(),
                        path: "Team".into(),
                        level: Level::Owner,
                    }],
                    email: None,
                    ttl: 3600,
                    max_uses: 5,
                },
            )
            .unwrap()
            .1
        };
        // The author lost the folder: the account is created without the grant.
        let token = invite();
        store.remove_grant(&brain.id, "Team", &member.id).unwrap();
        let a = joined(accept_invitation(&store, &token, "a@x.io", "A", PW, "en").unwrap());
        assert!(store.user_grants(&brain.id, &a.id).unwrap().is_empty());
        // The author was disabled: the link is dead.
        store.set_grant(&own).unwrap();
        let token = invite();
        admin_update_user(&store, &admin, &member.id, Role::Member, true).unwrap();
        assert_eq!(
            accept_invitation(&store, &token, "b@x.io", "B", PW, "en").unwrap_err().code,
            "error-invitation-invalid"
        );
        // E-mail change needs the password.
        assert!(update_profile(&store, &admin, "Admin", "new@x.io", "en", None).is_err());
        assert!(update_profile(&store, &admin, "Admin", "new@x.io", "en", Some("nope-nope-nope")).is_err());
        assert!(update_profile(&store, &admin, "Renamed", &admin.email, "fr", None).is_ok());
        assert!(update_profile(&store, &admin, "Admin", "new@x.io", "en", Some(PW)).is_ok());
    }

    #[test]
    fn last_admin_is_protected() {
        let (store, admin) = setup();
        assert_eq!(
            admin_update_user(&store, &admin, &admin.id, Role::Member, false).unwrap_err().code,
            "error-last-admin"
        );
        assert_eq!(
            admin_update_user(&store, &admin, &admin.id, Role::Admin, true).unwrap_err().code,
            "error-last-admin"
        );
        assert_eq!(admin_delete_user(&store, &admin, &admin.id).unwrap_err().code, "error-last-admin");
        let other = create_user(&store, "o@x.io", "O", PW, Role::Admin, "en").unwrap();
        admin_update_user(&store, &other, &admin.id, Role::Member, false).unwrap();
    }

    #[test]
    fn password_reset_flow() {
        let (store, admin) = setup();
        let token = create_password_reset(&store, &admin.id).unwrap();
        assert_eq!(peek_password_reset(&store, &token).unwrap().id, admin.id);
        assert!(reset_password(&store, &token, "short").is_err());
        reset_password(&store, &token, "brand-new-password").unwrap();
        assert!(reset_password(&store, &token, "brand-new-password2").is_err());
        assert!(login(&store, &admin.email, "brand-new-password", "").is_ok());
    }

    #[test]
    fn registration_needs_a_confirmed_address() {
        let (store, _admin) = setup();
        assert_eq!(
            register(&store, "ada@x.io", "Ada", "short", "en", 0).unwrap_err().code,
            "error-password-weak"
        );
        assert_eq!(register(&store, "not-an-address", "Ada", PW, "en", 0).unwrap_err().code, "error-invalid");
        let SignUp::Pending { user, token } = register(&store, "Ada@X.io", "Ada", PW, "fr", 0).unwrap()
        else {
            panic!("a new address gets a pending account")
        };
        assert_eq!((user.role, user.email.as_str(), user.locale.as_str()), (Role::Member, "ada@x.io", "fr"));

        // The right password is not enough before the link is opened, and
        // a wrong one learns nothing about the state of the account.
        assert_eq!(login(&store, "ada@x.io", PW, "").unwrap_err().code, "error-email-unverified");
        assert_eq!(login(&store, "ada@x.io", "wrong-wrong-wrong", "").unwrap_err().code, "error-credentials");

        // Signing up again adds a link and replaces nothing.
        let SignUp::Pending { user: again, token: second } =
            register(&store, "ada@x.io", "Ada L.", "another-long-one", "en", 0).unwrap()
        else {
            panic!("an unconfirmed address is still pending")
        };
        assert_eq!((again.id.as_str(), again.name.as_str()), (user.id.as_str(), "Ada L."));
        assert_eq!(store.count_users().unwrap(), 2);
        // "Send it again" renews the last link sent, which dies; the link
        // of the first sign-up is not touched.
        let (renewed, third) = renew_verification(&store, "ada@x.io").unwrap().unwrap();
        assert_eq!(renewed.name, "Ada L.");
        assert_eq!(confirm_email(&store, &second, PW).unwrap_err().code, "error-token-invalid");

        // Each link confirms what was typed with it: here the last one.
        // The password of another sign-up does not confirm it, and the
        // link survives the attempt.
        assert_eq!(confirm_email(&store, &third, PW).unwrap_err().code, "error-credentials");
        assert_eq!(confirm_email(&store, &third, "").unwrap_err().code, "error-credentials");
        let confirmed = confirm_email(&store, &third, "another-long-one").unwrap();
        assert_eq!((confirmed.user.id.as_str(), confirmed.previous_email), (user.id.as_str(), None));
        assert_eq!(confirm_email(&store, &third, PW).unwrap_err().code, "error-token-invalid", "single use");
        assert_eq!(
            confirm_email(&store, &token, PW).unwrap_err().code,
            "error-token-invalid",
            "the other links die with the first one opened"
        );
        assert!(login(&store, "ada@x.io", PW, "").is_err(), "typed with a link nobody opened");
        let (signed_in, _) = login(&store, "ada@x.io", "another-long-one", "").unwrap();
        assert_eq!((signed_in.name.as_str(), signed_in.locale.as_str()), ("Ada L.", "en"));

        // A confirmed address: nothing changes, and nothing is left to resend.
        assert!(matches!(
            register(&store, "ada@x.io", "Mallory", PW, "en", 0).unwrap(),
            SignUp::Exists { .. }
        ));
        assert!(login(&store, "ada@x.io", "another-long-one", "").is_ok());
        assert!(renew_verification(&store, "ada@x.io").unwrap().is_none());
        assert!(renew_verification(&store, "ghost@x.io").unwrap().is_none());
    }

    #[test]
    fn registration_stops_at_the_account_cap() {
        let (store, _admin) = setup();
        assert!(matches!(register(&store, "a@x.io", "A", PW, "en", 2).unwrap(), SignUp::Pending { .. }));
        // Full: the answer is the same for a new address and a known one.
        assert_eq!(register(&store, "b@x.io", "B", PW, "en", 2).unwrap_err().code, "error-registration-full");
        assert_eq!(register(&store, "a@x.io", "A", PW, "en", 2).unwrap_err().code, "error-registration-full");
        assert!(register(&store, "b@x.io", "B", PW, "en", 0).is_ok(), "0 means no cap");
    }

    #[test]
    fn links_expire_and_unconfirmed_accounts_are_purged() {
        let (store, admin) = setup();
        let SignUp::Pending { user, .. } = register(&store, "late@x.io", "Late", PW, "en", 0).unwrap() else {
            panic!()
        };
        store.create_email_verification(&hash_token("old"), &user.id, &user.email, now() - 1).unwrap();
        assert_eq!(confirm_email(&store, "old", PW).unwrap_err().code, "error-token-invalid");

        // Young accounts are kept; confirmed ones are never touched.
        assert_eq!(purge_unverified(&store).unwrap(), 0);
        assert_eq!(store.purge_unverified(now() + 1).unwrap(), 1);
        assert!(store.get_user(&user.id).unwrap().is_none());
        assert!(store.get_user(&admin.id).unwrap().is_some());
    }

    #[test]
    fn a_password_reset_confirms_the_address() {
        let (store, _admin) = setup();
        let SignUp::Pending { user, token } = register(&store, "ada@x.io", "Ada", PW, "en", 0).unwrap()
        else {
            panic!()
        };
        let reset = create_password_reset(&store, &user.id).unwrap();
        reset_password(&store, &reset, "brand-new-password").unwrap();
        assert!(login(&store, "ada@x.io", "brand-new-password", "").is_ok());
        // The sign-up link died with the new password: it would have set
        // the one typed at sign-up.
        assert_eq!(confirm_email(&store, &token, PW).unwrap_err().code, "error-token-invalid");
        assert!(login(&store, "ada@x.io", "brand-new-password", "").is_ok());
        assert!(login(&store, "ada@x.io", PW, "").is_err());
        let _ = user;
    }

    /// M1: someone who does not read a mailbox signs up with its address,
    /// before or after its owner. Whatever the order, the owner who opens
    /// the link of their own sign-up gets the password they typed.
    #[test]
    fn signing_up_again_never_replaces_what_someone_else_typed() {
        const THEIRS: &str = "the-password-of-mallory";
        let pending = |outcome: SignUp| match outcome {
            SignUp::Pending { user, token } => (user, token),
            SignUp::Exists { .. } => panic!("the address is not confirmed"),
        };
        for owner_first in [true, false] {
            let (store, _admin) = setup();
            let mallory =
                |store: &Store| pending(register(store, "ada@x.io", "Mallory", THEIRS, "en", 0).unwrap());
            let ada = |store: &Store| pending(register(store, "ada@x.io", "Ada", PW, "fr", 0).unwrap());
            let (account, own, other) = if owner_first {
                let (account, own) = ada(&store);
                (account, own, mallory(&store).1)
            } else {
                let (account, other) = mallory(&store);
                (account, ada(&store).1, other)
            };
            // The account holds no password at all until a link is opened.
            assert_eq!(store.get_password_hash(&account.id).unwrap().as_deref(), Some(""));
            assert_eq!(store.count_users().unwrap(), 2, "one pending account for the address");

            // Ada picks the wrong message: her password does not confirm
            // what Mallory typed. Mallory's would, but she has no link.
            assert_eq!(confirm_email(&store, &other, PW).unwrap_err().code, "error-credentials");
            assert_eq!(confirm_email(&store, &own, THEIRS).unwrap_err().code, "error-credentials");
            assert!(!store.is_verified(&account.id).unwrap());
            assert_eq!(store.get_password_hash(&account.id).unwrap().as_deref(), Some(""));

            let confirmed = confirm_email(&store, &own, PW).unwrap().user;
            assert_eq!((confirmed.name.as_str(), confirmed.locale.as_str()), ("Ada", "fr"));
            assert!(login(&store, "ada@x.io", PW, "").is_ok(), "owner first: {owner_first}");
            assert_eq!(login(&store, "ada@x.io", THEIRS, "").unwrap_err().code, "error-credentials");
            // The other link is dead, and could not change a confirmed account.
            assert_eq!(confirm_email(&store, &other, PW).unwrap_err().code, "error-token-invalid");
            assert!(login(&store, "ada@x.io", PW, "").is_ok());
        }
    }

    #[test]
    fn a_link_that_confirms_only_an_address_never_opens_an_account_without_password() {
        let (store, _admin) = setup();
        let SignUp::Pending { user, .. } = register(&store, "ada@x.io", "Ada", PW, "en", 0).unwrap() else {
            panic!()
        };
        store.create_email_verification(&hash_token("bare"), &user.id, &user.email, now() + 60).unwrap();
        assert_eq!(confirm_email(&store, "bare", PW).unwrap_err().code, "error-token-invalid");
        assert!(!store.is_verified(&user.id).unwrap());
    }

    fn open_registration(store: &Store) {
        store.set_setting("registration", "open").unwrap();
    }

    /// H1: where anyone can sign up, an account made from an invitation is
    /// not trusted for an address nobody proved.
    #[test]
    fn an_invitation_on_an_open_instance_waits_for_the_address() {
        let (store, admin) = setup();
        open_registration(&store);
        let brain = brain(&store, &admin);
        let owner = create_user(&store, "owner@x.io", "Owner", PW, Role::Member, "en").unwrap();
        store
            .set_grant(&Grant {
                brain_id: brain.id.clone(),
                path: "Team".into(),
                user_id: owner.id.clone(),
                level: Level::Owner,
            })
            .unwrap();
        let (inv, token) = create_invitation(
            &store,
            &owner,
            NewInvitation {
                role: Role::Guest,
                grants: vec![InvitationGrant {
                    brain_id: brain.id.clone(),
                    path: "Team".into(),
                    level: Level::Read,
                }],
                email: None,
                ttl: 3600,
                max_uses: 10,
            },
        )
        .unwrap();
        let uses =
            |store: &Store| store.list_invitations().unwrap().iter().find(|i| i.id == inv.id).unwrap().uses;

        let Accepted::Unconfirmed(SignUp::Pending { user, token: link }) =
            accept_invitation(&store, &token, "ceo@x.io", "Not The Ceo", PW, "en").unwrap()
        else {
            panic!("the address was not proved")
        };
        assert!(!store.is_verified(&user.id).unwrap());
        assert_eq!(login(&store, "ceo@x.io", PW, "").unwrap_err().code, "error-email-unverified");
        assert!(store.user_grants(&brain.id, &user.id).unwrap().is_empty(), "no grant before the link");
        assert_eq!(uses(&store), 1);

        // An address that has an account gets the same kind of answer, and
        // the invitation counts a use all the same: its author cannot tell.
        let known = accept_invitation(&store, &token, "admin@example.test", "X", PW, "en").unwrap();
        assert!(matches!(known, Accepted::Unconfirmed(SignUp::Exists { .. })), "{known:?}");
        assert_eq!(uses(&store), 2);
        assert!(login(&store, "admin@example.test", PW, "").is_ok(), "nothing changed");
        // So does an address that waits for its link, which is sent again.
        let waiting =
            accept_invitation(&store, &token, "ceo@x.io", "Y", "yet-another-password", "en").unwrap();
        let Accepted::Unconfirmed(SignUp::Pending { user: same, token: renewed }) = waiting else { panic!() };
        assert_eq!(same.id, user.id);
        assert_eq!(confirm_email(&store, &link, PW).unwrap_err().code, "error-token-invalid", "replaced");

        // Signing up with that address does not replace what the invited
        // person typed either.
        let SignUp::Pending { token: again, .. } =
            register(&store, "ceo@x.io", "Z", "a-third-password", "en", 0).unwrap()
        else {
            panic!()
        };
        assert_eq!(confirm_email(&store, &renewed, PW).unwrap_err().code, "error-token-invalid");

        // Whoever reads the mailbox confirms: the grants arrive then.
        assert_eq!(confirm_email(&store, &again, "a-third-password").unwrap_err().code, "error-credentials");
        assert!(!store.is_verified(&user.id).unwrap());
        let confirmed = confirm_email(&store, &again, PW).unwrap().user;
        assert_eq!((confirmed.id.as_str(), confirmed.role), (user.id.as_str(), Role::Guest));
        assert_eq!(store.user_grants(&brain.id, &user.id).unwrap(), vec![("Team".to_string(), Level::Read)]);
        assert!(login(&store, "ceo@x.io", PW, "").is_ok(), "the password typed with the invitation");
        assert!(login(&store, "ceo@x.io", "a-third-password", "").is_err());
    }

    #[test]
    fn grants_of_an_unconfirmed_invitation_follow_its_author() {
        let (store, admin) = setup();
        open_registration(&store);
        let brain = brain(&store, &admin);
        let owner = create_user(&store, "owner@x.io", "Owner", PW, Role::Member, "en").unwrap();
        let own = Grant {
            brain_id: brain.id.clone(),
            path: "Team".into(),
            user_id: owner.id.clone(),
            level: Level::Owner,
        };
        store.set_grant(&own).unwrap();
        let new = || NewInvitation {
            role: Role::Guest,
            grants: vec![InvitationGrant {
                brain_id: brain.id.clone(),
                path: "Team".into(),
                level: Level::Read,
            }],
            email: None,
            ttl: 3600,
            max_uses: 1,
        };
        let accept = |token: &str, email: &str| match accept_invitation(&store, token, email, "G", PW, "en") {
            Ok(Accepted::Unconfirmed(SignUp::Pending { user, token })) => (user, token),
            other => panic!("{other:?}"),
        };
        // Revoked before the address was confirmed.
        let (inv, token) = create_invitation(&store, &owner, new()).unwrap();
        let (a, link) = accept(&token, "a@x.io");
        store.revoke_invitation(&inv.id).unwrap();
        confirm_email(&store, &link, PW).unwrap();
        assert!(store.user_grants(&brain.id, &a.id).unwrap().is_empty());
        // The author lost the folder meanwhile.
        let (_, token) = create_invitation(&store, &owner, new()).unwrap();
        let (b, link) = accept(&token, "b@x.io");
        store.remove_grant(&brain.id, "Team", &owner.id).unwrap();
        confirm_email(&store, &link, PW).unwrap();
        assert!(store.user_grants(&brain.id, &b.id).unwrap().is_empty());
        // A reset link sent to the address confirms it like the other link.
        store.set_grant(&own).unwrap();
        let (_, token) = create_invitation(&store, &owner, new()).unwrap();
        let (c, _) = accept(&token, "c@x.io");
        let reset = create_password_reset(&store, &c.id).unwrap();
        reset_password(&store, &reset, "brand-new-password").unwrap();
        assert_eq!(store.user_grants(&brain.id, &c.id).unwrap(), vec![("Team".to_string(), Level::Read)]);
    }

    /// The one case where an open instance trusts the address at once: the
    /// person came with the link the server sent to that very address.
    #[test]
    fn only_the_link_the_server_mailed_proves_the_address_of_an_invitation() {
        let (store, admin) = setup();
        open_registration(&store);
        let new = |email: &str| NewInvitation {
            role: Role::Guest,
            grants: vec![],
            email: Some(email.into()),
            ttl: 3600,
            max_uses: 5,
        };
        let (inv, shown) = create_invitation(&store, &admin, new("lin@x.io")).unwrap();
        let mailed = invitation_mail_token(&store, &inv).unwrap();
        assert_eq!(peek_invitation(&store, &mailed).unwrap().id, inv.id);

        // The author of the invitation knows `shown` and the address: not enough.
        let by_author = accept_invitation(&store, &shown, "lin@x.io", "Lin", PW, "en").unwrap();
        let Accepted::Unconfirmed(SignUp::Pending { user: waiting, .. }) = by_author else {
            panic!("{by_author:?}")
        };
        assert!(!store.is_verified(&waiting.id).unwrap());
        store.delete_user(&waiting.id).unwrap();
        // The mailed link with another address proves nothing about that one.
        let other = accept_invitation(&store, &mailed, "ceo@x.io", "Lin", PW, "en").unwrap();
        assert!(matches!(other, Accepted::Unconfirmed(SignUp::Pending { .. })), "{other:?}");
        // The mailed link and the address it was sent to.
        let lin = joined(accept_invitation(&store, &mailed, " Lin@X.io ", "Lin", PW, "en").unwrap());
        assert!(store.is_verified(&lin.id).unwrap());
        assert!(login(&store, "lin@x.io", PW, "").is_ok());
    }

    /// M2 and F2: a new password leaves nothing behind that was started
    /// with the old one.
    #[test]
    fn a_new_password_kills_pending_address_changes_and_reset_links() {
        let (store, admin) = setup();
        // Someone who knew the password asked for the address to change.
        let (_, link) = request_email_change(&store, &admin, "mallory@x.io", Some(PW)).unwrap();
        let link = link.unwrap();
        let first = create_password_reset(&store, &admin.id).unwrap();
        let second = create_password_reset(&store, &admin.id).unwrap();
        reset_password(&store, &first, "brand-new-password").unwrap();
        assert_eq!(confirm_email(&store, &link, PW).unwrap_err().code, "error-token-invalid");
        assert_eq!(store.get_user(&admin.id).unwrap().unwrap().email, "admin@example.test");
        assert!(store.pending_email(&admin.id).unwrap().is_none());
        assert_eq!(peek_password_reset(&store, &second).unwrap_err().code, "error-token-invalid");
        assert!(reset_password(&store, &second, "mallory-s-password").is_err());
        assert!(login(&store, &admin.email, "brand-new-password", "").is_ok());

        // The same when the password is changed from the settings.
        let (_, link) =
            request_email_change(&store, &admin, "mallory@x.io", Some("brand-new-password")).unwrap();
        let reset = create_password_reset(&store, &admin.id).unwrap();
        change_password(&store, &admin, "brand-new-password", "yet-another-password").unwrap();
        assert_eq!(confirm_email(&store, &link.unwrap(), PW).unwrap_err().code, "error-token-invalid");
        assert_eq!(peek_password_reset(&store, &reset).unwrap_err().code, "error-token-invalid");
    }

    /// F2: reset links were sent to the address the account had.
    #[test]
    fn reset_links_die_when_the_address_changes() {
        let (store, admin) = setup();
        let reset = create_password_reset(&store, &admin.id).unwrap();
        let (_, link) = request_email_change(&store, &admin, "new@x.io", Some(PW)).unwrap();
        assert!(peek_password_reset(&store, &reset).is_ok(), "asking changes nothing yet");
        let confirmed = confirm_email(&store, &link.unwrap(), PW).unwrap();
        assert_eq!(confirmed.previous_email.as_deref(), Some("admin@example.test"));
        assert_eq!(peek_password_reset(&store, &reset).unwrap_err().code, "error-token-invalid");

        // A closed instance changes the address at once.
        let admin = store.get_user(&admin.id).unwrap().unwrap();
        let reset = create_password_reset(&store, &admin.id).unwrap();
        update_profile(&store, &admin, "Admin", &admin.email, "fr", None).unwrap();
        assert!(peek_password_reset(&store, &reset).is_ok(), "the address did not change");
        update_profile(&store, &admin, "Admin", "newer@x.io", "fr", Some(PW)).unwrap();
        assert_eq!(peek_password_reset(&store, &reset).unwrap_err().code, "error-token-invalid");
    }

    #[test]
    fn an_address_change_waits_for_its_link() {
        let (store, admin) = setup();
        let other = create_user(&store, "taken@x.io", "T", PW, Role::Member, "en").unwrap();
        assert_eq!(
            request_email_change(&store, &admin, "new@x.io", Some("nope-nope-nope")).unwrap_err().code,
            "error-credentials"
        );
        // An address in use gets no link, and the caller cannot tell.
        let (clean, token) = request_email_change(&store, &admin, " Taken@X.io ", Some(PW)).unwrap();
        assert_eq!((clean.as_str(), token), ("taken@x.io", None));

        let (_, token) = request_email_change(&store, &admin, "new@x.io", Some(PW)).unwrap();
        let token = token.unwrap();
        assert_eq!(store.get_user(&admin.id).unwrap().unwrap().email, "admin@example.test");
        assert_eq!(store.pending_email(&admin.id).unwrap().as_deref(), Some("new@x.io"));
        // Someone else takes the address meanwhile: the link is dead.
        let (_, raced) = request_email_change(&store, &admin, "raced@x.io", Some(PW)).unwrap();
        update_profile(&store, &other, "T", "raced@x.io", "en", Some(PW)).unwrap();
        assert_eq!(confirm_email(&store, &raced.unwrap(), PW).unwrap_err().code, "error-token-invalid");
        assert_eq!(
            confirm_email(&store, &token, PW).unwrap_err().code,
            "error-token-invalid",
            "replaced by a later request"
        );

        // The new address is only taken with the password of the account:
        // whoever receives the link by mistake cannot hand it over.
        let (_, token) = request_email_change(&store, &admin, "new@x.io", Some(PW)).unwrap();
        let token = token.unwrap();
        assert_eq!(confirm_email(&store, &token, "nope-nope-nope").unwrap_err().code, "error-credentials");
        assert_eq!(store.get_user(&admin.id).unwrap().unwrap().email, "admin@example.test");
        assert_eq!(verification_account(&store, &token).unwrap().as_deref(), Some(admin.id.as_str()));
        assert_eq!(confirm_email(&store, &token, PW).unwrap().user.email, "new@x.io");
        assert!(verification_account(&store, &token).unwrap().is_none());
        assert!(login(&store, "new@x.io", PW, "").is_ok());
        assert!(store.pending_email(&admin.id).unwrap().is_none());
    }

    #[test]
    fn a_user_can_delete_their_own_account() {
        let (store, admin) = setup();
        // The only administrator cannot leave, right password or not.
        assert_eq!(
            delete_own_account(&store, &admin, "wrong-password").unwrap_err().code,
            "error-credentials"
        );
        assert_eq!(delete_own_account(&store, &admin, PW).unwrap_err().code, "error-last-admin");

        let member = create_user(&store, "lin@example.test", "Lin", PW, Role::Member, "en").unwrap();
        let session = open_session(&store, &member, "browser").unwrap();
        let brain = memex_core::Brain {
            id: memex_core::new_id(),
            slug: "b".into(),
            name: "B".into(),
            created_by: admin.id.clone(),
            created_at: 0,
            seq: 0,
        };
        store.create_brain(&brain).unwrap();
        store
            .set_grant(&memex_core::Grant {
                brain_id: brain.id.clone(),
                path: String::new(),
                user_id: member.id.clone(),
                level: Level::Editor,
            })
            .unwrap();
        store.touch_device("device-1", &member.id, "Laptop").unwrap();
        let invitation =
            NewInvitation { role: Role::Guest, grants: vec![], email: None, ttl: 3600, max_uses: 1 };
        let (_, token) = create_invitation(&store, &member, invitation).unwrap();

        let wrong = delete_own_account(&store, &member, "not-the-password").unwrap_err();
        assert_eq!(
            (wrong.kind, wrong.code.as_str()),
            (memex_core::ErrorKind::Forbidden, "error-credentials")
        );
        assert!(session_user(&store, &session).unwrap().is_some());

        delete_own_account(&store, &member, PW).unwrap();
        assert!(store.get_user(&member.id).unwrap().is_none());
        assert!(session_user(&store, &session).unwrap().is_none());
        assert!(store.user_grants(&brain.id, &member.id).unwrap().is_empty());
        assert!(store.list_devices(&member.id).unwrap().is_empty());
        assert!(peek_invitation(&store, &token).is_err());
        assert!(login(&store, "lin@example.test", PW, "browser").is_err());
        let audit = store.list_audit(None, 10).unwrap();
        assert!(audit
            .iter()
            .any(|a| a.action == "user.deleted_own_account" && a.detail == "lin@example.test"));

        // With a second administrator, the first one may leave.
        let other = create_user(&store, "second@example.test", "Second", PW, Role::Admin, "en").unwrap();
        delete_own_account(&store, &admin, PW).unwrap();
        assert_eq!(delete_own_account(&store, &other, PW).unwrap_err().code, "error-last-admin");
    }
}
