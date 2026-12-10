//! The main area for one file: Markdown notes (reading view and editor),
//! viewers for other file types, and old versions.

use crate::api;
use crate::components::editor::Editor;
use crate::components::icons::icon;
use crate::components::ui::{Empty, Skeleton};
use crate::i18n::{t, ta, tr, tu, tua};
use crate::logic::archive::Shelved;
use crate::logic::frontmatter::{self, Display, FrontMatter};
use crate::logic::markdown::{self, RenderCtx};
use crate::logic::paths::{self, FileKind};
use crate::logic::wikilink::{self, Resolver};
use crate::realtime::{presence_key, PRESENCE_SECS};
use crate::state::{app, nav, url_for, ContextMenu, ToastKind};
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::cell::RefCell;
use wasm_bindgen::JsCast;

thread_local! {
    /// Heading to scroll to once the next note is rendered (`[[note#heading]]`).
    static PENDING_HEADING: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn scroll_to_heading(heading: &str) {
    let Some(doc) = util::document() else { return };
    // Headings carry an id derived from their text; older links may use the text as typed.
    if let Some(el) = doc.get_element_by_id(&markdown::heading_id(heading)) {
        el.scroll_into_view();
        return;
    }
    let Ok(list) = doc.query_selector_all(".md h1, .md h2, .md h3, .md h4, .md h5, .md h6") else { return };
    let wanted = heading.trim().to_lowercase();
    for i in 0..list.length() {
        let Some(el) = list.get(i).and_then(|n| n.dyn_into::<web_sys::Element>().ok()) else { continue };
        if el.text_content().unwrap_or_default().trim().to_lowercase() == wanted {
            el.scroll_into_view();
            return;
        }
    }
}

/// Breadcrumb (desktop) or back button (mobile), with tools on the right.
#[component]
fn FileHeader(path: String, children: Children) -> impl IntoView {
    let state = app();
    let slug = state.slug.get_untracked();
    let dir = paths::parent(&path).to_string();
    let back_label = if dir.is_empty() {
        state.brain_untracked().map(|b| b.name).unwrap_or_default()
    } else {
        paths::file_name(&dir).to_string()
    };
    let back_href = url_for(&slug, &dir);
    let mut crumbs = Vec::new();
    let mut acc = String::new();
    for seg in dir.split('/').filter(|s| !s.is_empty()) {
        acc = paths::join(&acc, seg);
        crumbs.push((seg.to_string(), url_for(&slug, &acc)));
    }
    let p = StoredValue::new(path);
    let more = move |e: web_sys::MouseEvent| {
        state.menu.set(Some(ContextMenu {
            x: e.client_x() - 180,
            y: e.client_y() + 12,
            path: p.get_value(),
            is_dir: false,
        }));
    };
    let tools = children();
    let info_open = RwSignal::new(false);
    view! {
        <Show when=move || info_open.get()>
            <crate::components::ui::Dialog title=Signal::derive(|| t("ui-details")) on_close=move |_| info_open.set(false)>
                <div class="sheet-cards" data-sheet="note-info" on:click=move |e| {
                    // Following a link closes the sheet.
                    let on_link = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).and_then(|el| el.closest("a").ok().flatten()).is_some();
                    if on_link {
                        info_open.set(false);
                    }
                }>
                    <crate::components::info::LinksCard path=Signal::derive(move || p.get_value()) />
                    <crate::components::info::HistoryCard path=Signal::derive(move || p.get_value()) />
                </div>
            </crate::components::ui::Dialog>
        </Show>
        <Show
            when=move || state.mobile.get()
            fallback={
                let crumbs = crumbs.clone();
                move || view! {
                    <nav class="breadcrumb" aria-label=tr("ui-breadcrumb")>
                        {crumbs.clone().into_iter().enumerate().map(|(i, (name, href))| view! {
                            {(i > 0).then(|| view! { <span class="sep">"/"</span> })}
                            <a href=href>{name}</a>
                        }).collect_view()}
                    </nav>
                }
            }
        >
            <a class="back grow" href=back_href.clone()>
                {icon("chevron-left")}
                <span>{back_label.clone()}</span>
            </a>
            <span class="m-top-title">{paths::title_of(&p.get_value()).to_string()}</span>
        </Show>
        <div class="note-tools">
            {tools}
            // Phones have no right column: links and history open in a sheet.
            <Show when=move || state.mobile.get()>
                <button class="icon-btn" type="button" aria-haspopup="dialog" aria-label=tr("ui-details") data-action="note-info" on:click=move |_| info_open.set(true)>
                    {icon("info")}
                </button>
            </Show>
            <button class="icon-btn" type="button" aria-haspopup="menu" aria-label=tr("ui-more-actions") title=tr("ui-more-actions") on:click=more>
                {icon("more")}
            </button>
        </div>
    }
}

