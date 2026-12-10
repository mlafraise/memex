//! Members, invitations and instance administration.
//!
//! Admins get every tab. Members get a reduced "members & sharing" view:
//! the directory, the folders they share, and their own invitations.

use crate::api;
use crate::components::icons::icon;
use crate::components::ui::{Avatar, CopyField, Dialog, Empty, Field, FormError, LevelSelect, Skeleton};
use crate::i18n::{relative_time, t, ta, tr, tu, tua};
use crate::logic::paths;
use crate::logic::timefmt;
use crate::logic::types::*;
use crate::state::{app, Modal};
use crate::util;
use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Map, Value};

pub const ADMIN_TABS: [(&str, &str, &str); 8] = [
    ("members", "ui-admin-members", "users"),
    ("invitations", "ui-admin-invitations", "mail"),
    ("brains", "ui-brains", "brain"),
    ("notifications", "ui-admin-channels", "bell"),
    ("semantic", "ui-admin-semantic", "sparkle"),
    ("updates", "ui-admin-updates", "refresh"),
    ("settings", "ui-admin-instance", "settings"),
    ("audit", "ui-admin-audit", "audit"),
];

#[component]
pub fn Admin(tab: String) -> impl IntoView {
    let state = app();
    // The mode of the app may be learned after the page opened.
    let local = Memo::new(move |_| state.is_local());
    move || view! { <AdminPage tab=tab.clone() local=local.get() /> }
}

#[component]
fn AdminPage(tab: String, local: bool) -> impl IntoView {
    let state = app();
    let is_admin = state.me_untracked().map(|m| m.user.is_admin()).unwrap_or(false);
    let is_guest = state.me_untracked().map(|m| m.user.is_guest()).unwrap_or(true);
    // Local mode: nobody to invite or to share with; the brains of the
    // device are all there is to manage.
    let tabs: Vec<_> = ADMIN_TABS
        .iter()
        .filter(
            |t| if local { t.0 == "brains" } else { is_admin || matches!(t.0, "members" | "invitations") },
        )
        .collect();
    let fallback = if local { "brains" } else { "members" };
    let current = if tabs.iter().any(|t| t.0 == tab) { tab.clone() } else { fallback.to_string() };
    let body = if is_guest {
        view! { <Empty icon_name="lock" title=Signal::derive(|| t("error-forbidden")) /> }.into_any()
    } else {
        match current.as_str() {
            "invitations" => view! { <Invitations /> }.into_any(),
            "brains" => view! { <BrainsAdmin /> }.into_any(),
            "notifications" => view! { <Channels /> }.into_any(),
            "semantic" => view! { <crate::pages::semantic::Semantic /> }.into_any(),
            "updates" => view! { <Updates /> }.into_any(),
            "settings" => view! { <InstanceSettings /> }.into_any(),
            "audit" => view! { <AuditLog /> }.into_any(),
            _ => view! { <Members /> }.into_any(),
        }
    };
    view! {
        <section class="page wide">
            <Show when=move || state.mobile.get()>
                <div class="m-top" style="padding-left:0;padding-right:0">
                    <a class="back grow" href="/settings/more">{icon("chevron-left")}<span>{tr("ui-more")}</span></a>
                </div>
            </Show>
            <div class="page-head">
                <h1>{move || if local { t("ui-brains") } else if is_admin { t("ui-administration") } else { t("ui-members-sharing") }}</h1>
            </div>
            <crate::components::ui::NeedsConnection />
            <crate::components::spaces::SpaceNote />
            <nav class="subnav" aria-label=tr("ui-administration")>
                {tabs.into_iter().map(|(id, label, ico)| {
                    let active = current == *id;
                    view! {
                        <a href=format!("/admin/{id}") class:active=active aria-current=active.then_some("page")>{icon(ico)}{tr(label)}</a>
                    }
                }).collect_view()}
            </nav>
            {body}
        </section>
    }
}

fn role_label(role: &str) -> String {
    t(&format!("ui-role-{role}"))
}

// ----- members ---------------------------------------------------------------------

#[component]
fn Members() -> impl IntoView {
    let state = app();
    let is_admin = state.me_untracked().map(|m| m.user.is_admin()).unwrap_or(false);
    let my_id = state.me_untracked().map(|m| m.user.id).unwrap_or_default();
    // Where administrators do not open other people's brains, they do not
    // open their accounts either.
    let brains_private = state.me_untracked().map(|m| m.brains_private).unwrap_or(false);
    let users = RwSignal::new(None::<Vec<User>>);
    let reset_link = RwSignal::new(None::<(String, String)>);
    let deleting = RwSignal::new(None::<User>);
    let error = RwSignal::new(None::<String>);

    let load = move || {
        spawn_local(async move {
            match api::get::<Users>("/users").await {
                Ok(u) => users.set(Some(u.users)),
                Err(e) => {
                    state.error(&e);
                    users.set(Some(Vec::new()));
                }
            }
        });
    };
    load();

    let patch = move |id: String, body: Value| {
        spawn_local(async move {
            match api::send::<_, UserEnvelope>("PATCH", &format!("/users/{}", util::encode_query(&id)), &body)
                .await
            {
                Ok(_) => state.success(tu("ui-saved")),
                Err(e) => state.error(&e),
            }
            load();
        });
    };

    let make_reset = move |user: User| {
        spawn_local(async move {
            match api::post_empty::<UrlEnvelope>(&format!(
                "/users/{}/reset-link",
                util::encode_query(&user.id)
            ))
            .await
            {
                Ok(res) => reset_link.set(Some((user.name, res.url))),
                Err(e) => state.error(&e),
            }
        });
    };

    let confirm_delete = move |_| {
        let Some(user) = deleting.get_untracked() else { return };
        spawn_local(async move {
            match api::delete(&format!("/users/{}", util::encode_query(&user.id))).await {
                Ok(()) => {
                    deleting.set(None);
                    state.success(tu("ui-member-deleted"));
                }
                Err(e) => error.set(Some(e.text())),
            }
            load();
        });
    };

    view! {
        <div class="panel">
            <div class="row">
                <h2 class="grow">{tr("ui-admin-members")}</h2>
                <a class="btn" href="/admin/invitations">{icon("plus")}{tr("ui-invite-someone")}</a>
            </div>
            {move || match users.get() {
                None => view! { <Skeleton lines=4 /> }.into_any(),
                Some(list) => view! {
                    <div class="table-wrap">
                        <table class="table" data-table="members">
                            <thead>
                                <tr>
                                    <th>{tr("ui-name")}</th>
                                    <th>{tr("ui-role")}</th>
                                    {is_admin.then(|| view! { <th>{tr("ui-status")}</th><th class="hide-m">{tr("ui-member-usage")}</th><th class="hide-m">{tr("ui-member-since")}</th><th></th> })}
                                </tr>
                            </thead>
                            <tbody>
                                {list.into_iter().map(|u| {
                                    let me = u.id == my_id;
                                    let user = StoredValue::new(u.clone());
                                    let created = u.created_at;
                                    view! {
                                        <tr data-email=u.email.clone()>
                                            <td>
                                                <div class="who">
                                                    <Avatar name=u.name.clone() />
                                                    <div class="names">
                                                        <span>{u.name.clone()} {me.then(|| view! { " " <span class="faint">{tr("ui-you")}</span> })}</span>
                                                        <small>{u.email.clone()}</small>
                                                    </div>
                                                </div>
                                            </td>
                                            <td>
                                                {if is_admin && !me {
                                                    let role = u.role.clone();
                                                    view! {
                                                        <select class="select" aria-label=move || ta("ui-role-of", &[("name", &user.get_value().name)])
                                                            on:change=move |e| patch(user.get_value().id, json!({ "role": event_target_value(&e) }))>
                                                            {["admin", "member", "guest"].into_iter().map(|r| view! {
                                                                <option value=r selected=role == r>{move || role_label(r)}</option>
                                                            }).collect_view()}
                                                        </select>
                                                    }.into_any()
                                                } else {
                                                    let role = u.role.clone();
                                                    view! { <span class="pill neutral">{move || role_label(&role)}</span> }.into_any()
                                                }}
                                            </td>
                                            {is_admin.then(|| {
                                                let disabled = u.disabled;
                                                view! {
                                                    <td>
                                                        {if disabled {
                                                            view! { <span class="pill danger">{tr("ui-status-disabled")}</span> }.into_any()
                                                        } else if user.get_value().verified == Some(false) {
                                                            view! { <span class="pill neutral" data-status="unverified">{tr("ui-status-unverified")}</span> }.into_any()
                                                        } else {
                                                            view! { <span class="pill ok">{tr("ui-status-active")}</span> }.into_any()
                                                        }}
                                                    </td>
                                                    <td class="hide-m muted" data-cell="usage">
                                                        {move || ta("ui-member-usage-value", &[
                                                            ("n", &user.get_value().brains.unwrap_or(0).to_string()),
                                                            ("size", &paths::human_size(user.get_value().storage_bytes.unwrap_or(0))),
                                                        ])}
                                                    </td>
                                                    <td class="hide-m muted" title=timefmt::absolute(created, util::tz_offset())>
                                                        {move || relative_time(state.now.get().max(created), created)}
                                                    </td>
                                                    <td class="actions">
                                                        {(me || !brains_private).then(|| view! {
                                                            <button class="btn small" type="button" data-action="reset-link" on:click=move |_| make_reset(user.get_value())>
                                                                {tr("ui-member-reset-link")}
                                                            </button>
                                                        })}
                                                        {(!me).then(|| view! {
                                                            <button class="btn small" type="button" data-action="toggle-disabled"
                                                                on:click=move |_| patch(user.get_value().id, json!({ "disabled": !disabled }))>
                                                                {if disabled { tr("ui-member-enable").into_any() } else { tr("ui-member-disable").into_any() }}
                                                            </button>
                                                            <button class="btn small danger" type="button" data-action="delete" on:click=move |_| {
                                                                error.set(None);
                                                                deleting.set(Some(user.get_value()));
                                                            }>{tr("ui-delete")}</button>
                                                        })}
                                                    </td>
                                                }
                                            })}
                                        </tr>
                                    }
                                }).collect_view()}
                            </tbody>
                        </table>
                    </div>
                }
                    .into_any(),
            }}
        </div>
        <SharedFolders />
        {move || reset_link.get().map(|(name, url)| view! {
            <Dialog title=Signal::derive(|| t("ui-member-reset-link")) on_close=move |_| reset_link.set(None)>
                <p>{ta("ui-member-reset-explain", &[("name", &name)])}</p>
                <CopyField value=url />
            </Dialog>
        })}
        {move || deleting.get().map(|user| view! {
            <Dialog title=Signal::derive(move || ta("ui-delete-title", &[("name", &user.name)])) on_close=move |_| deleting.set(None)>
                <p>{tr("ui-member-delete-confirm")}</p>
                <FormError error=error />
                <div class="dialog-actions">
                    <button class="btn" type="button" on:click=move |_| deleting.set(None)>{tr("ui-cancel")}</button>
                    <button class="btn danger" type="button" data-autofocus on:click=confirm_delete>{tr("ui-delete")}</button>
                </div>
            </Dialog>
        })}
    }
}

