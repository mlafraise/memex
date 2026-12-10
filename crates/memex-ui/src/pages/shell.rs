//! The application shell: activity bar, explorer, tabbed main
//! card and the right column of small cards — or the mobile layout.

use crate::app::Page;
use crate::components::dialogs::ModalHost;
use crate::components::explorer::{upload_files, BrainMenu, Explorer, TreeMenu, UploadPicker};
use crate::components::icons::{icon, Logo};
use crate::components::info::InfoColumn;
use crate::components::palette::Palette;
use crate::components::popover::Popover;
use crate::components::ui::{Avatar, Dialog, Empty, Skeleton};
use crate::i18n::{self, t, tr};
use crate::logic::paths;
use crate::pages;
use crate::state::{self, app, nav, url_for, Modal, Theme};
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

/// Path of the note or folder being shown (`""` elsewhere).
pub fn active_path_untracked() -> String {
    match Page::parse(&app().route.get_untracked().0) {
        Page::Brain { path, .. } => path,
        _ => String::new(),
    }
}

/// Pull distance (CSS pixels) from which releasing refreshes.
const PULL_THRESHOLD: f64 = 60.0;

/// What the main card shows.
#[derive(Debug, Clone, PartialEq)]
enum Main {
    Loading,
    NoBrains,
    MissingBrain,
    LockedBrain(String),
    Folder(String),
    File(String),
    Missing(String),
    History(String),
    Activity,
    ToSort,
    Graph,
    Search,
    Settings(String),
    Admin(String),
}

