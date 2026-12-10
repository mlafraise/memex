//! Dialogs for file operations: new note, new folder, rename, move, delete, new brain.

use crate::api;
use crate::components::icons::icon;
use crate::components::share::ShareDialog;
use crate::components::ui::{Dialog, Field, FormError};
use crate::i18n::{t, ta, tr, tu};
use crate::logic::paths;
use crate::logic::tree;
use crate::logic::types::*;
use crate::pages::shell::active_path_untracked;
use crate::state::{app, nav, url_for, Modal};
use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

fn brain_api(slug: &str, rest: &str) -> String {
    format!("/brains/{}{rest}", paths::encode_segment(slug))
}

/// Renders the dialog requested through `state.modal`.
#[component]
pub fn ModalHost() -> impl IntoView {
    let state = app();
    move || {
        state.modal.get().map(|modal| match modal {
            Modal::NewNote { dir } => view! { <NewEntry dir=dir folder=false /> }.into_any(),
            Modal::NewFolder { dir } => view! { <NewEntry dir=dir folder=true /> }.into_any(),
            Modal::Rename { path } => view! { <Rename path=path /> }.into_any(),
            Modal::Move { path } => view! { <MoveTo path=path /> }.into_any(),
            Modal::Delete { path } => view! { <Delete path=path /> }.into_any(),
            Modal::Share { path } => view! { <ShareDialog path=path /> }.into_any(),
            Modal::Supersede { path } => view! { <Supersede path=path /> }.into_any(),
            Modal::NewBrain => view! { <NewBrain /> }.into_any(),
            Modal::Import { into } => {
                view! { <crate::components::import::ImportDialog into=into /> }.into_any()
            }
            Modal::EncryptBrain { slug, name } => view! { <EncryptBrain slug=slug name=name /> }.into_any(),
            Modal::RecoveryKey => view! { <RecoveryKeyDialog /> }.into_any(),
            Modal::RemoveSpace { space } => {
                view! { <crate::components::spaces::RemoveSpace space=space /> }.into_any()
            }
            Modal::MoveBrain { slug, name } => {
                view! { <crate::components::spaces::MoveBrain slug=slug name=name /> }.into_any()
            }
        })
    }
}

fn close() {
    app().modal.set(None);
}

fn valid_name(name: &str) -> bool {
    paths::valid_name(name)
}

fn dir_label(dir: &str) -> String {
    if dir.is_empty() {
        app().brain_untracked().map(|b| b.name).unwrap_or_else(|| "/".into())
    } else {
        dir.to_string()
    }
}

