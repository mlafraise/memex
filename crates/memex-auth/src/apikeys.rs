//! Keys of the REST API.
//!
//! A key is `mx_` followed by 256 random bits. It acts as the account that
//! created it, never beyond: the account is read again at each request
//! (disabled or deleted, the key stops working; a right it lost, the key
//! lost too), the key's grants cap the folders it reaches the way the
//! folders of an OAuth consent do, and its scopes say which kinds of
//! action it may take at all.
//!
//! Keys have full entropy, so what is stored is their SHA-256, not a slow
//! password hash: nothing shorter than the key itself can be guessed. The
//! row is found by that digest and the digest is then compared in constant
//! time.

use crate::crypto::{constant_time_eq, hash_token, new_token};
use memex_core::{new_id, now, Error, Level, Principal, Restriction, Result, User, Via};
use memex_store::{ApiKey, AuditEntry, Store};

/// What every key starts with, so that secret scanners can recognise one.
pub const KEY_PREFIX: &str = "mx_";

/// Read brains, within the grants of the key.
pub const SCOPE_NOTES_READ: &str = "notes:read";
/// Write in brains, within the grants of the key (includes reading).
pub const SCOPE_NOTES_WRITE: &str = "notes:write";
/// Create invitations.
pub const SCOPE_INVITATIONS_CREATE: &str = "invitations:create";
/// Create one-time login links.
pub const SCOPE_LOGIN_LINKS_CREATE: &str = "login-links:create";
/// Create, list and delete outgoing webhooks.
pub const SCOPE_WEBHOOKS_MANAGE: &str = "webhooks:manage";

/// Every scope a key can hold.
pub const SCOPES: &[&str] = &[
    SCOPE_NOTES_READ,
    SCOPE_NOTES_WRITE,
    SCOPE_INVITATIONS_CREATE,
    SCOPE_LOGIN_LINKS_CREATE,
    SCOPE_WEBHOOKS_MANAGE,
];

/// Keys one account may hold at a time.
pub const MAX_KEYS_PER_ACCOUNT: i64 = 50;
const NAME_MAX: usize = 60;
const GRANTS_MAX: usize = 200;

/// Checks what a new key is asked to be: a name, known scopes, grants at
/// `read` or `editor`. Whether the creator can see the folders is for the
/// caller to check, with the service.
pub fn validate(name: &str, scopes: &[String], grants: &[Restriction]) -> Result<(String, Vec<String>)> {
    let name: String = name.trim().chars().filter(|c| !c.is_control()).take(NAME_MAX).collect();
    if name.is_empty() {
        return Err(Error::invalid("error-invalid", "an API key needs a name"));
    }
    let mut kept: Vec<String> = Vec::new();
    for scope in scopes {
        if !SCOPES.contains(&scope.as_str()) {
            return Err(Error::invalid("error-invalid", format!("unknown scope: {scope}")));
        }
        if !kept.contains(scope) {
            kept.push(scope.clone());
        }
    }
    if kept.is_empty() {
        return Err(Error::invalid("error-invalid", "an API key needs at least one scope"));
    }
    if grants.len() > GRANTS_MAX || grants.iter().any(|g| !matches!(g.level, Level::Read | Level::Editor)) {
        return Err(Error::invalid("error-invalid", "grants of an API key are read or editor"));
    }
    Ok((name, kept))
}

/// Creates a key for `creator`. Returns the record and the key itself,
/// which is shown once and cannot be read again.
pub fn create(
    store: &Store,
    creator: &User,
    name: &str,
    scopes: &[String],
    grants: Vec<Restriction>,
) -> Result<(ApiKey, String)> {
    let (name, scopes) = validate(name, scopes, &grants)?;
    if store.count_api_keys(&creator.id)? >= MAX_KEYS_PER_ACCOUNT {
        return Err(Error::conflict(
            "error-api-key-limit",
            "this account already holds as many API keys as it may",
        ));
    }
    let secret = format!("{KEY_PREFIX}{}", new_token());
    let key = ApiKey {
        id: new_id(),
        name,
        created_by: creator.id.clone(),
        scopes,
        grants,
        created_at: now(),
        last_used_at: None,
    };
    store.create_api_key(&key, &hash_token(&secret))?;
    audit(
        store,
        creator,
        None,
        "api_key.created",
        &key.id,
        &format!("{} [{}]", key.name, key.scopes.join(" ")),
    );
    Ok((key, secret))
}

