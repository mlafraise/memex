//! Settings: the API keys of the account (where the instance offers them).

use crate::api;
use crate::components::icons::icon;
use crate::components::ui::{CopyField, Field, FormError, Skeleton};
use crate::i18n::{self, relative_time, t, ta, tr, tu};
use crate::logic::types::*;
use crate::state::app;
use crate::util;
use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

/// Translation key of the explanation of a scope.
fn scope_label(scope: &str) -> &'static str {
    match scope {
        "notes:read" => "ui-scope-notes-read",
        "notes:write" => "ui-scope-notes-write",
        "invitations:create" => "ui-scope-invitations-create",
        "login-links:create" => "ui-scope-login-links-create",
        "webhooks:manage" => "ui-scope-webhooks-manage",
        _ => "ui-scope-other",
    }
}

#[component]
pub fn ApiKeys() -> impl IntoView {
    let state = app();
    let list = RwSignal::new(None::<ApiKeys>);
    let load = move || {
        spawn_local(async move {
            match api::get::<ApiKeys>("/api-keys").await {
                Ok(res) => list.set(Some(res)),
                Err(e) => {
                    state.error(&e);
                    list.set(Some(ApiKeys::default()));
                }
            }
        });
    };
    load();

    let name = RwSignal::new(String::new());
    let scopes = RwSignal::new(vec!["notes:read".to_string()]);
    let grants = RwSignal::new(Vec::<Restriction>::new());
    let grant_brain = RwSignal::new(String::new());
    let grant_path = RwSignal::new(String::new());
    let grant_level = RwSignal::new("read".to_string());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    // The key just made: shown once, gone when the page is left.
    let made = RwSignal::new(None::<String>);

    let brain_name = move |id: &str| {
        state
            .brains
            .with(|b| b.iter().find(|x| x.id == id).map(|x| x.name.clone()))
            .unwrap_or_else(|| id.to_string())
    };
    let add_grant = move |_| {
        let brain_id = match grant_brain.get_untracked() {
            id if id.is_empty() => {
                state.brains.with_untracked(|b| b.first().map(|b| b.id.clone())).unwrap_or_default()
            }
            id => id,
        };
        if brain_id.is_empty() {
            return;
        }
        let path = grant_path.get_untracked().trim().trim_matches('/').to_string();
        let level = Level::parse(&grant_level.get_untracked());
        grants.update(|g| {
            g.retain(|r| !(r.brain_id == brain_id && r.path == path));
            g.push(Restriction { brain_id, path, level });
        });
        grant_path.set(String::new());
    };
    let create = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let body = json!({
            "name": name.get_untracked(),
            "scopes": scopes.get_untracked(),
            "grants": grants.get_untracked(),
        });
        spawn_local(async move {
            match api::send::<_, ApiKey>("POST", "/api-keys", &body).await {
                Ok(key) => {
                    made.set(key.key);
                    name.set(String::new());
                    grants.set(Vec::new());
                    load();
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };
    let revoke = move |id: String, name: String| {
        if !util::confirm(&i18n::tua("ui-api-key-revoke-confirm", &[("name", &name)])) {
            return;
        }
        spawn_local(async move {
            match api::delete(&format!("/api-keys/{}", util::encode_query(&id))).await {
                Ok(()) => state.success(tu("ui-api-key-revoked")),
                Err(e) => state.error(&e),
            }
            load();
        });
    };
    let grant_pill = move |r: &Restriction| {
        let folder = if r.path.is_empty() { t("ui-whole-brain") } else { r.path.clone() };
        format!("{} / {} · {}", brain_name(&r.brain_id), folder, t(r.level.label_key()))
    };

    view! {
        <div class="panel" data-panel="api-keys">
            <h2>{tr("ui-api-keys")}</h2>
            <p class="muted">{tr("ui-api-keys-explain")}</p>
            {move || made.get().map(|key| view! {
                <div class="notice warn" role="status" data-state="api-key-made">
                    <p><strong>{tr("ui-api-key-made")}</strong></p>
                    <CopyField value=key />
                </div>
            })}
            {move || match list.get() {
                None => view! { <Skeleton lines=2 /> }.into_any(),
                Some(l) if l.api_keys.is_empty() => view! { <p class="info-empty" data-empty="api-keys">{tr("ui-api-keys-none")}</p> }.into_any(),
                Some(l) => view! {
                    <div>
                        {l.api_keys.into_iter().map(|k| {
                            let (id, key_name) = (k.id.clone(), k.name.clone());
                            let (created, last) = (k.created_at, k.last_used_at);
                            view! {
                                <div class="grant-row" data-api-key=k.name.clone() style="align-items:flex-start;padding:10px 0">
                                    <span class="avatar" aria-hidden="true">{icon("lock")}</span>
                                    <div class="names">
                                        <strong>{k.name.clone()}</strong>
                                        <small>
                                            {move || ta("ui-ai-connected-on", &[("when", &relative_time(state.now.get().max(created), created))])} " · "
                                            {move || match last.filter(|at| *at > 0) {
                                                Some(at) => ta("ui-ai-last-used", &[("when", &relative_time(state.now.get().max(at), at))]),
                                                None => t("ui-ai-never"),
                                            }}
                                        </small>
                                        <div class="chips" style="margin-top:6px">
                                            {k.scopes.iter().map(|s| view! { <span class="pill accent">{s.clone()}</span> }).collect_view()}
                                            {k.grants.iter().map(|r| view! { <span class="pill neutral">{icon("folder")}{grant_pill(r)}</span> }).collect_view()}
                                        </div>
                                    </div>
                                    <button class="btn danger small" type="button" on:click=move |_| revoke(id.clone(), key_name.clone())>{tr("ui-revoke")}</button>
                                </div>
                            }
                        }).collect_view()}
                    </div>
                }
                    .into_any(),
            }}
        </div>
        <form class="panel" data-form="api-key" on:submit=create>
            <h2>{tr("ui-api-key-new")}</h2>
            <Field label="ui-api-key-name" value=name name="api-key-name" required=true />
            <fieldset class="field">
                <legend class="field-label">{tr("ui-api-key-scopes")}</legend>
                {move || {
                    let all = list.with(|l| l.as_ref().map(|l| l.scopes.clone()).unwrap_or_default());
                    all.into_iter().map(|scope| {
                        let (id, shown) = (scope.clone(), scope.clone());
                        let checked = scopes.with_untracked(|s| s.contains(&scope));
                        view! {
                            <label class="row" style="gap:8px;align-items:flex-start;margin:4px 0">
                                <input type="checkbox" name="scope" value=scope.clone() checked=checked on:change=move |e| {
                                    let on = event_target_checked(&e);
                                    scopes.update(|s| {
                                        s.retain(|x| *x != id);
                                        if on {
                                            s.push(id.clone());
                                        }
                                    });
                                } />
                                <span><code>{shown}</code> " " <span class="muted">{tr(scope_label(&scope))}</span></span>
                            </label>
                        }
                    }).collect_view()
                }}
            </fieldset>
            <fieldset class="field">
                <legend class="field-label">{tr("ui-api-key-folders")}</legend>
                <p class="muted" style="margin:0 0 6px">{tr("ui-api-key-folders-hint")}</p>
                <div class="chips">
                    {move || grants.get().into_iter().enumerate().map(|(i, r)| view! {
                        <span class="pill neutral">
                            {icon("folder")}{grant_pill(&r)}
                            <button class="icon-btn" type="button" aria-label=tr("ui-remove") on:click=move |_| grants.update(|g| { g.remove(i); })>{icon("x")}</button>
                        </span>
                    }).collect_view()}
                </div>
                <div class="row" style="gap:6px;flex-wrap:wrap;margin-top:6px">
                    <select class="select" name="grant-brain" aria-label=tr("ui-brain") on:change=move |e| grant_brain.set(event_target_value(&e))>
                        {move || state.brains.get().into_iter().filter(|b| !b.encrypted).map(|b| view! { <option value=b.id.clone()>{b.name.clone()}</option> }).collect_view()}
                    </select>
                    <input class="grow" type="text" name="grant-path" placeholder=tr("ui-api-key-folder-placeholder") aria-label=tr("ui-folder")
                        prop:value=move || grant_path.get() on:input=move |e| grant_path.set(event_target_value(&e)) />
                    <select class="select" name="grant-level" aria-label=tr("ui-level") on:change=move |e| grant_level.set(event_target_value(&e))>
                        <option value="read">{tr("ui-level-read")}</option>
                        <option value="editor">{tr("ui-level-editor")}</option>
                    </select>
                    <button class="btn small" type="button" data-action="add-grant" on:click=add_grant>{tr("ui-api-key-add-folder")}</button>
                </div>
            </fieldset>
            <FormError error=error />
            <button class="btn primary" type="submit" disabled=move || busy.get()>{tr("ui-api-key-create")}</button>
        </form>
    }
}
