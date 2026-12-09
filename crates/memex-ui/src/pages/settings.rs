//! User settings: profile, notifications, connected AIs, appearance.

use crate::api;
use crate::components::icons::icon;
use crate::components::info::ai_is_active;
use crate::components::ui::{CopyField, Empty, Field, FormError, Skeleton};
use crate::i18n::{self, relative_time, t, ta, tr, tu};
use crate::logic::types::*;
use crate::state::{app, url_for, Session, Theme};
use crate::util;
use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

/// Stores the language on the account, so e-mails use it too.
pub fn save_locale(code: &str) {
    let state = app();
    if !matches!(state.session.get_untracked(), Session::SignedIn(_)) {
        return;
    }
    let body = json!({ "locale": code });
    spawn_local(async move {
        if let Ok(res) = api::send::<_, UserEnvelope>("PATCH", "/me", &body).await {
            state.session.update(|s| {
                if let Session::SignedIn(me) = s {
                    me.user = res.user;
                }
            });
        }
    });
}

const TABS: [(&str, &str, &str); 6] = [
    ("profile", "ui-settings-profile", "user"),
    ("notifications", "ui-settings-notifications", "bell"),
    ("connected", "ui-connected-ais", "sparkle"),
    // Only where the instance offers them.
    ("api-keys", "ui-api-keys", "lock"),
    ("appearance", "ui-settings-appearance", "palette"),
    // Desktop and mobile app only.
    ("device", "ui-settings-device", "device"),
];

#[component]
pub fn Settings(tab: String) -> impl IntoView {
    let state = app();
    // The mode of the app may be learned after the page opened.
    let local = Memo::new(move |_| state.is_local());
    move || view! { <SettingsPage tab=tab.clone() local=local.get() /> }
}

#[component]
fn SettingsPage(tab: String, local: bool) -> impl IntoView {
    let state = app();
    if tab == "more" {
        return view! { <More /> }.into_any();
    }
    let current = tab.clone();
    let api_keys = state.me_untracked().is_some_and(|me| me.api_keys);
    // Local mode has no server to notify from; AI assistants connect to
    // the device itself.
    let body = match tab.as_str() {
        "notifications" if local => view! { <NeedsServer what="ui-settings-notifications" /> }.into_any(),
        "connected" if local => view! { <LocalAi /> }.into_any(),
        "notifications" => view! { <Notifications /> }.into_any(),
        "connected" => view! { <Connected /> }.into_any(),
        "api-keys" if api_keys => view! { <crate::pages::apikeys::ApiKeys /> }.into_any(),
        "appearance" => view! { <Appearance /> }.into_any(),
        "device" if state.is_desktop_untracked() => view! { <Device /> }.into_any(),
        _ => view! { <Profile /> }.into_any(),
    };
    view! {
        <section class="page">
            <Show when=move || state.mobile.get()>
                <div class="m-top" style="padding-left:0;padding-right:0">
                    <a class="back grow" href="/settings/more">{icon("chevron-left")}<span>{tr("ui-more")}</span></a>
                </div>
            </Show>
            <div class="page-head"><h1>{tr("ui-settings")}</h1></div>
            <crate::components::ui::NeedsConnection />
            <nav class="subnav" aria-label=tr("ui-settings")>
                {TABS.iter().filter(|t| t.0 != "device" || state.is_desktop_untracked()).filter(|t| !(local && t.0 == "notifications")).filter(|t| t.0 != "api-keys" || api_keys).map(|(id, label, ico)| {
                    let active = current == *id || (*id == "profile" && !TABS.iter().any(|t| t.0 == current));
                    view! {
                        <a href=format!("/settings/{id}") class:active=active aria-current=active.then_some("page")>
                            {icon(ico)}{tr(label)}
                        </a>
                    }
                }).collect_view()}
            </nav>
            // Which space the settings of an account belong to; what is
            // about the device says so on its own page.
            {(tab != "device").then(|| view! {
                <crate::components::spaces::SpaceNote device={tab == "appearance"} />
            })}
            {body}
        </section>
    }
    .into_any()
}

/// Local mode: a page that only a server can fill says so, and where to
/// get one.
#[component]
pub fn NeedsServer(
    /// Translation key of what the page is about.
    what: &'static str,
) -> impl IntoView {
    view! {
        <div class="panel" data-panel="needs-server">
            <h2>{tr(what)}</h2>
            <p class="muted">{tr("ui-local-needs-server")}</p>
            <div class="row"><a class="btn" href="/settings/device">{tr("ui-settings-device")}</a></div>
        </div>
    }
}

/// Local mode: AI assistants connect to this device. Says whether they
/// can right now, shows who is asking, then the usual list.
#[component]
fn LocalAi() -> impl IntoView {
    let state = app();
    spawn_local(async move { state.load_ai().await });
    let ai = move || state.ai.get().unwrap_or_default();
    view! {
        <div class="panel" data-panel="local-ai" data-enabled=move || ai().enabled.to_string()>
            <h2>{tr("ui-ai-title")}</h2>
            <Show when=move || !ai().available>
                <p data-note="ai-unavailable">{tr("ui-ai-mobile")}</p>
            </Show>
            <Show when=move || ai().available>
                <p>{tr("ui-local-ai")}</p>
                <Show when=move || !ai().enabled>
                    <p class="muted" data-note="ai-off">{tr("ui-ai-off")} " " {tr("ui-ai-off-hint")}</p>
                </Show>
                <Show when=move || ai().listening>
                    <Show
                        when=move || ai().tunnel.is_off()
                        fallback=|| view! { <p class="notice warn" data-note="tunnel-on">{tr("ui-ai-tunnel-on")}</p> }
                    >
                        <p class="notice" data-note="ai-device-only">{tr("ui-ai-device-only")}</p>
                    </Show>
                </Show>
                <crate::components::ai::AiWaiting />
                <div class="row"><a class="btn" href="/settings/device" data-action="ai-settings">{tr("ui-settings-device")}</a></div>
            </Show>
        </div>
        <Show when=move || ai().available>
            <Connected />
        </Show>
    }
}