#[component]
fn NewEntry(dir: String, folder: bool) -> impl IntoView {
    let state = app();
    let name = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let dir = StoredValue::new(dir);
    let title = if folder { "ui-new-folder" } else { "ui-new-note" };

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        let typed = name.get_untracked();
        if !valid_name(&typed) {
            error.set(Some(tu("error-path-invalid")));
            return;
        }
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let slug = state.slug.get_untracked();
        let dir = dir.get_value();
        spawn_local(async move {
            let result = if folder {
                let path = paths::join(&dir, typed.trim());
                api::exec("POST", &brain_api(&slug, "/folders"), Some(&json!({ "path": path })))
                    .await
                    .map(|_| path)
            } else {
                let path = paths::join(&dir, &paths::note_file_name(&typed));
                api::write_text(&slug, &path, "", "mode=create").await.map(|_| path)
            };
            match result {
                Ok(path) => {
                    state.expand_to(&path);
                    if folder {
                        state.expanded.update(|s| {
                            s.insert(path.clone());
                        });
                    } else if paths::is_markdown(&path) {
                        state.set_edit_mode(true);
                    }
                    state.load_tree().await;
                    close();
                    nav(&url_for(&slug, &path));
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <Dialog title=Signal::derive(move || t(title)) on_close=move |_| close()>
            <form class="form" on:submit=submit>
                <p class="muted">{move || ta("ui-create-in", &[("folder", &dir_label(&dir.get_value()))])}</p>
                <Field label="ui-name" value=name name="entry-name" required=true />
                <FormError error=error />
                <div class="dialog-actions">
                    <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                    <button class="btn primary" type="submit" disabled=move || busy.get()>{tr("ui-create")}</button>
                </div>
            </form>
        </Dialog>
    }
}

/// Runs a move and follows the open note when it was inside what moved.
async fn do_move(from: String, to: String) -> Result<(), api::ApiError> {
    let state = app();
    let slug = state.slug.get_untracked();
    api::exec("POST", &brain_api(&slug, "/move"), Some(&json!({ "from": from, "to": to }))).await?;
    let active = active_path_untracked();
    state.path_moved(&from, &to);
    state.load_tree().await;
    if !active.is_empty() && paths::is_within(&active, &from) {
        nav(&url_for(&slug, &format!("{to}{}", &active[from.len()..])));
    }
    Ok(())
}

#[component]
fn Rename(path: String) -> impl IntoView {
    let state = app();
    let is_note =
        !state.entry_untracked(&path).map(|e| e.is_dir).unwrap_or(false) && paths::is_markdown(&path);
    let shown =
        if is_note { paths::title_of(&path).to_string() } else { paths::file_name(&path).to_string() };
    let name = RwSignal::new(shown);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let path = StoredValue::new(path);

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        let typed = name.get_untracked();
        if !valid_name(&typed) {
            error.set(Some(tu("error-path-invalid")));
            return;
        }
        let from = path.get_value();
        let new_name = if is_note { paths::note_file_name(&typed) } else { typed.trim().to_string() };
        let to = paths::join(paths::parent(&from), &new_name);
        if to == from {
            close();
            return;
        }
        busy.set(true);
        spawn_local(async move {
            match do_move(from, to).await {
                Ok(()) => close(),
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <Dialog title=Signal::derive(|| t("ui-rename")) on_close=move |_| close()>
            <form class="form" on:submit=submit>
                <Field label="ui-name" value=name name="entry-name" required=true />
                <FormError error=error />
                <div class="dialog-actions">
                    <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                    <button class="btn primary" type="submit" disabled=move || busy.get()>{tr("ui-rename")}</button>
                </div>
            </form>
        </Dialog>
    }
}

#[component]
fn MoveTo(path: String) -> impl IntoView {
    let state = app();
    let filter = RwSignal::new(String::new());
    let chosen = RwSignal::new(None::<String>);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let path = StoredValue::new(path);

    // Folders that can receive the entry: writable, and not inside itself.
    let targets = Memo::new(move |_| {
        let from = path.get_value();
        let current = paths::parent(&from).to_string();
        let mut list: Vec<String> = Vec::new();
        if state.dir_level("").can_write() && !current.is_empty() {
            list.push(String::new());
        }
        state.tree.with(|t| {
            for e in t.iter().filter(|e| e.is_dir && e.level.can_write()) {
                if e.path != current && !paths::is_within(&e.path, &from) {
                    list.push(e.path.clone());
                }
            }
        });
        list
    });

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        let Some(dir) = chosen.get_untracked() else { return };
        let from = path.get_value();
        let to = paths::join(&dir, paths::file_name(&from));
        busy.set(true);
        spawn_local(async move {
            match do_move(from, to).await {
                Ok(()) => close(),
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <Dialog title=Signal::derive(move || ta("ui-move-title", &[("name", paths::file_name(&path.get_value()))])) on_close=move |_| close()>
            <form class="form" on:submit=submit>
                <input type="search" placeholder=tr("ui-filter-folders") aria-label=tr("ui-filter-folders") bind:value=filter />
                <div class="list" role="listbox" aria-label=tr("ui-move-to") style="max-height:40vh;overflow:auto">
                    {move || {
                        let needle = filter.get().to_lowercase();
                        let list: Vec<String> = targets.get().into_iter().filter(|d| needle.is_empty() || d.to_lowercase().contains(&needle)).collect();
                        if list.is_empty() {
                            return view! { <p class="info-empty" style="padding:12px 14px">{tr("ui-move-none")}</p> }.into_any();
                        }
                        list.into_iter()
                            .map(|dir| {
                                let label = if dir.is_empty() { dir_label("") } else { dir.clone() };
                                let d = StoredValue::new(dir);
                                view! {
                                    <button
                                        class="list-row"
                                        type="button"
                                        role="option"
                                        style="min-height:38px"
                                        aria-selected=move || if chosen.get() == Some(d.get_value()) { "true" } else { "false" }
                                        on:click=move |_| chosen.set(Some(d.get_value()))
                                    >
                                        <span class="folder-ico">{icon("folder")}</span>
                                        <span class="grow">{label}</span>
                                        <Show when=move || chosen.get() == Some(d.get_value())>
                                            <span class="meta" style="color:var(--accent-text)">{icon("check")}</span>
                                        </Show>
                                    </button>
                                }
                            })
                            .collect_view()
                            .into_any()
                    }}
                </div>
                <FormError error=error />
                <div class="dialog-actions">
                    <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                    <button class="btn primary" type="submit" disabled=move || busy.get() || chosen.get().is_none()>{tr("ui-move-here")}</button>
                </div>
            </form>
        </Dialog>
    }
}

/// Says which note replaces `path`: search then leaves the old one out
/// and its readers are pointed to the new one.
#[component]
fn Supersede(path: String) -> impl IntoView {
    let state = app();
    let filter = RwSignal::new(String::new());
    let chosen = RwSignal::new(None::<String>);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let path = StoredValue::new(path);

    let targets = Memo::new(move |_| {
        let from = path.get_value();
        state.tree.with(|t| {
            t.iter()
                .filter(|e| !e.is_dir && !e.archived && e.path != from && paths::is_markdown(&e.path))
                .map(|e| e.path.clone())
                .collect::<Vec<String>>()
        })
    });

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        let Some(by) = chosen.get_untracked() else { return };
        busy.set(true);
        let slug = state.slug.get_untracked();
        let body = json!({ "path": path.get_value(), "by": by });
        spawn_local(async move {
            match api::exec("POST", &brain_api(&slug, "/supersede"), Some(&body)).await {
                Ok(()) => {
                    state.success(tu("ui-toast-superseded"));
                    state.load_tree().await;
                    close();
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <Dialog title=Signal::derive(move || ta("ui-supersede-title", &[("name", paths::title_of(&path.get_value()))])) on_close=move |_| close()>
            <form class="form" data-dialog="supersede" on:submit=submit>
                <p class="muted" style="margin:0">{tr("ui-supersede-hint")}</p>
                <input type="search" placeholder=tr("ui-filter-notes") aria-label=tr("ui-filter-notes") bind:value=filter />
                <div class="list" role="listbox" aria-label=tr("ui-supersede") style="max-height:40vh;overflow:auto">
                    {move || {
                        let needle = filter.get().to_lowercase();
                        let list: Vec<String> = targets
                            .get()
                            .into_iter()
                            .filter(|p| needle.is_empty() || p.to_lowercase().contains(&needle))
                            .take(200)
                            .collect();
                        if list.is_empty() {
                            return view! { <p class="info-empty" style="padding:12px 14px">{tr("ui-supersede-none")}</p> }.into_any();
                        }
                        list.into_iter()
                            .map(|note| {
                                let title = paths::title_of(&note).to_string();
                                let dir = paths::parent(&note).to_string();
                                let n = StoredValue::new(note);
                                view! {
                                    <button
                                        class="list-row"
                                        type="button"
                                        role="option"
                                        style="min-height:38px"
                                        data-path=n.get_value()
                                        aria-selected=move || if chosen.get() == Some(n.get_value()) { "true" } else { "false" }
                                        on:click=move |_| chosen.set(Some(n.get_value()))
                                    >
                                        <span class="grow" style="display:flex;flex-direction:column;min-width:0;text-align:left">
                                            <span class="title">{title}</span>
                                            <span class="muted" style="font-size:12px">{dir}</span>
                                        </span>
                                        <Show when=move || chosen.get() == Some(n.get_value())>
                                            <span class="meta" style="color:var(--accent-text)">{icon("check")}</span>
                                        </Show>
                                    </button>
                                }
                            })
                            .collect_view()
                            .into_any()
                    }}
                </div>
                <FormError error=error />
                <div class="dialog-actions">
                    <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                    <button class="btn primary" type="submit" disabled=move || busy.get() || chosen.get().is_none()>{tr("ui-supersede-confirm")}</button>
                </div>
            </form>
        </Dialog>
    }
}

#[component]
fn Delete(path: String) -> impl IntoView {
    let state = app();
    let is_dir = state.entry_untracked(&path).map(|e| e.is_dir).unwrap_or(false);
    let count = state.tree.with_untracked(|t| tree::file_counts(t).get(&path).copied().unwrap_or(0));
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let path = StoredValue::new(path);

    let confirm = move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let slug = state.slug.get_untracked();
        let target = path.get_value();
        spawn_local(async move {
            match api::exec::<()>("DELETE", &api::file_path(&slug, &target), None).await {
                Ok(()) => {
                    let active = active_path_untracked();
                    state.path_deleted(&target);
                    state.load_tree().await;
                    close();
                    if !active.is_empty() && paths::is_within(&active, &target) {
                        nav(&url_for(&slug, paths::parent(&target)));
                    }
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <Dialog title=Signal::derive(move || ta("ui-delete-title", &[("name", paths::file_name(&path.get_value()))])) on_close=move |_| close()>
            <p>
                {move || {
                    if is_dir {
                        ta("ui-delete-folder-confirm", &[("n", &count.to_string())])
                    } else {
                        t("ui-delete-file-confirm")
                    }
                }}
            </p>
            <p class="muted">{tr("ui-delete-history-hint")}</p>
            <FormError error=error />
            <div class="dialog-actions">
                <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                <button class="btn danger" type="button" data-autofocus disabled=move || busy.get() on:click=confirm>{tr("ui-delete")}</button>
            </div>
        </Dialog>
    }
}

/// Shows the recovery key of the account, once, and records that it was
/// saved. The password is asked again: a session left open must not be
/// enough to replace the key that recovers an account.
#[component]
fn RecoveryKeySetup(on_done: Callback<()>) -> impl IntoView {
    let state = app();
    let password = RwSignal::new(String::new());
    let key = RwSignal::new(None::<String>);
    let saved = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);

    let show = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let body = json!({ "password": password.get_untracked() });
        spawn_local(async move {
            match api::send::<_, RecoveryKey>("POST", "/me/recovery-key", &body).await {
                Ok(res) => key.set(Some(res.recovery_key)),
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };
    let confirm = move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            match api::exec("POST", "/me/recovery-key/confirm", None::<&serde_json::Value>).await {
                Ok(()) => {
                    state.load_me().await;
                    on_done.run(());
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        {move || match key.get() {
            None => view! {
                <form class="form" data-form="recovery-password" on:submit=show>
                    <p class="muted">{tr("ui-recovery-intro")}</p>
                    <Field label="ui-current-password" value=password kind="password" autocomplete="current-password" name="recovery-password" required=true />
                    <FormError error=error />
                    <div class="dialog-actions">
                        <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                        <button class="btn primary" type="submit" disabled=move || busy.get()>{tr("ui-recovery-show")}</button>
                    </div>
                </form>
            }
                .into_any(),
            Some(shown) => view! {
                <div class="form" data-form="recovery-key">
                    <p class="notice warn">{tr("ui-recovery-warning")}</p>
                    <pre class="mono" data-recovery-key="" style="user-select:all;white-space:pre-wrap;word-break:break-all;font-size:15px">{shown}</pre>
                    <label class="check">
                        <input type="checkbox" name="recovery-saved" bind:checked=saved />
                        <span>{tr("ui-recovery-saved")}</span>
                    </label>
                    <FormError error=error />
                    <div class="dialog-actions">
                        <button class="btn primary" type="button" data-action="recovery-confirm" disabled=move || !saved.get() || busy.get() on:click=confirm>{tr("ui-continue")}</button>
                    </div>
                </div>
            }
                .into_any(),
        }}
    }
}

/// A new recovery key for the account, from the settings.
#[component]
fn RecoveryKeyDialog() -> impl IntoView {
    let state = app();
    let done = Callback::new(move |_| {
        state.success(tu("ui-recovery-done"));
        close();
    });
    view! {
        <Dialog title=Signal::derive(|| t("ui-recovery-title")) on_close=move |_| close()>
            <RecoveryKeySetup on_done=done />
        </Dialog>
    }
}

#[component]
fn NewBrain() -> impl IntoView {
    let state = app();
    let name = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let encryption = state.me_untracked().and_then(|m| m.encryption).filter(|e| e.offered());
    let offered = encryption.is_some();
    let unlocked = encryption.as_ref().is_some_and(|e| e.unlocked);
    let encrypted = RwSignal::new(unlocked && encryption.as_ref().is_some_and(|e| e.mode == "default"));
    // The recovery key comes first, the first time.
    let recovery = RwSignal::new(false);

    let create = move || {
        let typed = name.get_untracked().trim().to_string();
        busy.set(true);
        let body = json!({ "name": typed, "encrypted": encrypted.get_untracked() });
        spawn_local(async move {
            match api::send::<_, BrainEnvelope>("POST", "/brains", &body).await {
                Ok(res) => {
                    state.load_brains().await;
                    close();
                    nav(&url_for(&res.brain.slug, ""));
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };
    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        if name.get_untracked().trim().is_empty() || busy.get_untracked() {
            return;
        }
        let key_saved = state.me_untracked().and_then(|m| m.encryption).is_some_and(|e| e.recovery_key_saved);
        if encrypted.get_untracked() && !key_saved {
            recovery.set(true);
        } else {
            create();
        }
    };
    let after_recovery = Callback::new(move |_| {
        recovery.set(false);
        create();
    });

    view! {
        <Dialog title=Signal::derive(move || if recovery.get() { t("ui-recovery-title") } else { t("ui-new-brain") }) on_close=move |_| close()>
            <Show when=move || recovery.get()>
                <RecoveryKeySetup on_done=after_recovery />
            </Show>
            <form class="form" on:submit=submit style:display=move || if recovery.get() { "none" } else { "" }>
                <p class="muted">{tr("ui-new-brain-hint")}</p>
                <Field label="ui-brain-name" value=name name="brain-name" required=true />
                {offered.then(|| view! {
                    <label class="check">
                        <input type="checkbox" name="brain-encrypted" disabled=!unlocked bind:checked=encrypted />
                        <span>{tr("ui-brain-encrypt-option")}</span>
                    </label>
                    <p class="muted" style="font-size:12px">
                        {if unlocked { tr("ui-brain-encrypt-option-hint").into_any() } else { tr("ui-brain-encrypt-sign-in").into_any() }}
                    </p>
                })}
                <FormError error=error />
                <div class="dialog-actions">
                    <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                    <button class="btn primary" type="submit" disabled=move || busy.get()>{tr("ui-create")}</button>
                </div>
            </form>
        </Dialog>
    }
}

/// "Encrypt this brain": what it does and what it costs, then the
/// conversion, which has no way back.
#[component]
fn EncryptBrain(slug: String, name: String) -> impl IntoView {
    let state = app();
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let understood = RwSignal::new(false);
    let recovery = RwSignal::new(false);
    let slug = StoredValue::new(slug);

    let convert = move || {
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            match api::exec("POST", &brain_api(&slug.get_value(), "/encrypt"), None::<&serde_json::Value>)
                .await
            {
                Ok(()) => {
                    state.load_me().await;
                    state.load_brains().await;
                    state.success(tu("ui-brain-encrypted-done"));
                    close();
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };
    let start = move |_| {
        if busy.get_untracked() {
            return;
        }
        let key_saved = state.me_untracked().and_then(|m| m.encryption).is_some_and(|e| e.recovery_key_saved);
        if key_saved {
            convert();
        } else {
            recovery.set(true);
        }
    };
    let after_recovery = Callback::new(move |_| {
        recovery.set(false);
        convert();
    });

    view! {
        <Dialog title=Signal::derive(|| t("ui-brain-encrypt")) on_close=move |_| close()>
            <Show when=move || recovery.get()>
                <RecoveryKeySetup on_done=after_recovery />
            </Show>
            <div class="form" data-form="encrypt-brain" style:display=move || if recovery.get() { "none" } else { "" }>
                <p>{ta("ui-brain-encrypt-intro", &[("name", &name)])}</p>
                <ul class="muted">
                    <li>{tr("ui-brain-encrypt-point-access")}</li>
                    <li>{tr("ui-brain-encrypt-point-history")}</li>
                    <li>{tr("ui-brain-encrypt-point-ai")}</li>
                    <li>{tr("ui-brain-encrypt-point-password")}</li>
                    <li>{tr("ui-brain-encrypt-point-final")}</li>
                </ul>
                <label class="check">
                    <input type="checkbox" name="encrypt-understood" bind:checked=understood />
                    <span>{tr("ui-brain-encrypt-understood")}</span>
                </label>
                <Show when=move || busy.get()><p class="muted">{tr("ui-brain-encrypt-working")}</p></Show>
                <FormError error=error />
                <div class="dialog-actions">
                    <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                    <button class="btn primary" type="button" data-action="confirm-encrypt" disabled=move || !understood.get() || busy.get() on:click=start>
                        {tr("ui-brain-encrypt")}
                    </button>
                </div>
            </div>
        </Dialog>
    }
}
