//! Status, sign-in, open registration, profile, invitations, password
//! resets and user administration.

use crate::admin;
use crate::error::{rate_limited, ApiError, ApiResult};
use crate::extract::{session_cookie, Caller, MaybeCaller, Peer, APP_TOKEN_PREFIX};
use crate::notifier::params;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::{header::SET_COOKIE, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use memex_auth::accounts::{self, Accepted, NewInvitation, SignUp};
use memex_auth::apikeys;
use memex_auth::keys::{self, ResetKeys};
use memex_core::{Error, Level, NotePath, Role, User};
use memex_notify::{AddressKind, Event};
use memex_store::InvitationGrant;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/status", get(status))
        .route("/auth/bootstrap", post(bootstrap))
        .route("/auth/login", post(login))
        .route("/auth/logout", post(logout))
        .route("/auth/register", post(register))
        .route("/auth/verify/resend", post(resend_verification))
        .route("/auth/verify/{token}", post(verify_email))
        .route("/me", get(me).patch(update_me).delete(delete_me))
        .route("/me/usage", get(usage))
        .route("/me/password", post(change_password))
        .route("/me/recovery-key", post(create_recovery_key))
        .route("/me/recovery-key/confirm", post(confirm_recovery_key))
        .route("/me/authorizations", get(list_authorizations))
        .route("/me/authorizations/{id}", delete(revoke_authorization))
        .route("/me/notifications", get(get_notifications).put(put_notifications))
        .route("/invite/{token}", get(peek_invitation).post(accept_invitation))
        .route("/password-reset", post(request_reset))
        .route("/password-reset/{token}", get(peek_reset).post(do_reset))
        .route("/users", get(list_users))
        .route("/users/{id}", patch(update_user).delete(delete_user))
        .route("/users/{id}/reset-link", post(reset_link))
        .route("/invitations", get(list_invitations).post(create_invitation))
        .route("/invitations/{id}", delete(revoke_invitation))
}

fn ip(state: &AppState, headers: &HeaderMap, peer: &Peer) -> String {
    state.client_ip(headers, peer.0)
}

fn locale_of(headers: &HeaderMap, requested: Option<&str>) -> String {
    match requested {
        Some(l) if !l.is_empty() => memex_i18n::normalize(l).to_string(),
        _ => {
            memex_i18n::negotiate(headers.get("accept-language").and_then(|v| v.to_str().ok()).unwrap_or(""))
                .to_string()
        }
    }
}

async fn status(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let setup_required = state.run(|svc| accounts::setup_required(&svc.store)).await?;
    let mut status = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "setup_required": setup_required,
        "instance_name": state.instance_name(),
        "public_url": state.base_url(&headers),
        "languages": memex_i18n::LANGS.iter().map(|(code, name)| json!({"code": code, "name": name})).collect::<Vec<_>>(),
        "repository_url": memex_core::REPOSITORY_URL,
    });
    let hosting = state.run(|svc| admin::hosting(&svc.store)).await?;
    if hosting.accepts_sign_ups() {
        status["registration"] = json!(true);
        status["terms_url"] = json!(hosting.terms_url);
        status["privacy_url"] = json!(hosting.privacy_url);
    }
    // The sites that may frame the instance: its pages tell them, and
    // nobody else, which note is open (see `docs/integrations.md`).
    if state.integrations.framed() {
        status["frame_ancestors"] = json!(state.integrations.frame_ancestors);
    }
    if let Some(desktop) = &state.desktop {
        status["desktop"] = json!(true);
        status["connected"] = json!(desktop.connected.load(std::sync::atomic::Ordering::Relaxed));
        status["local"] = json!(desktop.local.load(std::sync::atomic::Ordering::Relaxed));
        // The local instance is never set up with an admin key: its only
        // account mirrors the one on the server the app connects to.
        status["setup_required"] = json!(false);
    }
    Ok(Json(status))
}

/// Opens a session and returns the user, setting the cookie. Non-browser
/// clients pass `device_name` and get the token in the body instead.
fn signed_in(state: &AppState, headers: &HeaderMap, user: &User, token: &str, as_app: bool) -> Response {
    let mut body = json!({ "user": user });
    if as_app {
        body["token"] = json!(format!("{APP_TOKEN_PREFIX}{token}"));
        return Json(body).into_response();
    }
    ([(SET_COOKIE, session_cookie(state, headers, token))], Json(body)).into_response()
}

#[derive(Deserialize)]
struct BootstrapBody {
    key: String,
    email: String,
    name: String,
    password: String,
    locale: Option<String>,
}

async fn bootstrap(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    Json(b): Json<BootstrapBody>,
) -> ApiResult<Response> {
    if !state.login_limiter.check(&format!("bootstrap:{}", ip(&state, &headers, &peer))) {
        return Err(rate_limited());
    }
    let locale = locale_of(&headers, b.locale.as_deref());
    let ua = user_agent(&headers);
    let (user, token) = state
        .run(move |svc| {
            let user = accounts::bootstrap(&svc.store, &b.key, &b.email, &b.name, &b.password, &locale)?;
            let token = accounts::open_session_with_password(&svc.store, &user, &b.password, &ua)?;
            Ok((user, token))
        })
        .await?;
    Ok(signed_in(&state, &headers, &user, &token, false))
}

fn user_agent(headers: &HeaderMap) -> String {
    headers.get("user-agent").and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
}