#[component]
pub fn Shell() -> impl IntoView {
    let state = app();
    let page = expect_context::<Memo<Page>>();

    // Keep the brain in sync with the URL.
    Effect::new(move |_| {
        let current = page.get();
        match &current {
            Page::Brain { slug, .. } | Page::Graph { slug } => state.open_brain(slug),
            _ => {
                if !state.brains_loaded.get() {
                    return;
                }
                let brains = state.brains.get();
                let last = state.last_brain().filter(|l| brains.iter().any(|b| b.slug == *l));
                let pick = last.or_else(|| brains.first().map(|b| b.slug.clone()));
                match (&current, pick) {
                    (Page::Root, Some(slug)) => state::nav_replace(&url_for(&slug, "")),
                    (Page::GraphOfLast, Some(slug)) => {
                        state::nav_replace(&format!("{}/graph", url_for(&slug, "")))
                    }
                    (Page::GraphOfLast, None) => state::nav_replace("/"),
                    (_, Some(slug)) => state.open_brain(&slug),
                    _ => {}
                }
            }
        }
    });

    let active = Memo::new(move |_| match page.get() {
        Page::Brain { path, .. } => path,
        _ => String::new(),
    });

    let main = Memo::new(move |_| match page.get() {
        Page::Brain { path, .. } => {
            if state.tree_missing.get() {
                Main::MissingBrain
            } else if let Some(why) = state.tree_locked.get() {
                Main::LockedBrain(why)
            } else if !state.tree_ready() {
                Main::Loading
            } else if path.is_empty() {
                match util::query_param(&state.route.get().1, "view").as_deref() {
                    Some("activity") => Main::Activity,
                    Some("to-sort") => Main::ToSort,
                    _ => Main::Folder(path),
                }
            } else {
                let query = state.route.get().1;
                let history = util::query_pairs(&query).iter().any(|(k, _)| k == "history" || k == "v");
                match state.tree.with(|t| t.iter().find(|e| e.path == path).map(|e| e.is_dir)) {
                    // The history of a path is shown whether or not a file is still there.
                    Some(false) | None if history => Main::History(path),
                    Some(true) => Main::Folder(path),
                    Some(false) => Main::File(path),
                    None => Main::Missing(path),
                }
            }
        }
        Page::Graph { .. } => Main::Graph,
        Page::Search => Main::Search,
        // "This device" only exists in the desktop app, which the status tells.
        Page::Settings(_) if state.status.with(|s| s.is_none()) => Main::Loading,
        Page::Settings(tab) => Main::Settings(tab),
        Page::Admin(tab) => Main::Admin(tab),
        Page::Root if state.brains_loaded.get() && state.brains.with(|b| b.is_empty()) => Main::NoBrains,
        _ => Main::Loading,
    });

    // Opening a file gives it a tab.
    Effect::new(move |_| {
        if let Main::File(path) = main.get() {
            state.open_tab(&path);
            state.set_last_note(&path);
        }
    });

    // The document title follows what is shown.
    Effect::new(move |_| {
        let name = match main.get() {
            Main::File(p) | Main::Folder(p) if !p.is_empty() => paths::title_of(&p).to_string(),
            Main::Graph => t("ui-graph"),
            Main::Search => t("ui-search"),
            Main::Settings(_) => t("ui-settings"),
            Main::Admin(_) => t("ui-administration"),
            _ => state.brain().map(|b| b.name).unwrap_or_default(),
        };
        let title = if name.is_empty() { "Memex".to_string() } else { format!("{name} — Memex") };
        if let Some(doc) = util::document() {
            doc.set_title(&title);
        }
    });

    // One hidden file input serves every "Upload files" action.
    let upload_dir = RwSignal::new(String::new());
    let upload_input = NodeRef::<leptos::html::Input>::new();
    provide_context(UploadPicker(Callback::new(move |dir: String| {
        upload_dir.set(dir);
        if let Some(input) = upload_input.get_untracked() {
            input.set_value("");
            input.click();
        }
    })));

    // Mobile: collapsing title and pull-to-refresh on the screens that list notes.
    let scrolled = RwSignal::new(false);
    let pull = RwSignal::new(0.0f64);
    let pull_from = StoredValue::new(None::<i32>);
    let refreshing = RwSignal::new(false);
    let can_refresh = move || matches!(main.get_untracked(), Main::Folder(_) | Main::Activity);
    Effect::new(move |_| {
        main.track();
        scrolled.set(false);
        state.needs_connection.set(false);
    });

    let content = move || {
        match main.get() {
        Main::Loading => view! { <div class="note"><Skeleton lines=6 /></div> }.into_any(),
        Main::NoBrains => view! { <NoBrains /> }.into_any(),
        Main::MissingBrain => view! {
            <Empty icon_name="brain" title=Signal::derive(|| t("ui-brain-missing")) hint=Signal::derive(|| t("ui-brain-missing-hint"))>
                <a class="btn" href="/">{tr("ui-go-home")}</a>
            </Empty>
        }
            .into_any(),
        Main::LockedBrain(why) => view! {
            <div data-state="brain-locked">
                <Empty icon_name="lock" title=Signal::derive(|| t("ui-brain-locked")) hint=Signal::derive(move || why.clone())>
                    <a class="btn" href="/settings">{tr("ui-settings")}</a>
                </Empty>
            </div>
        }
            .into_any(),
        Main::Folder(path) => view! { <pages::folder::FolderView dir=path /> }.into_any(),
        Main::File(path) => view! { <pages::note::FileView path=path /> }.into_any(),
        Main::Missing(path) => view! { <pages::note::MissingNote path=path /> }.into_any(),
        Main::History(path) => view! { <pages::history::HistoryView path=path /> }.into_any(),
        Main::Activity => view! { <pages::folder::ActivityView /> }.into_any(),
        Main::ToSort => view! { <pages::tosort::ToSortView /> }.into_any(),
        Main::Graph => view! { <pages::graph::GraphView /> }.into_any(),
        Main::Search => view! { <pages::search::SearchView /> }.into_any(),
        Main::Settings(tab) => view! { <pages::settings::Settings tab=tab /> }.into_any(),
        Main::Admin(tab) => view! { <pages::admin::Admin tab=tab /> }.into_any(),
    }
    };

    let show_right = move || {
        state.right_open.get()
            && matches!(main.get(), Main::File(_) | Main::Folder(_) | Main::Activity | Main::History(_))
    };
    let is_file = Signal::derive(move || matches!(main.get(), Main::File(_) | Main::History(_)));
    let flush = move || matches!(main.get(), Main::Graph);

    view! {
        <input
            node_ref=upload_input
            type="file"
            multiple
            hidden
            aria-hidden="true"
            tabindex="-1"
            data-upload
            on:change=move |e| {
                let input = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok());
                if let Some(files) = input.and_then(|i| i.files()) {
                    upload_files(state, upload_dir.get_untracked(), files);
                }
            }
        />
        <Show
            when=move || !state.mobile.get()
            fallback=move || view! {
                <div class="m-shell" class:scrolled=move || scrolled.get()>
                    <main
                        class="m-body"
                        on:scroll=move |e| {
                            let top = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).map(|el| el.scroll_top()).unwrap_or(0);
                            if scrolled.get_untracked() != (top > 56) {
                                scrolled.set(top > 56);
                            }
                        }
                        on:touchstart=move |e| {
                            let at_top = e.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).map(|el| el.scroll_top() <= 0).unwrap_or(false);
                            let y = e.touches().get(0).map(|t| t.client_y()).unwrap_or(0);
                            pull_from.set_value((at_top && can_refresh()).then_some(y));
                        }
                        on:touchmove=move |e| {
                            if let Some(start) = pull_from.get_value() {
                                let y = e.touches().get(0).map(|t| t.client_y()).unwrap_or(start);
                                let distance = (f64::from(y - start) * 0.5).clamp(0.0, 84.0);
                                if (pull.get_untracked() - distance).abs() > 1.0 {
                                    pull.set(distance);
                                }
                            }
                        }
                        on:touchend=move |_| {
                            pull_from.set_value(None);
                            if pull.get_untracked() >= PULL_THRESHOLD {
                                refreshing.set(true);
                                spawn_local(async move {
                                    state.load_brains().await;
                                    state.load_tree().await;
                                    refreshing.set(false);
                                });
                            }
                            pull.set(0.0);
                        }
                    >
                        <div
                            class="ptr"
                            class:ready=move || { PULL_THRESHOLD <= pull.get() }
                            class:busy=move || refreshing.get()
                            style=move || format!("height:{}px", if refreshing.get() { 44.0 } else { pull.get() })
                            role="status"
                            aria-hidden=move || { if refreshing.get() || 0.0 < pull.get() { "false" } else { "true" } }
                        >
                            {icon("refresh")}
                        </div>
                        {content}
                    </main>
                    <MobileTabs />
                </div>
            }
        >
            <div
                class="shell"
                class:no-explorer=move || !state.explorer_open.get()
                style=move || format!("--explorer-w:{}px", state.explorer_width.get())
            >
                <ActivityBar />
                <Show when=move || state.explorer_open.get()>
                    <Explorer active=active />
                </Show>
                <main class="main card">
                    <TabBar active=active title=Signal::derive(move || match main.get() {
                        Main::Graph => t("ui-graph"),
                        Main::Search => t("ui-search"),
                        Main::Settings(_) => t("ui-settings"),
                        Main::Admin(tab) => pages::admin::ADMIN_TABS
                            .iter()
                            .find(|entry| entry.0 == tab)
                            .map(|entry| t(entry.1))
                            .unwrap_or_else(|| t("ui-members-sharing")),
                        Main::Activity => t("ui-activity"),
                        Main::ToSort => t("ui-to-sort"),
                        Main::Folder(p) if !p.is_empty() => paths::file_name(&p).to_string(),
                        Main::Folder(_) => t("ui-home"),
                        _ => String::new(),
                    }) />
                    <div class="main-body" class:flush=flush>{content}</div>
                </main>
                <Show when=show_right>
                    <InfoColumn path=active is_note=is_file />
                </Show>
            </div>
        </Show>
        <TreeMenu />
        <ModalHost />
        <Show when=move || state.sync_open.get()>
            <Dialog title=Signal::derive(|| t("ui-sync-title")) on_close=move |_| state.sync_open.set(false)>
                <crate::components::sync::SyncPanel />
                <a class="link-btn" href="/settings/device" on:click=move |_| state.sync_open.set(false)>{tr("ui-settings-device")}</a>
            </Dialog>
        </Show>
        <Show when=move || state.palette.get()>
            <Palette />
        </Show>
    }
}