/// The mobile "More" tab: everything that is not Home or Graph, in grouped lists.
#[component]
fn More() -> impl IntoView {
    let state = app();
    let guest = move || state.me().map(|m| m.user.is_guest()).unwrap_or(true);
    let row = |href: String, ico: &'static str, label: &'static str| {
        view! {
            <a class="list-row" href=href>
                <span class="row-ico">{icon(ico)}</span>
                <span class="title">{tr(label)}</span>
                <span class="meta">{icon("chevron-right")}</span>
            </a>
        }
    };
    view! {
        <section class="folder more" data-screen="more">
            <div class="m-top"><span class="m-top-title">{tr("ui-more")}</span></div>
            <div class="folder-title"><h1>{tr("ui-more")}</h1></div>
            <a class="account-card" href="/settings/profile">
                {move || view! { <crate::components::ui::Avatar name=state.me().map(|m| m.user.name).unwrap_or_default() /> }}
                <span class="grow names">
                    <strong>{move || state.me().map(|m| m.user.name).unwrap_or_default()}</strong>
                    <small>{move || if state.is_local() { t("ui-local-badge") } else { state.me().map(|m| m.user.email).unwrap_or_default() }}</small>
                </span>
                {icon("chevron-right")}
            </a>
            <h2 class="section-label">{tr("ui-brains")}</h2>
            <div class="list" data-list="brains">
                {move || {
                    let current = state.slug.get();
                    state.brains.get().into_iter().map(|b| {
                        let on = b.slug == current;
                        view! {
                            <a class="list-row" href=url_for(&b.slug, "")>
                                <span class="row-ico">{icon("brain")}</span>
                                <span class="title">{b.name.clone()}{b.encrypted.then(|| view! { <span class="muted" data-badge="encrypted" title=t("ui-brain-encrypted") style="display:inline-grid;vertical-align:middle;margin-left:6px">{icon("lock")}</span> })}</span>
                                <span class="meta">{on.then(|| view! { <span style="color:var(--accent-text);display:grid">{icon("check")}</span> })}</span>
                            </a>
                        }
                    }).collect_view()
                }}
                <Show when=move || state.me().map(|m| m.can_create_brain).unwrap_or(false)>
                    <button class="list-row" type="button" on:click=move |_| state.modal.set(Some(crate::state::Modal::NewBrain))>
                        <span class="row-ico">{icon("plus")}</span>
                        <span class="title">{tr("ui-new-brain")}</span>
                    </button>
                </Show>
            </div>
            <div class="list" data-list="tools">
                {row("/search".into(), "search", "ui-search")}
                {move || row(format!("{}?view=activity", url_for(&state.slug.get(), "")), "history", "ui-activity")}
                {move || row(format!("{}?view=to-sort", url_for(&state.slug.get(), "")), "archive", "ui-to-sort")}
                {row("/settings/connected".into(), "sparkle", "ui-connected-ais")}
                <Show when=move || !guest() && !state.is_admin() && !state.is_local()>{row("/admin/members".into(), "users", "ui-members-sharing")}</Show>
                <Show when=move || state.is_local()>{row("/admin/brains".into(), "brain", "ui-local-manage-brains")}</Show>
            </div>
            <h2 class="section-label">{tr("ui-settings")}</h2>
            <div class="list" data-list="settings">
                <Show when=move || !state.is_local()>{row("/settings/notifications".into(), "bell", "ui-settings-notifications")}</Show>
                {row("/settings/appearance".into(), "palette", "ui-settings-appearance")}
                <Show when=move || state.is_desktop()>{row("/settings/device".into(), "device", "ui-settings-device")}</Show>
                <button class="list-row" type="button" data-action="toggle-theme" on:click=move |_| state.toggle_theme()>
                    <span class="row-ico">{move || icon(if state.theme.get() == Theme::Dark { "sun" } else { "moon" })}</span>
                    <span class="title">{move || if state.theme.get() == Theme::Dark { t("ui-theme-light") } else { t("ui-theme-dark") }}</span>
                </button>
                {memex_i18n::LANGS.iter().map(|(code, name)| view! {
                    <button class="list-row" type="button" lang=*code on:click=move |_| {
                        i18n::set_locale(code);
                        save_locale(code);
                    }>
                        <span class="row-ico">{icon("globe")}</span>
                        <span class="title">{*name}</span>
                        <Show when=move || i18n::locale() == *code>
                            <span class="meta" style="color:var(--accent-text)">{icon("check")}</span>
                        </Show>
                    </button>
                }).collect_view()}
            </div>
            // Administrators only: the section does not exist for anyone else.
            <Show when=move || state.is_admin()>
                <h2 class="section-label">{tr("ui-administration")}</h2>
                <div class="list" data-list="admin">
                    {crate::pages::admin::ADMIN_TABS.iter().map(|(id, label, ico)| row(format!("/admin/{id}"), ico, label)).collect_view()}
                </div>
            </Show>
            {move || state.feedback_urls().map(|(bug, idea)| view! {
                <h2 class="section-label">{tr("ui-help-feedback")}</h2>
                <div class="list" data-list="help">
                    <a class="list-row" href=bug target="_blank" rel="noopener noreferrer" data-action="report-bug">
                        <span class="row-ico">{icon("bug")}</span>
                        <span class="title">{tr("ui-report-bug")}</span>
                    </a>
                    <a class="list-row" href=idea target="_blank" rel="noopener noreferrer" data-action="suggest-idea">
                        <span class="row-ico">{icon("bulb")}</span>
                        <span class="title">{tr("ui-suggest-idea")}</span>
                    </a>
                </div>
            })}
            // Nobody is signed in to anything in Local mode.
            <Show when=move || !state.is_local()>
            <div class="list">
                <button class="list-row" type="button" data-action="sign-out" on:click=move |_| state.sign_out()>
                    <span class="row-ico" style="color:var(--danger)">{icon("logout")}</span>
                    <span class="title" style="color:var(--danger)">{tr("ui-sign-out")}</span>
                </button>
            </div>
            </Show>
        </section>
    }
}