#[derive(Deserialize)]
struct LoginBody {
    email: String,
    password: String,
    /// Set by non-browser first-party clients (desktop app, sync).
    device_name: Option<String>,
}

async fn login(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    Json(b): Json<LoginBody>,
) -> ApiResult<Response> {
    // Failed sign-ins are counted twice: per client address, and per
    // account. Each attempt is counted when it arrives and given back if
    // it succeeds, so only failures remain while a burst of attempts
    // cannot outrun the count. The limits are settings, read each time.
    let limits = crate::admin::login_limits(&state.svc.store);
    let window = Duration::from_secs(limits.window_minutes as u64 * 60);
    let address = ip(&state, &headers, &peer);
    let account = b.email.trim().to_lowercase();
    let ip_key = format!("ip:{address}");
    // Failures for an account are counted apart for each address the
    // account was lately signed in from: failing from elsewhere does not
    // keep its owner out. Whether the address given has an account plays
    // no part: every address gets the same counters and the same answers.
    let account_key = if state.login_known.knows(&account, &address) {
        format!("email:{account}|{address}")
    } else {
        format!("email:{account}")
    };
    let limiter = &state.login_limiter;
    let Some(ip_taken) = limiter.take(&ip_key, limits.attempts as usize, window) else {
        return Err(rate_limited());
    };
    let Some(account_taken) = limiter.take(&account_key, limits.account_attempts as usize, window) else {
        // No password was tried: nothing to hold against the address.
        limiter.give_back(&ip_key, ip_taken);
        return Err(rate_limited());
    };
    let as_app = b.device_name.is_some();
    let ua = b.device_name.clone().unwrap_or_else(|| user_agent(&headers));
    let (user, token) = state.run(move |svc| accounts::login(&svc.store, &b.email, &b.password, &ua)).await?;
    limiter.give_back(&ip_key, ip_taken);
    limiter.give_back(&account_key, account_taken);
    // The owner's earlier slips from this address are forgotten. The count
    // of failures from elsewhere is not: it would tell whoever is failing
    // there that someone just signed in, hence that the account exists.
    state.login_known.remember(&account, &address);
    limiter.reset(&format!("email:{account}|{address}"));
    Ok(signed_in(&state, &headers, &user, &token, as_app))
}

