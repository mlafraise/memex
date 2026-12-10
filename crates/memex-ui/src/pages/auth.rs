//! Sign-in, sign-up, first-time setup, invitation and password-reset screens.

use crate::api;
use crate::components::icons::Logo;
use crate::components::ui::{Field, FormError};
use crate::i18n::{self, t, ta, tr};
use crate::logic::paths::host_of;
use crate::logic::types::*;
use crate::state::{self, app};
use crate::util;
use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

/// Centered card with the logo above and the instance host below.
#[component]
pub fn AuthLayout(children: Children, #[prop(default = false)] wide: bool) -> impl IntoView {
    let state = app();
    let host = move || {
        let url = state.public_url.get();
        if url.is_empty() {
            host_of(&util::origin()).to_string()
        } else {
            host_of(&url).to_string()
        }
    };
    let secure =
        move || state.public_url.get().starts_with("https://") || util::origin().starts_with("https://");
    view! {
        <main class="auth">
            <div class="auth-brand">
                <Logo size=28 />
                <span class="wordmark">"memex"</span>
            </div>
            <div class="auth-card card" class:wide=wide>{children()}</div>
            <footer class="auth-foot">
                <span class="mono">{host}</span>
                <Show when=secure>
                    <span>" · "{tr("ui-secure-connection")}</span>
                </Show>
                <span>" · "</span>
                <LanguageLinks />
            </footer>
        </main>
    }
}

/// "English · Français" switch for signed-out screens.
#[component]
pub fn LanguageLinks() -> impl IntoView {
    view! {
        <span class="lang-links">
            {memex_i18n::LANGS
                .iter()
                .map(|(code, name)| {
                    view! {
                        <button
                            type="button"
                            class="link-btn"
                            class:active=move || i18n::locale() == *code
                            lang=*code
                            on:click=move |_| i18n::set_locale(code)
                        >
                            {*name}
                        </button>
                    }
                })
                .collect_view()}
        </span>
    }
}

/// Where to go after signing in: the `next` parameter when it is a local path.
fn next_url() -> String {
    util::query_param(&util::location_search(), "next")
        .filter(|n| n.starts_with('/') && !n.starts_with("//") && !n.starts_with("/\\"))
        .unwrap_or_else(|| "/".into())
}

