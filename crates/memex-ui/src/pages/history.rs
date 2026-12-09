//! History of one file: a timeline of its versions and the diff between
//! any two of them.

use crate::api;
use crate::components::diffview::{DiffStats, DiffView};
use crate::components::icons::icon;
use crate::components::info::change_who;
use crate::components::ui::{Dialog, Empty, Skeleton};
use crate::i18n::{t, ta, tr, tu};
use crate::logic::diff::{diff, diff_note, NoteDiff};
use crate::logic::paths::{self, FileKind};
use crate::logic::timefmt;
use crate::logic::types::*;
use crate::state::{app, nav, url_for};
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::collections::HashMap;

const K_SPLIT: &str = "memex.diff.split";

/// URL of the history view, optionally with the versions to compare.
pub fn history_url(slug: &str, path: &str, to: Option<i64>, from: Option<i64>) -> String {
    let mut url = format!("{}?history", url_for(slug, path));
    if let Some(to) = to {
        url.push_str(&format!("={to}"));
    }
    if let Some(from) = from {
        url.push_str(&format!("&base={from}"));
    }
    url
}

/// Content of one version, as far as we could get it.
#[derive(Clone, PartialEq)]
enum Content {
    Text(String),
    /// A deletion: nothing at this path from that point on.
    Deleted,
    Failed(String),
}

impl Content {
    fn text(&self) -> &str {
        match self {
            Content::Text(t) => t,
            _ => "",
        }
    }
}

fn via_label(c: &Change) -> String {
    match c.ai() {
        Some(client) => ta("ui-via-client", &[("client", client)]),
        None => match c.via.as_str() {
            "web" => t("ui-via-web"),
            "mcp" => t("ui-via-mcp"),
            "sync" => t("ui-via-sync"),
            "cli" => t("ui-via-cli"),
            "api" => t("ui-via-api"),
            _ => t("ui-via-other"),
        },
    }
}

fn clock(at: i64) -> String {
    timefmt::absolute(at, util::tz_offset())[11..].to_string()
}

fn day_label(now: i64, at: i64) -> String {
    let tz = util::tz_offset();
    if timefmt::same_day(now, at, tz) {
        t("ui-today")
    } else if timefmt::same_day(now - 86_400, at, tz) {
        t("ui-time-yesterday")
    } else {
        timefmt::absolute(at, tz)[..10].to_string()
    }
}

fn version_label(c: &Change) -> String {
    format!("{} · {}", timefmt::absolute(c.at, util::tz_offset()), c.actor())
}