async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: MaybeCaller,
) -> ApiResult<Response> {
    if let Some(session) = caller.0.and_then(|c| c.session) {
        state.run(move |svc| accounts::logout(&svc.store, &session)).await?;
    }
    // Another site must not be able to sign a visitor out: the cookie is
    // only cleared for a request the application itself made.
    if !crate::extract::csrf_safe(&state, &headers) {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    Ok(([(SET_COOKIE, session_cookie(&state, &headers, ""))], StatusCode::NO_CONTENT).into_response())
}

// ----- open registration -------------------------------------------------

#[derive(Deserialize)]
struct RegisterBody {
    email: String,
    name: String,
    password: String,
    locale: Option<String>,
    /// Ticked box under the links to the terms and the privacy policy.
    #[serde(default)]
    accept_terms: bool,
    /// A field people never see and never fill in; programs that fill in
    /// every field of a form give themselves away.
    #[serde(default)]
    website: String,
}

fn refused(kind: memex_core::ErrorKind, code: &str, message: &str) -> ApiError {
    ApiError(Error::new(kind, code, message))
}

/// Creates an account that waits for its address to be confirmed.
///
/// Answers 202 whether the address is new or already has an account: the
/// difference is only told to the address itself, by e-mail.
async fn register(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    Json(b): Json<RegisterBody>,
) -> ApiResult<StatusCode> {
    // The same budget as accounts created from an invitation.
    if !state.signup_limiter.check(&ip(&state, &headers, &peer)) {
        return Err(rate_limited());
    }
    let hosting = state.run(|svc| admin::hosting(&svc.store)).await?;
    if hosting.registration != "open" {
        return Err(refused(
            memex_core::ErrorKind::Forbidden,
            "error-registration-closed",
            "this instance does not accept sign-ups; ask for an invitation",
        ));
    }
    if !hosting.email_channel {
        return Err(refused(
            memex_core::ErrorKind::Conflict,
            "error-registration-no-email",
            "sign-ups are suspended: this instance cannot send e-mail at the moment",
        ));
    }
    if !b.website.trim().is_empty() {
        return Ok(StatusCode::ACCEPTED);
    }
    if !(hosting.terms_url.is_empty() && hosting.privacy_url.is_empty()) && !b.accept_terms {
        return Err(ApiError(Error::invalid("error-terms-required", "the terms must be accepted")));
    }
    // Each sign-up writes to the address it names: a mailbox gets no more
    // of these than of "send the link again", whoever asks.
    if !state.verify_limiter.check(&b.email.trim().to_lowercase()) {
        return Err(rate_limited());
    }
    let locale = locale_of(&headers, b.locale.as_deref());
    let outcome = state
        .run(move |svc| {
            accounts::register(&svc.store, &b.email, &b.name, &b.password, &locale, hosting.max_accounts)
        })
        .await?;
    tell_the_address(&state, &headers, outcome);
    Ok(StatusCode::ACCEPTED)
}

/// Writes to the address of a sign-up what the answer does not say: the
/// link to confirm it, or that it already has an account. Sent in the
/// background so timing does not reveal which case it was.
fn tell_the_address(state: &AppState, headers: &HeaderMap, outcome: SignUp) {
    let base = state.base_url(headers);
    let state = state.clone();
    tokio::spawn(async move {
        match outcome {
            SignUp::Pending { user, token } => {
                send_verification(&state, &base, &user, &user.email, &token).await
            }
            SignUp::Exists { user } if !user.disabled => {
                let p = params(&[("recipient", &user.name), ("url", &format!("{base}/login"))]);
                state.notify_email(&user.email, Event::AccountExists, &user.locale, p).await;
            }
            SignUp::Exists { .. } => {}
        }
    });
}

/// Sends the link that confirms `email` for `user`.
async fn send_verification(state: &AppState, base: &str, user: &User, email: &str, token: &str) {
    let p = params(&[("recipient", &user.name), ("url", &format!("{base}/verify-email/{token}"))]);
    if !state.notify_email(email, Event::EmailVerification, &user.locale, p).await {
        tracing::warn!(
            "the confirmation link of an account could not be sent: no e-mail channel accepted it"
        );
    }
}

#[derive(Deserialize)]
struct ResendBody {
    email: String,
}

/// "Send the link again". Always answers 204, whether or not an account
/// waits for that address.
async fn resend_verification(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    Json(b): Json<ResendBody>,
) -> ApiResult<StatusCode> {
    let email = b.email.trim().to_lowercase();
    // Per client address, and per mailbox so that nobody can be flooded
    // from many addresses.
    if !state.signup_limiter.check(&format!("resend:{}", ip(&state, &headers, &peer)))
        || !state.verify_limiter.check(&email)
    {
        return Err(rate_limited());
    }
    let found = state.run(move |svc| accounts::renew_verification(&svc.store, &email)).await?;
    if let Some((user, token)) = found {
        let base = state.base_url(&headers);
        let state = state.clone();
        tokio::spawn(async move { send_verification(&state, &base, &user, &user.email, &token).await });
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct VerifyBody {
    /// The password the link stands for: the one typed with the sign-up it
    /// was sent for, or the password of the account.
    #[serde(default)]
    password: String,
}

/// The form of the page a confirmation link leads to: the address is
/// confirmed when the password typed there is the one the link stands
/// for. Nobody is signed in by it. A `POST`, so that a program that merely
/// follows the links of a message confirms nothing.
///
/// The link must not be a place to guess a password from: wrong passwords
/// are counted per account with the budget of failed sign-ins. A link that
/// does not exist answers as it always did, whatever is typed.
async fn verify_email(
    State(state): State<AppState>,
    Path(token): Path<String>,
    Json(b): Json<VerifyBody>,
) -> ApiResult<Json<Value>> {
    let link = token.clone();
    let account = state.run(move |svc| accounts::verification_account(&svc.store, &link)).await?;
    let check = match account {
        Some(id) => Some(PasswordCheck::take(&state, format!("verify:{id}")).ok_or_else(rate_limited)?),
        None => None,
    };
    let outcome = state.run(move |svc| accounts::confirm_email(&svc.store, &token, &b.password)).await;
    if let Some(check) = check {
        check.settle(&state, &outcome);
    }
    let confirmed = outcome?;
    let user = confirmed.user;
    // Folders shared with this address while it had no account are now theirs.
    state.tell_people_around(&user.id).await;
    if let Some(previous) = confirmed.previous_email {
        tell_previous_address(&state, &user, previous, Event::EmailChanged, None);
    }
    Ok(Json(json!({ "email": user.email })))
}

/// Tells the address an account has, or had, that it is being replaced by
/// `address`: whoever took the account over cannot move it away in
/// silence. Skipped quietly where no channel sends e-mail.
fn tell_previous_address(
    state: &AppState,
    user: &User,
    previous: String,
    event: Event,
    new_address_and_url: Option<(&str, String)>,
) {
    let (address, url) = match new_address_and_url {
        Some((address, url)) => (address.to_string(), url),
        None => (user.email.clone(), String::new()),
    };
    let p = params(&[("recipient", &user.name), ("address", &address), ("url", &url)]);
    let (state, locale) = (state.clone(), user.locale.clone());
    tokio::spawn(async move {
        state.notify_email(&previous, event, &locale, p).await;
    });
}

/// One request that proves itself with a password (the current password
/// of the account, or the one a confirmation link stands for), counted
/// until its outcome is known.
struct PasswordCheck {
    key: String,
    taken: Instant,
}

impl PasswordCheck {
    /// Counts one attempt under `key`, with the budget of failed sign-ins.
    /// `None` once it is spent.
    fn take(state: &AppState, key: String) -> Option<Self> {
        let limits = admin::login_limits(&state.svc.store);
        let window = Duration::from_secs(limits.window_minutes as u64 * 60);
        let taken = state.login_limiter.take(&key, limits.account_attempts as usize, window)?;
        Some(PasswordCheck { key, taken })
    }

    /// Counts a request that re-confirms the password of a signed-in
    /// account. A session must not be a place to guess the password from:
    /// wrong passwords are counted per account with the budget of failed
    /// sign-ins, and once it is spent the answer is 429 and the session
    /// that asked is closed.
    async fn begin(state: &AppState, headers: &HeaderMap, caller: &Caller) -> Result<Self, Response> {
        if let Some(check) = Self::take(state, format!("password:{}", caller.user.id)) {
            return Ok(check);
        }
        if let Some(session) = caller.session.clone() {
            // Best effort: the answer is a refusal either way.
            let _ = state.run(move |svc| accounts::logout(&svc.store, &session)).await;
        }
        Err(([(SET_COOKIE, session_cookie(state, headers, ""))], rate_limited()).into_response())
    }

    /// Keeps the attempt counted when the password was wrong, and gives
    /// it back otherwise.
    fn settle<T>(self, state: &AppState, outcome: &ApiResult<T>) {
        if !matches!(outcome, Err(e) if e.0.code == "error-credentials") {
            state.login_limiter.give_back(&self.key, self.taken);
        }
    }
}

async fn me(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let can_create_brain = state.svc.can_create_brain(&caller.principal);
    let brains_private = state.svc.registration_open();
    let delegated = !caller.principal.is_first_party();
    let unlocked = caller.principal.keys.is_some();
    let user = caller.user;
    let id = user.id.clone();
    // A change of address that still waits for its link, for the person
    // themself only.
    let (pending_email, encryption) = state
        .run(move |svc| {
            let pending = if delegated { None } else { svc.store.pending_email(&id)? };
            Ok((pending, (keys::encryption_mode(&svc.store), keys::key_status(&svc.store, &id)?)))
        })
        .await?;
    let mut body = json!({
        "user": user,
        "can_create_brain": can_create_brain,
        "delegated": delegated,
        "pending_email": pending_email,
        // The administrator role opens no brain here (open registration).
        "brains_private": brains_private,
    });
    // Present where a person can make API keys, so that the settings
    // only show them there.
    if !delegated && state.integrations.api_keys {
        body["api_keys"] = json!(true);
    }
    // Absent where encryption is neither offered nor in use: clients then
    // show nothing about it. The embedded instance of the desktop app
    // never offers it.
    let (mode, status) = encryption;
    if !delegated && state.desktop.is_none() && (mode.offered() || status.encrypted_brains > 0) {
        body["encryption"] = json!({
            "mode": mode,
            // This session carries the account key (signed in with the
            // password since the account has keys).
            "unlocked": unlocked,
            "recovery_key_saved": status.recovery_confirmed,
            "encrypted_brains": status.encrypted_brains,
        });
    }
    Ok(Json(body))
}

#[derive(Deserialize)]
struct RecoveryKeyBody {
    /// The current password: a session alone must not be able to replace
    /// the recovery key of an account.
    password: String,
}

/// Makes the recovery key of the account and returns it, once. It counts
/// from the moment the person confirms having saved it.
async fn create_recovery_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Json(b): Json<RecoveryKeyBody>,
) -> ApiResult<Response> {
    let caller = caller.first_party()?;
    let check = match PasswordCheck::begin(&state, &headers, &caller).await {
        Ok(check) => check,
        Err(refusal) => return Ok(refusal),
    };
    let outcome = state
        .run(move |svc| {
            accounts::check_password(&svc.store, &caller.user, &b.password)?;
            let handle = caller.principal.keys.as_ref().ok_or_else(Error::brain_locked)?;
            keys::create_recovery_key(&svc.store, &caller.user, handle)
        })
        .await;
    check.settle(&state, &outcome);
    Ok(Json(json!({ "recovery_key": outcome? })).into_response())
}

async fn confirm_recovery_key(State(state): State<AppState>, caller: Caller) -> ApiResult<StatusCode> {
    let caller = caller.first_party()?;
    state.run(move |svc| keys::confirm_recovery_key(&svc.store, &caller.user)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// What the account uses against its quotas, with the brains it created.
async fn usage(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.first_party()?;
    let usage = state.run(move |svc| svc.usage(&caller.principal)).await?;
    Ok(Json(json!({ "usage": usage })))
}

#[derive(Deserialize)]
struct ProfileBody {
    name: Option<String>,
    email: Option<String>,
    locale: Option<String>,
    /// Required to change the e-mail address.
    current_password: Option<String>,
}

/// Where anyone can sign up, a new address is only taken once its link was
/// opened: otherwise the confirmation asked at sign-up would be worth
/// nothing, and "already used" would tell which addresses have an account.
/// The answer then carries `pending_email` and the address is unchanged.
async fn update_me(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Json(b): Json<ProfileBody>,
) -> ApiResult<Response> {
    let caller = caller.first_party()?;
    let previous = caller.user.email.clone();
    // Only a change of address is confirmed with the password.
    let changes_address = b.email.as_deref().is_some_and(|e| e.trim().to_lowercase() != previous);
    let check = match changes_address {
        true => match PasswordCheck::begin(&state, &headers, &caller).await {
            Ok(check) => Some(check),
            Err(refusal) => return Ok(refusal),
        },
        false => None,
    };
    let outcome = state
        .run(move |svc| {
            let u = &caller.user;
            let locale = b.locale.as_deref().map(memex_i18n::normalize).unwrap_or(&u.locale).to_string();
            let name = b.name.as_deref().unwrap_or(&u.name);
            let wanted = b.email.as_deref().map(|e| e.trim().to_lowercase()).filter(|e| *e != u.email);
            match wanted {
                Some(email) if svc.registration_open() => {
                    let pending =
                        accounts::request_email_change(&svc.store, u, &email, b.current_password.as_deref())?;
                    let user = accounts::update_profile(&svc.store, u, name, &u.email, &locale, None)?;
                    Ok((user, Some(pending)))
                }
                _ => {
                    let email = b.email.as_deref().unwrap_or(&u.email);
                    let user = accounts::update_profile(
                        &svc.store,
                        u,
                        name,
                        email,
                        &locale,
                        b.current_password.as_deref(),
                    )?;
                    Ok((user, None))
                }
            }
        })
        .await;
    if let Some(check) = check {
        check.settle(&state, &outcome);
    }
    let (user, pending) = outcome?;
    let mut body = json!({ "user": user });
    let base = state.base_url(&headers);
    if let Some((email, token)) = pending {
        body["pending_email"] = json!(email);
        // The address the account still has learns of the request, whether
        // or not a link left: its owner may not be the one who asked.
        let login = format!("{base}/login");
        tell_previous_address(&state, &user, previous, Event::EmailChangeRequested, Some((&email, login)));
        if let Some(token) = token {
            let (state, user) = (state.clone(), user.clone());
            tokio::spawn(async move { send_verification(&state, &base, &user, &email, &token).await });
        }
    } else if user.email != previous {
        tell_previous_address(&state, &user, previous, Event::EmailChanged, None);
    }
    Ok(Json(body).into_response())
}

#[derive(Deserialize)]
struct DeleteAccountBody {
    /// The current password: deleting an account cannot be done with a
    /// session alone (a borrowed, unlocked computer).
    password: String,
}

async fn delete_me(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Json(b): Json<DeleteAccountBody>,
) -> ApiResult<Response> {
    let caller = caller.first_party()?;
    let check = match PasswordCheck::begin(&state, &headers, &caller).await {
        Ok(check) => check,
        Err(refusal) => return Ok(refusal),
    };
    let outcome = state
        .run(move |svc| {
            accounts::check_own_account_deletion(&svc.store, &caller.user, &b.password)?;
            // Asked while the account still holds its grants.
            let around = svc.people_around(&caller.user.id)?;
            // The brains they created leave with them, to the trash.
            svc.trash_brains_created_by(&caller.principal)?;
            accounts::remove_own_account(&svc.store, &caller.user)?;
            Ok(around)
        })
        .await;
    check.settle(&state, &outcome);
    let around = outcome?;
    // Other people's lists of members and rights changed.
    state.svc.emit(memex_service::Event::brains_changed_for(around));
    Ok(([(SET_COOKIE, session_cookie(&state, &headers, ""))], StatusCode::NO_CONTENT).into_response())
}

#[derive(Deserialize)]
struct PasswordBody {
    current: String,
    new: String,
}

async fn change_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Json(b): Json<PasswordBody>,
) -> ApiResult<Response> {
    let caller = caller.first_party()?;
    let check = match PasswordCheck::begin(&state, &headers, &caller).await {
        Ok(check) => check,
        Err(refusal) => return Ok(refusal),
    };
    let ua = user_agent(&headers);
    let user = caller.user.clone();
    let outcome = state
        .run(move |svc| {
            accounts::change_password(&svc.store, &caller.user, &b.current, &b.new)?;
            // Every session was closed; keep this device signed in.
            accounts::open_session_with_password(&svc.store, &caller.user, &b.new, &ua)
        })
        .await;
    check.settle(&state, &outcome);
    Ok(signed_in(&state, &headers, &user, &outcome?, false))
}

async fn list_authorizations(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.first_party()?;
    let list = state
        .run(move |svc| {
            let mut list = svc.store.list_oauth_authorizations(&caller.user.id)?;
            for a in &mut list {
                a.restrictions =
                    svc.readable_restrictions(&caller.principal, std::mem::take(&mut a.restrictions));
            }
            Ok(list)
        })
        .await?;
    Ok(Json(json!({ "authorizations": list })))
}

async fn revoke_authorization(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let caller = caller.first_party()?;
    state
        .run(move |svc| {
            let a =
                svc.store.get_oauth_authorization(&id)?.ok_or_else(|| Error::not_found("authorization"))?;
            if a.user_id != caller.user.id {
                return Err(Error::not_found("authorization"));
            }
            svc.store.revoke_oauth_authorization(&id)
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- notification preferences ------------------------------------------

async fn get_notifications(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.first_party()?;
    let (channels, contacts, prefs) = state
        .run(move |svc| {
            let id = &caller.user.id;
            Ok((svc.store.list_notify_channels()?, svc.store.user_contacts(id)?, svc.store.notify_prefs(id)?))
        })
        .await?;
    let channels: Vec<Value> = channels
        .iter()
        .filter(|c| c.enabled)
        .map(|c| {
            let spec = memex_notify::provider(&c.kind);
            json!({
                "id": c.id,
                "name": c.name,
                "kind": c.kind,
                "address_kind": spec.as_ref().map(|s| s.address.as_str()).unwrap_or("none"),
            })
        })
        .collect();
    let events: Vec<Value> = Event::all()
        .iter()
        .filter(|e| e.user_configurable())
        .map(|e| json!({ "event": e.as_str(), "label_key": e.label_key() }))
        .collect();
    Ok(Json(json!({
        "events": events,
        "channels": channels,
        "contacts": contacts.into_iter().collect::<std::collections::BTreeMap<_, _>>(),
        "prefs": prefs.iter().map(|(e, c)| json!({"event": e, "channel_id": c})).collect::<Vec<_>>(),
        "customized": !prefs.is_empty(),
    })))
}

#[derive(Deserialize)]
struct PrefEntry {
    event: String,
    channel_id: String,
}

#[derive(Deserialize)]
struct NotificationsBody {
    #[serde(default)]
    contacts: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    prefs: Vec<PrefEntry>,
}

async fn put_notifications(
    State(state): State<AppState>,
    caller: Caller,
    Json(b): Json<NotificationsBody>,
) -> ApiResult<StatusCode> {
    let caller = caller.first_party()?;
    let mut contacts = Vec::new();
    for (kind, address) in &b.contacts {
        let k = match kind.as_str() {
            "email" => AddressKind::Email,
            "phone" => AddressKind::Phone,
            "telegram" => AddressKind::Telegram,
            _ => return Err(crate::error::invalid("unknown contact kind")),
        };
        let address = if address.trim().is_empty() {
            String::new()
        } else {
            memex_notify::validate_address(k, address)
                .map_err(|e| ApiError(Error::invalid("error-invalid", e.to_string())))?
        };
        contacts.push((kind.clone(), address));
    }
    let prefs: Vec<(String, String)> = b
        .prefs
        .into_iter()
        .filter(|p| Event::parse(&p.event).map(|e| e.user_configurable()).unwrap_or(false))
        .map(|p| (p.event, p.channel_id))
        .collect();
    state
        .run(move |svc| {
            for (kind, address) in &contacts {
                svc.store.set_user_contact(&caller.user.id, kind, address)?;
            }
            svc.store.set_notify_prefs(&caller.user.id, &prefs)
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- invitations -------------------------------------------------------

async fn peek_invitation(State(state): State<AppState>, Path(token): Path<String>) -> ApiResult<Json<Value>> {
    let (inv, inviter) = state
        .run(move |svc| {
            let inv = accounts::peek_invitation(&svc.store, &token)?;
            let inviter = svc.store.get_user(&inv.created_by)?.map(|u| u.name).unwrap_or_default();
            Ok((inv, inviter))
        })
        .await?;
    Ok(Json(json!({
        "role": inv.role,
        "email": inv.email,
        "inviter": inviter,
        "instance_name": state.instance_name(),
    })))
}

#[derive(Deserialize)]
struct AcceptBody {
    email: String,
    name: String,
    password: String,
    locale: Option<String>,
}

/// Creates the account of an invited person.
///
/// Where registration is closed the account is signed in at once, and an
/// address that already has an account is told so (409). Where anyone can
/// sign up, the address typed must first be confirmed with a link sent to
/// it: the answer is then 202 with `pending_email`, the same whether the
/// address is new, waits for a link or already has an account, and only
/// the address itself is told which. The one exception is the person who
/// comes with the link the server sent to the address of the invitation
/// and keeps that address: the link is the proof.
async fn accept_invitation(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    Path(token): Path<String>,
    Json(b): Json<AcceptBody>,
) -> ApiResult<Response> {
    if !state.signup_limiter.check(&ip(&state, &headers, &peer)) {
        return Err(rate_limited());
    }
    let locale = locale_of(&headers, b.locale.as_deref());
    let ua = user_agent(&headers);
    let typed = b.email.trim().to_lowercase();
    // Where anyone can sign up, accepting writes to the address typed: as
    // for a sign-up, a mailbox only gets so many of these messages.
    if state.svc.registration_open() && !state.verify_limiter.check(&typed) {
        return Err(rate_limited());
    }
    let accepted = state
        .run(move |svc| {
            // The cap on accounts holds for invitations too, except those
            // of an administrator, who set the cap and may go past it.
            let cap = svc.setting_int("max_accounts");
            if cap > 0 && svc.store.count_users()? >= cap {
                let inv = accounts::peek_invitation(&svc.store, &token)?;
                let by_admin =
                    svc.store.get_user(&inv.created_by)?.is_some_and(|author| author.role == Role::Admin);
                if !by_admin {
                    return Err(Error::conflict(
                        "error-registration-full",
                        "this instance does not accept new accounts at the moment",
                    ));
                }
            }
            match accounts::accept_invitation(&svc.store, &token, &b.email, &b.name, &b.password, &locale)? {
                Accepted::Joined(user) => {
                    let session = accounts::open_session_with_password(&svc.store, &user, &b.password, &ua)?;
                    Ok(Ok((user, session)))
                }
                Accepted::Unconfirmed(outcome) => Ok(Err(outcome)),
            }
        })
        .await?;
    match accepted {
        Ok((user, session)) => {
            state.tell_people_around(&user.id).await;
            Ok(signed_in(&state, &headers, &user, &session, false))
        }
        Err(outcome) => {
            tell_the_address(&state, &headers, outcome);
            Ok((StatusCode::ACCEPTED, Json(json!({ "pending_email": typed }))).into_response())
        }
    }
}

async fn list_invitations(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.first_party()?;
    let list = state
        .run(move |svc| {
            let mut all = svc.store.list_invitations()?;
            for g in all.iter_mut().flat_map(|inv| inv.grants.iter_mut()) {
                g.path = svc.readable_path(&caller.principal, &g.brain_id, std::mem::take(&mut g.path));
            }
            Ok(if caller.user.role == Role::Admin {
                // The folders other people invite into are theirs to know.
                if svc.registration_open() {
                    for inv in all.iter_mut().filter(|inv| inv.created_by != caller.user.id) {
                        inv.grants.clear();
                    }
                }
                all
            } else {
                all.into_iter().filter(|i| i.created_by == caller.user.id).collect()
            })
        })
        .await?;
    Ok(Json(json!({ "invitations": list, "now": memex_core::now() })))
}

#[derive(Deserialize)]
struct InvitationBody {
    role: Role,
    #[serde(default)]
    grants: Vec<InvitationGrant>,
    email: Option<String>,
    ttl_hours: Option<i64>,
    max_uses: Option<i64>,
    /// Send the link to `email` through a configured channel.
    #[serde(default)]
    send: bool,
}

async fn create_invitation(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Json(b): Json<InvitationBody>,
) -> ApiResult<Json<Value>> {
    let caller = caller.first_party_or_key(apikeys::SCOPE_INVITATIONS_CREATE)?;
    let inviter = caller.user.clone();
    let (send, role) = (b.send, b.role);
    let created = state
        .run(move |svc| {
            // Where anyone can sign up, an invitation is for guests of a
            // folder. A member account made from one would skip the
            // confirmation of its address, and members sign up themselves.
            if svc.registration_open() && caller.user.role != Role::Admin && b.role != Role::Guest {
                return Err(Error::forbidden());
            }
            // An API key never makes an administrator.
            if caller.key.is_some() && b.role == Role::Admin {
                return Err(Error::forbidden());
            }
            // Nobody can hand out rights they do not hold as owner. With
            // an API key it is the account that must own the folder, and
            // the key hands out no more than it may do there itself.
            let owner = match &caller.key {
                Some(_) => accounts::first_party(&caller.user, memex_core::Via::Api),
                None => caller.principal.clone(),
            };
            let mut grants = Vec::new();
            for g in b.grants {
                let path = NotePath::parse(&g.path)?;
                let (brain, access) = svc.open_brain(&owner, &g.brain_id)?;
                if access.level(path.as_str()) < Level::Owner {
                    return Err(Error::forbidden());
                }
                if caller.key.is_some() {
                    let within = svc.open_brain(&caller.principal, &g.brain_id)?.1;
                    if within.level(path.as_str()) < g.level {
                        return Err(Error::forbidden());
                    }
                }
                grants.push(InvitationGrant {
                    path: svc.stored_path(&brain.id, path.as_str())?,
                    brain_id: brain.id,
                    level: g.level,
                });
            }
            let (mut inv, token) = accounts::create_invitation(
                &svc.store,
                &caller.user,
                NewInvitation {
                    role: b.role,
                    grants,
                    email: b.email,
                    ttl: b.ttl_hours.unwrap_or(7 * 24) * 3600,
                    max_uses: b.max_uses.unwrap_or(1),
                },
            )?;
            if let Some(key) = &caller.key {
                // Remembered: accounts made from this invitation are the
                // ones the key may make login links for.
                svc.store.set_invitation_origin(&inv.id, &key.id)?;
                apikeys::audit(
                    &svc.store,
                    &caller.user,
                    Some(&key.name),
                    "invitation.created",
                    &inv.id,
                    "api key",
                );
            }
            for g in &mut inv.grants {
                g.path = svc.readable_path(&caller.principal, &g.brain_id, std::mem::take(&mut g.path));
            }
            // The link sent to the address is not the one shown to the
            // author: coming with it proves that the person reads that
            // mailbox, which the author's own link cannot.
            let mailed = match (b.send, &inv.email) {
                (true, Some(_)) => Some(accounts::invitation_mail_token(&svc.store, &inv)?),
                _ => None,
            };
            Ok((inv, token, mailed))
        })
        .await?;
    let (inv, token, mailed) = created;
    let base = state.base_url(&headers);
    let url = format!("{base}/invite/{token}");
    let mut sent = false;
    if let (true, Some(email), Some(mailed)) = (send, &inv.email, mailed) {
        let link = format!("{base}/invite/{mailed}");
        let p = params(&[("inviter", &inviter.name), ("role", role.as_str()), ("url", &link)]);
        sent = state.notify_email(email, Event::Invitation, &inviter.locale, p).await;
    }
    Ok(Json(json!({ "invitation": inv, "url": url, "sent": sent })))
}

async fn revoke_invitation(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let caller = caller.first_party()?;
    state
        .run(move |svc| {
            let mine = svc
                .store
                .list_invitations()?
                .into_iter()
                .any(|i| i.id == id && i.created_by == caller.user.id);
            if caller.user.role != Role::Admin && !mine {
                return Err(Error::not_found("invitation"));
            }
            svc.store.revoke_invitation(&id)
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- password resets ---------------------------------------------------

#[derive(Deserialize)]
struct ResetRequestBody {
    email: String,
}

/// Always answers 204, whether or not the account exists.
async fn request_reset(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    Json(b): Json<ResetRequestBody>,
) -> ApiResult<StatusCode> {
    if !state.signup_limiter.check(&format!("reset:{}", ip(&state, &headers, &peer))) {
        return Err(rate_limited());
    }
    let found = state
        .run(move |svc| match svc.store.get_user_by_email(&b.email)? {
            Some((user, _)) if !user.disabled => {
                let token = accounts::create_password_reset(&svc.store, &user.id)?;
                Ok(Some((user, token)))
            }
            _ => Ok(None),
        })
        .await?;
    if let Some((user, token)) = found {
        let url = format!("{}/reset-password/{token}", state.base_url(&headers));
        let state = state.clone();
        // Sent in the background so timing does not reveal whether the account exists.
        tokio::spawn(async move {
            state.notify_user(&user, Event::PasswordReset, params(&[("url", &url)])).await;
        });
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn peek_reset(State(state): State<AppState>, Path(token): Path<String>) -> ApiResult<Json<Value>> {
    let (user, encrypted_brains) = state
        .run(move |svc| {
            let user = accounts::peek_password_reset(&svc.store, &token)?;
            let stakes = accounts::reset_stakes(&svc.store, &user)?;
            Ok((user, stakes))
        })
        .await?;
    let mut body = json!({ "email": user.email, "name": user.name });
    // What a reset without the recovery key would cost, so that the page
    // can say it before anything is confirmed.
    if encrypted_brains > 0 {
        body["encrypted_brains"] = json!(encrypted_brains);
    }
    Ok(Json(body))
}

#[derive(Deserialize)]
struct ResetBody {
    password: String,
    /// The recovery key of the account, to keep its encrypted brains.
    recovery_key: Option<String>,
    /// The person accepts to lose access to their encrypted brains.
    #[serde(default)]
    forfeit_encrypted: bool,
}

async fn do_reset(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(token): Path<String>,
    Json(b): Json<ResetBody>,
) -> ApiResult<Response> {
    let ua = user_agent(&headers);
    let (user, session) = state
        .run(move |svc| {
            let account_key = match b.recovery_key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
                Some(key) => ResetKeys::Recovery(key.to_string()),
                None if b.forfeit_encrypted => ResetKeys::Forfeit,
                None => ResetKeys::Unspecified,
            };
            let user = accounts::reset_password_with(&svc.store, &token, &b.password, &account_key)?;
            let session = accounts::open_session_with_password(&svc.store, &user, &b.password, &ua)?;
            Ok((user, session))
        })
        .await?;
    Ok(signed_in(&state, &headers, &user, &session, false))
}

// ----- users -------------------------------------------------------------

/// Admins get everything; members get a directory (to share folders with);
/// guests only see themselves.
///
/// Where anyone can sign up, the members are strangers to each other:
/// there is no directory, and `directory` says so. A folder is then shared
/// by typing the exact address of the person.
async fn list_users(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.first_party()?;
    let role = caller.user.role;
    let me = caller.user.id.clone();
    let (users, unverified, open, usage) = state
        .run(move |svc| {
            let users = svc.store.list_users()?;
            // Totals only: how much each account holds, not what.
            let mut usage = std::collections::HashMap::new();
            if role == Role::Admin {
                for u in &users {
                    usage.insert(u.id.clone(), svc.store.usage_of(&u.id)?);
                }
            }
            Ok((users, svc.store.unverified_user_ids()?, svc.registration_open(), usage))
        })
        .await?;
    let directory = role == Role::Admin || (role == Role::Member && !open);
    let users: Vec<Value> = match role {
        Role::Admin => users
            .iter()
            .map(|u| {
                let mut user = json!(u);
                user["verified"] = json!(!unverified.contains(&u.id));
                let (brains, bytes) = usage.get(&u.id).copied().unwrap_or_default();
                user["brains"] = json!(brains);
                user["storage_bytes"] = json!(bytes);
                user
            })
            .collect(),
        _ => users
            .iter()
            .filter(|u| if directory { !u.disabled && !unverified.contains(&u.id) } else { u.id == me })
            .map(|u| json!({"id": u.id, "name": u.name, "email": u.email, "role": u.role}))
            .collect(),
    };
    Ok(Json(json!({ "users": users, "directory": directory })))
}

#[derive(Deserialize)]
struct UserPatch {
    role: Option<Role>,
    disabled: Option<bool>,
}

async fn update_user(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Json(b): Json<UserPatch>,
) -> ApiResult<Json<Value>> {
    let caller = caller.admin()?;
    let user = state
        .run(move |svc| {
            let target = svc.store.get_user(&id)?.ok_or_else(|| Error::not_found("user"))?;
            accounts::admin_update_user(
                &svc.store,
                &caller.user,
                &id,
                b.role.unwrap_or(target.role),
                b.disabled.unwrap_or(target.disabled),
            )
        })
        .await?;
    state.tell_people_around(&user.id).await;
    Ok(Json(json!({ "user": user })))
}

async fn delete_user(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let caller = caller.admin()?;
    let around = state
        .run(move |svc| {
            accounts::check_admin_deletion(&svc.store, &id)?;
            // Asked while the account still holds its grants.
            let around = svc.people_around(&id)?;
            // Where administrators do not open other people's brains,
            // those of a deleted account would be left with nobody to
            // answer for them: they go to the trash with it.
            if svc.registration_open() {
                svc.trash_brains_of_deleted_account(&caller.principal, &id)?;
            }
            accounts::admin_delete_user(&svc.store, &caller.user, &id)?;
            Ok(around)
        })
        .await?;
    state.svc.emit(memex_service::Event::brains_changed_for(around));
    Ok(StatusCode::NO_CONTENT)
}

/// The fallback when no notification channel is configured: an admin
/// generates the reset link and passes it on by hand.
async fn reset_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let caller = caller.admin()?;
    let token = state
        .run(move |svc| {
            // A reset link opens the account, and with it its brains: where
            // administrators do not read them, they only make their own.
            // People reset their password by e-mail, which open
            // registration requires. The same holds, for good, for an
            // account that owns brains made while registration was open.
            if id != caller.user.id && svc.account_is_private(&id)? {
                return Err(Error::new(
                    memex_core::ErrorKind::Forbidden,
                    "error-reset-link-private",
                    "reset links are not available for an account whose brains administrators do not open",
                ));
            }
            accounts::create_password_reset(&svc.store, &id)
        })
        .await?;
    Ok(Json(json!({ "url": format!("{}/reset-password/{token}", state.base_url(&headers)) })))
}