#[component]
pub fn Login() -> impl IntoView {
    let state = app();
    let email = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let forgot = RwSignal::new(false);
    let reset_sent = RwSignal::new(false);
    // The account exists but its address was never confirmed: offer the link again.
    let unverified = RwSignal::new(false);
    let resent = RwSignal::new(false);
    let open = move || state.status.with(|s| s.as_ref().map(|s| s.registration).unwrap_or(false));

    // Already signed in (or just signed in): leave the login screen.
    Effect::new(move |_| {
        if matches!(state.session.get(), state::Session::SignedIn(_)) {
            state::nav_replace(&next_url());
        }
    });

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        unverified.set(false);
        resent.set(false);
        let body = json!({ "email": email.get_untracked().trim(), "password": password.get_untracked() });
        spawn_local(async move {
            match api::send::<_, UserEnvelope>("POST", "/auth/login", &body).await {
                Ok(res) => state.signed_in(res.user),
                Err(e) => {
                    unverified.set(e.code == "error-email-unverified");
                    error.set(Some(e.text()));
                }
            }
            busy.set(false);
        });
    };

    let resend = move |_| {
        let address = email.get_untracked().trim().to_string();
        spawn_local(async move {
            match resend_verification(&address).await {
                Ok(()) => {
                    error.set(None);
                    unverified.set(false);
                    resent.set(true);
                }
                Err(e) => error.set(Some(e.text())),
            }
        });
    };

    let send_reset = move |e: SubmitEvent| {
        e.prevent_default();
        busy.set(true);
        let body = json!({ "email": email.get_untracked().trim() });
        spawn_local(async move {
            match api::exec("POST", "/password-reset", Some(&body)).await {
                Ok(()) => reset_sent.set(true),
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <AuthLayout>
            <Show
                when=move || !forgot.get()
                fallback=move || {
                    view! {
                        <form class="form" on:submit=send_reset>
                            <h1>{tr("ui-forgot-title")}</h1>
                            <p class="muted">{tr("ui-forgot-hint")}</p>
                            <Show
                                when=move || !reset_sent.get()
                                fallback=|| view! { <p class="notice" role="status">{tr("ui-forgot-sent")}</p> }
                            >
                                <Field label="ui-email" value=email kind="email" autocomplete="email" name="email" required=true />
                                <FormError error=error />
                                <button class="btn primary block" type="submit" disabled=move || busy.get()>
                                    {tr("ui-forgot-send")}
                                </button>
                            </Show>
                            <button class="link-btn" type="button" on:click=move |_| {
                                forgot.set(false);
                                reset_sent.set(false);
                                error.set(None);
                            }>{tr("ui-back-to-login")}</button>
                        </form>
                    }
                }
            >
                <form class="form" on:submit=submit>
                    <h1>{move || ta("ui-login-title", &[("instance", &state.instance_name())])}</h1>
                    <Field label="ui-email" value=email kind="email" autocomplete="username" name="email" required=true />
                    <Field label="ui-password" value=password kind="password" autocomplete="current-password" name="password" required=true />
                    <FormError error=error />
                    <Show when=move || unverified.get()>
                        <button class="btn block" type="button" data-action="resend-verification" on:click=resend>
                            {tr("ui-verify-resend")}
                        </button>
                    </Show>
                    <Show when=move || resent.get()>
                        <p class="notice" role="status">{tr("ui-verify-resent")}</p>
                    </Show>
                    <button class="btn primary block" type="submit" disabled=move || busy.get()>
                        {tr("ui-login-submit")}
                    </button>
                    <button class="link-btn" type="button" on:click=move |_| {
                        forgot.set(true);
                        error.set(None);
                    }>{tr("ui-forgot-link")}</button>
                    <Show when=open>
                        <a class="link-btn" href="/signup" data-action="signup">{tr("ui-signup-link")}</a>
                    </Show>
                </form>
            </Show>
        </AuthLayout>
    }
}

/// Asks for a new confirmation link. The server answers the same whether
/// or not an account waits for that address.
async fn resend_verification(email: &str) -> Result<(), api::ApiError> {
    api::exec("POST", "/auth/verify/resend", Some(&json!({ "email": email }))).await
}

/// Open registration: name, e-mail and password, then a link by e-mail.
#[component]
pub fn SignUp() -> impl IntoView {
    let state = app();
    let name = RwSignal::new(String::new());
    // A folder shared with someone who has no account brings them here
    // with their address.
    let email = RwSignal::new(util::query_param(&util::location_search(), "email").unwrap_or_default());
    let password = RwSignal::new(String::new());
    let website = RwSignal::new(String::new());
    let accepted = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let sent = RwSignal::new(None::<String>);
    let resent = RwSignal::new(false);

    Effect::new(move |_| {
        if matches!(state.session.get(), state::Session::SignedIn(_)) {
            state::nav_replace("/");
        }
    });

    let status = move || state.status.get();
    let links = move || {
        status()
            .map(|s| (s.terms_url, s.privacy_url))
            .filter(|(terms, privacy)| !(terms.is_empty() && privacy.is_empty()))
    };

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let address = email.get_untracked().trim().to_string();
        let body = json!({
            "name": name.get_untracked().trim(),
            "email": address,
            "password": password.get_untracked(),
            "locale": i18n::locale_untracked(),
            "accept_terms": accepted.get_untracked(),
            "website": website.get_untracked(),
        });
        spawn_local(async move {
            match api::exec("POST", "/auth/register", Some(&body)).await {
                Ok(()) => sent.set(Some(address)),
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    let resend = move |_| {
        let Some(address) = sent.get_untracked() else { return };
        spawn_local(async move {
            match resend_verification(&address).await {
                Ok(()) => resent.set(true),
                Err(e) => error.set(Some(e.text())),
            }
        });
    };

    view! {
        <AuthLayout>
            {move || match (status(), sent.get()) {
                (None, _) => view! { <crate::components::ui::Skeleton lines=4 /> }.into_any(),
                (Some(_), Some(address)) => view! {
                    <div class="form" data-screen="signup-sent">
                        <h1>{tr("ui-signup-sent-title")}</h1>
                        <p class="muted">{move || ta("ui-signup-sent", &[("email", &address)])}</p>
                        <FormError error=error />
                        <Show
                            when=move || resent.get()
                            fallback=move || view! {
                                <button class="btn block" type="button" data-action="resend-verification" on:click=resend>
                                    {tr("ui-verify-resend")}
                                </button>
                            }
                        >
                            <p class="notice" role="status">{tr("ui-verify-resent")}</p>
                        </Show>
                        <a class="link-btn" href="/login">{tr("ui-back-to-login")}</a>
                    </div>
                }
                    .into_any(),
                (Some(s), None) if !s.registration => view! {
                    <div class="form" data-screen="signup-closed">
                        <h1>{tr("ui-signup-closed-title")}</h1>
                        <p class="muted">{tr("ui-signup-closed")}</p>
                        <a class="btn block" href="/login">{tr("ui-back-to-login")}</a>
                    </div>
                }
                    .into_any(),
                (Some(_), None) => view! {
                    <form class="form" on:submit=submit data-form="signup">
                        <h1>{move || ta("ui-signup-title", &[("instance", &state.instance_name())])}</h1>
                        <p class="muted">{tr("ui-signup-hint")}</p>
                        <AccountFields name=name email=email password=password />
                        // Nobody sees or reaches this field; a program that
                        // fills in every field of a form gives itself away.
                        <div class="sr-only" aria-hidden="true">
                            <label>
                                {tr("ui-signup-leave-empty")}
                                <input type="text" name="website" tabindex="-1" autocomplete="off" bind:value=website />
                            </label>
                        </div>
                        {move || links().map(|(terms, privacy)| view! {
                            <label class="check" data-field="terms">
                                <input type="checkbox" name="accept_terms" required=true bind:checked=accepted />
                                <span>
                                    {tr("ui-signup-accept")}
                                    {(!terms.is_empty()).then(|| view! {
                                        " " <a href=terms.clone() target="_blank" rel="noopener noreferrer" data-link="terms">{tr("ui-signup-terms")}</a>
                                    })}
                                    {(!privacy.is_empty()).then(|| view! {
                                        " " <a href=privacy.clone() target="_blank" rel="noopener noreferrer" data-link="privacy">{tr("ui-signup-privacy")}</a>
                                    })}
                                </span>
                            </label>
                        })}
                        <FormError error=error />
                        <button class="btn primary block" type="submit" disabled=move || busy.get()>
                            {tr("ui-signup-submit")}
                        </button>
                        <a class="link-btn" href="/login">{tr("ui-signup-have-account")}</a>
                    </form>
                }
                    .into_any(),
            }}
        </AuthLayout>
    }
}

/// Landing page of a confirmation link. Nothing is confirmed by opening
/// it: the person types the password of the account and presses a button.
/// Mail filters and link previews open the links of a message on their
/// own, and a confirmation they triggered would vouch for a sign-up nobody
/// looked at. The password is what tells the person's own sign-up from one
/// somebody else made with their address. Once confirmed, the page sends
/// the person to the sign-in page (or back to the app after a change of
/// address made while signed in).
#[component]
pub fn VerifyEmail(token: String) -> impl IntoView {
    let state = app();
    let outcome = RwSignal::new(None::<Result<String, String>>);
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let token = StoredValue::new(token);
    let confirm = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            #[derive(serde::Deserialize)]
            struct Confirmed {
                #[serde(default)]
                email: String,
            }
            let path = format!("/auth/verify/{}", util::encode_query(&token.get_value()));
            let body = json!({ "password": password.get_untracked() });
            match api::send::<_, Confirmed>("POST", &path, &body).await {
                Ok(confirmed) => {
                    outcome.set(Some(Ok(confirmed.email)));
                    // Signed in on this device: the profile shows the new address.
                    if matches!(state.session.get_untracked(), state::Session::SignedIn(_)) {
                        state.load_me().await;
                    }
                }
                Err(e) if e.is_not_found() => outcome.set(Some(Err(t("ui-verify-failed")))),
                // The link is still good: the person may type again.
                Err(e) if e.code == "error-credentials" => error.set(Some(t("ui-verify-wrong-password"))),
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };
    let signed_in = move || matches!(state.session.get(), state::Session::SignedIn(_));

    view! {
        <AuthLayout>
            {move || match outcome.get() {
                None => view! {
                    <form class="form" data-screen="verify" on:submit=confirm>
                        <h1>{tr("ui-verify-title")}</h1>
                        <p class="muted">{move || ta("ui-verify-hint", &[("instance", &state.instance_name())])}</p>
                        <Field
                            label="ui-password"
                            value=password
                            kind="password"
                            autocomplete="current-password"
                            name="password"
                            required=true
                        />
                        <FormError error=error />
                        <button
                            class="btn primary block"
                            type="submit"
                            data-action="confirm-email"
                            disabled=move || busy.get()
                        >
                            {tr("ui-verify-confirm")}
                        </button>
                    </form>
                }
                    .into_any(),
                Some(Ok(address)) => view! {
                    <div class="form" data-screen="verified">
                        <h1>{tr("ui-verify-done-title")}</h1>
                        <p class="notice ok" role="status">{move || ta("ui-verify-done", &[("email", &address)])}</p>
                        <Show
                            when=signed_in
                            fallback=|| view! { <a class="btn primary block" href="/login">{tr("ui-login-submit")}</a> }
                        >
                            <a class="btn primary block" href="/">{tr("ui-verify-continue")}</a>
                        </Show>
                    </div>
                }
                    .into_any(),
                Some(Err(message)) => view! {
                    <div class="form" data-screen="verify-failed">
                        <h1>{tr("ui-verify-failed-title")}</h1>
                        <p class="form-error" role="alert">{message}</p>
                        <a class="btn block" href="/login">{tr("ui-back-to-login")}</a>
                    </div>
                }
                    .into_any(),
            }}
        </AuthLayout>
    }
}

/// Fields shared by setup, sign-up and invitation: name, e-mail, password.
#[component]
fn AccountFields(
    name: RwSignal<String>,
    email: RwSignal<String>,
    password: RwSignal<String>,
) -> impl IntoView {
    view! {
        <Field label="ui-name" value=name autocomplete="name" name="name" required=true />
        <Field label="ui-email" value=email kind="email" autocomplete="username" name="email" required=true />
        <Field
            label="ui-password"
            value=password
            kind="password"
            autocomplete="new-password"
            name="password"
            required=true
            hint=Signal::derive(|| t("ui-password-hint"))
        />
    }
}

#[component]
pub fn Setup() -> impl IntoView {
    let state = app();
    let key = util::query_param(&util::location_search(), "key").unwrap_or_default();
    let has_key = !key.is_empty();
    let name = RwSignal::new(String::new());
    let email = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);

    // Setup already done: nothing to do here.
    Effect::new(move |_| {
        let done = state.status.with(|s| s.as_ref().map(|s| !s.setup_required).unwrap_or(false));
        if done {
            state::nav_replace("/");
        }
    });

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let body = json!({
            "key": key,
            "name": name.get_untracked().trim(),
            "email": email.get_untracked().trim(),
            "password": password.get_untracked(),
            "locale": i18n::locale_untracked(),
        });
        spawn_local(async move {
            match api::send::<_, UserEnvelope>("POST", "/auth/bootstrap", &body).await {
                Ok(res) => {
                    state.status.update(|s| {
                        if let Some(s) = s {
                            s.setup_required = false;
                        }
                    });
                    state.signed_in(res.user);
                    state::nav_replace("/");
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <AuthLayout>
            <Show
                when=move || has_key
                fallback=|| {
                    view! {
                        <div class="form">
                            <h1>{tr("ui-setup-title")}</h1>
                            <p class="muted">{tr("ui-setup-no-key")}</p>
                            <p class="notice mono">"memex serve → first-time setup: open …/setup?key=…"</p>
                        </div>
                    }
                }
            >
                <form class="form" on:submit=submit.clone()>
                    <h1>{tr("ui-setup-title")}</h1>
                    <p class="muted">{tr("ui-setup-hint")}</p>
                    <AccountFields name=name email=email password=password />
                    <FormError error=error />
                    <button class="btn primary block" type="submit" disabled=move || busy.get()>
                        {tr("ui-setup-submit")}
                    </button>
                </form>
            </Show>
        </AuthLayout>
    }
}

#[component]
pub fn Invite(token: String) -> impl IntoView {
    let state = app();
    let info = RwSignal::new(None::<Result<InviteInfo, String>>);
    let name = RwSignal::new(String::new());
    let email = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    // Where anyone can sign up, the address typed must be confirmed first:
    // the account waits for the link sent to it.
    let sent = RwSignal::new(None::<String>);
    let token = StoredValue::new(token);

    /// Either the account, signed in, or the address a link was sent to.
    #[derive(serde::Deserialize)]
    struct Accepted {
        user: Option<User>,
        pending_email: Option<String>,
    }

    spawn_local(async move {
        let path = format!("/invite/{}", util::encode_query(&token.get_value()));
        match api::get::<InviteInfo>(&path).await {
            Ok(i) => {
                if let Some(e) = &i.email {
                    email.set(e.clone());
                }
                info.set(Some(Ok(i)));
            }
            Err(e) => info.set(Some(Err(e.text()))),
        }
    });

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let body = json!({
            "name": name.get_untracked().trim(),
            "email": email.get_untracked().trim(),
            "password": password.get_untracked(),
            "locale": i18n::locale_untracked(),
        });
        spawn_local(async move {
            let path = format!("/invite/{}", util::encode_query(&token.get_value()));
            match api::send::<_, Accepted>("POST", &path, &body).await {
                Ok(Accepted { user: Some(user), .. }) => {
                    state.signed_in(user);
                    state::nav_replace("/");
                }
                Ok(Accepted { pending_email, .. }) => sent.set(Some(pending_email.unwrap_or_default())),
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <AuthLayout>
            {move || match (sent.get(), info.get()) {
                (Some(address), _) => view! {
                    <div class="form" data-screen="invite-sent">
                        <h1>{tr("ui-signup-sent-title")}</h1>
                        <p class="muted">{move || ta("ui-signup-sent", &[("email", &address)])}</p>
                        <a class="link-btn" href="/login">{tr("ui-back-to-login")}</a>
                    </div>
                }
                    .into_any(),
                (None, None) => view! { <crate::components::ui::Skeleton lines=4 /> }.into_any(),
                (None, Some(Err(message))) => {
                    view! {
                        <div class="form">
                            <h1>{tr("ui-invite-invalid-title")}</h1>
                            <p class="form-error" role="alert">{message}</p>
                            <a class="btn block" href="/login">{tr("ui-back-to-login")}</a>
                        </div>
                    }
                        .into_any()
                }
                (None, Some(Ok(i))) => {
                    let instance = i.instance_name.clone();
                    let inviter = i.inviter.clone().unwrap_or_default();
                    let role = i.role.clone();
                    view! {
                        <form class="form" on:submit=submit>
                            <h1>{move || ta("ui-invite-title", &[("instance", &instance)])}</h1>
                            <p class="muted">
                                {move || {
                                    if inviter.is_empty() {
                                        t("ui-invite-hint-anon")
                                    } else {
                                        ta("ui-invite-hint", &[("inviter", &inviter)])
                                    }
                                }} " "
                                {move || ta("ui-invite-role", &[("role", &t(&format!("ui-role-{role}")))])}
                            </p>
                            <AccountFields name=name email=email password=password />
                            <FormError error=error />
                            <button class="btn primary block" type="submit" disabled=move || busy.get()>
                                {tr("ui-invite-submit")}
                            </button>
                        </form>
                    }
                        .into_any()
                }
            }}
        </AuthLayout>
    }
}

#[component]
pub fn Reset(token: String) -> impl IntoView {
    let state = app();
    let info = RwSignal::new(None::<Result<ResetInfo, String>>);
    let password = RwSignal::new(String::new());
    let recovery_key = RwSignal::new(String::new());
    let forfeit = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let token = StoredValue::new(token);

    spawn_local(async move {
        let path = format!("/password-reset/{}", util::encode_query(&token.get_value()));
        match api::get::<ResetInfo>(&path).await {
            Ok(i) => info.set(Some(Ok(i))),
            Err(e) => info.set(Some(Err(e.text()))),
        }
    });

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let body = json!({
            "password": password.get_untracked(),
            "recovery_key": recovery_key.get_untracked().trim(),
            "forfeit_encrypted": forfeit.get_untracked(),
        });
        spawn_local(async move {
            let path = format!("/password-reset/{}", util::encode_query(&token.get_value()));
            match api::send::<_, UserEnvelope>("POST", &path, &body).await {
                Ok(res) => {
                    state.signed_in(res.user);
                    state::nav_replace("/");
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <AuthLayout>
            {move || match info.get() {
                None => view! { <crate::components::ui::Skeleton lines=3 /> }.into_any(),
                Some(Err(message)) => {
                    view! {
                        <div class="form">
                            <h1>{tr("ui-reset-title")}</h1>
                            <p class="form-error" role="alert">{message}</p>
                            <a class="btn block" href="/login">{tr("ui-back-to-login")}</a>
                        </div>
                    }
                        .into_any()
                }
                Some(Ok(i)) => {
                    let who = i.email.clone();
                    let at_stake = i.encrypted_brains;
                    view! {
                        <form class="form" on:submit=submit>
                            <h1>{tr("ui-reset-title")}</h1>
                            <p class="muted">{move || ta("ui-reset-hint", &[("email", &who)])}</p>
                            <Field
                                label="ui-new-password"
                                value=password
                                kind="password"
                                autocomplete="new-password"
                                name="password"
                                required=true
                                hint=Signal::derive(|| t("ui-password-hint"))
                            />
                            {(at_stake > 0).then(|| view! {
                                <div data-panel="reset-encrypted">
                                    <p class="notice warn">{ta("ui-reset-encrypted-warning", &[("n", &at_stake.to_string())])}</p>
                                    <Field
                                        label="ui-recovery-key"
                                        value=recovery_key
                                        name="recovery_key"
                                        hint=Signal::derive(|| t("ui-reset-recovery-hint"))
                                    />
                                    <label class="check">
                                        <input type="checkbox" name="forfeit_encrypted" bind:checked=forfeit />
                                        <span>{tr("ui-reset-forfeit")}</span>
                                    </label>
                                </div>
                            })}
                            <FormError error=error />
                            <button class="btn primary block" type="submit"
                                disabled=move || busy.get() || (at_stake > 0 && recovery_key.get().trim().is_empty() && !forfeit.get())>
                                {tr("ui-reset-submit")}
                            </button>
                        </form>
                    }
                        .into_any()
                }
            }}
        </AuthLayout>
    }
}