#[component]
pub fn HistoryView(path: String) -> impl IntoView {
    let state = app();
    let slug = StoredValue::new(state.slug.get_untracked());
    let kind = paths::file_kind(&path);
    let is_text = matches!(kind, FileKind::Markdown | FileKind::Text);
    let is_markdown = kind == FileKind::Markdown;
    let path = StoredValue::new(path);
    let changes = RwSignal::new(None::<Vec<Change>>);
    let contents = RwSignal::new(HashMap::<i64, Content>::new());
    let wide =
        util::window().and_then(|w| w.inner_width().ok()).and_then(|v| v.as_f64()).unwrap_or(0.0) >= 1500.0;
    let split = RwSignal::new(match util::store_get(K_SPLIT).as_deref() {
        Some("1") => true,
        Some("0") => false,
        _ => wide,
    });
    let restoring = RwSignal::new(false);
    let busy = RwSignal::new(false);

    // Versions, newest first. A 404 (nothing here that we may see) is an empty history.
    Effect::new(move |_| {
        state.seq.track();
        let (s, p) = (slug.get_value(), path.get_value());
        spawn_local(async move {
            let url =
                format!("/brains/{}/history/{}?limit=500", paths::encode_segment(&s), paths::encode_path(&p));
            let list = api::get::<Changes>(&url).await.map(|c| c.changes).unwrap_or_default();
            if changes.try_get_untracked().map(|old| old.as_ref() != Some(&list)).unwrap_or(false) {
                changes.set(Some(list));
            }
        });
    });

    let can_write = Memo::new(move |_| {
        let p = path.get_value();
        match state.entry(&p) {
            Some(e) => e.level.can_write(),
            // Nothing at this path any more: restoring creates it in its folder.
            None => state.dir_level(paths::parent(&p)).can_write(),
        }
    });
    let query = move |name: &str| util::query_param(&state.route.get().1, name);
    let latest = Memo::new(move |_| changes.with(|c| c.as_ref().and_then(|c| c.first().map(|c| c.seq))));
    // The version looked at, and the one it is compared with (0 = nothing, the file did not exist).
    let to = Memo::new(move |_| {
        let wanted = query("history").or_else(|| query("v")).and_then(|v| v.parse::<i64>().ok());
        changes.with(|c| {
            let list = c.as_ref()?;
            wanted.filter(|w| list.iter().any(|c| c.seq == *w)).or_else(|| list.first().map(|c| c.seq))
        })
    });
    let from = Memo::new(move |_| {
        let wanted = query("base").and_then(|v| v.parse::<i64>().ok());
        let target = to.get()?;
        changes.with(|c| {
            let list = c.as_ref()?;
            if let Some(w) = wanted.filter(|w| *w == 0 || list.iter().any(|c| c.seq == *w)) {
                return Some(w);
            }
            // By default: the version just before.
            let index = list.iter().position(|c| c.seq == target)?;
            Some(list.get(index + 1).map(|c| c.seq).unwrap_or(0))
        })
    });
    let change_of =
        move |seq: i64| changes.with(|c| c.as_ref().and_then(|l| l.iter().find(|c| c.seq == seq).cloned()));

    // Fetch the two versions being compared (once each).
    let ensure = move |seq: i64| {
        if seq == 0 || contents.with_untracked(|c| c.contains_key(&seq)) {
            return;
        }
        let Some(change) =
            changes.with_untracked(|c| c.as_ref().and_then(|l| l.iter().find(|c| c.seq == seq).cloned()))
        else {
            return;
        };
        if change.op == "delete" {
            contents.update(|c| {
                c.insert(seq, Content::Deleted);
            });
            return;
        }
        if !is_text {
            return;
        }
        let (s, p) = (slug.get_value(), path.get_value());
        spawn_local(async move {
            let content = match api::read_text(&s, &p, Some(seq)).await {
                Ok(loaded) => Content::Text(loaded.text),
                Err(e) => Content::Failed(e.text()),
            };
            contents.update(|c| {
                c.insert(seq, content);
            });
        });
    };
    Effect::new(move |_| {
        if let Some(seq) = to.get() {
            ensure(seq);
        }
        if let Some(seq) = from.get() {
            ensure(seq);
        }
    });

    let content_of = move |seq: i64| -> Option<Content> {
        if seq == 0 {
            return Some(Content::Text(String::new()));
        }
        contents.with(|c| c.get(&seq).cloned())
    };
    let compared = Memo::new(move |_| -> Option<Result<NoteDiff, String>> {
        let (a, b) = (content_of(from.get()?)?, content_of(to.get()?)?);
        if let Content::Failed(e) = &a {
            return Some(Err(e.clone()));
        }
        if let Content::Failed(e) = &b {
            return Some(Err(e.clone()));
        }
        Some(Ok(if is_markdown {
            diff_note(a.text(), b.text())
        } else {
            NoteDiff { properties: None, body: diff(a.text(), b.text()) }
        }))
    });

    let go = move |to_seq: i64, from_seq: Option<i64>| {
        nav(&history_url(&slug.get_value(), &path.get_value(), Some(to_seq), from_seq));
    };
    let set_split = move |value: bool| {
        split.set(value);
        util::store_set(K_SPLIT, if value { "1" } else { "0" });
    };

    // What restoring would change, compared with the file as it is now.
    let restore_diff = Memo::new(move |_| -> Option<NoteDiff> {
        if !restoring.get() || !is_text {
            return None;
        }
        let current = latest.get().and_then(content_of)?;
        let target = content_of(to.get()?)?;
        Some(if is_markdown {
            diff_note(current.text(), target.text())
        } else {
            NoteDiff { properties: None, body: diff(current.text(), target.text()) }
        })
    });
    Effect::new(move |_| {
        if restoring.get() {
            if let Some(seq) = latest.get() {
                ensure(seq);
            }
        }
    });

    let restore = move |_| {
        let (Some(target), Some(current)) = (to.get_untracked(), latest.get_untracked()) else { return };
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let (s, p) = (slug.get_value(), path.get_value());
        let current_change =
            changes.with_untracked(|c| c.as_ref().and_then(|l| l.iter().find(|c| c.seq == current).cloned()));
        let exists = current_change.as_ref().map(|c| c.op != "delete").unwrap_or(false);
        let hash = current_change.and_then(|c| c.hash).unwrap_or_default();
        let text = contents.with_untracked(|c| c.get(&target).cloned());
        spawn_local(async move {
            // Restoring writes a new version on top of the current one; nothing is rewritten.
            let result = if is_text {
                let body = text.map(|c| c.text().to_string()).unwrap_or_default();
                let query =
                    if exists { format!("mode=merge&base={hash}") } else { "mode=create".to_string() };
                api::write_text(&s, &p, &body, &query).await
            } else {
                match api::read_bytes(&s, &p, target).await {
                    Ok(bytes) => {
                        let query =
                            if exists { format!("if_match={hash}") } else { "mode=create".to_string() };
                        api::write(&s, &p, bytes, &query).await
                    }
                    Err(e) => Err(e),
                }
            };
            match result {
                Ok(_) => {
                    state.success(tu("ui-version-restored"));
                    state.load_tree().await;
                    nav(&url_for(&s, &p));
                }
                Err(e) => state.error(&e),
            }
            busy.set(false);
        });
    };

    let note_url = url_for(&slug.get_value(), &path.get_value());
    let name = paths::title_of(&path.get_value()).to_string();
    let back_name = name.clone();

    let timeline = move || {
        let list = changes.get().unwrap_or_default();
        let now = state.now.get().max(list.first().map(|c| c.at).unwrap_or(0));
        let newest = list.first().map(|c| c.seq);
        let oldest = list.last().map(|c| c.seq);
        let mut last_day = String::new();
        list.into_iter()
            .map(|c| {
                let day = timefmt::absolute(c.at, util::tz_offset())[..10].to_string();
                let header = (day != last_day).then(|| {
                    last_day = day.clone();
                    view! { <h3 class="tl-day">{day_label(now, c.at)}</h3> }
                });
                let seq = c.seq;
                let deleted = c.op == "delete";
                let kind = c.kind(Some(seq) == oldest);
                // A move is told as such, with the way to the other half of the story.
                let moved = match &kind {
                    ChangeKind::MovedFrom(other) => Some(("ui-moved-from", other.clone())),
                    ChangeKind::MovedTo(other) => Some(("ui-moved-to", other.clone())),
                    _ => None,
                };
                view! {
                    {header}
                    <a
                        class="tl-item"
                        class:active=move || to.get() == Some(seq)
                        class:base=move || from.get() == Some(seq)
                        href=history_url(&slug.get_value(), &path.get_value(), Some(seq), None)
                        aria-current=move || (to.get() == Some(seq)).then_some("true")
                        data-seq=seq
                    >
                        <span class="tl-dot" class:ai=c.ai().is_some() class:del=deleted></span>
                        <span class="tl-main">
                            <span class="tl-who">{change_who(&c)}</span>
                            <span class="tl-meta">{clock(c.at)} " · " {via_label(&c)}</span>
                        </span>
                        <span class="tl-tags">
                            {(Some(seq) == newest && !deleted).then(|| view! { <span class="pill ok">{tr("ui-version-current")}</span> })}
                            {(kind == ChangeKind::Deleted).then(|| view! { <span class="pill danger">{tr("ui-deleted")}</span> })}
                            {(kind == ChangeKind::Created).then(|| view! { <span class="pill neutral">{tr("ui-version-created")}</span> })}
                            {moved.is_some().then(|| view! { <span class="pill accent">{tr("ui-moved")}</span> })}
                        </span>
                    </a>
                    {moved.map(|(key, other)| view! {
                        <a class="tl-move" data-move=key href=history_url(&slug.get_value(), &other, None, None) title=other.clone()>
                            {icon("history")}
                            <span>{ta(key, &[("path", &other)])}</span>
                        </a>
                    })}
                }
            })
            .collect_view()
    };

    let selector = move |value: Memo<Option<i64>>, label: &'static str, is_from: bool| {
        view! {
            <label class="cmp-field">
                <span>{tr(label)}</span>
                <select
                    class="select"
                    data-select=if is_from { "from" } else { "to" }
                    on:change=move |e| {
                        let chosen = event_target_value(&e).parse::<i64>().unwrap_or(0);
                        if is_from {
                            if let Some(target) = to.get_untracked() {
                                go(target, Some(chosen));
                            }
                        } else {
                            go(chosen, from.get_untracked().filter(|f| *f != 0 && *f != chosen));
                        }
                    }
                >
                    {move || {
                        let current = value.get();
                        let mut options: Vec<AnyView> = changes
                            .get()
                            .unwrap_or_default()
                            .iter()
                            .map(|c| {
                                let selected = current == Some(c.seq);
                                view! { <option value=c.seq selected=selected>{version_label(c)}</option> }.into_any()
                            })
                            .collect();
                        if is_from {
                            options.push(view! { <option value="0" selected=current == Some(0)>{tr("ui-version-nothing")}</option> }.into_any());
                        }
                        options
                    }}
                </select>
            </label>
        }
    };

    let download_url = move || {
        to.get().map(|seq| {
            format!("{}?seq={seq}&download=1", api::file_url(&slug.get_value(), &path.get_value()))
        })
    };
    let to_is_current = move || to.get().is_some() && to.get() == latest.get();
    let to_deleted = move || to.get().and_then(change_of).map(|c| c.op == "delete").unwrap_or(false);

    view! {
        <section class="history" data-history>
            <header class=move || if state.mobile.get() { "m-top" } else { "note-head" }>
                <a class="back grow" href=note_url.clone() data-action="history-back">
                    {icon("chevron-left")}
                    <span>{back_name.clone()}</span>
                </a>
            </header>
            <h1 class="history-title">{move || ta("ui-history-of", &[("name", &name)])}</h1>
            {move || match changes.get() {
                None => view! { <Skeleton lines=6 /> }.into_any(),
                Some(list) if list.is_empty() => view! {
                    <Empty icon_name="history" title=Signal::derive(|| t("ui-history-unavailable")) hint=Signal::derive(|| t("ui-history-unavailable-hint")) />
                }
                    .into_any(),
                Some(list) => {
                    let count = list.len();
                    view! {
                        <div class="history-grid">
                            <nav class="timeline" aria-label=tr("ui-history-versions") data-list="timeline">
                                <p class="tl-count">{move || ta("ui-history-count", &[("n", &count.to_string())])}</p>
                                {timeline}
                            </nav>
                            <div class="history-main">
                                <div class="cmp-bar">
                                    {is_text.then(|| view! {
                                        {selector(from, "ui-compare-from", true)}
                                        <span class="cmp-arrow" aria-hidden="true">"→"</span>
                                        {selector(to, "ui-compare-to", false)}
                                    })}
                                    <span class="grow"></span>
                                    {move || compared.get().and_then(|c| c.ok()).map(|d| view! { <DiffStats added=d.added() removed=d.removed() /> })}
                                </div>
                                <div class="cmp-bar">
                                    {is_text.then(|| view! {
                                        <div class="seg" role="group" aria-label=tr("ui-diff-layout")>
                                            <button type="button" class:on=move || !split.get() aria-pressed=move || if split.get() { "false" } else { "true" } data-action="diff-unified" on:click=move |_| set_split(false)>
                                                {tr("ui-diff-unified")}
                                            </button>
                                            <button type="button" class:on=move || split.get() aria-pressed=move || if split.get() { "true" } else { "false" } data-action="diff-split" on:click=move |_| set_split(true)>
                                                {tr("ui-diff-split")}
                                            </button>
                                        </div>
                                        <Show when=move || !to_is_current()>
                                            <button class="btn small" type="button" data-action="compare-current" on:click=move |_| {
                                                if let (Some(selected), Some(newest)) = (to.get_untracked(), latest.get_untracked()) {
                                                    go(newest, Some(selected));
                                                }
                                            }>{tr("ui-compare-current")}</button>
                                        </Show>
                                    })}
                                    <span class="grow"></span>
                                    <Show when=move || !to_deleted()>
                                        {move || download_url().map(|u| view! {
                                            <crate::components::ui::DownloadLink url=u name=paths::file_name(&path.get_value()).to_string() class="btn small" />
                                        })}
                                    </Show>
                                    <Show when=move || can_write.get() && !to_is_current() && !to_deleted()>
                                        <button class="btn small primary" type="button" data-action="restore" on:click=move |_| restoring.set(true)>
                                            {tr("ui-version-restore")}
                                        </button>
                                    </Show>
                                </div>
                                {if is_text {
                                    view! {
                                        {move || match compared.get() {
                                            None => view! { <Skeleton lines=5 /> }.into_any(),
                                            Some(Err(message)) => view! { <p class="form-error" role="alert">{message}</p> }.into_any(),
                                            Some(Ok(d)) => view! { <DiffView diff=d side=split /> }.into_any(),
                                        }}
                                    }
                                        .into_any()
                                } else {
                                    view! { <p class="diff-note" data-diff="binary">{tr("ui-diff-binary")}</p> }.into_any()
                                }}
                            </div>
                        </div>
                    }
                        .into_any()
                }
            }}
            <Show when=move || restoring.get()>
                <Dialog title=Signal::derive(|| t("ui-restore-title")) on_close=move |_| restoring.set(false) wide=true>
                    <p>{tr("ui-restore-explain")}</p>
                    {move || {
                        if !is_text {
                            return ().into_any();
                        }
                        match restore_diff.get() {
                            None => view! { <Skeleton lines=3 /> }.into_any(),
                            Some(d) => view! {
                                <div class="row"><DiffStats added=d.added() removed=d.removed() /></div>
                                <div class="restore-diff"><DiffView diff=d side=Signal::derive(|| false) /></div>
                            }
                                .into_any(),
                        }
                    }}
                    <div class="dialog-actions">
                        <button class="btn" type="button" on:click=move |_| restoring.set(false)>{tr("ui-cancel")}</button>
                        <button class="btn primary" type="button" data-action="restore-confirm" data-autofocus disabled=move || busy.get() on:click=restore>
                            {tr("ui-version-restore")}
                        </button>
                    </div>
                </Dialog>
            </Show>
        </section>
    }
}