#[component]
fn NoBrains() -> impl IntoView {
    let state = app();
    let can_create = move || state.me().map(|m| m.can_create_brain).unwrap_or(false);
    view! {
        <Empty
            icon_name="brain"
            title=Signal::derive(|| t("ui-no-brains"))
            hint=Signal::derive(move || if can_create() { t("ui-no-brains-hint") } else { t("ui-no-brains-guest") })
        >
            <Show when=can_create>
                <button class="btn primary" type="button" data-action="new-brain" on:click=move |_| state.modal.set(Some(Modal::NewBrain))>
                    {icon("plus")}
                    {tr("ui-new-brain")}
                </button>
                <button class="btn" type="button" data-action="import" on:click=move |_| state.modal.set(Some(Modal::Import { into: None }))>
                    {icon("upload")}
                    {tr("ui-import")}
                </button>
            </Show>
        </Empty>
    }
}

#[component]
fn ActivityBar() -> impl IntoView {
    let state = app();
    let page = expect_context::<Memo<Page>>();
    let user_menu = RwSignal::new(false);
    let home = move || {
        let slug = state.slug.get();
        if slug.is_empty() {
            "/".to_string()
        } else {
            url_for(&slug, "")
        }
    };
    let is = move |f: fn(&Page) -> bool| move || f(&page.get());
    let guest = move || state.me().map(|m| m.user.is_guest()).unwrap_or(true);
    view! {
        <nav class="activity card" aria-label=tr("ui-main-navigation")>
            <a class="brand" href=home aria-label="Memex" title="Memex">
                <Logo size=22 />
            </a>
            <crate::components::spaces::SpaceSwitch />
            <button
                class="act-btn"
                class:active=move || state.explorer_open.get() && matches!(page.get(), Page::Brain { .. })
                type="button"
                aria-label=tr("ui-files")
                title=tr("ui-files")
                aria-pressed=move || if state.explorer_open.get() { "true" } else { "false" }
                on:click=move |_| {
                    if matches!(page.get_untracked(), Page::Brain { .. }) || !state.explorer_open.get_untracked() {
                        state.toggle_explorer();
                    } else {
                        nav(&home());
                    }
                }
            >
                {icon("file")}
            </button>
            <a class="act-btn" class:active=is(|p| *p == Page::Search) href="/search" aria-label=tr("ui-search") title=tr("ui-search")>
                {icon("search")}
            </a>
            <a
                class="act-btn"
                class:active=is(|p| matches!(p, Page::Graph { .. }))
                href=move || graph_href(&state.slug.get())
                aria-label=tr("ui-graph")
                title=tr("ui-graph")
            >
                {icon("graph")}
            </a>
            <a
                class="act-btn"
                class:active=move || util::query_param(&state.route.get().1, "view").as_deref() == Some("activity")
                href=move || format!("{}?view=activity", home())
                aria-label=tr("ui-activity")
                title=tr("ui-activity")
            >
                {icon("history")}
            </a>
            <a
                class="act-btn"
                class:active=move || util::query_param(&state.route.get().1, "view").as_deref() == Some("to-sort")
                href=move || format!("{}?view=to-sort", home())
                aria-label=tr("ui-to-sort")
                title=tr("ui-to-sort")
                data-nav="to-sort"
            >
                {icon("archive")}
            </a>
            <Show when=move || state.is_local()>
                <a
                    class="act-btn"
                    class:active=is(|p| matches!(p, Page::Admin(_)))
                    href="/admin/brains"
                    data-action="manage-brains"
                    aria-label=tr("ui-local-manage-brains")
                    title=tr("ui-local-manage-brains")
                >
                    {icon("brain")}
                </a>
            </Show>
            <Show when=move || !guest() && !state.is_local()>
                <a
                    class="act-btn"
                    class:active=is(|p| matches!(p, Page::Admin(_)))
                    href="/admin/members"
                    aria-label=tr("ui-members-sharing")
                    title=tr("ui-members-sharing")
                >
                    {icon("users")}
                </a>
            </Show>
            <div class="spacer"></div>
            <a class="act-btn" class:active=is(|p| matches!(p, Page::Settings(_))) href="/settings/profile" aria-label=tr("ui-settings") title=tr("ui-settings")>
                {icon("settings")}
            </a>
            <button
                class="avatar-btn"
                type="button"
                aria-haspopup="menu"
                aria-label=tr("ui-account")
                title=move || state.me().map(|m| m.user.name).unwrap_or_default()
                on:click=move |_| user_menu.set(true)
            >
                {move || view! { <Avatar name=state.me().map(|m| m.user.name).unwrap_or_default() /> }}
            </button>
            <Popover open=user_menu style="left:54px;bottom:10px;min-width:230px" label=Signal::derive(|| t("ui-account"))>
                <UserMenu />
            </Popover>
        </nav>
    }
}

