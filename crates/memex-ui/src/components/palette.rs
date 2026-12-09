//! Command palette (Ctrl/Cmd+K): go to a note, full-text search, commands.

use crate::api;
use crate::components::explorer::{can_write_somewhere, default_dir};
use crate::components::icons::icon;
use crate::components::info::icon_for_path;
use crate::components::searchmode::{note_capability, search_path, ModeSwitch};
use crate::i18n::{self, t, ta, tr};
use crate::logic::fuzzy;
use crate::logic::paths;
use crate::logic::types::*;
use crate::pages::shell::active_path_untracked;
use crate::state::{app, nav, url_for, AppState, Modal};
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;

#[derive(Clone, PartialEq)]
enum Action {
    Go(String),
    Modal(Modal),
    Theme,
    Language(&'static str),
    EditMode,
    RightPanel,
    Explorer,
    SignOut,
    /// Desktop app: show another space.
    Space(String),
    /// Create the profile note of the open brain, then open it.
    CreateProfile,
}

#[derive(Clone, PartialEq)]
struct Item {
    section: &'static str,
    icon: &'static str,
    label: String,
    /// Character indices of `label` to emphasize.
    marks: Vec<usize>,
    detail: String,
    /// Search snippet (HTML from the API: escaped, with `<mark>`).
    snippet: Option<String>,
    action: Action,
}

fn command(icon: &'static str, label: String, action: Action) -> Item {
    Item {
        section: "ui-palette-commands",
        icon,
        label,
        marks: Vec::new(),
        detail: String::new(),
        snippet: None,
        action,
    }
}

fn commands(state: AppState) -> Vec<Item> {
    let slug = state.slug.get_untracked();
    let active = active_path_untracked();
    let mut out = Vec::new();
    if !slug.is_empty() {
        if can_write_somewhere(state) {
            let dir = default_dir(state, &active);
            out.push(command("note", t("ui-new-note"), Action::Modal(Modal::NewNote { dir: dir.clone() })));
            out.push(command("folder", t("ui-new-folder"), Action::Modal(Modal::NewFolder { dir })));
        }
        if state.entry_untracked(&active).map(|e| !e.is_dir).unwrap_or(false) {
            out.push(command(
                "history",
                t("ui-history-open"),
                Action::Go(crate::pages::history::history_url(&slug, &active, None, None)),
            ));
        }
        // The profile note is what connected assistants read first. It is
        // only ever created from here, when the user asks for it.
        if state.entry_untracked(paths::PROFILE_NOTE).is_some() {
            out.push(command("user", t("ui-profile-open"), Action::Go(url_for(&slug, paths::PROFILE_NOTE))));
        } else if state.dir_level_untracked("").can_write() {
            out.push(command("user", t("ui-profile-create"), Action::CreateProfile));
        }
        out.push(command("graph", t("ui-open-graph"), Action::Go(format!("{}/graph", url_for(&slug, "")))));
        out.push(command("search", t("ui-open-search"), Action::Go("/search".into())));
        out.push(command(
            "history",
            t("ui-activity"),
            Action::Go(format!("{}?view=activity", url_for(&slug, ""))),
        ));
        out.push(command(
            "archive",
            t("ui-to-sort"),
            Action::Go(format!("{}?view=to-sort", url_for(&slug, ""))),
        ));
    }
    out.push(command("eye", t("ui-toggle-edit"), Action::EditMode));
    out.push(command("sun", t("ui-toggle-theme"), Action::Theme));
    for (code, name) in memex_i18n::LANGS {
        if *code != i18n::locale_untracked() {
            out.push(command(
                "globe",
                ta("ui-switch-language", &[("language", name)]),
                Action::Language(code),
            ));
        }
    }
    // Desktop app with several spaces: brains are listed with the space
    // they belong to, and the other spaces are one command away.
    let (here, others) = state.desktop.with_untracked(|d| match d {
        Some(d) if d.spaces.len() > 1 => (
            d.current_space().map(|s| s.name.clone()).unwrap_or_default(),
            d.spaces.iter().filter(|s| Some(&s.id) != d.space.as_ref()).cloned().collect::<Vec<_>>(),
        ),
        _ => (String::new(), Vec::new()),
    });
    for b in state.brains.get_untracked() {
        if b.slug != slug {
            let mut item = command(
                "brain",
                ta("ui-switch-to-brain", &[("brain", &b.name)]),
                Action::Go(url_for(&b.slug, "")),
            );
            item.detail = here.clone();
            out.push(item);
        }
    }
    for space in others {
        let mut item = command(
            "layers",
            ta("ui-switch-to-space", &[("space", &space.name)]),
            Action::Space(space.id.clone()),
        );
        item.detail = space.account();
        out.push(item);
    }
    if state.is_desktop_untracked() {
        out.push(command("plus", t("ui-space-add"), Action::Go("/connect?add=1".into())));
    }
    if state.me_untracked().map(|m| m.can_create_brain).unwrap_or(false) {
        out.push(command("plus", t("ui-new-brain"), Action::Modal(Modal::NewBrain)));
    }
    out.push(command("panel", t("ui-toggle-details"), Action::RightPanel));
    out.push(command("sidebar", t("ui-toggle-explorer"), Action::Explorer));
    out.push(command("settings", t("ui-settings"), Action::Go("/settings/profile".into())));
    // Local mode: no server, so nobody to share with, no AI to connect
    // and nothing to sign out of.
    let local = state.is_local_untracked();
    if local {
        out.push(command("brain", t("ui-local-manage-brains"), Action::Go("/admin/brains".into())));
    } else {
        out.push(command("sparkle", t("ui-connected-ais"), Action::Go("/settings/connected".into())));
    }
    let guest = state.me_untracked().map(|m| m.user.is_guest()).unwrap_or(true);
    if !guest && !local {
        out.push(command("users", t("ui-members-sharing"), Action::Go("/admin/members".into())));
    }
    if state.me_untracked().map(|m| m.user.is_admin()).unwrap_or(false) {
        out.push(command("shield", t("ui-administration"), Action::Go("/admin/settings".into())));
    }
    if !local {
        out.push(command("logout", t("ui-sign-out"), Action::SignOut));
    }
    out
}

fn run(state: AppState, action: Action) {
    state.palette.set(false);
    match action {
        Action::Go(url) => nav(&url),
        Action::Modal(m) => state.modal.set(Some(m)),
        Action::Theme => state.toggle_theme(),
        Action::Language(code) => {
            i18n::set_locale(code);
            crate::pages::settings::save_locale(code);
        }
        Action::EditMode => state.set_edit_mode(!state.edit_mode.get_untracked()),
        Action::RightPanel => state.toggle_right(),
        Action::Explorer => state.toggle_explorer(),
        Action::SignOut => state.sign_out(),
        Action::Space(id) => crate::components::spaces::switch_space(id, "/"),
        Action::CreateProfile => spawn_local(create_profile(state)),
    }
}

/// Writes the profile note of the open brain with a starting text, and opens
/// it for editing. A note that appeared in the meantime is left as it is.
async fn create_profile(state: AppState) {
    let slug = state.slug.get_untracked();
    let text = format!("# {}\n\n{}\n", t("ui-profile-note-title"), t("ui-profile-note-hint"));
    match api::write_text(&slug, paths::PROFILE_NOTE, &text, "mode=create").await {
        Ok(_) => {
            state.set_edit_mode(true);
            state.load_tree().await;
            nav(&url_for(&slug, paths::PROFILE_NOTE));
        }
        Err(e) => state.error_text(e.text()),
    }
}

/// Label with the fuzzy-matched characters in bold.
fn marked(label: &str, marks: &[usize]) -> impl IntoView {
    let mut out = Vec::new();
    let mut plain = String::new();
    for (i, c) in label.chars().enumerate() {
        if marks.contains(&i) {
            if !plain.is_empty() {
                out.push(view! { <span>{std::mem::take(&mut plain)}</span> }.into_any());
            }
            out.push(view! { <b>{c.to_string()}</b> }.into_any());
        } else {
            plain.push(c);
        }
    }
    if !plain.is_empty() {
        out.push(view! { <span>{plain}</span> }.into_any());
    }
    out
}

#[component]
pub fn Palette() -> impl IntoView {
    let state = app();
    let query = RwSignal::new(String::new());
    let hits = RwSignal::new(Vec::<SearchHit>::new());
    let searching = RwSignal::new(false);
    let selected = RwSignal::new(0usize);
    let timer = StoredValue::new(0i32);

    // Full-text search, debounced.
    Effect::new(move |_| {
        let q = query.get();
        state.search_mode.track();
        util::clear_timeout(timer.get_value());
        let text = q.trim().to_string();
        if text.chars().count() < 2 || text.starts_with('>') {
            hits.set(Vec::new());
            searching.set(false);
            return;
        }
        searching.set(true);
        let id = util::set_timeout(
            move || {
                let slug = state.slug.get_untracked();
                spawn_local(async move {
                    let res = api::get::<SearchHits>(&search_path(&slug, &text, 8)).await;
                    if let Ok(h) = &res {
                        note_capability(h);
                    }
                    if query.try_get_untracked().map(|q| q.trim() == text).unwrap_or(false) {
                        hits.set(res.map(|h| h.hits).unwrap_or_default());
                        searching.set(false);
                    }
                });
            },
            180,
        );
        timer.set_value(id);
    });

    let items = Memo::new(move |_| {
        let q = query.get();
        let q = q.trim();
        let slug = state.slug.get_untracked();
        let mut out: Vec<Item> = Vec::new();
        let (commands_only, needle) = match q.strip_prefix('>') {
            Some(rest) => (true, rest.trim()),
            None => (false, q),
        };
        if !commands_only {
            let files: Vec<String> =
                state.tree.with(|t| t.iter().filter(|e| !e.is_dir).map(|e| e.path.clone()).collect());
            let ranked: Vec<(String, Vec<usize>)> = if needle.is_empty() {
                // Nothing typed yet: the open tabs, then the most recent notes.
                let mut recent: Vec<String> =
                    state.tabs.get_untracked().into_iter().rev().filter(|p| files.contains(p)).collect();
                let more: Vec<String> = state.tree.with(|t| {
                    crate::logic::tree::recent(t, "", 6).into_iter().map(|e| e.path.clone()).collect()
                });
                for p in more {
                    if !recent.contains(&p) {
                        recent.push(p);
                    }
                }
                recent.into_iter().take(6).map(|p| (p, Vec::new())).collect()
            } else {
                fuzzy::rank(needle, files.iter().map(String::as_str), 8)
                    .into_iter()
                    .map(|(p, pos)| (p.to_string(), pos))
                    .collect()
            };
            for (path, positions) in ranked {
                let dir = paths::parent(&path).to_string();
                let label = paths::title_of(&path).to_string();
                // Positions are relative to the whole path: shift them to the label.
                let offset = if dir.is_empty() { 0 } else { dir.chars().count() + 1 };
                let marks = positions.into_iter().filter(|p| *p >= offset).map(|p| p - offset).collect();
                out.push(Item {
                    section: "ui-palette-notes",
                    icon: icon_for_path(&path),
                    label,
                    marks,
                    detail: dir,
                    snippet: None,
                    action: Action::Go(url_for(&slug, &path)),
                });
            }
            for h in hits.get() {
                out.push(Item {
                    section: "ui-palette-search",
                    icon: "search",
                    label: if h.title.is_empty() {
                        paths::title_of(&h.path).to_string()
                    } else {
                        h.title.clone()
                    },
                    marks: Vec::new(),
                    detail: if crate::logic::search::by_meaning_only(h.match_kind.as_deref()) {
                        format!("{} · {}", t("ui-search-by-meaning"), paths::parent(&h.path))
                    } else {
                        paths::parent(&h.path).to_string()
                    },
                    snippet: Some(h.snippet.clone()),
                    action: Action::Go(url_for(&slug, &h.path)),
                });
            }
        }
        i18n::locale();
        out.extend(commands(state).into_iter().filter(|c| fuzzy::contains_folded(&c.label, needle)));
        out
    });

    Effect::new(move |_| {
        let n = items.with(|i| i.len());
        if selected.get_untracked() >= n {
            selected.set(n.saturating_sub(1));
        }
    });
    Effect::new(move |_| {
        query.track();
        selected.set(0);
    });

    let scroll_to_selected = move || {
        util::set_timeout(
            || {
                if let Some(el) =
                    util::document().and_then(|d| d.query_selector(".palette-item.sel").ok().flatten())
                {
                    let opts = web_sys::ScrollIntoViewOptions::new();
                    opts.set_block(web_sys::ScrollLogicalPosition::Nearest);
                    el.scroll_into_view_with_scroll_into_view_options(&opts);
                }
            },
            0,
        );
    };

    let on_key = move |e: web_sys::KeyboardEvent| {
        let n = items.with_untracked(|i| i.len());
        match e.key().as_str() {
            "ArrowDown" => {
                if n > 0 {
                    selected.update(|s| *s = (*s + 1) % n);
                    scroll_to_selected();
                }
            }
            "ArrowUp" => {
                if n > 0 {
                    selected.update(|s| *s = (*s + n - 1) % n);
                    scroll_to_selected();
                }
            }
            "Enter" => {
                let item = items.with_untracked(|i| i.get(selected.get_untracked()).cloned());
                if let Some(item) = item {
                    run(state, item.action);
                }
            }
            "Escape" => state.palette.set(false),
            _ => return,
        }
        e.prevent_default();
        e.stop_propagation();
    };

    util::set_timeout(|| util::focus_selector(".palette-input input"), 20);
    // Esc closes even when the focus is not in the input.
    let esc = window_event_listener(leptos::ev::keydown, move |e| {
        if e.key() == "Escape" {
            state.palette.set(false);
        }
    });
    on_cleanup(move || esc.remove());

    view! {
        <div class="overlay" on:mousedown=move |e| {
            if e.target() == e.current_target() {
                state.palette.set(false);
            }
        }>
            <div class="palette card" role="dialog" aria-modal="true" aria-label=tr("ui-palette")>
                <div class="palette-input">
                    {icon("search")}
                    <input
                        type="text"
                        role="combobox"
                        aria-expanded="true"
                        aria-controls="palette-list"
                        aria-autocomplete="list"
                        aria-label=tr("ui-palette")
                        placeholder=tr("ui-palette-placeholder")
                        autocomplete="off"
                        spellcheck="false"
                        bind:value=query
                        on:keydown=on_key
                    />
                </div>
                <div class="palette-list" id="palette-list" role="listbox" aria-label=tr("ui-palette-results")>
                    {move || {
                        let list = items.get();
                        if list.is_empty() {
                            return view! { <p class="info-empty" style="padding:14px 10px">{tr("ui-palette-empty")}</p> }.into_any();
                        }
                        let mut last_section = "";
                        list.into_iter()
                            .enumerate()
                            .map(|(i, item)| {
                                let header = (item.section != last_section).then(|| {
                                    last_section = item.section;
                                    view! { <div class="palette-section" role="presentation">{tr(item.section)}</div> }
                                });
                                let action = StoredValue::new(item.action.clone());
                                view! {
                                    {header}
                                    <button
                                        class="palette-item"
                                        class:sel=move || selected.get() == i
                                        type="button"
                                        role="option"
                                        aria-selected=move || if selected.get() == i { "true" } else { "false" }
                                        tabindex="-1"
                                        on:mousemove=move |_| {
                                            if selected.get_untracked() != i {
                                                selected.set(i);
                                            }
                                        }
                                        on:click=move |_| run(state, action.get_value())
                                    >
                                        {icon(item.icon)}
                                        {match item.snippet.clone() {
                                            Some(snippet) => view! {
                                                <span class="col">
                                                    <span class="label">{item.label.clone()}</span>
                                                    <span class="snippet" inner_html=snippet></span>
                                                </span>
                                            }
                                                .into_any(),
                                            None => view! { <span class="label">{marked(&item.label, &item.marks)}</span> }.into_any(),
                                        }}
                                        <span class="detail">{item.detail.clone()}</span>
                                    </button>
                                }
                            })
                            .collect_view()
                            .into_any()
                    }}
                    <Show when=move || searching.get()>
                        <p class="info-empty" style="padding:6px 10px">{tr("ui-searching")}</p>
                    </Show>
                </div>
                <div class="palette-modes"><ModeSwitch /></div>
                <div class="palette-foot" aria-hidden="true">
                    <span><kbd>"↑↓"</kbd> " " {tr("ui-palette-navigate")}</span>
                    <span><kbd>"↵"</kbd> " " {tr("ui-palette-open")}</span>
                    <span><kbd>">"</kbd> " " {tr("ui-palette-commands")}</span>
                    <span><kbd>"esc"</kbd> " " {tr("ui-close")}</span>
                </div>
            </div>
        </div>
    }
}
