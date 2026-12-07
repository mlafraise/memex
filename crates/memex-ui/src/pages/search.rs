//! Full-text search view.

use crate::api;
use crate::components::icons::icon;
use crate::components::searchmode::{note_capability, search_path, ModeSwitch};
use crate::components::ui::Empty;
use crate::i18n::{t, ta, tr};
use crate::logic::paths;
use crate::logic::search::{
    by_meaning_only, folder_param, folder_scope, mode_used, search_url, suggest_semantic, Mode,
};
use crate::logic::types::*;
use crate::state::{self, app, url_for};
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;

#[component]
pub fn SearchView() -> impl IntoView {
    let state = app();
    let initial = util::query_param(&state.route.get_untracked().1, "q").unwrap_or_default();
    let query = RwSignal::new(initial);
    let hits = RwSignal::new(None::<Vec<SearchHit>>);
    let busy = RwSignal::new(false);
    let timer = StoredValue::new(0i32);

    let include_archived = RwSignal::new(false);
    let used = RwSignal::new(Mode::Keyword);
    let retry = RwSignal::new(0u32);
    // The folder the search is limited to (empty: the whole brain). It
    // lives in the address: "Search in this folder" navigates here with
    // it, including while this page is already shown.
    let folder_of =
        |search: &str| folder_scope(&util::query_param(search, "folder").unwrap_or_default()).to_string();
    let folder = RwSignal::new(folder_of(&state.route.get_untracked().1));
    Effect::new(move |_| {
        let (path, search) = state.route.get();
        // Leaving the page must not look like removing the folder.
        if path.trim_end_matches('/') != "/search" {
            return;
        }
        let wanted = folder_of(&search);
        if folder.get_untracked() != wanted {
            folder.set(wanted);
        }
    });
    let clear_folder = move |_| {
        folder.set(String::new());
        state::nav_replace(&search_url(query.get_untracked().trim(), ""));
        util::focus_selector(".search-page input");
    };
    // A search still waiting for its delay must not bring a reader who
    // left back to this page.
    on_cleanup(move || {
        if let Some(id) = timer.try_get_value() {
            util::clear_timeout(id);
        }
    });
    Effect::new(move |_| {
        let q = query.get().trim().to_string();
        let slug = state.slug.get();
        state.search_mode.track();
        retry.track();
        let archived = include_archived.get();
        let within = folder.get();
        util::clear_timeout(timer.get_value());
        if q.is_empty() || slug.is_empty() {
            hits.set(None);
            busy.set(false);
            return;
        }
        busy.set(true);
        let id = util::set_timeout(
            move || {
                state::nav_replace(&search_url(&q, &within));
                spawn_local(async move {
                    let mut path = search_path(&slug, &q, 50);
                    if archived {
                        path.push_str("&include_archived=true");
                    }
                    if let Some(param) = folder_param(&within) {
                        path.push_str(&param);
                    }
                    let res = api::get::<SearchHits>(&path).await;
                    let current = query.try_get_untracked().is_some_and(|now| now.trim() == q)
                        && folder.try_get_untracked().is_some_and(|now| now == within);
                    if current {
                        match res {
                            Ok(h) => {
                                let first_answer = state.semantic.get_untracked().is_none();
                                note_capability(&h);
                                used.set(mode_used(h.mode.as_deref()));
                                // The capability was unknown, so no mode was sent: ask again
                                // in the chosen mode now that the server offers it.
                                if first_answer
                                    && h.semantic_available == Some(true)
                                    && state.search_mode.get_untracked() != mode_used(h.mode.as_deref())
                                {
                                    retry.update(|n| *n += 1);
                                }
                                hits.set(Some(h.hits))
                            }
                            Err(e) => {
                                state.error(&e);
                                hits.set(Some(Vec::new()));
                            }
                        }
                        busy.set(false);
                    }
                });
            },
            220,
        );
        timer.set_value(id);
    });

    util::set_timeout(|| util::focus_selector(".search-page input"), 30);

    view! {
        <section class="page search-page">
            <Show when=move || state.mobile.get()>
                <div class="m-top" style="padding-left:0;padding-right:0">
                    <a class="back grow" href=move || url_for(&state.slug.get(), "")>
                        {icon("chevron-left")}
                        <span>{move || state.brain().map(|b| b.name).unwrap_or_default()}</span>
                    </a>
                </div>
            </Show>
            <div class="page-head"><h1>{tr("ui-search")}</h1></div>
            <div class="searchbox" role="search">
                {icon("search")}
                <input type="search" placeholder=tr("ui-search-placeholder") aria-label=tr("ui-search") bind:value=query />
            </div>
            <Show when=move || !folder.get().is_empty()>
                <span class="scope-chip" data-scope="folder" title=move || ta("ui-search-folder-chip", &[("folder", &folder.get())])>
                    {icon("folder")}
                    <span class="sr-only">{move || ta("ui-search-folder-chip", &[("folder", &folder.get())])}</span>
                    <span class="name" aria-hidden="true">{move || folder.get()}</span>
                    <button
                        class="icon-btn small"
                        type="button"
                        data-action="clear-folder"
                        aria-label=tr("ui-search-folder-clear")
                        title=tr("ui-search-folder-clear")
                        on:click=clear_folder
                    >
                        {icon("x")}
                    </button>
                </span>
            </Show>
            <ModeSwitch />
            // A button, not a box: the search field is the only input of this page.
            <button
                class="btn small toggle"
                class:on=move || include_archived.get()
                type="button"
                data-action="include-archived"
                aria-pressed=move || if include_archived.get() { "true" } else { "false" }
                on:click=move |_| include_archived.update(|on| *on = !*on)
            >
                {icon("archive")}
                <span>{tr("ui-search-include-archived")}</span>
            </button>
            <p class="muted" role="status" style="min-height:1.5em">
                {move || {
                    if busy.get() {
                        t("ui-searching")
                    } else {
                        match hits.get() {
                            Some(h) => ta("ui-search-count", &[("n", &h.len().to_string())]),
                            None if !folder.get().is_empty() => ta("ui-search-folder-idle", &[("folder", &folder.get())]),
                            None => ta("ui-search-in", &[("brain", &state.brain().map(|b| b.name).unwrap_or_default())]),
                        }
                    }
                }}
            </p>
            {move || match hits.get() {
                None => ().into_any(),
                Some(list) if list.is_empty() => view! {
                    <Empty icon_name="search" title=Signal::derive(|| t("ui-search-none")) hint=Signal::derive(|| t("ui-search-none-hint"))>
                        <Show when=move || suggest_semantic(0, used.get(), state.semantic.get() == Some(true))>
                            <button class="btn" type="button" data-action="try-semantic" on:click=move |_| state.set_search_mode(Mode::Semantic)>
                                {tr("ui-search-try-semantic")}
                            </button>
                        </Show>
                    </Empty>
                }
                    .into_any(),
                Some(list) => view! {
                    <div class="list" data-list="hits">
                        {list.into_iter().map(|h| {
                            let title = if h.title.is_empty() { paths::title_of(&h.path).to_string() } else { h.title.clone() };
                            let archived = state.entry_untracked(&h.path).is_some_and(|e| e.archived);
                            view! {
                                <a class="hit" class:archived=archived href=url_for(&state.slug.get_untracked(), &h.path)>
                                    <span class="title">
                                        {title}
                                        {archived.then(|| view! { <span class="pill neutral" data-badge="archived">{tr("ui-archived")}</span> })}
                                        {by_meaning_only(h.match_kind.as_deref()).then(|| view! { <span class="pill accent meaning" data-badge="meaning">{tr("ui-search-by-meaning")}</span> })}
                                    </span>
                                    <span class="path">{h.path.clone()}</span>
                                    // The API returns an escaped snippet with <mark> around matches.
                                    <span class="snippet" inner_html=h.snippet.clone()></span>
                                </a>
                            }
                        }).collect_view()}
                    </div>
                }
                    .into_any(),
            }}
        </section>
    }
}
