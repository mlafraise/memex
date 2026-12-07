//! Folder screens: the brain home, a folder, and the activity list, each
//! with a desktop and a phone layout.

use crate::api;
use crate::components::icons::{icon, Logo};
use crate::components::info::change_who;
use crate::components::popover::Popover;
use crate::components::ui::{Avatar, Empty, Skeleton};
use crate::i18n::{relative_time, t, ta, tr};
use crate::logic::markdown;
use crate::logic::paths;
use crate::logic::timefmt;
use crate::logic::tree;
use crate::logic::types::*;
use crate::pages::shell::{MobileBrainSwitch, UserMenu};
use crate::realtime::{presence_key, PRESENCE_SECS};
use crate::state::{app, nav, url_for, ContextMenu, Modal};
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::cell::RefCell;
use std::collections::HashMap;

thread_local! {
    /// Title and excerpt by content hash, so lists do not refetch unchanged notes.
    static EXCERPTS: RefCell<HashMap<String, (String, String)>> = RefCell::new(HashMap::new());
}

fn brain_api(slug: &str, rest: &str) -> String {
    format!("/brains/{}{rest}", paths::encode_segment(slug))
}

const FOLDER_ICONS: [&str; 4] = ["folder", "layers", "tasks", "note"];

/// Latest change per path, from the recent activity of the brain.
fn latest_by_path(changes: &[Change]) -> HashMap<String, Change> {
    let mut map: HashMap<String, Change> = HashMap::new();
    for c in changes {
        map.entry(c.path.clone()).or_insert_with(|| c.clone());
    }
    map
}

/// "Claude changed 3 notes today": the busiest AI client of the day.
fn ai_today(changes: &[Change], now: i64) -> Option<(String, usize)> {
    let mut per_client: HashMap<String, std::collections::HashSet<&str>> = HashMap::new();
    for c in changes {
        if let Some(ai) = c.ai() {
            if timefmt::same_day(now, c.at, util::tz_offset()) && c.op != "delete" {
                per_client.entry(ai.to_string()).or_default().insert(c.path.as_str());
            }
        }
    }
    per_client
        .into_iter()
        .map(|(name, set)| (name, set.len()))
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
}