/// Account menu: settings, theme, language, sign out.
#[component]
pub fn UserMenu() -> impl IntoView {
    let state = app();
    let guest = move || state.me().map(|m| m.user.is_guest()).unwrap_or(true);
    view! {
        // The phone layout has no activity bar: the spaces are reached from here.
        <Show when=move || state.mobile.get() && state.is_desktop()>
            <crate::components::spaces::SpaceMenu />
            <div class="menu-sep"></div>
        </Show>
        <div style="padding:6px 9px 8px;line-height:1.35">
            <div style="font-weight:600">{move || state.me().map(|m| m.user.name).unwrap_or_default()}</div>
            <div class="muted" style="font-size:12px" data-field="account-line">{move || if state.is_local() { t("ui-local-badge") } else { state.me().map(|m| m.user.email).unwrap_or_default() }}</div>
        </div>
        <div class="menu-sep"></div>
        <a class="menu-item" role="menuitem" href="/settings/profile">{icon("settings")}{tr("ui-settings")}</a>
        <a class="menu-item" role="menuitem" href="/settings/connected">{icon("sparkle")}{tr("ui-connected-ais")}</a>
        <Show when=move || state.is_local()>
            <a class="menu-item" role="menuitem" href="/admin/brains">{icon("brain")}{tr("ui-local-manage-brains")}</a>
        </Show>
        <Show when=move || !guest() && !state.is_local()>
            <a class="menu-item" role="menuitem" href="/admin/members">{icon("users")}{tr("ui-members-sharing")}</a>
        </Show>
        <Show when=move || state.is_admin()>
            <a class="menu-item" role="menuitem" href="/admin/settings">{icon("shield")}{tr("ui-administration")}</a>
        </Show>
        <div class="menu-sep"></div>
        <button class="menu-item" role="menuitem" type="button" on:click=move |_| state.toggle_theme()>
            {move || icon(if state.theme.get() == Theme::Dark { "sun" } else { "moon" })}
            {move || if state.theme.get() == Theme::Dark { t("ui-theme-light") } else { t("ui-theme-dark") }}
        </button>
        {memex_i18n::LANGS
            .iter()
            .map(|(code, name)| {
                view! {
                    <button class="menu-item" role="menuitemradio" type="button" lang=*code
                        aria-checked=move || if i18n::locale() == *code { "true" } else { "false" }
                        on:click=move |_| {
                            i18n::set_locale(code);
                            pages::settings::save_locale(code);
                        }>
                        {icon("globe")}
                        <span>{*name}</span>
                        <Show when=move || i18n::locale() == *code>
                            <span class="check">{icon("check")}</span>
                        </Show>
                    </button>
                }
            })
            .collect_view()}
        // Links that leave the app: a new tab in a browser, the system
        // browser from the desktop and mobile apps.
        {move || state.feedback_urls().map(|(bug, idea)| view! {
            <div class="menu-sep"></div>
            <div class="menu-label" data-menu="help">{tr("ui-help-feedback")}</div>
            <a class="menu-item" role="menuitem" href=bug target="_blank" rel="noopener noreferrer" data-action="report-bug">
                {icon("bug")}{tr("ui-report-bug")}
            </a>
            <a class="menu-item" role="menuitem" href=idea target="_blank" rel="noopener noreferrer" data-action="suggest-idea">
                {icon("bulb")}{tr("ui-suggest-idea")}
            </a>
        })}
        <Show when=move || !state.is_local()>
            <div class="menu-sep"></div>
            <button class="menu-item" role="menuitem" type="button" data-action="sign-out" on:click=move |_| state.sign_out()>
                {icon("logout")}
                {tr("ui-sign-out")}
            </button>
        </Show>
    }
}