fn head_class() -> &'static str {
    if app().mobile.get_untracked() {
        "m-top"
    } else {
        "note-head"
    }
}

#[component]
pub fn FileView(path: String) -> impl IntoView {
    crate::embed::tell("note:open", &app().slug.get_untracked(), &path, None);
    match paths::file_kind(&path) {
        FileKind::Markdown => view! { <NoteView path=path /> }.into_any(),
        _ => view! { <Viewer path=path /> }.into_any(),
    }
}

/// A path that does not exist: offer to create the note.
#[component]
pub fn MissingNote(path: String) -> impl IntoView {
    let state = app();
    let dir = paths::parent(&path).to_string();
    let can_create = paths::is_markdown(&path)
        && (dir.is_empty() || state.entry_untracked(&dir).is_some())
        && state.dir_level_untracked(&dir).can_write();
    let p = StoredValue::new(path);
    let create = move |_| {
        let slug = state.slug.get_untracked();
        let path = p.get_value();
        spawn_local(async move {
            match api::write_text(&slug, &path, "", "mode=create").await {
                Ok(_) => {
                    state.set_edit_mode(true);
                    state.load_tree().await;
                }
                Err(e) => state.error(&e),
            }
        });
    };
    view! {
        <Empty icon_name="note" title=Signal::derive(|| t("ui-note-missing")) hint=Signal::derive(move || p.get_value())>
            {can_create.then(|| view! { <button class="btn primary" type="button" on:click=create>{tr("ui-create-note")}</button> })}
            // Owners can still read the history of a path whose file is gone.
            <a class="btn" data-action="open-history" href=crate::pages::history::history_url(&state.slug.get_untracked(), &p.get_value(), None, None)>
                {tr("ui-history")}
            </a>
            <a class="btn" href=url_for(&state.slug.get_untracked(), "")>{tr("ui-go-home")}</a>
        </Empty>
    }
}

/// "Claude is writing…" — only from real signals: a change by someone else
/// on this note in the last minute.
#[component]
fn PresenceBadge(path: String) -> impl IntoView {
    let state = app();
    let p = StoredValue::new(path);
    let current = move || {
        let brain = state.brain()?;
        let now = state.now.get();
        state.presence.with(|map| {
            map.get(&presence_key(&brain.id, &p.get_value())).filter(|x| now - x.at < PRESENCE_SECS).cloned()
        })
    };
    move || {
        current().map(|who| {
            view! {
                <span class="presence" class:ai=who.ai role="status">
                    {who.ai.then(|| icon("sparkle"))}
                    {ta("ui-presence-editing", &[("name", &who.name)])}
                </span>
            }
        })
    }
}

/// The folder a property link points to: by path, else by name (shortest path wins).
fn folder_named(target: &str) -> Option<String> {
    let wanted = target.trim().trim_matches('/').to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    app().tree.with_untracked(|t| {
        t.iter()
            .filter(|e| e.is_dir)
            .filter(|e| e.path.to_lowercase() == wanted || paths::file_name(&e.path).to_lowercase() == wanted)
            .map(|e| e.path.clone())
            .min_by_key(|p| (p.len(), p.clone()))
    })
}

fn prop_value(note_path: &str, resolver: &Resolver, item: Display) -> AnyView {
    let slug = app().slug.get_untracked();
    match item {
        Display::Text(text) => view! { <span>{text}</span> }.into_any(),
        Display::Pill(text) => view! { <span class="pill">{text}</span> }.into_any(),
        Display::Tag(tag) => view! { <a class="tag" href=format!("/search?q={}", util::encode_query(&format!("#{tag}")))>"#" {tag.clone()}</a> }.into_any(),
        Display::Url(url) => view! { <a class="external" href=url.clone() target="_blank" rel="noopener noreferrer nofollow">{url.clone()}</a> }.into_any(),
        Display::Wiki { target, label } => match resolver.resolve(note_path, wikilink::split_heading(&target).0) {
            Some(found) => view! { <a class="internal" href=url_for(&slug, &found)>{label}</a> }.into_any(),
            // Not a note: maybe a folder of that name (`client: "[[Boulangerie Martin]]"`).
            None => match folder_named(&target) {
                Some(dir) => view! { <a class="internal" href=url_for(&slug, &dir)>{label}</a> }.into_any(),
                None => view! { <span class="muted">{label}</span> }.into_any(),
            },
        },
    }
}