/// Grants on the folders the user owns in the current brain.
#[component]
fn SharedFolders() -> impl IntoView {
    let state = app();
    let grants = RwSignal::new(None::<Vec<Grant>>);
    Effect::new(move |_| {
        let slug = state.slug.get();
        // Reload after the sharing dialog closes.
        state.modal.track();
        if slug.is_empty() {
            return;
        }
        spawn_local(async move {
            let res = api::get::<Grants>(&format!("/brains/{}/grants", paths::encode_segment(&slug))).await;
            grants.set(Some(res.map(|g| g.grants).unwrap_or_default()));
        });
    });
    let owns_root = move || state.dir_level("") >= Level::Owner;
    view! {
        <div class="panel">
            <div class="row">
                <h2 class="grow">{move || ta("ui-sharing-in", &[("brain", &state.brain().map(|b| b.name).unwrap_or_default())])}</h2>
                <Show when=owns_root>
                    <button class="btn" type="button" on:click=move |_| state.modal.set(Some(Modal::Share { path: String::new() }))>
                        {icon("share")}{tr("ui-share-brain")}
                    </button>
                </Show>
            </div>
            <p class="muted">{tr("ui-sharing-hint")}</p>
            {move || match grants.get() {
                None => view! { <Skeleton lines=2 /> }.into_any(),
                Some(list) if list.is_empty() => view! { <p class="info-empty">{tr("ui-sharing-none")}</p> }.into_any(),
                Some(list) => view! {
                    <div class="table-wrap">
                        <table class="table" data-table="grants">
                            <thead><tr><th>{tr("ui-folder")}</th><th>{tr("ui-name")}</th><th>{tr("ui-level")}</th><th></th></tr></thead>
                            <tbody>
                                {list.into_iter().map(|g| {
                                    let path = g.path.clone();
                                    let level = g.level;
                                    view! {
                                        <tr>
                                            <td>{if g.path.is_empty() { t("ui-whole-brain") } else { g.path.clone() }}</td>
                                            <td>{g.user_name.clone()} <span class="muted">" · " {g.user_email.clone()}</span></td>
                                            <td><span class="pill neutral">{move || t(level.label_key())}</span></td>
                                            <td class="actions">
                                                <button class="btn small" type="button" on:click=move |_| state.modal.set(Some(Modal::Share { path: path.clone() }))>
                                                    {tr("ui-manage")}
                                                </button>
                                            </td>
                                        </tr>
                                    }
                                }).collect_view()}
                            </tbody>
                        </table>
                    </div>
                }
                    .into_any(),
            }}
        </div>
    }
}

// ----- invitations -----------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
struct GrantRow {
    id: u32,
    brain: RwSignal<String>,
    path: RwSignal<String>,
    level: RwSignal<Level>,
}