/// Revokes a key, for its owner or an administrator. Someone else is told
/// it does not exist.
pub fn revoke(store: &Store, by: &User, id: &str) -> Result<()> {
    let key = store
        .get_api_key(id)?
        .filter(|k| k.created_by == by.id || by.role == memex_core::Role::Admin)
        .ok_or_else(|| Error::not_found("API key"))?;
    store.delete_api_key(&key.id)?;
    audit(store, by, None, "api_key.revoked", &key.id, &key.name);
    Ok(())
}

/// Who a request made with a key is.
#[derive(Debug, Clone)]
pub struct KeyCaller {
    pub user: User,
    pub principal: Principal,
    pub key: ApiKey,
}

/// Resolves a key. `None` when it is unknown or revoked, or when its
/// account is gone, disabled or not confirmed.
pub fn authenticate(store: &Store, presented: &str) -> Result<Option<KeyCaller>> {
    if !presented.starts_with(KEY_PREFIX) {
        return Ok(None);
    }
    let digest = hash_token(presented);
    let Some((key, stored)) = store.get_api_key_by_hash(&digest)? else { return Ok(None) };
    if !constant_time_eq(&stored, &digest) {
        return Ok(None);
    }
    let Some(user) = store.get_user(&key.created_by)?.filter(|u| !u.disabled) else { return Ok(None) };
    if !store.is_verified(&user.id)? {
        return Ok(None);
    }
    store.touch_api_key(&key.id)?;
    let principal = principal(&user, &key);
    Ok(Some(KeyCaller { user, principal, key }))
}

/// The principal of a key: its account, capped by the key.
pub fn principal(user: &User, key: &ApiKey) -> Principal {
    let has = |scope: &str| key.scopes.iter().any(|s| s == scope);
    let notes = has(SCOPE_NOTES_READ) || has(SCOPE_NOTES_WRITE);
    Principal {
        user_id: user.id.clone(),
        user_name: user.name.clone(),
        role: user.role,
        via: Via::Api,
        client: Some(key.name.clone()),
        // Without a notes scope the key reaches no brain at all.
        restrictions: Some(if notes { key.grants.clone() } else { Vec::new() }),
        authorization: None,
        can_write: has(SCOPE_NOTES_WRITE),
        keys: None,
    }
}