fn properties(note_path: &str, resolver: &Resolver, fm: &FrontMatter) -> impl IntoView {
    let rows = fm
        .properties
        .iter()
        .map(|(key, value)| {
            let items = frontmatter::display(key, value);
            view! {
                <dt>{key.clone()}</dt>
                <dd>{items.into_iter().map(|i| prop_value(note_path, resolver, i)).collect_view()}</dd>
            }
        })
        .collect_view();
    view! { <dl class="props" aria-label=tr("ui-properties")>{rows}</dl> }
}

#[derive(Clone, PartialEq)]
struct Rendered {
    title: Option<String>,
    front: Option<FrontMatter>,
    html: String,
}

fn render_note(
    source: &str,
    slug: &str,
    path: &str,
    resolver: &Resolver,
    editable: bool,
    labels: &markdown::ArchivedLabels,
) -> Rendered {
    let (front, body_at) = frontmatter::split(source);
    let body = &source[body_at..];
    let (title, skip) = match markdown::leading_title(body) {
        Some((t, off)) => (Some(t), off),
        None => (None, 0),
    };
    let ctx = RenderCtx { brain: slug, note_path: path, resolver, offset: body_at + skip, editable };
    Rendered { title, front, html: markdown::render_with(&body[skip..], &ctx, labels) }
}

#[derive(Clone, PartialEq)]
enum Load {
    Loading,
    Ready,
    Failed(String),
}