#[component]
fn Invitations() -> impl IntoView {
    let state = app();
    let is_admin = state.me_untracked().map(|m| m.user.is_admin()).unwrap_or(false);
    let list = RwSignal::new(None::<Invitations>);
    // Where anyone can sign up, members invite guests into a folder;
    // member accounts come from the sign-up page.
    let guests_only =
        !is_admin && state.status.with_untracked(|s| s.as_ref().map(|s| s.registration).unwrap_or(false));
    let role = RwSignal::new(if guests_only { "guest" } else { "member" }.to_string());
    let email = RwSignal::new(String::new());
    let ttl = RwSignal::new("168".to_string());
    let max_uses = RwSignal::new("1".to_string());
    let send = RwSignal::new(false);
    let rows = RwSignal::new(Vec::<GrantRow>::new());
    let next_id = StoredValue::new(0u32);
    let created = RwSignal::new(None::<InvitationCreated>);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let can_email = RwSignal::new(false);
    // Folders of each brain (brain id -> folder paths the user owns).
    let folders = RwSignal::new(std::collections::HashMap::<String, Vec<String>>::new());

    let load = move || {
        spawn_local(async move {
            match api::get::<Invitations>("/invitations").await {
                Ok(i) => list.set(Some(i)),
                Err(e) => {
                    state.error(&e);
                    list.set(Some(Invitations::default()));
                }
            }
        });
    };
    load();
    spawn_local(async move {
        if let Ok(n) = api::get::<MyNotifications>("/me/notifications").await {
            can_email.set(n.channels.iter().any(|c| c.address_kind == "email"));
        }
    });

    let load_folders = move |brain_id: String| {
        if brain_id.is_empty() || folders.with_untracked(|f| f.contains_key(&brain_id)) {
            return;
        }
        spawn_local(async move {
            if let Ok(tree) =
                api::get::<Tree>(&format!("/brains/{}/tree", util::encode_query(&brain_id))).await
            {
                let dirs: Vec<String> = tree
                    .entries
                    .into_iter()
                    .filter(|e| e.is_dir && e.level >= Level::Owner)
                    .map(|e| e.path)
                    .collect();
                folders.update(|f| {
                    f.insert(brain_id, dirs);
                });
            }
        });
    };

    let add_row = move |_| {
        let first = state.brains.with_untracked(|b| b.first().map(|b| b.id.clone())).unwrap_or_default();
        load_folders(first.clone());
        let id = next_id.get_value();
        next_id.set_value(id + 1);
        rows.update(|r| {
            r.push(GrantRow {
                id,
                brain: RwSignal::new(first),
                path: RwSignal::new(String::new()),
                level: RwSignal::new(Level::Read),
            })
        });
    };

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let grants: Vec<Value> = rows
            .get_untracked()
            .iter()
            .filter(|r| !r.brain.get_untracked().is_empty())
            .map(|r| json!({ "brain_id": r.brain.get_untracked(), "path": r.path.get_untracked(), "level": r.level.get_untracked() }))
            .collect();
        let mail = email.get_untracked().trim().to_string();
        let mut body = json!({
            "role": role.get_untracked(),
            "grants": grants,
            "ttl_hours": ttl.get_untracked().parse::<i64>().unwrap_or(168),
            "max_uses": max_uses.get_untracked().parse::<i64>().unwrap_or(1).max(1),
        });
        if !mail.is_empty() {
            body["email"] = json!(mail);
            body["send"] = json!(send.get_untracked() && can_email.get_untracked());
        }
        spawn_local(async move {
            match api::send::<_, InvitationCreated>("POST", "/invitations", &body).await {
                Ok(res) => {
                    created.set(Some(res));
                    email.set(String::new());
                    rows.set(Vec::new());
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
            load();
        });
    };

    let revoke = move |id: String| {
        spawn_local(async move {
            if let Err(e) = api::delete(&format!("/invitations/{}", util::encode_query(&id))).await {
                state.error(&e);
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
    let send_possible = move || can_email.get() && !email.get().trim().is_empty();

    view! {
        <form class="panel" on:submit=submit data-form="invitation">
            <h2>{tr("ui-invite-someone")}</h2>
            <p class="muted">{tr("ui-invitation-hint")}</p>
            <div class="grid2">
                <label class="field">
                    <span class="field-label">{tr("ui-role")}</span>
                    <select class="select" style="width:100%" name="role" bind:value=role>
                        {is_admin.then(|| view! { <option value="admin">{move || role_label("admin")}</option> })}
                        {(!guests_only).then(|| view! { <option value="member" selected>{move || role_label("member")}</option> })}
                        <option value="guest" selected=guests_only>{move || role_label("guest")}</option>
                    </select>
                    <span class="field-hint">{move || t(&format!("ui-role-{}-hint", role.get()))}</span>
                </label>
                <Field label="ui-email-optional" value=email kind="email" name="email" />
                <label class="field">
                    <span class="field-label">{tr("ui-invitation-expiry")}</span>
                    <select class="select" style="width:100%" name="ttl" bind:value=ttl>
                        <option value="24">{move || ta("ui-days", &[("n", "1")])}</option>
                        <option value="168" selected>{move || ta("ui-days", &[("n", "7")])}</option>
                        <option value="720">{move || ta("ui-days", &[("n", "30")])}</option>
                    </select>
                </label>
                <Field label="ui-invitation-uses" value=max_uses kind="number" name="max_uses" />
            </div>
            <div class="stack" style="gap:8px">
                <h3>{tr("ui-invitation-grants")}</h3>
                <p class="muted" style="margin-top:-4px">{tr("ui-invitation-grants-hint")}</p>
                <For each=move || rows.get() key=|r| r.id let:row>
                    <div class="row wrap" data-grant-row>
                        <select class="select" aria-label=tr("ui-brain") on:change=move |e| {
                            let id = event_target_value(&e);
                            row.path.set(String::new());
                            load_folders(id.clone());
                            row.brain.set(id);
                        }>
                            {move || state.brains.get().into_iter().map(|b| {
                                let selected = row.brain.get_untracked() == b.id;
                                view! { <option value=b.id.clone() selected=selected>{b.name.clone()}</option> }
                            }).collect_view()}
                        </select>
                        <select class="select grow" aria-label=tr("ui-folder") on:change=move |e| row.path.set(event_target_value(&e))>
                            {move || {
                                let dirs = folders.with(|f| f.get(&row.brain.get()).cloned()).unwrap_or_default();
                                let current = row.path.get_untracked();
                                view! {
                                    <option value="" selected=current.is_empty()>{tr("ui-whole-brain")}</option>
                                    {dirs.into_iter().map(|d| {
                                        let selected = current == d;
                                        view! { <option value=d.clone() selected=selected>{d.clone()}</option> }
                                    }).collect_view()}
                                }
                            }}
                        </select>
                        <LevelSelect value=row.level options=vec![Level::Read, Level::Editor, Level::Owner] />
                        <button class="icon-btn" type="button" aria-label=tr("ui-remove") title=tr("ui-remove") on:click=move |_| rows.update(|r| r.retain(|x| x.id != row.id))>
                            {icon("x")}
                        </button>
                    </div>
                </For>
                <button class="btn small" type="button" style="align-self:flex-start" data-action="add-grant" on:click=add_row>
                    {icon("plus")}{tr("ui-invitation-add-grant")}
                </button>
            </div>
            <label class="check" class:disabled=move || !send_possible()>
                <input type="checkbox" name="send" disabled=move || !send_possible() bind:checked=send />
                <span>{tr("ui-invitation-send")}</span>
                <Show when=move || !can_email.get()>
                    <span class="faint">"— " {tr("ui-invitation-send-unavailable")}</span>
                </Show>
            </label>
            <FormError error=error />
            <div class="row"><button class="btn primary" type="submit" disabled=move || busy.get()>{tr("ui-invitation-create")}</button></div>
        </form>
        {move || created.get().map(|c| view! {
            <Dialog title=Signal::derive(|| t("ui-invitation-created")) on_close=move |_| created.set(None)>
                <p>{tr("ui-invitation-once")}</p>
                <div data-invitation-url=c.url.clone()><CopyField value=c.url.clone() /></div>
                {c.sent.then(|| view! { <p class="notice ok">{tr("ui-invite-sent")}</p> })}
                <div class="dialog-actions">
                    <button class="btn primary" type="button" on:click=move |_| created.set(None)>{tr("ui-done")}</button>
                </div>
            </Dialog>
        })}
        <div class="panel">
            <h2>{tr("ui-admin-invitations")}</h2>
            {move || match list.get() {
                None => view! { <Skeleton lines=3 /> }.into_any(),
                Some(inv) if inv.invitations.is_empty() => view! { <p class="info-empty">{tr("ui-invitation-none")}</p> }.into_any(),
                Some(inv) => {
                    let now = if inv.now > 0 { inv.now } else { util::now() };
                    view! {
                        <div class="table-wrap">
                            <table class="table" data-table="invitations">
                                <thead>
                                    <tr>
                                        <th>{tr("ui-role")}</th>
                                        <th>{tr("ui-email")}</th>
                                        <th class="hide-m">{tr("ui-invitation-grants")}</th>
                                        <th>{tr("ui-invitation-uses")}</th>
                                        <th>{tr("ui-status")}</th>
                                        <th></th>
                                    </tr>
                                </thead>
                                <tbody>
                                    {inv.invitations.into_iter().map(|i| {
                                        let expired = i.expires_at <= now;
                                        let used_up = i.uses >= i.max_uses;
                                        let live = !i.revoked && !expired && !used_up;
                                        let (class, key) = if i.revoked {
                                            ("pill danger", "ui-invitation-revoked")
                                        } else if used_up {
                                            ("pill neutral", "ui-invitation-used")
                                        } else if expired {
                                            ("pill neutral", "ui-invitation-expired")
                                        } else {
                                            ("pill ok", "ui-status-active")
                                        };
                                        let id = i.id.clone();
                                        let role = i.role.clone();
                                        let expires = i.expires_at;
                                        view! {
                                            <tr>
                                                <td>{move || role_label(&role)}</td>
                                                <td>{i.email.clone().unwrap_or_else(|| "—".into())}</td>
                                                <td class="hide-m">
                                                    <div class="chips">
                                                        {i.grants.iter().map(|g| {
                                                            let level = g.level;
                                                            let folder = if g.path.is_empty() { None } else { Some(g.path.clone()) };
                                                            let brain = brain_name(&g.brain_id);
                                                            view! {
                                                                <span class="pill neutral">
                                                                    {brain} {folder.map(|f| format!(" / {f}"))} " · " {move || t(level.label_key())}
                                                                </span>
                                                            }
                                                        }).collect_view()}
                                                    </div>
                                                </td>
                                                <td>{format!("{} / {}", i.uses, i.max_uses)}</td>
                                                <td>
                                                    <span class=class title=timefmt::absolute(expires, util::tz_offset())>{tr(key)}</span>
                                                </td>
                                                <td class="actions">
                                                    {live.then(|| view! {
                                                        <button class="btn small danger" type="button" on:click=move |_| revoke(id.clone())>{tr("ui-revoke")}</button>
                                                    })}
                                                </td>
                                            </tr>
                                        }
                                    }).collect_view()}
                                </tbody>
                            </table>
                        </div>
                    }
                        .into_any()
                }
            }}
        </div>
    }
}

// ----- brains ----------------------------------------------------------------------

/// The address of a brain as someone reported it: the bare address, or a
/// link to one of its pages (`https://host/b/<address>/Folder/note.md`).
fn brain_address(typed: &str) -> String {
    let typed = typed.trim();
    let tail = match typed.split_once("/b/") {
        Some((_, tail)) => tail,
        None => typed,
    };
    tail.split(['/', '?', '#']).next().unwrap_or_default().trim().to_string()
}

#[component]
fn BrainsAdmin() -> impl IntoView {
    let state = app();
    let renaming = RwSignal::new(None::<Brain>);
    let deleting = RwSignal::new(None::<Brain>);
    let name = RwSignal::new(String::new());
    let typed = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    // An administrator who does not see other people's brains can still
    // remove one, named by its address.
    let removes_unseen = state.me_untracked().map(|m| m.user.is_admin() && m.brains_private).unwrap_or(false);
    let lists_instance =
        !state.is_local() && state.me_untracked().map(|m| m.user.is_admin()).unwrap_or(false);
    let address = RwSignal::new(String::new());
    let removing = RwSignal::new(None::<String>);
    let ask_remove = move |e: SubmitEvent| {
        e.prevent_default();
        let wanted = brain_address(&address.get_untracked());
        if !wanted.is_empty() {
            error.set(None);
            removing.set(Some(wanted));
        }
    };
    let remove = move |_| {
        let Some(wanted) = removing.get_untracked() else { return };
        spawn_local(async move {
            match api::delete(&format!("/brains/{}", util::encode_query(&wanted))).await {
                Ok(()) => {
                    removing.set(None);
                    address.set(String::new());
                    state.success(tu("ui-brain-deleted"));
                    state.load_brains().await;
                }
                Err(e) => error.set(Some(e.text())),
            }
        });
    };

    let rename = move |e: SubmitEvent| {
        e.prevent_default();
        let Some(brain) = renaming.get_untracked() else { return };
        let body = json!({ "name": name.get_untracked().trim() });
        spawn_local(async move {
            match api::send::<_, Value>("PATCH", &format!("/brains/{}", util::encode_query(&brain.id)), &body)
                .await
            {
                Ok(_) => {
                    renaming.set(None);
                    state.load_brains().await;
                }
                Err(e) => error.set(Some(e.text())),
            }
        });
    };
    let delete = move |e: SubmitEvent| {
        e.prevent_default();
        let Some(brain) = deleting.get_untracked() else { return };
        if typed.get_untracked().trim() != brain.name {
            return;
        }
        spawn_local(async move {
            match api::delete(&format!("/brains/{}", util::encode_query(&brain.id))).await {
                Ok(()) => {
                    deleting.set(None);
                    state.success(tu("ui-brain-deleted"));
                    state.load_brains().await;
                }
                Err(e) => error.set(Some(e.text())),
            }
        });
    };

    view! {
        <div class="panel">
            <div class="row">
                <h2 class="grow">{tr("ui-brains")}</h2>
                <button class="btn" type="button" data-action="new-brain" on:click=move |_| state.modal.set(Some(Modal::NewBrain))>{icon("plus")}{tr("ui-new-brain")}</button>
            </div>
            <div class="table-wrap">
                <table class="table" data-table="brains">
                    <thead><tr><th>{tr("ui-name")}</th><th class="hide-m">{tr("ui-brain-id")}</th><th>{tr("ui-notes")}</th><th></th></tr></thead>
                    <tbody>
                        {move || state.brains.get().into_iter().map(|b| {
                            let brain = StoredValue::new(b.clone());
                            let owner = b.level >= Level::Owner;
                            // Offered to the owner of a clear brain, by a
                            // session that holds the account key.
                            let can_encrypt = owner
                                && !b.encrypted
                                && state.me().and_then(|m| m.encryption).is_some_and(|e| e.offered() && e.unlocked);
                            view! {
                                <tr data-brain=b.slug.clone()>
                                    <td><a href=crate::state::url_for(&b.slug, "")>{b.name.clone()}</a>{b.encrypted.then(|| view! { <span class="muted" data-badge="encrypted" title=t("ui-brain-encrypted") style="display:inline-grid;vertical-align:middle;margin-left:6px">{icon("lock")}</span> })}</td>
                                    <td class="hide-m mono muted">{b.slug.clone()}</td>
                                    <td>{b.file_count}</td>
                                    <td class="actions">
                                        {can_encrypt.then(|| view! {
                                            <button class="btn small" type="button" data-action="encrypt" on:click=move |_| {
                                                let b = brain.get_value();
                                                state.modal.set(Some(Modal::EncryptBrain { slug: b.slug, name: b.name }));
                                            }>{if b.converting { tr("ui-brain-encrypt-resume") } else { tr("ui-brain-encrypt") }}</button>
                                        })}
                                        {(owner && state.is_desktop_untracked()).then(|| view! {
                                            <button class="btn small" type="button" data-action="copy-brain" on:click=move |_| {
                                                let b = brain.get_value();
                                                state.modal.set(Some(Modal::MoveBrain { slug: b.slug, name: b.name }));
                                            }>{tr("ui-brain-copy")}</button>
                                        })}
                                        {owner.then(|| view! {
                                            <button class="btn small" type="button" data-action="rename" on:click=move |_| {
                                                error.set(None);
                                                name.set(brain.get_value().name);
                                                renaming.set(Some(brain.get_value()));
                                            }>{tr("ui-rename")}</button>
                                            <button class="btn small danger" type="button" data-action="delete" on:click=move |_| {
                                                error.set(None);
                                                typed.set(String::new());
                                                deleting.set(Some(brain.get_value()));
                                            }>{tr("ui-delete")}</button>
                                        })}
                                    </td>
                                </tr>
                            }
                        }).collect_view()}
                    </tbody>
                </table>
            </div>
        </div>
        {lists_instance.then(|| view! { <InstanceBrainsPanel /> })}
        {removes_unseen.then(|| view! {
            <div class="panel" data-panel="remove-brain">
                <h2>{tr("ui-admin-private-brains")}</h2>
                <p class="muted">{tr("ui-admin-private-brains-hint")}</p>
                <form class="form" data-form="remove-brain" on:submit=ask_remove>
                    <Field label="ui-admin-remove-brain-address" value=address name="brain-address" />
                    <p class="muted">{tr("ui-admin-remove-brain-hint")}</p>
                    <div class="row">
                        <button class="btn danger" type="submit" disabled=move || brain_address(&address.get()).is_empty()>
                            {tr("ui-brain-delete")}
                        </button>
                    </div>
                </form>
            </div>
        })}
        {move || removing.get().map(|wanted| view! {
            <Dialog title=Signal::derive(|| t("ui-brain-delete")) on_close=move |_| removing.set(None)>
                <p class="notice warn">{ta("ui-admin-remove-brain-confirm", &[("address", &wanted)])}</p>
                <FormError error=error />
                <div class="dialog-actions">
                    <button class="btn" type="button" on:click=move |_| removing.set(None)>{tr("ui-cancel")}</button>
                    <button class="btn danger" type="button" data-action="confirm-remove" on:click=remove>{tr("ui-brain-delete")}</button>
                </div>
            </Dialog>
        })}
        <Show when=move || renaming.get().is_some()>
            <Dialog title=Signal::derive(|| t("ui-brain-rename")) on_close=move |_| renaming.set(None)>
                <form class="form" on:submit=rename>
                    <Field label="ui-brain-name" value=name name="brain-name" required=true />
                    <p class="muted">{tr("ui-brain-rename-hint")}</p>
                    <FormError error=error />
                    <div class="dialog-actions">
                        <button class="btn" type="button" on:click=move |_| renaming.set(None)>{tr("ui-cancel")}</button>
                        <button class="btn primary" type="submit">{tr("ui-rename")}</button>
                    </div>
                </form>
            </Dialog>
        </Show>
        <Show when=move || deleting.get().is_some()>
            <Dialog title=Signal::derive(move || ta("ui-delete-title", &[("name", &deleting.get().map(|b| b.name).unwrap_or_default())])) on_close=move |_| deleting.set(None)>
                <form class="form" on:submit=delete>
                    <p class="notice warn">
                        {move || ta("ui-brain-delete-warning", &[("n", &deleting.get().map(|b| b.file_count).unwrap_or(0).to_string())])}
                    </p>
                    <Show when=move || state.is_local()>
                        <p class="muted" data-note="local-delete">{tr("ui-local-delete-hint")}</p>
                    </Show>
                    <label class="field">
                        <span class="field-label">{move || ta("ui-brain-delete-type", &[("name", &deleting.get().map(|b| b.name).unwrap_or_default())])}</span>
                        <input type="text" name="confirm-name" autocomplete="off" bind:value=typed />
                    </label>
                    <FormError error=error />
                    <div class="dialog-actions">
                        <button class="btn" type="button" on:click=move |_| deleting.set(None)>{tr("ui-cancel")}</button>
                        <button class="btn danger" type="submit" disabled=move || deleting.get().map(|b| b.name != typed.get().trim()).unwrap_or(true)>
                            {tr("ui-brain-delete")}
                        </button>
                    </div>
                </form>
            </Dialog>
        </Show>
    }
}

/// Every brain the instance hosts, for its administrators: name and
/// owners. Only the brains the server lets the caller open are links.
#[component]
fn InstanceBrainsPanel() -> impl IntoView {
    let state = app();
    let list = RwSignal::new(None::<Result<Vec<InstanceBrain>, String>>);
    Effect::new(move |_| {
        // The brains the caller opens change with the instance's.
        state.brains.track();
        spawn_local(async move {
            let res = api::get::<InstanceBrains>("/admin/brains").await;
            list.set(Some(res.map(|b| b.brains).map_err(|e| e.text())));
        });
    });
    view! {
        <div class="panel" data-panel="instance-brains">
            <h2>{tr("ui-admin-instance-brains")}</h2>
            <p class="muted">{tr("ui-admin-instance-brains-hint")}</p>
            {move || match list.get() {
                None => view! { <Skeleton lines=3 /> }.into_any(),
                Some(Err(e)) => view! { <p class="form-error" role="alert">{e}</p> }.into_any(),
                Some(Ok(brains)) if brains.is_empty() => view! { <p class="info-empty">{tr("ui-admin-instance-brains-none")}</p> }.into_any(),
                Some(Ok(brains)) => view! {
                    <div class="table-wrap">
                        <table class="table" data-table="instance-brains">
                            <thead><tr><th>{tr("ui-name")}</th><th>{tr("ui-admin-brain-owners")}</th><th></th></tr></thead>
                            <tbody>
                                {brains.into_iter().map(|b| {
                                    // What the caller may open is what the server lists for them.
                                    let open = state.brains.with(|mine| mine.iter().find(|m| m.id == b.id).map(|m| m.slug.clone()));
                                    view! {
                                        <tr data-instance-brain=b.id.clone()>
                                            <td>{match open {
                                                Some(slug) => view! { <a href=crate::state::url_for(&slug, "")>{b.name.clone()}</a> }.into_any(),
                                                None => view! { <span>{b.name.clone()}</span> }.into_any(),
                                            }}</td>
                                            <td data-cell="owners">
                                                {b.owners.iter().map(|o| view! {
                                                    <div>{o.name.clone()} <span class="muted">" · " {o.email.clone()}</span></div>
                                                }).collect_view()}
                                            </td>
                                            <td>{b.private.then(|| view! {
                                                <span class="pill neutral" data-badge="private" title=t("ui-admin-brain-private-hint")>{tr("ui-admin-brain-private")}</span>
                                            })}</td>
                                        </tr>
                                    }
                                }).collect_view()}
                            </tbody>
                        </table>
                    </div>
                }
                    .into_any(),
            }}
        </div>
    }
}

// ----- notification channels ---------------------------------------------------------

/// The channel being created (`id` empty) or edited.
#[derive(Clone, PartialEq)]
struct ChannelDraft {
    id: String,
    kind: String,
}

#[component]
fn Channels() -> impl IntoView {
    let state = app();
    let providers = RwSignal::new(Vec::<ProviderSpec>::new());
    let channels = RwSignal::new(None::<Vec<Channel>>);
    let draft = RwSignal::new(None::<ChannelDraft>);
    let name = RwSignal::new(String::new());
    let values = RwSignal::new(Map::<String, Value>::new());
    let error = RwSignal::new(None::<String>);
    // Result of the last test, per channel id: Ok(()) or the provider's error text.
    let tests = RwSignal::new(std::collections::HashMap::<String, Result<(), String>>::new());
    let testing = RwSignal::new(None::<String>);
    let test_to = RwSignal::new(String::new());

    let load = move || {
        spawn_local(async move {
            match api::get::<Channels>("/admin/notify/channels").await {
                Ok(c) => channels.set(Some(c.channels)),
                Err(e) => {
                    state.error(&e);
                    channels.set(Some(Vec::new()));
                }
            }
        });
    };
    load();
    spawn_local(async move {
        match api::get::<Providers>("/admin/notify/providers").await {
            Ok(p) => providers.set(p.providers),
            Err(e) => state.error(&e),
        }
    });

    let start_new = move |kind: String| {
        error.set(None);
        name.set(String::new());
        let mut initial = Map::new();
        if let Some(p) = providers.with_untracked(|ps| ps.iter().find(|p| p.kind == kind).cloned()) {
            for f in &p.fields {
                if let Some(first) = f.options.first() {
                    initial.insert(f.name.clone(), json!(first));
                }
            }
        }
        values.set(initial);
        draft.set(Some(ChannelDraft { id: String::new(), kind }));
    };
    let start_edit = move |c: Channel| {
        error.set(None);
        name.set(c.name.clone());
        values.set(c.config.as_object().cloned().unwrap_or_default());
        draft.set(Some(ChannelDraft { id: c.id, kind: c.kind }));
    };

    let save = move |e: SubmitEvent| {
        e.prevent_default();
        let Some(d) = draft.get_untracked() else { return };
        // `<field>_set` markers are for display only.
        let config: Map<String, Value> =
            values.get_untracked().into_iter().filter(|(k, _)| !k.ends_with("_set")).collect();
        let creating = d.id.is_empty();
        let body = if creating {
            json!({ "kind": d.kind, "name": name.get_untracked().trim(), "config": config })
        } else {
            json!({ "name": name.get_untracked().trim(), "config": config })
        };
        spawn_local(async move {
            let res = if creating {
                api::send::<_, Value>("POST", "/admin/notify/channels", &body).await
            } else {
                api::send::<_, Value>(
                    "PATCH",
                    &format!("/admin/notify/channels/{}", util::encode_query(&d.id)),
                    &body,
                )
                .await
            };
            match res {
                Ok(_) => {
                    draft.set(None);
                    state.success(tu("ui-saved"));
                    load();
                }
                Err(e) => error.set(Some(e.text())),
            }
        });
    };

    let toggle = move |c: Channel| {
        let body = json!({ "enabled": !c.enabled });
        spawn_local(async move {
            if let Err(e) = api::send::<_, Value>(
                "PATCH",
                &format!("/admin/notify/channels/{}", util::encode_query(&c.id)),
                &body,
            )
            .await
            {
                state.error(&e);
            }
            load();
        });
    };
    let remove = move |c: Channel| {
        if !util::confirm(&tua("ui-channel-delete-confirm", &[("name", &c.name)])) {
            return;
        }
        spawn_local(async move {
            if let Err(e) =
                api::delete(&format!("/admin/notify/channels/{}", util::encode_query(&c.id))).await
            {
                state.error(&e);
            }
            load();
        });
    };
    let test = move |c: Channel| {
        let to = test_to.get_untracked().trim().to_string();
        testing.set(Some(c.id.clone()));
        tests.update(|t| {
            t.remove(&c.id);
        });
        spawn_local(async move {
            let body = if to.is_empty() { json!({}) } else { json!({ "to": to }) };
            let res = api::send::<_, OkResult>(
                "POST",
                &format!("/admin/notify/channels/{}/test", util::encode_query(&c.id)),
                &body,
            )
            .await;
            let outcome = match res {
                Ok(r) if r.ok => Ok(()),
                Ok(r) => Err(r.error.unwrap_or_else(|| tu("error-channel-failed"))),
                Err(e) => Err(e.text()),
            };
            tests.update(|t| {
                t.insert(c.id, outcome);
            });
            testing.set(None);
        });
    };

    let provider_label = move |kind: &str| {
        providers
            .with(|ps| ps.iter().find(|p| p.kind == kind).map(|p| t(&p.label_key)))
            .unwrap_or_else(|| kind.to_string())
    };

    let field_view = move |f: FieldSpec, editing: bool| {
        let key = StoredValue::new(f.name.clone());
        let label_key = f.label_key.clone();
        let get = move || values.with(|v| v.get(&key.get_value()).cloned());
        let text = move || match get() {
            Some(Value::String(s)) => s,
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        let stored = editing
            && f.secret
            && values.with_untracked(|v| {
                v.get(&format!("{}_set", f.name)).and_then(Value::as_bool).unwrap_or(false)
            });
        let name_attr = format!("cfg-{}", f.name);
        let control = if !f.options.is_empty() {
            let options = f.options.clone();
            view! {
                <select class="select" style="width:100%" name=name_attr on:change=move |e| values.update(|v| { v.insert(key.get_value(), json!(event_target_value(&e))); })>
                    {options.into_iter().map(|o| {
                        let selected = text() == o;
                        view! { <option value=o.clone() selected=selected>{o.clone()}</option> }
                    }).collect_view()}
                </select>
            }
                .into_any()
        } else if f.kind == "bool" {
            view! {
                <input type="checkbox" name=name_attr
                    prop:checked=move || get().and_then(|v| v.as_bool()).unwrap_or(false)
                    on:change=move |e| values.update(|v| { v.insert(key.get_value(), json!(event_target_checked(&e))); }) />
            }
                .into_any()
        } else {
            let input_type = match f.kind.as_str() {
                "password" => "password",
                "number" => "number",
                "url" => "url",
                _ if f.secret => "password",
                _ => "text",
            };
            let number = f.kind == "number";
            let placeholder = if stored { t("ui-channel-secret-kept") } else { f.placeholder.clone() };
            view! {
                <input type=input_type name=name_attr placeholder=placeholder autocomplete="off"
                    required=f.required && !stored
                    prop:value=text
                    on:input=move |e| {
                        let raw = event_target_value(&e);
                        let value = if number { raw.parse::<i64>().map(|n| json!(n)).unwrap_or_else(|_| json!(raw)) } else { json!(raw) };
                        values.update(|v| { v.insert(key.get_value(), value); });
                    } />
            }
                .into_any()
        };
        view! {
            <label class="field">
                <span class="field-label">{move || t(&label_key)} {(!f.required).then(|| view! { " " <span class="faint">{tr("ui-optional")}</span> })}</span>
                {control}
            </label>
        }
    };

    view! {
        <div class="panel">
            <div class="row wrap">
                <h2 class="grow">{tr("ui-admin-channels")}</h2>
                <select class="select" aria-label=tr("ui-channel-add") data-action="add-channel" on:change=move |e| {
                    let kind = event_target_value(&e);
                    if !kind.is_empty() {
                        start_new(kind);
                    }
                    use wasm_bindgen::JsCast;
                    if let Some(sel) = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlSelectElement>().ok()) {
                        sel.set_value("");
                    }
                }>
                    <option value="">{tr("ui-channel-add")}</option>
                    {move || providers.get().into_iter().map(|p| {
                        let key = p.label_key.clone();
                        view! { <option value=p.kind.clone()>{move || t(&key)}</option> }
                    }).collect_view()}
                </select>
            </div>
            <p class="muted">{tr("ui-channels-hint")}</p>
            {move || match channels.get() {
                None => view! { <Skeleton lines=3 /> }.into_any(),
                Some(list) if list.is_empty() => view! { <p class="info-empty">{tr("ui-channels-none")}</p> }.into_any(),
                Some(list) => view! {
                    <div>
                        {list.into_iter().map(|c| {
                            let chan = StoredValue::new(c.clone());
                            let id = StoredValue::new(c.id.clone());
                            let needs_address = c.address_kind != "none" && c.address_kind != "email" && !c.address_kind.is_empty();
                            view! {
                                <div class="grant-row" data-channel=c.name.clone() style="flex-wrap:wrap;padding:10px 0">
                                    <div class="names">
                                        <span class="row" style="gap:6px">
                                            <strong>{c.name.clone()}</strong>
                                            {if c.enabled {
                                                view! { <span class="pill ok">{tr("ui-status-active")}</span> }.into_any()
                                            } else {
                                                view! { <span class="pill neutral">{tr("ui-status-disabled")}</span> }.into_any()
                                            }}
                                        </span>
                                        <small>{provider_label(&c.kind)}</small>
                                    </div>
                                    {needs_address.then(|| view! {
                                        <input type="text" style="width:170px" placeholder=move || t(&format!("notify-address-{}", chan.get_value().address_kind)) aria-label=tr("ui-channel-test-to") bind:value=test_to />
                                    })}
                                    <button class="btn small" type="button" data-action="test" disabled=move || testing.get() == Some(id.get_value()) on:click=move |_| test(chan.get_value())>
                                        {icon("send")}{tr("ui-channel-test")}
                                    </button>
                                    <button class="btn small" type="button" on:click=move |_| toggle(chan.get_value())>
                                        {if c.enabled { tr("ui-member-disable").into_any() } else { tr("ui-member-enable").into_any() }}
                                    </button>
                                    <button class="btn small" type="button" data-action="edit" on:click=move |_| start_edit(chan.get_value())>{tr("ui-edit")}</button>
                                    <button class="btn small danger" type="button" on:click=move |_| remove(chan.get_value())>{tr("ui-delete")}</button>
                                    {move || tests.with(|t| t.get(&id.get_value()).cloned()).map(|res| match res {
                                        Ok(()) => view! { <p class="notice ok" role="status" data-test="ok" style="flex-basis:100%">{tr("ui-channel-test-ok")}</p> }.into_any(),
                                        Err(message) => view! {
                                            <p class="form-error" role="alert" data-test="error" style="flex-basis:100%">
                                                {tr("ui-channel-test-failed")} " " <span class="mono">{message}</span>
                                            </p>
                                        }.into_any(),
                                    })}
                                </div>
                            }
                        }).collect_view()}
                    </div>
                }
                    .into_any(),
            }}
        </div>
        {move || draft.get().map(|d| {
            let provider = providers.with(|ps| ps.iter().find(|p| p.kind == d.kind).cloned()).unwrap_or_default();
            let editing = !d.id.is_empty();
            let label_key = provider.label_key.clone();
            view! {
                <Dialog title=Signal::derive(move || t(&label_key)) on_close=move |_| draft.set(None) wide=true>
                    <form class="form" on:submit=save data-form="channel">
                        <Field label="ui-channel-name" value=name name="channel-name" />
                        <div class="grid2">
                            {provider.fields.into_iter().map(|f| field_view(f, editing)).collect_view()}
                        </div>
                        <FormError error=error />
                        <div class="dialog-actions">
                            <button class="btn" type="button" on:click=move |_| draft.set(None)>{tr("ui-cancel")}</button>
                            <button class="btn primary" type="submit">{tr("ui-save")}</button>
                        </div>
                    </form>
                </Dialog>
            }
        })}
    }
}

// ----- updates ---------------------------------------------------------------------

#[component]
fn Updates() -> impl IntoView {
    let state = app();
    let status = RwSignal::new(None::<UpdateStatus>);
    let busy = RwSignal::new(false);
    let restarting = RwSignal::new(false);
    let apply_error = RwSignal::new(None::<String>);

    spawn_local(async move {
        match api::get::<UpdateStatus>("/admin/update").await {
            Ok(s) => status.set(Some(s)),
            Err(e) => {
                state.error(&e);
                status.set(Some(UpdateStatus::default()));
            }
        }
    });

    let check = move |_| {
        busy.set(true);
        spawn_local(async move {
            match api::post_empty::<UpdateStatus>("/admin/update/check").await {
                Ok(s) => status.set(Some(s)),
                Err(e) => state.error(&e),
            }
            busy.set(false);
        });
    };

    let set_mode = move |mode: String| {
        spawn_local(async move {
            match api::send::<_, AdminSettings>("PATCH", "/admin/settings", &json!({ "update_mode": mode }))
                .await
            {
                Ok(s) => {
                    status.update(|st| {
                        if let Some(st) = st {
                            st.mode = s.update_mode;
                        }
                    });
                    state.success(tu("ui-saved"));
                }
                Err(e) => state.error(&e),
            }
        });
    };

    let install = move |_| {
        let Some(Some(before)) = status.try_get_untracked().map(|s| s.map(|s| s.current)) else { return };
        if !util::confirm(&tu("ui-update-confirm")) {
            return;
        }
        busy.set(true);
        apply_error.set(None);
        spawn_local(async move {
            match api::post_empty::<OkResult>("/admin/update/apply").await {
                Ok(r) if r.ok => {
                    restarting.set(true);
                    // The server restarts: wait until it answers with another
                    // version (or comes back after having been down), then reload.
                    let mut was_down = false;
                    for _ in 0..150 {
                        util::sleep(2000).await;
                        match api::get_absolute::<Health>("/health").await {
                            Ok(h) if h.version != before || was_down => {
                                util::reload();
                                return;
                            }
                            Ok(_) => {}
                            Err(_) => was_down = true,
                        }
                    }
                    restarting.set(false);
                    apply_error.set(Some(tu("ui-update-timeout")));
                }
                Ok(r) => apply_error.set(Some(r.error.unwrap_or_else(|| tu("error-internal")))),
                Err(e) => apply_error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <div class="panel">
            <h2>{tr("ui-admin-updates")}</h2>
            {move || match status.get() {
                None => view! { <Skeleton lines=3 /> }.into_any(),
                Some(s) => {
                    let checked = s.last_checked;
                    let mode = s.mode.clone();
                    view! {
                        <dl class="kv">
                            <dt>{tr("ui-update-current")}</dt>
                            <dd class="mono" data-field="current">{s.current.clone()}</dd>
                            <dt>{tr("ui-update-latest")}</dt>
                            <dd>
                                <span class="mono">{s.latest.clone().unwrap_or_else(|| "—".into())}</span> " "
                                {if s.available {
                                    view! { <span class="pill accent">{tr("ui-update-available")}</span> }.into_any()
                                } else if s.latest.is_some() {
                                    view! { <span class="pill ok">{tr("ui-update-uptodate")}</span> }.into_any()
                                } else {
                                    ().into_any()
                                }}
                                {s.notes_url.clone().map(|u| view! { " " <a href=u target="_blank" rel="noopener noreferrer">{tr("ui-update-notes")}</a> })}
                            </dd>
                            <dt>{tr("ui-update-checked")}</dt>
                            <dd>{move || match checked {
                                Some(at) => relative_time(state.now.get().max(at), at),
                                None => t("ui-update-never"),
                            }}</dd>
                            <dt>{tr("ui-update-mode")}</dt>
                            <dd>
                                <select class="select" name="update-mode" aria-label=tr("ui-update-mode") on:change=move |e| set_mode(event_target_value(&e))>
                                    {["auto", "notify", "manual"].into_iter().map(|m| view! {
                                        <option value=m selected=mode == m>{move || t(&format!("ui-update-mode-{m}"))}</option>
                                    }).collect_view()}
                                </select>
                            </dd>
                        </dl>
                        {s.error.clone().map(|e| view! { <p class="form-error" role="alert">{e}</p> })}
                        {(!s.can_self_update).then(|| view! { <p class="notice">{tr("ui-update-manual-hint")}</p> })}
                        <div class="row">
                            <button class="btn" type="button" data-action="check" disabled=move || busy.get() on:click=check>{icon("refresh")}{tr("ui-update-check")}</button>
                            {(s.available && s.can_self_update).then(|| view! {
                                <button class="btn primary" type="button" disabled=move || busy.get() on:click=install>{tr("ui-update-install")}</button>
                            })}
                        </div>
                    }
                        .into_any()
                }
            }}
            <FormError error=apply_error />
            <Show when=move || restarting.get()>
                <p class="notice warn" role="status">{tr("ui-update-restarting")}</p>
            </Show>
        </div>
    }
}

// ----- instance settings -------------------------------------------------------------

#[component]
fn InstanceSettings() -> impl IntoView {
    let state = app();
    let loaded = RwSignal::new(None::<AdminSettings>);
    let name = RwSignal::new(String::new());
    let allow = RwSignal::new(false);
    let encryption = RwSignal::new(String::from("off"));
    let error = RwSignal::new(None::<String>);

    spawn_local(async move {
        match api::get::<AdminSettings>("/admin/settings").await {
            Ok(s) => {
                name.set(s.instance_name.clone());
                allow.set(s.allow_member_brains);
                if !s.brain_encryption.is_empty() {
                    encryption.set(s.brain_encryption.clone());
                }
                loaded.set(Some(s));
            }
            Err(e) => {
                state.error(&e);
                loaded.set(Some(AdminSettings::default()));
            }
        }
    });

    let save = move |e: SubmitEvent| {
        e.prevent_default();
        let body = json!({
            "instance_name": name.get_untracked().trim(),
            "allow_member_brains": allow.get_untracked(),
            "brain_encryption": encryption.get_untracked(),
        });
        spawn_local(async move {
            match api::send::<_, AdminSettings>("PATCH", "/admin/settings", &body).await {
                Ok(s) => {
                    error.set(None);
                    loaded.set(Some(s));
                    state.load_status().await;
                    state.success(tu("ui-saved"));
                }
                Err(e) => error.set(Some(e.text())),
            }
        });
    };

    view! {
        <form class="panel" on:submit=save data-form="instance">
            <h2>{tr("ui-admin-instance")}</h2>
            {move || match loaded.get() {
                None => view! { <Skeleton lines=3 /> }.into_any(),
                Some(s) => view! {
                    <div style="max-width:420px"><Field label="ui-instance-name" value=name name="instance_name" required=true /></div>
                    <label class="check">
                        <input type="checkbox" name="allow_member_brains" bind:checked=allow />
                        <span>{tr("ui-allow-member-brains")}</span>
                    </label>
                    <Show when=move || !state.is_desktop()>
                        <label class="field" style="max-width:420px">
                            <span class="field-label">{tr("ui-admin-brain-encryption")}</span>
                            <select name="brain_encryption" prop:value=move || encryption.get() on:change=move |e| encryption.set(event_target_value(&e))>
                                <option value="off">{tr("ui-admin-brain-encryption-off")}</option>
                                <option value="optional">{tr("ui-admin-brain-encryption-optional")}</option>
                                <option value="default">{tr("ui-admin-brain-encryption-default")}</option>
                            </select>
                            <span class="muted" style="font-size:12px">{tr("ui-admin-brain-encryption-hint")}</span>
                        </label>
                    </Show>
                    <dl class="kv">
                        <dt>{tr("ui-public-url")}</dt>
                        <dd>
                            <span class="mono">{s.public_url.clone()}</span>
                            <div class="muted" style="font-size:12px">
                                {if s.public_url_is_configured { tr("ui-public-url-configured").into_any() } else { tr("ui-public-url-detected").into_any() }}
                            </div>
                        </dd>
                    </dl>
                    <FormError error=error />
                    <div class="row"><button class="btn primary" type="submit">{tr("ui-save")}</button></div>
                }
                    .into_any(),
            }}
        </form>
        <HostingSettings allow_member_brains=allow />
        <SignInSettings />
    }
}

/// How many failed sign-ins are accepted, per client address and per
/// account, and over how long they are counted.
#[component]
fn SignInSettings() -> impl IntoView {
    let state = app();
    let loaded = RwSignal::new(false);
    let attempts = RwSignal::new(String::new());
    let account_attempts = RwSignal::new(String::new());
    let window = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);

    let show = move |s: &AdminSettings| {
        attempts.set(s.login_attempts.to_string());
        account_attempts.set(s.login_account_attempts.to_string());
        window.set(s.login_window_minutes.to_string());
        loaded.set(true);
    };
    spawn_local(async move {
        match api::get::<AdminSettings>("/admin/settings").await {
            Ok(s) => show(&s),
            Err(e) => state.error(&e),
        }
    });

    let save = move |e: SubmitEvent| {
        e.prevent_default();
        let number = |value: RwSignal<String>| value.get_untracked().trim().parse::<i64>().ok();
        let (Some(per_address), Some(per_account), Some(minutes)) =
            (number(attempts), number(account_attempts), number(window))
        else {
            error.set(Some(tu("ui-login-limit-invalid")));
            return;
        };
        let body = json!({
            "login_attempts": per_address,
            "login_account_attempts": per_account,
            "login_window_minutes": minutes,
        });
        spawn_local(async move {
            match api::send::<_, AdminSettings>("PATCH", "/admin/settings", &body).await {
                Ok(s) => {
                    error.set(None);
                    show(&s);
                    state.success(tu("ui-saved"));
                }
                // The server says a number is out of range in English only.
                Err(e) if e.code == "error-invalid" => error.set(Some(tu("ui-login-limit-invalid"))),
                Err(e) => error.set(Some(e.text())),
            }
        });
    };

    view! {
        <form class="panel" on:submit=save data-form="signin">
            <h2>{tr("ui-admin-signin")}</h2>
            <p class="muted">{tr("ui-admin-signin-hint")}</p>
            <Show when=move || loaded.get() fallback=|| view! { <Skeleton lines=2 /> }>
                <div class="grid2">
                    <Field label="ui-login-attempts" value=attempts kind="number" name="login_attempts" hint=Signal::derive(|| t("ui-login-attempts-hint")) />
                    <Field label="ui-login-account-attempts" value=account_attempts kind="number" name="login_account_attempts" hint=Signal::derive(|| t("ui-login-account-attempts-hint")) />
                    <Field label="ui-login-window" value=window kind="number" name="login_window_minutes" />
                </div>
                <FormError error=error />
                <div class="row"><button class="btn primary" type="submit">{tr("ui-save")}</button></div>
            </Show>
        </form>
    }
}

/// Settings of an instance that strangers can join: sign-ups, limits and
/// the links to the legal pages.
#[component]
fn HostingSettings(
    /// The switch of the form above: opening sign-ups turns it on.
    allow_member_brains: RwSignal<bool>,
) -> impl IntoView {
    let state = app();
    let loaded = RwSignal::new(None::<AdminSettings>);
    let registration = RwSignal::new("closed".to_string());
    let max_accounts = RwSignal::new(String::new());
    let max_brains = RwSignal::new(String::new());
    let max_storage = RwSignal::new(String::new());
    let terms = RwSignal::new(String::new());
    let privacy = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);

    let show = move |s: AdminSettings| {
        registration.set(if s.registration == "open" { "open" } else { "closed" }.to_string());
        max_accounts.set(s.max_accounts.to_string());
        max_brains.set(s.max_brains_per_member.to_string());
        max_storage.set(s.max_storage_mb_per_member.to_string());
        terms.set(s.terms_url.clone());
        privacy.set(s.privacy_url.clone());
        loaded.set(Some(s));
    };
    spawn_local(async move {
        match api::get::<AdminSettings>("/admin/settings").await {
            Ok(s) => show(s),
            Err(_) => loaded.set(Some(AdminSettings::default())),
        }
    });

    let save = move |e: SubmitEvent| {
        e.prevent_default();
        // An empty box is "no limit", like 0.
        let number = |value: RwSignal<String>| {
            let text = value.get_untracked();
            if text.trim().is_empty() {
                Some(0)
            } else {
                text.trim().parse::<i64>().ok()
            }
        };
        let (Some(accounts), Some(brains), Some(storage)) =
            (number(max_accounts), number(max_brains), number(max_storage))
        else {
            error.set(Some(tu("ui-limit-invalid")));
            return;
        };
        let body = json!({
            "registration": registration.get_untracked(),
            "max_accounts": accounts,
            "max_brains_per_member": brains,
            "max_storage_mb_per_member": storage,
            "terms_url": terms.get_untracked().trim(),
            "privacy_url": privacy.get_untracked().trim(),
        });
        spawn_local(async move {
            match api::send::<_, AdminSettings>("PATCH", "/admin/settings", &body).await {
                Ok(s) => {
                    error.set(None);
                    allow_member_brains.set(s.allow_member_brains);
                    show(s);
                    state.load_status().await;
                    state.success(tu("ui-saved"));
                }
                Err(e) => error.set(Some(e.text())),
            }
        });
    };

    view! {
        <form class="panel" on:submit=save data-form="hosting">
            <h2>{tr("ui-admin-hosting")}</h2>
            <p class="muted">{tr("ui-admin-hosting-hint")}</p>
            {move || match loaded.get() {
                None => view! { <Skeleton lines=4 /> }.into_any(),
                Some(s) => view! {
                    <label class="field" style="max-width:420px">
                        <span class="field-label">{tr("ui-registration")}</span>
                        <select class="select" style="width:100%" name="registration" bind:value=registration>
                            <option value="closed" selected=s.registration != "open">{tr("ui-registration-closed")}</option>
                            <option value="open" selected=s.registration == "open">{tr("ui-registration-open")}</option>
                        </select>
                        <span class="field-hint">{tr("ui-registration-hint")}</span>
                        <span class="field-hint" data-hint="admins">{tr("ui-registration-admins-hint")}</span>
                    </label>
                    {(!s.email_channel).then(|| view! {
                        <p class="notice warn" data-note="needs-email">
                            {tr("ui-registration-needs-email")} " "
                            <a href="/admin/notifications">{tr("ui-admin-channels")}</a>
                        </p>
                    })}
                    <div class="grid2">
                        <Field label="ui-max-accounts" value=max_accounts kind="number" name="max_accounts" />
                        <Field label="ui-max-brains" value=max_brains kind="number" name="max_brains_per_member" />
                        <Field label="ui-max-storage" value=max_storage kind="number" name="max_storage_mb_per_member" hint=Signal::derive(|| t("ui-limit-hint")) />
                    </div>
                    <div class="grid2">
                        <Field label="ui-terms-url" value=terms kind="url" name="terms_url" placeholder=Signal::derive(|| "https://".to_string()) />
                        <Field label="ui-privacy-url" value=privacy kind="url" name="privacy_url" placeholder=Signal::derive(|| "https://".to_string()) hint=Signal::derive(|| t("ui-legal-hint")) />
                    </div>
                    <FormError error=error />
                    <div class="row"><button class="btn primary" type="submit">{tr("ui-save")}</button></div>
                }
                    .into_any(),
            }}
        </form>
    }
}

// ----- audit log ---------------------------------------------------------------------

#[component]
fn AuditLog() -> impl IntoView {
    let state = app();
    let entries = RwSignal::new(Vec::<AuditEntry>::new());
    let loaded = RwSignal::new(false);
    let more = RwSignal::new(true);
    const PAGE: usize = 50;

    let load = move || {
        let before = entries.with_untracked(|e| e.last().map(|x| x.id));
        spawn_local(async move {
            let url = match before {
                Some(id) => format!("/admin/audit?limit={PAGE}&before={id}"),
                None => format!("/admin/audit?limit={PAGE}"),
            };
            match api::get::<Audit>(&url).await {
                Ok(a) => {
                    more.set(a.entries.len() == PAGE);
                    entries.update(|e| e.extend(a.entries));
                }
                Err(e) => {
                    state.error(&e);
                    more.set(false);
                }
            }
            loaded.set(true);
        });
    };
    load();

    view! {
        <div class="panel">
            <h2>{tr("ui-admin-audit")}</h2>
            <p class="muted">{tr("ui-audit-hint")}</p>
            <Show when=move || loaded.get() fallback=|| view! { <Skeleton lines=5 /> }>
                <Show when=move || entries.with(|e| !e.is_empty()) fallback=|| view! { <p class="info-empty">{tr("ui-audit-none")}</p> }>
                    <div class="table-wrap">
                        <table class="table" data-table="audit">
                            <thead>
                                <tr><th>{tr("ui-audit-when")}</th><th>{tr("ui-audit-who")}</th><th>{tr("ui-audit-action")}</th><th>{tr("ui-audit-target")}</th><th class="hide-m">{tr("ui-audit-detail")}</th></tr>
                            </thead>
                            <tbody>
                                <For each=move || entries.get() key=|e| e.id let:e>
                                    <tr>
                                        <td class="mono muted" style="white-space:nowrap">{timefmt::absolute(e.at, util::tz_offset())}</td>
                                        <td>
                                            {e.actor.clone()}
                                            {e.client.clone().filter(|c| !c.is_empty()).map(|c| view! { " " <span class="ai-name">"via " {c}</span> })}
                                        </td>
                                        <td class="mono">{e.action.clone()}</td>
                                        <td style="overflow-wrap:anywhere">{e.target.clone()}</td>
                                        <td class="hide-m muted" style="overflow-wrap:anywhere">{e.detail.clone()}</td>
                                    </tr>
                                </For>
                            </tbody>
                        </table>
                    </div>
                </Show>
                <Show when=move || more.get()>
                    <div class="row"><button class="btn" type="button" data-action="more" on:click=move |_| load()>{tr("ui-load-more")}</button></div>
                </Show>
            </Show>
        </div>
    }
}
