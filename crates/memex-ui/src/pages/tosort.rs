//! "To sort": the notes of a brain nobody modified or read for a long
//! time. Archiving them is offered, never done for the user.

use crate::api;
use crate::components::icons::icon;
use crate::components::ui::{Empty, Skeleton};
use crate::i18n::{relative_time, t, ta, tr};
use crate::logic::paths;
use crate::logic::types::{ToSort, ToSortNote};
use crate::state::{app, url_for};
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::collections::BTreeSet;

#[component]
pub fn ToSortView() -> impl IntoView {
    let state = app();
    let found = RwSignal::new(None::<ToSort>);
    let picked = RwSignal::new(BTreeSet::<String>::new());
    Effect::new(move |_| {
        state.seq.track();
        let slug = state.slug.get();
        if slug.is_empty() {
            return;
        }
        spawn_local(async move {
            let url = format!("/brains/{}/to-sort", paths::encode_segment(&slug));
            match api::get::<ToSort>(&url).await {
                Ok(list) => {
                    // What was archived or deleted meanwhile is no longer picked.
                    picked.update(|set| set.retain(|p| list.notes.iter().any(|n| n.path == *p)));
                    found.set(Some(list));
                }
                Err(e) => {
                    state.error(&e);
                    found.set(Some(ToSort::default()));
                }
            }
        });
    });

    let writable = move || {
        found
            .with(|f| {
                f.as_ref()
                    .map(|f| f.notes.iter().filter(|n| n.level.can_write()).map(|n| n.path.clone()).collect())
            })
            .unwrap_or_else(Vec::new)
    };
    let archive_picked = move |_| {
        let paths: Vec<String> = picked.get_untracked().into_iter().collect();
        if !paths.is_empty() {
            picked.set(BTreeSet::new());
            state.archive_notes(paths, true);
        }
    };
    let row = move |note: ToSortNote| {
        let slug = state.slug.get_untracked();
        let can_write = note.level.can_write();
        let path = StoredValue::new(note.path.clone());
        let (updated_at, read_at, reads) = (note.updated_at, note.read_at, note.reads);
        view! {
            <div class="list-row sort-row" data-path=note.path.clone() style="min-height:44px">
                <input
                    type="checkbox"
                    name="pick"
                    disabled=!can_write
                    aria-label=ta("ui-to-sort-pick", &[("name", paths::title_of(&note.path))])
                    prop:checked=move || picked.with(|set| set.contains(&path.get_value()))
                    on:change=move |e| {
                        let on = event_target_checked(&e);
                        picked.update(|set| {
                            if on {
                                set.insert(path.get_value());
                            } else {
                                set.remove(&path.get_value());
                            }
                        });
                    }
                />
                <a class="grow" href=url_for(&slug, &note.path) style="display:flex;flex-direction:column;min-width:0;text-decoration:none;color:inherit">
                    <span class="title" style="font-weight:600">{paths::title_of(&note.path).to_string()}</span>
                    <span class="muted" style="font-size:12px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">{paths::parent(&note.path).to_string()}</span>
                </a>
                <span class="meta">
                    <span>{move || ta("ui-to-sort-modified", &[("when", &relative_time(state.now.get().max(updated_at), updated_at))])}</span>
                    <span>
                        "· "
                        {move || match read_at {
                            Some(at) => ta("ui-to-sort-read", &[("when", &relative_time(state.now.get().max(at), at)), ("n", &reads.to_string())]),
                            None => t("ui-to-sort-never-read"),
                        }}
                    </span>
                </span>
                {can_write.then(|| view! {
                    <button class="btn small" type="button" data-action="archive-one" on:click=move |_| state.archive_notes(vec![path.get_value()], true)>
                        {icon("archive")}
                        <span>{tr("ui-archive")}</span>
                    </button>
                })}
            </div>
        }
    };

    view! {
        <section class="folder to-sort">
            <Show when=move || state.mobile.get()>
                <div class="m-top" style="padding-left:0;padding-right:0">
                    <a class="back grow" href=move || url_for(&state.slug.get(), "")>
                        {icon("chevron-left")}
                        <span>{move || state.brain().map(|b| b.name).unwrap_or_default()}</span>
                    </a>
                </div>
            </Show>
            <div class="folder-title"><h1>{tr("ui-to-sort")}</h1></div>
            <p class="muted" data-hint="to-sort">
                {move || {
                    let (days, reads) = found.with(|f| f.as_ref().map(|f| (f.older_than_days, f.reads_recorded))).unwrap_or((180, true));
                    let key = if reads { "ui-to-sort-hint" } else { "ui-to-sort-hint-encrypted" };
                    ta(key, &[("days", &days.to_string())])
                }}
            </p>
            {move || match found.get() {
                None => view! { <Skeleton lines=6 /> }.into_any(),
                Some(list) if list.notes.is_empty() => view! { <Empty icon_name="archive" title=Signal::derive(|| t("ui-to-sort-none")) /> }.into_any(),
                Some(list) => {
                    let (shown, total) = (list.notes.len(), list.total);
                    view! {
                        <div class="sort-bar" role="toolbar">
                            <label class="check-line">
                                <input
                                    type="checkbox"
                                    name="pick-all"
                                    prop:checked=move || { let all = writable(); !all.is_empty() && picked.with(|set| all.iter().all(|p| set.contains(p))) }
                                    on:change=move |e| {
                                        if event_target_checked(&e) {
                                            picked.set(writable().into_iter().collect());
                                        } else {
                                            picked.set(BTreeSet::new());
                                        }
                                    }
                                />
                                <span>{tr("ui-select-all")}</span>
                            </label>
                            <span class="muted grow" role="status">
                                {move || ta("ui-to-sort-count", &[("n", &total.to_string()), ("picked", &picked.with(|set| set.len()).to_string())])}
                            </span>
                            <button class="btn primary small" type="button" data-action="archive-picked" disabled=move || picked.with(|set| set.is_empty()) on:click=archive_picked>
                                {icon("archive")}
                                <span>{move || ta("ui-archive-selected", &[("n", &picked.with(|set| set.len()).to_string())])}</span>
                            </button>
                        </div>
                        <div class="list" data-list="to-sort">
                            {list.notes.into_iter().map(row).collect_view()}
                        </div>
                        {(shown < total).then(|| view! { <p class="muted">{ta("ui-to-sort-more", &[("n", &(total - shown).to_string())])}</p> })}
                    }
                        .into_any()
                }
            }}
        </section>
    }
}