#[component]
pub fn NoteView(path: String) -> impl IntoView {
    let state = app();
    let slug = StoredValue::new(state.slug.get_untracked());
    let path = StoredValue::new(path);
    let text = RwSignal::new(String::new());
    let hash = RwSignal::new(String::new());
    let load = RwSignal::new(Load::Loading);
    let dirty = RwSignal::new(false);
    let saving = RwSignal::new(false);
    let remote_rev = RwSignal::new(0u32);
    let save_now = RwSignal::new(0u32);
    let timer = StoredValue::new(0i32);

    let level = Memo::new(move |_| state.entry(&path.get_value()).map(|e| e.level).unwrap_or_default());
    let can_write = Memo::new(move |_| level.get().can_write());
    let editing = Memo::new(move |_| state.edit_mode.get() && can_write.get());
    let resolver = Memo::new(move |_| {
        state.tree.with(|t| Resolver::new(t.iter().filter(|e| !e.is_dir).map(|e| e.path.as_str())))
    });

    let set_dirty = move |value: bool| {
        if dirty.try_get_untracked() != Some(value) {
            dirty.set(value);
        }
        let p = path.try_get_value().unwrap_or_default();
        if state.dirty.with_untracked(|d| d.contains(&p)) != value {
            state.dirty.update(|d| {
                if value {
                    d.insert(p);
                } else {
                    d.remove(&p);
                }
            });
        }
    };

    // Loads (or reloads) the server version, unless there are local edits.
    let reload = move || {
        let (Some(s), Some(p)) = (slug.try_get_value(), path.try_get_value()) else { return };
        spawn_local(async move {
            match api::read_text(&s, &p, None).await {
                Ok(loaded) => {
                    if dirty.try_get_untracked() != Some(false) {
                        return;
                    }
                    if text.try_get_untracked().as_deref() != Some(loaded.text.as_str()) {
                        text.set(loaded.text);
                        remote_rev.update(|r| *r += 1);
                    }
                    hash.set(loaded.hash);
                    if load.try_get_untracked() != Some(Load::Ready) {
                        load.set(Load::Ready);
                    }
                }
                Err(e) => {
                    if load.try_get_untracked() == Some(Load::Loading) {
                        load.set(Load::Failed(e.text()));
                    }
                }
            }
        });
    };
    reload();

    // Someone else changed the note: reload it when we have nothing unsaved.
    Effect::new(move |_| {
        let p = path.get_value();
        let server = state.tree.with(|t| t.iter().find(|e| e.path == p).and_then(|e| e.hash.clone()));
        let busy = saving.get() || dirty.get();
        let mine = hash.get();
        if load.get() == Load::Ready && !busy && !mine.is_empty() && server.is_some() && server != Some(mine)
        {
            reload();
        }
    });

    let schedule = move |ms: i32| {
        util::clear_timeout(timer.try_get_value().unwrap_or(0));
        let id = util::set_timeout(move || save_now.update(|n| *n += 1), ms);
        timer.try_set_value(id);
    };

    let save = move || {
        if saving.get_untracked() {
            schedule(400);
            return;
        }
        if !dirty.get_untracked() {
            return;
        }
        util::clear_timeout(timer.get_value());
        saving.set(true);
        let (s, p) = (slug.get_value(), path.get_value());
        let sent = text.get_untracked();
        let base = hash.get_untracked();
        spawn_local(async move {
            let res = api::write_text(&s, &p, &sent, &format!("mode=merge&base={base}&autosave=1")).await;
            let unchanged = text.try_get_untracked().map(|now| now == sent).unwrap_or(true);
            match res {
                Ok(r) => match r.outcome.as_str() {
                    "merged" => {
                        if unchanged {
                            if let Some(merged) = r.content {
                                text.set(merged);
                                remote_rev.update(|n| *n += 1);
                            }
                            hash.set(r.meta.hash);
                            set_dirty(false);
                            state.info(tu("ui-toast-merged"));
                        } else {
                            // More was typed meanwhile: save again against the same
                            // base, so the server merges everything once more.
                            schedule(300);
                        }
                    }
                    "conflict" => {
                        let copy = r.conflict_path.unwrap_or_default();
                        state.push_toast(
                            ToastKind::Error,
                            tu("ui-toast-conflict"),
                            Some((tu("ui-toast-conflict-open"), url_for(&s, &copy))),
                            None,
                        );
                        // Show the server version; what was typed is in the copy.
                        if let Ok(loaded) = api::read_text(&s, &p, None).await {
                            text.set(loaded.text);
                            remote_rev.update(|n| *n += 1);
                            hash.set(loaded.hash);
                        }
                        set_dirty(false);
                        state.refresh_tree();
                    }
                    _ => {
                        hash.set(r.meta.hash);
                        if unchanged {
                            set_dirty(false);
                        } else {
                            schedule(600);
                        }
                    }
                },
                Err(e) => state.error(&e),
            }
            saving.set(false);
        });
    };

    Effect::new(move |prev: Option<u32>| {
        let n = save_now.get();
        if prev.is_some() && prev != Some(n) {
            save();
        }
        n
    });

    let on_change = Callback::new(move |_: ()| {
        set_dirty(true);
        schedule(1200);
    });
    let on_save = Callback::new(move |_: ()| save());

    // Leaving the note (tab switch, navigation): do not lose pending edits.
    on_cleanup(move || {
        util::clear_timeout(timer.try_get_value().unwrap_or(0));
        let pending = dirty.try_get_untracked().unwrap_or(false);
        let p = path.try_get_value().unwrap_or_default();
        state.dirty.update(|d| {
            d.remove(&p);
        });
        if pending {
            if let (Some(s), Some(sent), Some(base)) =
                (slug.try_get_value(), text.try_get_untracked(), hash.try_get_untracked())
            {
                spawn_local(async move {
                    match api::write_text(&s, &p, &sent, &format!("mode=merge&base={base}&autosave=1")).await
                    {
                        Ok(r) if r.outcome == "conflict" => state.push_toast(
                            ToastKind::Error,
                            tu("ui-toast-conflict"),
                            Some((
                                tu("ui-toast-conflict-open"),
                                url_for(&s, &r.conflict_path.unwrap_or_default()),
                            )),
                            None,
                        ),
                        Ok(_) => {}
                        Err(e) => state.error(&e),
                    }
                });
            }
        }
    });

    // Opens a wiki link target (from the editor or the reading view).
    let open_target = move |target: String| {
        let from = path.get_value();
        let (name, heading) = wikilink::split_heading(&target);
        match resolver.get_untracked().resolve(&from, name) {
            Some(found) => {
                PENDING_HEADING.with(|h| *h.borrow_mut() = heading.map(str::to_string));
                state.go(&found);
            }
            None => create_missing(&from, name),
        }
    };

    // An archive action of its own: one entry of the history, then the
    // note as the server has it.
    let archive_call = move |route: &'static str, body: serde_json::Value, done: &'static str| {
        let (s, p) = (slug.get_value(), path.get_value());
        spawn_local(async move {
            let url = format!("/brains/{}{route}", paths::encode_segment(&s));
            match api::exec("POST", &url, Some(&body)).await {
                Ok(()) => {
                    state.success(tua(done, &[("n", "1")]));
                    if let Ok(loaded) = api::read_text(&s, &p, None).await {
                        if dirty.try_get_untracked() == Some(false) {
                            text.set(loaded.text);
                            remote_rev.update(|n| *n += 1);
                            hash.set(loaded.hash);
                        }
                    }
                    state.load_tree().await;
                }
                Err(e) => state.error(&e),
            }
        });
    };
    let restore_note = move |_| {
        archive_call(
            "/archive",
            serde_json::json!({ "paths": [path.get_value()], "archived": false }),
            "ui-toast-restored",
        );
    };

    let on_md_click = move |e: web_sys::MouseEvent| {
        let Some(target) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else { return };
        if let Some(off) = target.get_attribute("data-restore").and_then(|o| o.parse::<usize>().ok()) {
            e.prevent_default();
            if dirty.get_untracked() || saving.get_untracked() {
                state.info(tu("ui-saving"));
                return;
            }
            let line = text.with_untracked(|src| memex_archive::line_of(src, off)) + 1;
            let body = serde_json::json!({
                "path": path.get_value(),
                "archived": false,
                "lines": [line, line],
                "if_match": hash.get_untracked(),
            });
            archive_call("/archive/passage", body, "ui-passage-restored");
            return;
        }
        if let Ok(input) = target.clone().dyn_into::<web_sys::HtmlInputElement>() {
            if let Some(off) = input.get_attribute("data-off").and_then(|o| o.parse::<usize>().ok()) {
                if !can_write.get_untracked() {
                    e.prevent_default();
                    return;
                }
                if let Some(next) = markdown::toggle_task(&text.get_untracked(), off) {
                    text.set(next);
                    set_dirty(true);
                    save();
                }
            }
            return;
        }
        let Some(link) = target.closest("a").ok().flatten() else { return };
        if e.ctrl_key() || e.meta_key() || e.shift_key() || e.button() != 0 {
            return;
        }
        if let Some(found) = link.get_attribute("data-path") {
            e.prevent_default();
            PENDING_HEADING.with(|h| *h.borrow_mut() = link.get_attribute("data-heading"));
            state.go(&found);
        } else if let Some(missing) = link.get_attribute("data-create") {
            e.prevent_default();
            create_missing(&path.get_value(), &missing);
        } else if let Some(heading) = link.get_attribute("data-heading") {
            e.prevent_default();
            scroll_to_heading(&heading);
        }
    };

    let rendered = Memo::new(move |_| {
        let editable = can_write.get();
        let (title, restore) = (t("ui-archived-passage"), t("ui-restore"));
        let labels = markdown::ArchivedLabels { title: &title, restore: &restore };
        text.with(|src| {
            render_note(src, &slug.get_value(), &path.get_value(), &resolver.get(), editable, &labels)
        })
    });

    // How the note says it is outdated, and what replaces it.
    let shelved = Memo::new(move |_| text.with(|src| Shelved::of(src)));
    let replaced_by = Memo::new(move |_| {
        let target = shelved.get().superseded_by?;
        let from = path.get_value();
        resolver.get().resolve(&from, wikilink::split_heading(&target).0).filter(|found| *found != from)
    });
    // As the tree says, so that the mark here and the one there agree.
    let pinned = Memo::new(move |_| {
        state.tree.with(|entries| entries.iter().any(|e| e.pinned && e.path == path.get_value()))
    });
    let archive_selection = RwSignal::new(0u32);

    // After rendering, honor `[[note#heading]]`.
    Effect::new(move |_| {
        rendered.track();
        if load.get() == Load::Ready {
            if let Some(heading) = PENDING_HEADING.with(|h| h.borrow_mut().take()) {
                util::set_timeout(move || scroll_to_heading(&heading), 60);
            }
        }
    });

    let file_title = paths::title_of(&path.get_value()).to_string();
    let title_for_edit = file_title.clone();

    view! {
        <article class="note">
            <div class=head_class()>
                <FileHeader path=path.get_value()>
                    <PresenceBadge path=path.get_value() />
                    <span
                        class="save-state"
                        role="status"
                        aria-live="polite"
                        data-state=move || if saving.get() { "saving" } else if dirty.get() { "unsaved" } else { "saved" }
                    >
                        {move || {
                            if saving.get() {
                                t("ui-saving")
                            } else if dirty.get() {
                                t("ui-unsaved")
                            } else {
                                String::new()
                            }
                        }}
                    </span>
                    <Show when=move || pinned.get() && load.get() == Load::Ready>
                        <span class="pill neutral" data-badge="pinned" title=tr("ui-pinned-hint")>{icon("pin")}{tr("ui-pinned")}</span>
                    </Show>
                    <Show when=move || editing.get() && load.get() == Load::Ready>
                        <button
                            class="icon-btn"
                            type="button"
                            aria-label=tr("ui-archive-selection")
                            title=tr("ui-archive-selection")
                            data-action="archive-selection"
                            // Keep the selection of the editor.
                            on:pointerdown=move |e| e.prevent_default()
                            on:click=move |_| archive_selection.update(|n| *n += 1)
                        >
                            {icon("archive")}
                        </button>
                    </Show>
                    <Show when=move || can_write.get()>
                        <button
                            class="icon-btn"
                            class:on=move || editing.get()
                            type="button"
                            aria-pressed=move || if editing.get() { "true" } else { "false" }
                            aria-label=move || if editing.get() { t("ui-mode-read") } else { t("ui-mode-edit") }
                            title=move || if editing.get() { t("ui-mode-read") } else { t("ui-mode-edit") }
                            data-action="toggle-edit"
                            on:click=move |_| {
                                if editing.get_untracked() && dirty.get_untracked() {
                                    save();
                                }
                                state.set_edit_mode(!state.edit_mode.get_untracked());
                            }
                        >
                            {move || icon(if editing.get() { "eye" } else { "edit" })}
                        </button>
                    </Show>
                    <Show when=move || !can_write.get() && load.get() == Load::Ready>
                        <span class="pill neutral" title=tr("ui-read-only-hint")>{icon("lock")}{tr("ui-read-only")}</span>
                    </Show>
                </FileHeader>
            </div>
            <Show when=move || load.get() == Load::Ready && shelved.get().any()>
                <div class="shelved-banner" role="note" data-banner="shelved">
                    {icon("archive")}
                    <span class="grow">
                        {move || {
                            let state_now = shelved.get();
                            match (state_now.superseded_by, replaced_by.get()) {
                                (Some(_), Some(found)) => {
                                    let href = url_for(&slug.get_value(), &found);
                                    let title = paths::title_of(&found).to_string();
                                    view! {
                                        <span>{tr("ui-superseded-by")} " "</span>
                                        <a class="internal" data-superseded-by=found.clone() href=href>{title}</a>
                                    }
                                        .into_any()
                                }
                                (Some(name), None) => view! { <span>{ta("ui-superseded-by-missing", &[("name", &name)])}</span> }.into_any(),
                                (None, _) => view! { <span>{tr("ui-note-archived")}</span> }.into_any(),
                            }
                        }}
                    </span>
                    <Show when=move || can_write.get()>
                        <button class="btn small" type="button" data-action="restore-note" on:click=restore_note>{tr("ui-restore")}</button>
                    </Show>
                </div>
            </Show>
            {move || match load.get() {
                Load::Loading => view! { <Skeleton lines=6 /> }.into_any(),
                Load::Failed(message) => view! { <p class="form-error" role="alert">{message}</p> }.into_any(),
                Load::Ready => {
                    if editing.get() {
                        let label = title_for_edit.clone();
                        view! {
                            <h1 class="note-title">{label.clone()}</h1>
                            <Editor
                                text=text
                                remote_rev=remote_rev
                                archive=archive_selection
                                on_change=on_change
                                on_save=on_save
                                on_open_link=Callback::new(open_target)
                                label=label
                            />
                        }
                            .into_any()
                    } else {
                        let fallback_title = file_title.clone();
                        view! {
                            <h1 class="note-title">{move || rendered.with(|r| r.title.clone()).unwrap_or_else(|| fallback_title.clone())}</h1>
                            {move || {
                                let res = resolver.get();
                                rendered.with(|r| r.front.as_ref().filter(|f| !f.properties.is_empty()).map(|f| properties(&path.get_value(), &res, f)))
                            }}
                            <div class="md" on:click=on_md_click inner_html=move || rendered.with(|r| r.html.clone())></div>
                            <Show when=move || rendered.with(|r| r.html.trim().is_empty() && r.front.is_none())>
                                <p class="muted">
                                    {move || if can_write.get() { t("ui-note-empty") } else { t("ui-note-empty-ro") }}
                                </p>
                            </Show>
                        }
                            .into_any()
                    }
                }
            }}
        </article>
    }
}