#[component]
pub fn FolderView(dir: String) -> impl IntoView {
    let state = app();
    let slug = state.slug.get_untracked();
    let is_root = dir.is_empty();
    let dir = StoredValue::new(dir);
    let s = StoredValue::new(slug.clone());
    let changes = RwSignal::new(Vec::<Change>::new());
    let changes_now = RwSignal::new(util::now());
    let excerpts = RwSignal::new(HashMap::<String, (String, String)>::new());
    let account = RwSignal::new(false);
    let search = RwSignal::new(String::new());

    Effect::new(move |_| {
        state.seq.track();
        let slug = s.get_value();
        spawn_local(async move {
            if let Ok(res) = api::get::<Changes>(&brain_api(&slug, "/changes?limit=200")).await {
                changes_now.set(if res.now > 0 { res.now } else { util::now() });
                changes.set(res.changes);
            }
        });
    });

    let level = Memo::new(move |_| state.dir_level(&dir.get_value()));
    let children = Memo::new(move |_| {
        state.tree.with(|t| tree::list_dir(t, &dir.get_value()).into_iter().cloned().collect::<Vec<_>>())
    });
    let counts = Memo::new(move |_| state.tree.with(|t| tree::file_counts(t)));
    let recent = Memo::new(move |_| {
        state.tree.with(|t| {
            tree::recent(t, &dir.get_value(), if is_root { 5 } else { 8 })
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let total = Memo::new(move |_| {
        let d = dir.get_value();
        state.tree.with(|t| t.iter().filter(|e| !e.is_dir && paths::is_within(&e.path, &d)).count())
    });
    let latest = Memo::new(move |_| changes.with(|c| latest_by_path(c)));

    // Excerpts of the recent notes (fetched once per content hash).
    Effect::new(move |_| {
        let slug = s.get_value();
        for e in recent.get() {
            let Some(hash) = e.hash.clone() else { continue };
            if let Some(known) = EXCERPTS.with(|x| x.borrow().get(&hash).cloned()) {
                if excerpts.with_untracked(|m| m.get(&e.path) != Some(&known)) {
                    excerpts.update(|m| {
                        m.insert(e.path.clone(), known);
                    });
                }
                continue;
            }
            let (slug, path) = (slug.clone(), e.path.clone());
            spawn_local(async move {
                if let Ok(loaded) = api::read_text(&slug, &path, None).await {
                    let (_, body_at) = crate::logic::frontmatter::split(&loaded.text);
                    let body = &loaded.text[body_at..];
                    let text = (
                        markdown::leading_title(body).map(|t| t.0).unwrap_or_default(),
                        markdown::excerpt(body, 140),
                    );
                    EXCERPTS.with(|x| x.borrow_mut().insert(hash, text.clone()));
                    excerpts.update(|m| {
                        m.insert(path, text);
                    });
                }
            });
        }
    });

    let open_menu = move |e: web_sys::MouseEvent| {
        state.menu.set(Some(ContextMenu {
            x: e.client_x() - 190,
            y: e.client_y() + 12,
            path: dir.get_value(),
            is_dir: true,
        }));
    };
    let new_note = move |_| state.modal.set(Some(Modal::NewNote { dir: dir.get_value() }));
    let title = move || {
        let d = dir.get_value();
        if d.is_empty() {
            state.brain().map(|b| b.name).unwrap_or_default()
        } else {
            paths::file_name(&d).to_string()
        }
    };
    let parent_href = url_for(&slug, paths::parent(&dir.get_value()));
    let parent_label = move || {
        let parent = paths::parent(&dir.get_value()).to_string();
        if parent.is_empty() {
            state.brain().map(|b| b.name).unwrap_or_default()
        } else {
            paths::file_name(&parent).to_string()
        }
    };
    let sync_line = move || {
        view! {
            <p class="folder-sub">
                <span class="dot" class:ok=move || state.online.get()></span>
                <span>
                    {move || ta("ui-notes-count", &[("n", &total.get().to_string())])} " · "
                    {move || if state.online.get() { t("ui-synced-lower") } else { t("ui-offline-lower") }}
                </span>
            </p>
        }
    };

    let presence_for = move |path: &str| {
        let brain = state.brain()?;
        let now = state.now.get();
        state
            .presence
            .with(|m| m.get(&presence_key(&brain.id, path)).filter(|p| now - p.at < PRESENCE_SECS).cloned())
    };

    // The first heading of the note when we know it, else its file name.
    let note_title = move |path: &str| {
        excerpts
            .with(|m| m.get(path).map(|x| x.0.clone()).filter(|t| !t.is_empty()))
            .unwrap_or_else(|| paths::title_of(path).to_string())
    };

    let folder_rows = move || {
        let list: Vec<TreeEntry> = children.get().into_iter().filter(|e| e.is_dir).collect();
        if list.is_empty() {
            return None;
        }
        let rows = list
            .into_iter()
            .enumerate()
            .map(|(i, e)| {
                let n = counts.with(|c| c.get(&e.path).copied().unwrap_or(0));
                let ico = if e.restricted { "lock" } else { FOLDER_ICONS[i % FOLDER_ICONS.len()] };
                let color = if e.restricted {
                    "badge-ico c3".to_string()
                } else {
                    format!("badge-ico c{}", if i % 6 == 3 { 4 } else { i % 6 })
                };
                view! {
                    <a class="list-row" href=url_for(&s.get_value(), &e.path)>
                        {if is_root {
                            view! { <span class=color>{icon(ico)}</span> }.into_any()
                        } else {
                            view! { <span class="folder-ico">{icon("folder")}</span> }.into_any()
                        }}
                        <span class="title">{paths::file_name(&e.path).to_string()}</span>
                        <span class="meta">
                            {if e.restricted && is_root {
                                view! { <span>{tr("ui-private")}</span> }.into_any()
                            } else {
                                view! {
                                    {e.restricted.then(|| icon("lock"))}
                                    <span>{n}</span>
                                }
                                    .into_any()
                            }}
                            {icon("chevron-right")}
                        </span>
                    </a>
                }
            })
            .collect_view();
        Some(view! {
            {is_root.then(|| view! { <h2 class="section-label">{tr("ui-folders")}</h2> })}
            <div class="list" data-list="folders">{rows}</div>
        })
    };

    let file_rows = move || {
        let list: Vec<TreeEntry> = children.get().into_iter().filter(|e| !e.is_dir).collect();
        if list.is_empty() {
            return None;
        }
        let rows = list
            .into_iter()
            .map(|e| {
                let at = e.updated_at;
                view! {
                    <a class="list-row" class:archived=e.archived href=url_for(&s.get_value(), &e.path) style="min-height:40px">
                        <span class="folder-ico" style="color:var(--faint)">{icon(crate::components::info::icon_for_path(&e.path))}</span>
                        <span class="title" style="font-weight:500">{paths::title_of(&e.path).to_string()}</span>
                        <span class="meta">{move || relative_time(state.now.get().max(at), at)}</span>
                    </a>
                }
            })
            .collect_view();
        Some(view! {
            <h2 class="section-label">{tr("ui-notes")}</h2>
            <div class="list" data-list="files">{rows}</div>
        })
    };

    let recent_rows = move || {
        let list = recent.get();
        if list.is_empty() {
            return None;
        }
        let rows = list
            .into_iter()
            .map(|e| {
                let path = StoredValue::new(e.path.clone());
                let at = e.updated_at;
                let folder = paths::file_name(paths::parent(&e.path)).to_string();
                view! {
                    <a class="list-row recent-row" href=url_for(&s.get_value(), &e.path)>
                        <span class="top">
                            <span class="title">{move || note_title(&path.get_value())}</span>
                            {move || presence_for(&path.get_value()).map(|p| view! {
                                <span class="presence" class:ai=p.ai>
                                    {p.ai.then(|| icon("sparkle"))}
                                    {ta("ui-presence-editing", &[("name", &p.name)])}
                                </span>
                            })}
                        </span>
                        {move || excerpts.with(|m| m.get(&path.get_value()).map(|x| x.1.clone()).filter(|x| !x.is_empty())).map(|x| view! { <span class="excerpt">{x}</span> })}
                        <span class="foot">
                            {(!folder.is_empty()).then(|| format!("{folder} · "))}
                            {move || latest.with(|m| m.get(&path.get_value()).map(|c| view! { {change_who(c)} ", " }))}
                            {move || relative_time(state.now.get().max(at), at)}
                        </span>
                    </a>
                }
            })
            .collect_view();
        Some(view! {
            <h2 class="section-label">{tr("ui-recently-changed")}</h2>
            <div class="list" data-list="recent">{rows}</div>
        })
    };

    let resume = move || {
        let e = recent.get().into_iter().next()?;
        let at = e.updated_at;
        let who = latest.with(|m| m.get(&e.path).cloned());
        let path = StoredValue::new(e.path.clone());
        Some(view! {
            <a class="resume" href=url_for(&s.get_value(), &e.path)>
                <span class="kicker">{icon("resume")}{tr("ui-resume")}</span>
                <span class="title">{move || note_title(&path.get_value())}</span>
                <span class="by">
                    {match who {
                        Some(c) => view! { {change_who(&c)} " · " }.into_any(),
                        None => ().into_any(),
                    }}
                    {move || ta("ui-changed-ago", &[("ago", &relative_time(state.now.get().max(at), at))])}
                </span>
                <svg class="deco" viewBox="0 0 110 80" aria-hidden="true">
                    <g stroke="currentColor" stroke-width="1" opacity="0.6">
                        <path d="M18 14 50 40M50 40 84 18M50 40 24 62M50 40 80 66M84 18 100 34" fill="none" />
                    </g>
                    <circle cx="18" cy="14" r="6" fill="var(--accent)" />
                    <circle cx="18" cy="14" r="10" fill="var(--accent)" opacity="0.2" />
                    <circle cx="50" cy="40" r="5" fill="var(--text)" />
                    <g fill="currentColor"><circle cx="84" cy="18" r="3.5" /><circle cx="24" cy="62" r="3.5" /><circle cx="80" cy="66" r="3.5" /><circle cx="100" cy="34" r="2.5" /></g>
                </svg>
            </a>
        })
    };

    let ai_line = move || {
        let (name, n) = changes.with(|c| ai_today(c, changes_now.get()))?;
        Some(view! {
            <a class="ai-line" href=format!("{}?view=activity", url_for(&s.get_value(), ""))>
                <span class="ai-ico">{icon("sparkle")}</span>
                <span>{ta("ui-ai-changed-today", &[("name", &name), ("n", &n.to_string())])}</span>
                <svg class="icon chev" viewBox="0 0 24 24" aria-hidden="true"><path d="m9 6 6 6-6 6" /></svg>
            </a>
        })
    };

    let desktop_actions = move || {
        view! {
            <div class="row">
                <Show when=move || level.get().can_write()>
                    <button class="btn" type="button" on:click=new_note>{icon("plus")}{tr("ui-new-note")}</button>
                </Show>
                <Show when=move || { level.get() >= Level::Owner && !state.is_local() }>
                    <button class="btn" type="button" data-action="share-folder" on:click=move |_| state.modal.set(Some(Modal::Share { path: dir.get_value() }))>
                        {icon("share")}{tr("ui-share")}
                    </button>
                </Show>
                <button class="icon-btn" type="button" aria-haspopup="menu" aria-label=tr("ui-more-actions") title=tr("ui-more-actions") on:click=open_menu>
                    {icon("more")}
                </button>
            </div>
        }
    };

    let submit_search = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        nav(&format!("/search?q={}", util::encode_query(search.get_untracked().trim())));
    };

    view! {
        <section class="folder" data-dir=dir.get_value()>
            <Show
                when=move || state.mobile.get()
                fallback=move || view! {
                    <div class="note-head">
                        <nav class="breadcrumb" aria-label=tr("ui-breadcrumb")>
                            {(!is_root).then(|| view! { <a href=url_for(&s.get_value(), paths::parent(&dir.get_value()))>{parent_label}</a> })}
                        </nav>
                        {desktop_actions()}
                    </div>
                    <div class="folder-title">
                        {(!is_root).then(|| view! { <span class="badge-ico big c0">{icon("folder")}</span> })}
                        <h1>{title}</h1>
                    </div>
                    {sync_line()}
                }
            >
                {if is_root {
                    view! {
                        <div class="m-top" style="padding-left:0;padding-right:0">
                            <span class="m-top-title">{title}</span>
                            <Logo size=26 mono=true />
                            <span class="grow"></span>
                            <crate::components::sync::SyncDot />
                            <Show when=move || level.get().can_write()>
                                <button class="icon-btn" type="button" aria-label=tr("ui-new-note") on:click=new_note>{icon("edit")}</button>
                            </Show>
                            <button class="avatar-btn" type="button" aria-haspopup="menu" aria-label=tr("ui-account") on:click=move |_| account.set(true)>
                                {move || view! { <Avatar name=state.me().map(|m| m.user.name).unwrap_or_default() /> }}
                            </button>
                            <Popover open=account style="right:12px;top:56px;min-width:240px" label=Signal::derive(|| t("ui-account"))>
                                <UserMenu />
                            </Popover>
                        </div>
                        <MobileBrainSwitch />
                        {sync_line()}
                        <form class="searchbox" role="search" on:submit=submit_search>
                            {icon("search")}
                            <input type="search" enterkeyhint="search" placeholder=tr("ui-search-placeholder") aria-label=tr("ui-search") bind:value=search />
                        </form>
                    }
                        .into_any()
                } else {
                    view! {
                        <div class="m-top" style="padding-left:0;padding-right:0">
                            <span class="m-top-title">{title}</span>
                            <a class="back grow" href=parent_href.clone()>
                                {icon("chevron-left")}
                                <span>{parent_label}</span>
                            </a>
                            <button class="icon-btn" type="button" aria-haspopup="menu" aria-label=tr("ui-more-actions") on:click=open_menu>{icon("more")}</button>
                            <Show when=move || level.get().can_write()>
                                <button class="icon-btn" type="button" aria-label=tr("ui-new-note") on:click=new_note>{icon("edit")}</button>
                            </Show>
                        </div>
                        <div class="folder-title">
                            <span class="badge-ico big c0">{icon("folder")}</span>
                            <h1>{title}</h1>
                        </div>
                        <div class="segmented" role="tablist">
                            <span class="on" role="tab" aria-selected="true" style="display:grid;place-items:center;border-radius:7px;min-height:30px;font-weight:600">{tr("ui-notes")}</span>
                            <a role="tab" aria-selected="false" href=format!("{}/graph?folder={}", url_for(&s.get_value(), ""), util::encode_query(&dir.get_value()))>{tr("ui-graph")}</a>
                        </div>
                    }
                        .into_any()
                }}
            </Show>
            {move || (is_root).then(resume)}
            {folder_rows}
            {move || (!is_root || !state.mobile.get()).then(recent_rows)}
            {file_rows}
            {move || is_root.then(ai_line)}
            <Show when=move || children.with(|c| c.is_empty())>
                <Empty
                    icon_name="folder"
                    title=Signal::derive(|| t("ui-folder-empty"))
                    hint=Signal::derive(move || if level.get().can_write() { t("ui-folder-empty-hint") } else { t("ui-folder-empty-ro") })
                >
                    <Show when=move || level.get().can_write()>
                        <button class="btn primary" type="button" on:click=new_note>{icon("plus")}{tr("ui-new-note")}</button>
                    </Show>
                </Empty>
            </Show>
        </section>
    }
}

/// Recent activity of the brain.
#[component]
pub fn ActivityView() -> impl IntoView {
    let state = app();
    let changes = RwSignal::new(None::<Vec<Change>>);
    Effect::new(move |_| {
        state.seq.track();
        let slug = state.slug.get();
        spawn_local(async move {
            let res = api::get::<Changes>(&brain_api(&slug, "/changes?limit=200")).await;
            changes.set(Some(res.map(|c| c.changes).unwrap_or_default()));
        });
    });
    view! {
        <section class="folder">
            <Show when=move || state.mobile.get()>
                <div class="m-top" style="padding-left:0;padding-right:0">
                    <a class="back grow" href=move || url_for(&state.slug.get(), "")>
                        {icon("chevron-left")}
                        <span>{move || state.brain().map(|b| b.name).unwrap_or_default()}</span>
                    </a>
                </div>
            </Show>
            <div class="folder-title"><h1>{tr("ui-activity")}</h1></div>
            {move || match changes.get() {
                None => view! { <Skeleton lines=6 /> }.into_any(),
                Some(list) if list.is_empty() => view! { <Empty icon_name="history" title=Signal::derive(|| t("ui-activity-none")) /> }.into_any(),
                Some(list) => view! {
                    <div class="list">
                        {list.into_iter().map(|c| {
                            let at = c.at;
                            let deleted = c.op == "delete";
                            let slug = state.slug.get_untracked();
                            let href = if deleted { url_for(&slug, "") } else { url_for(&slug, &c.path) };
                            view! {
                                <a class="list-row" href=href style="min-height:44px">
                                    <span class="grow" style="display:flex;flex-direction:column;min-width:0">
                                        <span class="title" style=if deleted { "text-decoration:line-through;font-weight:500" } else { "font-weight:600" }>{paths::title_of(&c.path).to_string()}</span>
                                        <span class="muted" style="font-size:12px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">{paths::parent(&c.path).to_string()}</span>
                                    </span>
                                    <span class="meta">
                                        {change_who(&c)}
                                        <span>"· " {move || relative_time(state.now.get().max(at), at)}</span>
                                        {deleted.then(|| view! { <span class="pill danger">{tr("ui-deleted")}</span> })}
                                    </span>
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