#[component]
fn TabBar(#[prop(into)] active: Signal<String>, #[prop(into)] title: Signal<String>) -> impl IntoView {
    let state = app();
    let shortcut = if util::is_mac() { "⌘K" } else { "Ctrl K" };
    let close = move |path: String| {
        if state.dirty.with_untracked(|d| d.contains(&path))
            && !util::confirm(&i18n::tu("ui-unsaved-confirm"))
        {
            return;
        }
        if let Some(next) = state.close_tab(&path, &active.get_untracked()) {
            nav(&url_for(&state.slug.get_untracked(), &next));
        }
    };
    view! {
        <div class="tabbar">
            <div class="tabs" role="tablist" aria-label=tr("ui-open-notes")>
                <For each=move || state.tabs.get() key=|p| p.clone() let:path>
                    {
                        let p = StoredValue::new(path.clone());
                        let href = url_for(&state.slug.get_untracked(), &path);
                        view! {
                            <a
                                class="tab"
                                class:active=move || active.get() == p.get_value()
                                role="tab"
                                aria-selected=move || if active.get() == p.get_value() { "true" } else { "false" }
                                href=href
                                title=path.clone()
                                on:auxclick=move |e| {
                                    if e.button() == 1 {
                                        e.prevent_default();
                                        close(p.get_value());
                                    }
                                }
                            >
                                <span class="tab-name">{paths::title_of(&path).to_string()}</span>
                                <Show when=move || state.dirty.with(|d| d.contains(&p.get_value()))>
                                    <span class="dirty-dot" role="img" aria-label=tr("ui-unsaved") title=tr("ui-unsaved")></span>
                                </Show>
                                <button
                                    class="tab-close"
                                    type="button"
                                    aria-label=move || crate::i18n::ta("ui-close-tab", &[("name", paths::title_of(&p.get_value()))])
                                    on:click=move |e| {
                                        e.prevent_default();
                                        e.stop_propagation();
                                        close(p.get_value());
                                    }
                                >
                                    {icon("x")}
                                </button>
                            </a>
                        }
                    }
                </For>
                <Show when=move || !title.get().is_empty()>
                    <span class="tab active" role="tab" aria-selected="true">
                        <span class="tab-name">{move || title.get()}</span>
                    </span>
                </Show>
            </div>
            <div class="tabbar-actions">
                <button class="cmd-btn" type="button" aria-keyshortcuts="Control+K Meta+K" on:click=move |_| state.palette.set(true)>
                    <span>{tr("ui-commands")}</span>
                    <kbd>{shortcut}</kbd>
                </button>
                <a class="icon-btn boxed" href=move || graph_href(&state.slug.get()) aria-label=tr("ui-graph") title=tr("ui-graph")>
                    {icon("graph")}
                </a>
                <button
                    class="icon-btn"
                    class:on=move || state.right_open.get()
                    type="button"
                    aria-label=tr("ui-toggle-details")
                    title=tr("ui-toggle-details")
                    aria-pressed=move || if state.right_open.get() { "true" } else { "false" }
                    on:click=move |_| state.toggle_right()
                >
                    {icon("panel")}
                </button>
            </div>
        </div>
    }
}