/// Offers to create the note an unresolved link points to.
fn create_missing(from: &str, target: &str) {
    let state = app();
    let Some(new_path) = wikilink::creation_path(from, target) else {
        state.error_text(tu("error-path-invalid"));
        return;
    };
    let dir = paths::parent(&new_path).to_string();
    if !state.dir_level_untracked(&dir).can_write() {
        state.info(tua("ui-link-unresolved", &[("name", target)]));
        return;
    }
    if !util::confirm(&tua("ui-create-missing", &[("name", &new_path)])) {
        return;
    }
    let slug = state.slug.get_untracked();
    spawn_local(async move {
        match api::write_text(&slug, &new_path, "", "mode=create").await {
            Ok(_) => {
                state.set_edit_mode(true);
                state.load_tree().await;
                nav(&url_for(&slug, &new_path));
            }
            Err(e) => state.error(&e),
        }
    });
}

/// Images, PDF, audio, video, plain text; anything else gets a download card.
#[component]
fn Viewer(path: String) -> impl IntoView {
    let state = app();
    let slug = state.slug.get_untracked();
    let kind = paths::file_kind(&path);
    let src = api::file_url(&slug, &path);
    let download = format!("{src}?download=1");
    let name = paths::file_name(&path).to_string();
    let size = state.entry_untracked(&path).map(|e| e.size).unwrap_or(0);
    let text = RwSignal::new(None::<Result<String, String>>);
    if kind == FileKind::Text {
        let (slug, path) = (slug.clone(), path.clone());
        spawn_local(async move {
            match api::read_text(&slug, &path, None).await {
                Ok(loaded) => text.set(Some(Ok(loaded.text))),
                Err(e) => text.set(Some(Err(e.text()))),
            }
        });
    }
    let card = {
        let (name, download, src) = (name.clone(), download.clone(), src.clone());
        move |hint: &'static str, open: bool| {
            view! {
                <div class="download-card">
                    <div class="empty-icon">{icon("file")}</div>
                    <div class="grow">
                        <div style="font-weight:600;overflow-wrap:anywhere">{name.clone()}</div>
                        <div class="muted">{paths::human_size(size)} " · " {tr(hint)}</div>
                    </div>
                    {open.then(|| view! { <a class="btn" href=src.clone() target="_blank" rel="noopener external">{tr("ui-open-new-tab")}</a> })}
                    <crate::components::ui::DownloadLink url=download.clone() name=name.clone() class="btn primary" />
                </div>
            }
        }
    };
    let body = match kind {
        FileKind::Image => {
            view! { <div class="viewer-media"><img src=src.clone() alt=name.clone() /></div> }.into_any()
        }
        FileKind::Audio => {
            view! { <div class="viewer-media"><audio controls src=src.clone()></audio></div> }.into_any()
        }
        FileKind::Video => {
            view! { <div class="viewer-media"><video controls src=src.clone()></video></div> }.into_any()
        }
        FileKind::Pdf => card("ui-viewer-pdf", true).into_any(),
        FileKind::Text => view! {
            {move || match text.get() {
                None => view! { <Skeleton lines=5 /> }.into_any(),
                Some(Err(message)) => view! { <p class="form-error" role="alert">{message}</p> }.into_any(),
                Some(Ok(content)) => view! { <pre class="viewer-text">{content}</pre> }.into_any(),
            }}
        }
        .into_any(),
        _ => card("ui-viewer-unknown", false).into_any(),
    };
    let show_download = matches!(kind, FileKind::Image | FileKind::Audio | FileKind::Video | FileKind::Text);
    let header_name = name.clone();
    view! {
        <article class="viewer">
            <div class=head_class()>
                <FileHeader path=path.clone()>
                    {show_download.then(|| view! {
                        <crate::components::ui::DownloadLink url=download.clone() name=header_name.clone() class="icon-btn" icon_only=true />
                    })}
                </FileHeader>
            </div>
            <h1 class="note-title" style="font-size:20px;margin-bottom:0">{name.clone()}</h1>
            {body}
        </article>
    }
}