/// "This device": the link between this app and its server.
#[component]
fn Device() -> impl IntoView {
    let state = app();
    let folder =
        RwSignal::new(state.desktop.with_untracked(|d| d.as_ref().map(|d| d.notes()).unwrap_or_default()));
    let editing = RwSignal::new(false);
    let disconnecting = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let can_update = util::in_shell();
    spawn_local(async move { state.load_desktop().await });

    let desktop = move || state.desktop.get().unwrap_or_default();
    let save_folder = move |e: SubmitEvent| {
        e.prevent_default();
        let wanted = folder.get_untracked().trim().to_string();
        spawn_local(async move {
            match api::send::<_, crate::logic::desktop::DesktopState>(
                "POST",
                "/desktop/settings",
                &json!({ "local_folder": wanted }),
            )
            .await
            {
                Ok(d) => {
                    folder.set(d.notes());
                    state.set_desktop(d);
                    editing.set(false);
                    state.success(tu("ui-saved"));
                }
                Err(e) => state.error(&e),
            }
        });
    };
    let disconnect = move |e: SubmitEvent| {
        e.prevent_default();
        busy.set(true);
        spawn_local(async move {
            let body = json!({ "space": api::space(), "remove_local_data": false });
            match api::exec("POST", "/desktop/disconnect", Some(&body)).await {
                // The window starts again: the space now asks to sign in.
                Ok(()) => {
                    api::set_space("");
                    util::assign("/");
                }
                Err(e) => {
                    error.set(Some(e.text()));
                    busy.set(false);
                }
            }
        });
    };
    // Result of the last update check: (translation key, version).
    let update = RwSignal::new(None::<(&'static str, String)>);
    let checking = RwSignal::new(false);
    let check_updates = move |_| {
        checking.set(true);
        spawn_local(async move {
            // The shell shows its own prompt when an update exists; this line says what it found.
            let answer = util::shell_call_json::<crate::logic::desktop::UpdateCheck>(
                "check_for_updates",
                &wasm_bindgen::JsValue::UNDEFINED,
            )
            .await;
            update.set(Some(match answer {
                Some(check) => check.message(),
                None => ("ui-device-update-failed", String::new()),
            }));
            checking.set(false);
        });
    };
    let change_folder = move |_| {
        spawn_local(async move {
            use crate::components::sync::{choose_folder, FolderChoice};
            match choose_folder().await {
                FolderChoice::NoPicker => {
                    folder.set(
                        state.desktop.with_untracked(|d| d.as_ref().map(|d| d.notes()).unwrap_or_default()),
                    );
                    editing.set(true);
                }
                FolderChoice::Canceled => {}
                FolderChoice::Saved => state.success(tu("ui-saved")),
                FolderChoice::Failed(message) => state.error_text(message),
            }
        });
    };
    let self_update = move || state.app_info.with(|i| i.as_ref().map(|i| i.self_update).unwrap_or(true));

    let local = move || state.is_local();

    view! {
        <crate::components::spaces::SpaceNote device=true />
        <div class="panel" data-panel="device">
            <h2>{tr("ui-settings-device")}</h2>
            <dl class="kv">
                <dt>{move || if local() { t("ui-device-mode") } else { t("ui-device-server") }}</dt>
                <dd>
                    <span class="mono" data-field="server">{move || desktop().server_url.unwrap_or_default()}</span>
                    {move || desktop().mode.map(|mode| view! {
                        " " <span class="pill neutral" data-field="mode" data-mode=mode.as_str()>{tr(mode.label_key())}</span>
                    })}
                </dd>
                <Show when=move || !local()>
                <dt>{tr("ui-account")}</dt>
                <dd>{move || crate::components::sync::device_summary(&desktop()).1}</dd>
                </Show>
                <Show when=move || state.has_visible_folder()>
                <dt>{tr("ui-device-folder")}</dt>
                <dd>
                    <Show
                        when=move || editing.get()
                        fallback=move || view! {
                            <span class="mono" data-field="folder">{move || desktop().notes()}</span> " "
                            <button class="btn small" type="button" data-action="change-folder" on:click=change_folder>{tr("ui-change")}</button>
                        }
                    >
                        <form class="row" on:submit=save_folder>
                            <input class="grow mono" type="text" name="local_folder" aria-label=tr("ui-device-folder") bind:value=folder />
                            <button class="btn small primary" type="submit">{tr("ui-save")}</button>
                            <button class="btn small" type="button" on:click=move |_| editing.set(false)>{tr("ui-cancel")}</button>
                        </form>
                    </Show>
                </dd>
                </Show>
                <dt>{tr("ui-device-version")}</dt>
                <dd>
                    <span class="mono" data-field="version">
                        {move || state.app_info.with(|i| i.as_ref().map(|i| i.version.clone())).filter(|v| !v.is_empty()).unwrap_or_else(|| desktop().version)}
                    </span> " "
                    <Show when=move || can_update && self_update()>
                        <button class="btn small" type="button" data-action="check-updates" disabled=move || checking.get() on:click=check_updates>{tr("ui-update-check")}</button>
                    </Show>
                    <Show when=move || can_update && !self_update()>
                        <div class="muted" style="font-size:12px" data-note="store-updates">{tr("ui-device-update-store")}</div>
                    </Show>
                    {move || update.get().map(|(key, version)| view! {
                        <div class="muted" style="font-size:12px" role="status" data-update=key>{ta(key, &[("version", &version)])}</div>
                    })}
                </dd>
            </dl>
        </div>
        <div class="panel" data-panel="spaces">
            <h2>{tr("ui-spaces")}</h2>
            <p class="muted">{tr("ui-spaces-hint")}</p>
            <div class="table-wrap">
                <table class="table" data-table="spaces">
                    <tbody>
                        {move || {
                            let d = desktop();
                            let current = d.space.clone();
                            d.spaces.into_iter().map(|space| {
                                let on = current.as_deref() == Some(space.id.as_str());
                                let (id, removed) = (space.id.clone(), space.id.clone());
                                view! {
                                    <tr data-space=space.id.clone() data-space-name=space.name.clone() data-current=on.to_string()>
                                        <td>
                                            <strong>{space.name.clone()}</strong>
                                            {space.mode.map(|mode| view! { " " <span class="pill neutral" data-mode=mode.as_str()>{tr(mode.label_key())}</span> })}
                                            <div class="muted" style="font-size:12px">{space.account()}</div>
                                        </td>
                                        <td class="hide-m">
                                            <span class="mono" data-field="space-folder">{space.folder.clone()}</span>
                                            <div class="muted" style="font-size:12px" data-field="space-status">{tr(space.status_key())}</div>
                                        </td>
                                        <td class="actions">
                                            {if on {
                                                view! { <span class="pill ok" data-field="current">{tr("ui-space-shown")}</span> }.into_any()
                                            } else {
                                                view! {
                                                    <button class="btn small" type="button" data-action="switch-space"
                                                        on:click=move |_| crate::components::spaces::switch_space(id.clone(), "/settings/device")>
                                                        {tr("ui-space-open")}
                                                    </button>
                                                }.into_any()
                                            }}
                                            <button class="btn small danger" type="button" data-action="remove-space"
                                                on:click=move |_| state.modal.set(Some(crate::state::Modal::RemoveSpace { space: removed.clone() }))>
                                                {tr("ui-space-remove-short")}
                                            </button>
                                        </td>
                                    </tr>
                                }
                            }).collect_view()
                        }}
                    </tbody>
                </table>
            </div>
            <div class="row">
                <a class="btn" href="/connect?add=1" data-action="add-space">{icon("plus")}{tr("ui-space-add")}</a>
            </div>
        </div>
        <Show when=local>
            <div class="panel" data-panel="local-mode">
                <h2>{tr("ui-local-title")}</h2>
                <p>{tr("ui-local-explain")}</p>
                <p>{tr("ui-local-limits")}</p>
                <p>{tr("ui-local-ai")}</p>
                <p><strong>{tr("ui-local-backup")}</strong></p>
                <p class="muted" data-note="local-later">{tr("ui-local-later")}</p>
            </div>
            <crate::components::ai::AiAccess />
        </Show>
        <Show when=move || !local()>
        <div class="panel" data-panel="sync">
            <h2>{tr("ui-sync-title")}</h2>
            <crate::components::sync::SyncPanel />
        </div>
        <div class="panel" data-panel="disconnect">
            <h2>{tr("ui-device-disconnect")}</h2>
            <p class="muted">{tr("ui-device-disconnect-hint")}</p>
            <p class="muted" data-note="change-server">{tr("ui-device-change-server-hint")}</p>
            <div class="row">
                <button class="btn danger" type="button" data-action="disconnect" on:click=move |_| {
                    error.set(None);
                    disconnecting.set(true);
                }>{tr("ui-device-disconnect")}</button>
            </div>
        </div>
        </Show>
        <Show when=move || disconnecting.get()>
            <crate::components::ui::Dialog title=Signal::derive(|| t("ui-device-disconnect")) on_close=move |_| disconnecting.set(false)>
                <form class="form" on:submit=disconnect>
                    <p>{tr("ui-device-disconnect-explain")}</p>
                    <p class="muted" data-note="disconnect-keeps">{tr("ui-device-disconnect-keeps")}</p>
                    <FormError error=error />
                    <div class="dialog-actions">
                        <button class="btn" type="button" on:click=move |_| disconnecting.set(false)>{tr("ui-cancel")}</button>
                        <button class="btn danger" type="submit" data-action="disconnect-confirm"
                            disabled=move || busy.get()>
                            {tr("ui-device-disconnect")}
                        </button>
                    </div>
                </form>
            </crate::components::ui::Dialog>
        </Show>
    }
}

#[component]
fn Profile() -> impl IntoView {
    let state = app();
    let me = state.me_untracked().map(|m| m.user).unwrap_or_default();
    let name = RwSignal::new(me.name.clone());
    let email = RwSignal::new(me.email.clone());
    let email_password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let current = RwSignal::new(String::new());
    let new = RwSignal::new(String::new());
    let pw_error = RwSignal::new(None::<String>);
    let original_email = StoredValue::new(me.email.clone());
    let email_changed = move || email.get().trim() != original_email.get_value();
    // A new address that waits for its link to be opened.
    let pending_email = RwSignal::new(state.me_untracked().and_then(|m| m.pending_email));

    let save = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let mut body = json!({ "name": name.get_untracked().trim() });
        let new_email = email.get_untracked().trim().to_string();
        if new_email != original_email.get_value() {
            body["email"] = json!(new_email);
            body["current_password"] = json!(email_password.get_untracked());
        }
        spawn_local(async move {
            match api::send::<_, ProfileSaved>("PATCH", "/me", &body).await {
                Ok(res) => {
                    original_email.try_set_value(res.user.email.clone());
                    email_password.set(String::new());
                    email.set(res.user.email.clone());
                    if res.pending_email.is_some() {
                        pending_email.set(res.pending_email.clone());
                    }
                    state.session.update(|s| {
                        if let Session::SignedIn(me) = s {
                            me.user = res.user;
                            if res.pending_email.is_some() {
                                me.pending_email = res.pending_email;
                            }
                        }
                    });
                    state.success(tu("ui-saved"));
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    let change_password = move |e: SubmitEvent| {
        e.prevent_default();
        pw_error.set(None);
        let body = json!({ "current": current.get_untracked(), "new": new.get_untracked() });
        spawn_local(async move {
            match api::send::<_, UserEnvelope>("POST", "/me/password", &body).await {
                Ok(_) => {
                    current.set(String::new());
                    new.set(String::new());
                    state.success(tu("ui-password-changed"));
                }
                Err(e) => pw_error.set(Some(e.text())),
            }
        });
    };

    view! {
        <form class="panel" on:submit=save>
            <h2>{tr("ui-settings-profile")}</h2>
            <Show
                when=move || !state.is_local()
                fallback=move || view! {
                    // No account in Local mode: a name, and nothing to sign in with.
                    <div class="grid2">
                        <Field label="ui-name" value=name autocomplete="name" name="name" required=true />
                    </div>
                    <p class="muted" data-note="local-profile">{tr("ui-local-profile-hint")}</p>
                }
            >
                <div class="grid2">
                    <Field label="ui-name" value=name autocomplete="name" name="name" required=true />
                    <Field label="ui-email" value=email kind="email" autocomplete="email" name="email" required=true />
                </div>
            </Show>
            {move || pending_email.get().map(|address| view! {
                <p class="notice" role="status" data-note="pending-email">{ta("ui-email-pending", &[("email", &address)])}</p>
            })}
            <Show when=email_changed>
                <Field
                    label="ui-current-password"
                    value=email_password
                    kind="password"
                    autocomplete="current-password"
                    name="current_password"
                    required=true
                    hint=Signal::derive(|| t("ui-email-change-hint"))
                />
            </Show>
            <label class="field" style="max-width:260px">
                <span class="field-label">{tr("ui-language")}</span>
                <select class="select" style="width:100%" name="language" on:change=move |e| {
                    let code = event_target_value(&e);
                    i18n::set_locale(&code);
                    save_locale(memex_i18n::normalize(&code));
                }>
                    {move || {
                        let langs = state.status.with(|s| s.as_ref().map(|s| s.languages.clone())).unwrap_or_default();
                        let langs = if langs.is_empty() {
                            memex_i18n::LANGS.iter().map(|(c, n)| Language { code: c.to_string(), name: n.to_string() }).collect()
                        } else {
                            langs
                        };
                        let current = i18n::locale();
                        langs.into_iter().map(|l| view! { <option value=l.code.clone() selected=l.code == current>{l.name.clone()}</option> }).collect_view()
                    }}
                </select>
            </label>
            <FormError error=error />
            <div class="row"><button class="btn primary" type="submit" disabled=move || busy.get()>{tr("ui-save")}</button></div>
        </form>
        <Show when=move || !state.is_local()>
        <form class="panel" data-panel="password" on:submit=change_password>
            <h2>{tr("ui-password")}</h2>
            <p class="muted">{tr("ui-password-change-hint")}</p>
            <div class="grid2">
                <Field label="ui-current-password" value=current kind="password" autocomplete="current-password" name="current" required=true />
                <Field label="ui-new-password" value=new kind="password" autocomplete="new-password" name="new" required=true hint=Signal::derive(|| t("ui-password-hint")) />
            </div>
            <FormError error=pw_error />
            <div class="row"><button class="btn" type="submit">{tr("ui-password-change")}</button></div>
        </form>
        </Show>
        {move || state.me().and_then(|m| m.encryption).map(|e| view! {
            <div class="panel" data-panel="encryption">
                <h2>{tr("ui-encryption")}</h2>
                <p class="muted">{tr("ui-encryption-hint")}</p>
                <dl class="kv">
                    <dt>{tr("ui-encryption-session")}</dt>
                    <dd data-encryption-session=if e.unlocked { "unlocked" } else { "locked" }>
                        {if e.unlocked { tr("ui-encryption-unlocked").into_any() } else { tr("ui-encryption-locked").into_any() }}
                    </dd>
                    <dt>{tr("ui-recovery-key")}</dt>
                    <dd>{if e.recovery_key_saved { tr("ui-recovery-key-saved").into_any() } else { tr("ui-recovery-key-missing").into_any() }}</dd>
                    <dt>{tr("ui-encryption-brains")}</dt>
                    <dd>{e.encrypted_brains}</dd>
                </dl>
                {e.unlocked.then(|| view! {
                    <div class="row">
                        <button class="btn" type="button" data-action="recovery-key" on:click=move |_| state.modal.set(Some(crate::state::Modal::RecoveryKey))>
                            {if e.recovery_key_saved { tr("ui-recovery-key-new") } else { tr("ui-recovery-show") }}
                        </button>
                    </div>
                })}
            </div>
        })}
        <AccountUsage />
        <Show when=move || !state.is_local()><DeleteAccount /></Show>
    }
}

/// What the account uses against its quotas, and an archive of each brain
/// it owns: the way to leave with one's data.
#[component]
fn AccountUsage() -> impl IntoView {
    let state = app();
    let usage = RwSignal::new(None::<Usage>);
    spawn_local(async move {
        // Guests own nothing, and an older server does not know the
        // request: the panel is simply not shown.
        if let Ok(res) = api::get::<UsageEnvelope>("/me/usage").await {
            usage.set(Some(res.usage));
        }
    });
    let guest = move || state.me().map(|m| m.user.is_guest()).unwrap_or(true);
    let against = |used: String, max: String, limited: bool| {
        if limited {
            ta("ui-usage-of", &[("used", &used), ("max", &max)])
        } else {
            ta("ui-usage-unlimited", &[("used", &used)])
        }
    };
    view! {
        {move || usage.get().filter(|_| !guest()).map(|u| {
            let human = crate::logic::paths::human_size;
            let brains = against(u.brains.to_string(), u.max_brains.to_string(), u.max_brains > 0);
            let storage = against(human(u.storage_bytes), human(u.max_storage_bytes), u.max_storage_bytes > 0);
            let owned = u.owned.clone();
            view! {
                <div class="panel" data-panel="usage">
                    <h2>{tr("ui-usage")}</h2>
                    <p class="muted">{tr("ui-usage-hint")}</p>
                    <dl class="kv">
                        <dt>{tr("ui-usage-brains")}</dt>
                        <dd data-field="brains">{brains}</dd>
                        <dt>{tr("ui-usage-storage")}</dt>
                        <dd data-field="storage">{storage}</dd>
                    </dl>
                    {if owned.is_empty() {
                        view! { <p class="info-empty">{tr("ui-usage-none")}</p> }.into_any()
                    } else {
                        view! {
                            <p class="muted">{tr("ui-usage-export-hint")}</p>
                            <div data-list="owned-brains">
                                {owned.into_iter().map(|b| {
                                    let url = api::export_url(&b.id);
                                    view! {
                                        <div class="grant-row" data-brain=b.slug.clone()>
                                            <span class="row-ico">{icon("brain")}</span>
                                            <div class="names">
                                                <span>{b.name.clone()}</span>
                                                <small>{human(b.bytes)}</small>
                                            </div>
                                            <crate::components::ui::DownloadLink url=url name=format!("{}.tar.gz", b.slug) class="btn small" />
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }}
                </div>
            }
        })}
    }
}

/// "Delete my account": irreversible, so the e-mail is typed and the
/// password asked again.
#[component]
fn DeleteAccount() -> impl IntoView {
    let state = app();
    let open = RwSignal::new(false);
    let typed = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let email = move || state.me().map(|m| m.user.email).unwrap_or_default();
    let matches = move || !email().is_empty() && typed.get().trim().eq_ignore_ascii_case(&email());
    // Names of the brains that go away with the account.
    let owned = RwSignal::new(Vec::<String>::new());

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() || !matches() {
            return;
        }
        busy.set(true);
        error.set(None);
        let body = json!({ "password": password.get_untracked() });
        spawn_local(async move {
            match api::exec("DELETE", "/me", Some(&body)).await {
                Ok(()) => {
                    open.set(false);
                    state.account_closed();
                }
                Err(e) => error.set(Some(match (e.status, e.code.as_str()) {
                    // A server that does not know this request yet.
                    (404 | 405, _) => tu("ui-delete-account-unavailable"),
                    (_, "error-last-admin") => tu("ui-delete-account-last-admin"),
                    _ => e.text(),
                })),
            }
            busy.set(false);
        });
    };

    view! {
        <div class="panel danger-zone" data-panel="delete-account">
            <h2>{tr("ui-delete-account")}</h2>
            <p class="muted">{tr("ui-delete-account-hint")}</p>
            <div class="row">
                <button class="btn danger" type="button" data-action="delete-account" on:click=move |_| {
                    typed.set(String::new());
                    password.set(String::new());
                    error.set(None);
                    open.set(true);
                    spawn_local(async move {
                        if let Ok(res) = api::get::<UsageEnvelope>("/me/usage").await {
                            owned.set(res.usage.owned.into_iter().map(|b| b.name).collect());
                        }
                    });
                }>{tr("ui-delete-account")}</button>
            </div>
        </div>
        <Show when=move || open.get()>
            <crate::components::ui::Dialog title=Signal::derive(|| t("ui-delete-account")) on_close=move |_| open.set(false)>
                <form class="form" on:submit=submit data-form="delete-account">
                    <p class="notice warn">{tr("ui-delete-account-explain")}</p>
                    <Show when=move || owned.with(|o| !o.is_empty())>
                        <p class="notice warn" data-note="owned-brains">
                            {move || ta("ui-delete-account-brains", &[("names", &owned.get().join(", "))])}
                        </p>
                    </Show>
                    <label class="field">
                        <span class="field-label">{move || ta("ui-delete-account-type", &[("email", &email())])}</span>
                        <input type="email" name="confirm-email" autocomplete="off" bind:value=typed />
                    </label>
                    <Field label="ui-current-password" value=password kind="password" autocomplete="current-password" name="delete-password" required=true />
                    <FormError error=error />
                    <div class="dialog-actions">
                        <button class="btn" type="button" on:click=move |_| open.set(false)>{tr("ui-cancel")}</button>
                        <button class="btn danger" type="submit" data-action="delete-account-confirm" disabled=move || busy.get() || !matches() || password.get().is_empty()>
                            {tr("ui-delete-account-confirm")}
                        </button>
                    </div>
                </form>
            </crate::components::ui::Dialog>
        </Show>
    }
}

#[component]
fn Notifications() -> impl IntoView {
    let state = app();
    let data = RwSignal::new(None::<MyNotifications>);
    let contacts = RwSignal::new(BTreeMap::<String, String>::new());
    let prefs = RwSignal::new(HashSet::<(String, String)>::new());

    spawn_local(async move {
        match api::get::<MyNotifications>("/me/notifications").await {
            Ok(n) => {
                contacts.set(n.contacts.clone());
                prefs.set(n.prefs.iter().map(|p| (p.event.clone(), p.channel_id.clone())).collect());
                data.set(Some(n));
            }
            Err(e) => {
                state.error(&e);
                data.set(Some(MyNotifications::default()));
            }
        }
    });

    let save = move |e: SubmitEvent| {
        e.prevent_default();
        let list: Vec<NotifyPref> = prefs
            .get_untracked()
            .into_iter()
            .map(|(event, channel_id)| NotifyPref { event, channel_id })
            .collect();
        let cleaned: BTreeMap<String, String> =
            contacts.get_untracked().into_iter().map(|(k, v)| (k, v.trim().to_string())).collect();
        let body = json!({ "contacts": cleaned, "prefs": list });
        spawn_local(async move {
            match api::exec("PUT", "/me/notifications", Some(&body)).await {
                Ok(()) => state.success(tu("ui-saved")),
                Err(e) => state.error(&e),
            }
        });
    };

    view! {
        {move || match data.get() {
            None => view! { <div class="panel"><Skeleton lines=4 /></div> }.into_any(),
            Some(n) if n.channels.is_empty() => view! {
                <div class="panel">
                    <Empty icon_name="bell" title=Signal::derive(|| t("ui-notif-no-channel")) hint=Signal::derive(|| t("ui-notif-no-channel-hint")) />
                </div>
            }
                .into_any(),
            Some(n) => {
                let mut kinds: Vec<String> = n.channels.iter().map(|c| c.address_kind.clone()).filter(|k| k != "none" && !k.is_empty()).collect();
                kinds.sort();
                kinds.dedup();
                let channels = n.channels.clone();
                let events = n.events.clone();
                view! {
                    <form class="panel" on:submit=save>
                        <h2>{tr("ui-notif-contacts")}</h2>
                        <p class="muted">{tr("ui-notif-contacts-hint")}</p>
                        <div class="grid2">
                            {kinds.into_iter().map(|kind| {
                                let k = StoredValue::new(kind.clone());
                                let input_type = match kind.as_str() { "email" => "email", "phone" => "tel", _ => "text" };
                                view! {
                                    <label class="field">
                                        <span class="field-label">{move || t(&format!("notify-address-{}", k.get_value()))}</span>
                                        <input type=input_type name=format!("contact-{kind}")
                                            prop:value=move || contacts.with(|c| c.get(&k.get_value()).cloned().unwrap_or_default())
                                            on:input=move |e| contacts.update(|c| { c.insert(k.get_value(), event_target_value(&e)); }) />
                                    </label>
                                }
                            }).collect_view()}
                        </div>
                        <h2 style="margin-top:6px">{tr("ui-notif-matrix")}</h2>
                        <p class="muted">{tr("ui-notif-defaults")}</p>
                        <div class="table-wrap">
                            <table class="table">
                                <thead>
                                    <tr>
                                        <th>{tr("ui-notif-event")}</th>
                                        {channels.iter().map(|c| view! { <th class="center">{c.name.clone()}</th> }).collect_view()}
                                    </tr>
                                </thead>
                                <tbody>
                                    {events.into_iter().map(|ev| {
                                        let label_key = ev.label_key.clone();
                                        let chans = channels.clone();
                                        view! {
                                            <tr>
                                                <td>{move || t(&label_key)}</td>
                                                {chans.into_iter().map(|c| {
                                                    let key = StoredValue::new((ev.event.clone(), c.id.clone()));
                                                    let label = format!("{} — {}", ev.event, c.name);
                                                    view! {
                                                        <td class="center">
                                                            <input type="checkbox" aria-label=label
                                                                prop:checked=move || prefs.with(|p| p.contains(&key.get_value()))
                                                                on:change=move |e| {
                                                                    let on = event_target_checked(&e);
                                                                    prefs.update(|p| {
                                                                        if on { p.insert(key.get_value()); } else { p.remove(&key.get_value()); }
                                                                    });
                                                                } />
                                                        </td>
                                                    }
                                                }).collect_view()}
                                            </tr>
                                        }
                                    }).collect_view()}
                                </tbody>
                            </table>
                        </div>
                        <div class="row"><button class="btn primary" type="submit">{tr("ui-save")}</button></div>
                    </form>
                }
                    .into_any()
            }
        }}
    }
}

#[component]
fn Connected() -> impl IntoView {
    let state = app();
    let list = RwSignal::new(None::<Vec<Authorization>>);
    let load = move || {
        spawn_local(async move {
            match api::get::<Authorizations>("/me/authorizations").await {
                Ok(res) => list.set(Some(res.authorizations)),
                Err(e) => {
                    state.error(&e);
                    list.set(Some(Vec::new()));
                }
            }
        });
    };
    load();
    let revoke = move |id: String, name: String| {
        if !util::confirm(&i18n::tua("ui-ai-revoke-confirm", &[("name", &name)])) {
            return;
        }
        spawn_local(async move {
            match api::delete(&format!("/me/authorizations/{}", util::encode_query(&id))).await {
                Ok(()) => {
                    state.success(tu("ui-ai-revoked"));
                    state.auth_rev.update(|r| *r += 1);
                }
                Err(e) => state.error(&e),
            }
            load();
        });
    };
    let brain_name = move |id: &str| {
        state
            .brains
            .with(|b| b.iter().find(|x| x.id == id).map(|x| x.name.clone()))
            .unwrap_or_else(|| id.to_string())
    };
    // Local mode: the device itself is what AI clients connect to, at its
    // loopback address and, while a tunnel is open, at the tunnel's.
    let local_urls = move || {
        state.ai.with(|ai| {
            ai.as_ref().map(|ai| ai.url.iter().chain(ai.tunnel.url.iter()).cloned().collect::<Vec<_>>())
        })
    };
    let mcp_urls = move || match local_urls() {
        Some(urls) if state.is_local() => urls,
        _ => vec![format!("{}/mcp", state.server_address().trim_end_matches('/'))],
    };

    view! {
        <div class="panel">
            <h2>{tr("ui-connected-ais")}</h2>
            <p class="muted">{tr("ui-ais-explain")}</p>
            {move || match list.get() {
                None => view! { <Skeleton lines=3 /> }.into_any(),
                Some(l) if l.is_empty() => view! {
                    <p class="info-empty" data-empty="ais">{move || if state.is_local() { t("ui-ais-none-local") } else { t("ui-ais-none") }}</p>
                }
                    .into_any(),
                Some(l) => view! {
                    <div>
                        {l.into_iter().map(|a| {
                            let active = ai_is_active(&a, util::now());
                            let (id, name) = (a.id.clone(), a.client_name.clone());
                            let last = a.last_used;
                            let created = a.created_at;
                            let write = a.scope.contains("write");
                            view! {
                                <div class="grant-row" data-client=a.client_name.clone() style="align-items:flex-start;padding:10px 0">
                                    <span class="avatar ai" aria-hidden="true">{icon("sparkle")}</span>
                                    <div class="names">
                                        <span class="row" style="gap:6px">
                                            <strong class="ai-name">{a.client_name.clone()}</strong>
                                            {active.then(|| view! { <span class="pill accent"><span class="dot accent"></span>{tr("ui-ai-active")}</span> })}
                                            {(!write).then(|| view! { <span class="pill neutral">{tr("ui-level-read")}</span> })}
                                        </span>
                                        <small>
                                            {move || ta("ui-ai-connected-on", &[("when", &relative_time(state.now.get().max(created), created))])} " · "
                                            {move || match last.filter(|at| *at > 0) {
                                                Some(at) => ta("ui-ai-last-used", &[("when", &relative_time(state.now.get().max(at), at))]),
                                                None => t("ui-ai-never"),
                                            }}
                                        </small>
                                        <div class="chips" style="margin-top:6px">
                                            {a.restrictions.iter().map(|r| {
                                                let folder = if r.path.is_empty() { t("ui-whole-brain") } else { r.path.clone() };
                                                let level = r.level;
                                                view! {
                                                    <span class="pill neutral">
                                                        {icon("folder")}
                                                        {format!("{} / {}", brain_name(&r.brain_id), folder)}
                                                        " · " {move || t(level.label_key())}
                                                    </span>
                                                }
                                            }).collect_view()}
                                            {a.create_brains.then(|| view! {
                                                <span class="pill neutral">{icon("plus")} {tr("ui-ai-create-brains")}</span>
                                            })}
                                        </div>
                                    </div>
                                    <button class="btn danger small" type="button" on:click=move |_| revoke(id.clone(), name.clone())>{tr("ui-revoke")}</button>
                                </div>
                            }
                        }).collect_view()}
                    </div>
                }
                    .into_any(),
            }}
        </div>
        <div class="panel">
            <h2>{tr("ui-ais-how")}</h2>
            <p class="muted">{move || if state.is_local() { t("ui-ai-how") } else { t("ui-ais-how-text") }}</p>
            {move || mcp_urls().into_iter().map(|url| view! { <CopyField value=url /> }).collect_view()}
        </div>
    }
}

#[component]
fn Appearance() -> impl IntoView {
    let state = app();
    let card = move |theme: Theme, label: &'static str, colors: [&'static str; 3]| {
        view! {
            <button class="theme-card" class:on=move || state.theme.get() == theme type="button"
                aria-pressed=move || if state.theme.get() == theme { "true" } else { "false" }
                data-theme-choice=theme.as_str()
                on:click=move |_| state.set_theme(theme)>
                <span class="theme-swatch" style=format!("background:{}", colors[0])>
                    <i style=format!("background:{}", colors[1])></i>
                    <i style=format!("background:{}", colors[1])></i>
                    <i style=format!("background:{}", colors[1])></i>
                </span>
                <span class="row">
                    <span class="dot" style=format!("background:{}", colors[2])></span>
                    {tr(label)}
                </span>
            </button>
        }
    };
    view! {
        <div class="panel">
            <h2>{tr("ui-theme")}</h2>
            <div class="theme-choice">
                {card(Theme::Dark, "ui-theme-dark", ["#0f0f10", "#1a1a1b", "#6cb6ff"])}
                {card(Theme::Light, "ui-theme-light", ["#efefec", "#ffffff", "#6cb6ff"])}
            </div>
            <p class="muted">{tr("ui-theme-hint")}</p>
        </div>
    }
}