/// Bottom tab bar of the mobile layout: Home / Graph / More.
#[component]
fn MobileTabs() -> impl IntoView {
    let state = app();
    let page = expect_context::<Memo<Page>>();
    let home = move || {
        let slug = state.slug.get();
        if slug.is_empty() {
            "/".to_string()
        } else {
            url_for(&slug, "")
        }
    };
    let on_graph = move || matches!(page.get(), Page::Graph { .. });
    let on_more = move || matches!(page.get(), Page::Settings(_) | Page::Admin(_) | Page::Search);
    view! {
        <nav class="m-tabbar" aria-label=tr("ui-main-navigation")>
            <a href=home class:active=move || !on_graph() && !on_more() aria-current=move || (!on_graph() && !on_more()).then_some("page")>
                {icon("home")}
                <span>{tr("ui-home")}</span>
            </a>
            <a href=move || graph_href(&state.slug.get()) class:active=on_graph aria-current=move || on_graph().then_some("page")>
                {icon("graph")}
                <span>{tr("ui-graph")}</span>
            </a>
            <a href="/settings/more" class:active=on_more aria-current=move || on_more().then_some("page")>
                {icon("grid")}
                <span>{tr("ui-more")}</span>
            </a>
        </nav>
    }
}

/// Brain switcher used by the mobile home title.
#[component]
pub fn MobileBrainSwitch() -> impl IntoView {
    let state = app();
    let open = RwSignal::new(false);
    view! {
        <button class="m-title" type="button" aria-haspopup="menu" on:click=move |_| open.set(true)>
            <h1>{move || state.brain().map(|b| b.name).unwrap_or_default()}</h1>
            {icon("chevron-down")}
        </button>
        <Popover open=open style="left:14px;top:110px;min-width:240px" label=Signal::derive(|| t("ui-switch-brain"))>
            <BrainMenu />
        </Popover>
    }
}

/// Address of the graph of a brain, or of the last one opened when none
/// is selected. Never built by appending to the home address: "/" plus
/// "/graph" is "//graph", which a browser reads as another host.
fn graph_href(slug: &str) -> String {
    if slug.is_empty() {
        "/graph".to_string()
    } else {
        format!("{}/graph", url_for(slug, ""))
    }
}