/// Writes to the audit log; `client` is the name of the key that acted.
pub fn audit(store: &Store, user: &User, client: Option<&str>, action: &str, target: &str, detail: &str) {
    let _ = store.audit(&AuditEntry {
        user_id: Some(user.id.clone()),
        actor: user.name.clone(),
        client: client.map(str::to_string),
        action: action.to_string(),
        target: target.to_string(),
        detail: detail.to_string(),
        ..Default::default()
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts;
    use memex_core::Role;

    fn setup() -> (Store, User) {
        let store = Store::memory().unwrap();
        let user =
            accounts::create_user(&store, "u@x.io", "U", "a-long-password", Role::Member, "en").unwrap();
        (store, user)
    }

    fn scopes(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_key_is_shown_once_stored_hashed_and_follows_its_account() {
        let (store, user) = setup();
        let (key, secret) = create(&store, &user, " CI ", &scopes(&[SCOPE_NOTES_READ]), vec![]).unwrap();
        assert!(secret.starts_with("mx_") && secret.len() == 46);
        assert_eq!(key.name, "CI");
        // Only the digest is stored.
        let (_, stored) = store.get_api_key_by_hash(&hash_token(&secret)).unwrap().unwrap();
        assert_eq!(stored, hash_token(&secret));
        assert!(store.get_api_key_by_hash(&secret).unwrap().is_none());

        let caller = authenticate(&store, &secret).unwrap().unwrap();
        assert_eq!(caller.principal.user_id, user.id);
        assert_eq!(caller.principal.client.as_deref(), Some("CI"));
        assert_eq!(caller.principal.via, Via::Api);
        assert!(!caller.principal.can_write && !caller.principal.is_first_party());
        assert!(caller.principal.keys.is_none());
        // Near misses and other kinds of token are nobody.
        let mut near = secret.clone();
        near.pop();
        near.push(if secret.ends_with('A') { 'B' } else { 'A' });
        assert!(authenticate(&store, &near).unwrap().is_none());
        assert!(authenticate(&store, secret.trim_start_matches("mx_")).unwrap().is_none());

        // The role is the account's role now, not the one at creation.
        let admin =
            accounts::create_user(&store, "a@x.io", "A", "a-long-password", Role::Admin, "en").unwrap();
        accounts::admin_update_user(&store, &admin, &user.id, Role::Guest, false).unwrap();
        assert_eq!(authenticate(&store, &secret).unwrap().unwrap().principal.role, Role::Guest);
        // An account that stops being usable silences its keys at once,
        // whatever becomes of the rows.
        let mut off = store.get_user(&user.id).unwrap().unwrap();
        off.disabled = true;
        store.update_user(&off).unwrap();
        assert!(authenticate(&store, &secret).unwrap().is_none());
        off.disabled = false;
        store.update_user(&off).unwrap();
        assert!(authenticate(&store, &secret).unwrap().is_some());

        // Revocation: by a stranger it is not found; by the owner it is final.
        let other =
            accounts::create_user(&store, "o@x.io", "O", "a-long-password", Role::Member, "en").unwrap();
        assert!(revoke(&store, &other, &key.id).is_err());
        revoke(&store, &user, &key.id).unwrap();
        assert!(authenticate(&store, &secret).unwrap().is_none());

        // Disabling an account through the administration revokes its keys
        // for good, like its AI connections.
        let (_, secret) = create(&store, &user, "again", &scopes(&[SCOPE_NOTES_READ]), vec![]).unwrap();
        accounts::admin_update_user(&store, &admin, &user.id, Role::Member, true).unwrap();
        accounts::admin_update_user(&store, &admin, &user.id, Role::Member, false).unwrap();
        assert!(authenticate(&store, &secret).unwrap().is_none());
    }

    #[test]
    fn scopes_and_grants_are_checked() {
        let (store, user) = setup();
        let grant = |level| Restriction { brain_id: "b".into(), path: String::new(), level };
        assert!(create(&store, &user, "", &scopes(&[SCOPE_NOTES_READ]), vec![]).is_err());
        assert!(create(&store, &user, "k", &[], vec![]).is_err());
        assert!(create(&store, &user, "k", &scopes(&["admin"]), vec![]).is_err());
        assert!(validate("k", &scopes(&[SCOPE_NOTES_WRITE]), &[grant(Level::Owner)]).is_err());
        assert!(validate("k", &scopes(&[SCOPE_NOTES_WRITE]), &[grant(Level::None)]).is_err());
        assert!(validate("k", &scopes(&[SCOPE_NOTES_WRITE]), &[grant(Level::Editor)]).is_ok());

        // A key without a notes scope reaches no brain, whatever its grants.
        let key = ApiKey {
            id: "k".into(),
            name: "k".into(),
            created_by: user.id.clone(),
            scopes: scopes(&[SCOPE_LOGIN_LINKS_CREATE]),
            grants: vec![grant(Level::Editor)],
            created_at: 0,
            last_used_at: None,
        };
        assert_eq!(principal(&user, &key).restrictions, Some(vec![]));
        let key = ApiKey { scopes: scopes(&[SCOPE_NOTES_WRITE]), ..key };
        let p = principal(&user, &key);
        assert!(p.can_write);
        assert_eq!(p.restrictions.unwrap().len(), 1);
    }
}
