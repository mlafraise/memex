//! The explorer card: brain switcher, folder tree, status footer.

use crate::api;
use crate::components::icons::icon;
use crate::components::popover::{clamp_position, Popover};
use crate::i18n::{t, ta, tr, tu, tua};
use crate::logic::paths;
use crate::logic::search::search_url;
use crate::logic::tree::{self, Row};
use crate::logic::types::Level;
use crate::state::{app, nav, url_for, AppState, ContextMenu, Modal};
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

const DRAG_TYPE: &str = "text/x-memex-path";

/// Uploads files into `dir` (button, context menu, drop from the desktop).
pub fn upload_files(state: AppState, dir: String, files: web_sys::FileList) {
    let slug = state.slug.get_untracked();
    spawn_local(async move {
        let mut done = 0;
        for i in 0..files.length() {
            let Some(file) = files.get(i) else { continue };
            let name = file.name();
            if file.size() > api::MAX_UPLOAD {
                state.error_text(format!("{name}: {}", tu("error-too-large")));
                continue;
            }
            let path = paths::join(&dir, &name);
            match api::write(&slug, &path, file.into(), "mode=create").await {
                Ok(_) => done += 1,
                Err(e) => state.error_text(format!("{name}: {}", e.text())),
            }
        }
        if done > 0 {
            state.success(tua("ui-toast-uploaded", &[("n", &done.to_string())]));
            state.expand_to(&paths::join(&dir, "x"));
            state.load_tree().await;
        }
    });
}

/// Moves `from` into the folder `dir`.
pub fn move_into(state: AppState, from: String, dir: String) {
    let to = paths::join(&dir, paths::file_name(&from));
    if to == from || paths::is_within(&dir, &from) {
        return;
    }
    let slug = state.slug.get_untracked();
    spawn_local(async move {
        let body = serde_json::json!({ "from": from, "to": to });
        match api::exec("POST", &format!("/brains/{}/move", paths::encode_segment(&slug)), Some(&body)).await
        {
            Ok(()) => {
                let active = crate::pages::shell::active_path_untracked();
                state.path_moved(&from, &to);
                state.load_tree().await;
                if paths::is_within(&active, &from) && !active.is_empty() {
                    nav(&url_for(&slug, &format!("{to}{}", &active[from.len()..])));
                }
            }
            Err(e) => state.error(&e),
        }
    });
}

/// Folder where "new note" goes by default: the one being looked at.
pub fn default_dir(state: AppState, active: &str) -> String {
    let dir = match state.entry_untracked(active) {
        Some(e) if e.is_dir => active.to_string(),
        Some(_) => paths::parent(active).to_string(),
        None => String::new(),
    };
    if state.dir_level_untracked(&dir).can_write() {
        return dir;
    }
    if state.dir_level_untracked("").can_write() {
        return String::new();
    }
    // Read-only at the root: the first folder that can be written to.
    state
        .tree
        .with_untracked(|t| t.iter().find(|e| e.is_dir && e.level.can_write()).map(|e| e.path.clone()))
        .unwrap_or(dir)
}

pub fn can_write_somewhere(state: AppState) -> bool {
    state.dir_level("").can_write() || state.tree.with(|t| t.iter().any(|e| e.is_dir && e.level.can_write()))
}

#[component]
pub fn Explorer(#[prop(into)] active: Signal<String>) -> impl IntoView {
    let state = app();
    let switcher = RwSignal::new(false);
    let add_menu = RwSignal::new(false);
    let picker = use_context::<UploadPicker>();
    let focused = RwSignal::new(String::new());
    let drop_target = RwSignal::new(None::<String>);
    let dragging_resize = RwSignal::new(false);

    let has_archived = Memo::new(move |_| state.tree.with(|entries| entries.iter().any(|e| e.archived)));
    let rows = Memo::new(move |_| {
        let hide = state.hide_archived.get();
        state.tree.with(|entries| {
            state.expanded.with(|ex| {
                if hide && entries.iter().any(|e| e.archived) {
                    let shown: Vec<_> = entries.iter().filter(|e| !e.archived).cloned().collect();
                    tree::rows(&shown, ex)
                } else {
                    tree::rows(entries, ex)
                }
            })
        })
    });

    // Reveal the open note in the tree.
    Effect::new(move |_| {
        let path = active.get();
        if !path.is_empty() && state.tree_ready() {
            state.expand_to(&path);
        }
    });

    let pick_upload = move |dir: String| {
        if let Some(p) = picker {
            p.0.run(dir);
        }
    };

    let open_menu = move |x: i32, y: i32, path: String, is_dir: bool| {
        state.menu.set(Some(ContextMenu { x, y, path, is_dir }));
    };

    let focus_row = move |path: &str| {
        focused.set(path.to_string());
        let index = rows.with_untracked(|r| r.iter().position(|row| row.path == path));
        if let Some(i) = index {
            util::set_timeout(move || util::focus_selector(&format!(".tree [data-index=\"{i}\"]")), 0);
        }
    };

    let on_key = move |e: web_sys::KeyboardEvent| {
        let list = rows.get_untracked();
        if list.is_empty() {
            return;
        }
        let current = focused.get_untracked();
        let index = list.iter().position(|r| r.path == current);
        let row = index.and_then(|i| list.get(i)).cloned();
        let key = e.key();
        match key.as_str() {
            "ArrowDown" => {
                let next = index.map_or(0, |i| (i + 1).min(list.len() - 1));
                focus_row(&list[next].path);
            }
            "ArrowUp" => {
                let prev = index.map_or(0, |i| i.saturating_sub(1));
                focus_row(&list[prev].path);
            }
            "Home" => focus_row(&list[0].path),
            "End" => focus_row(&list[list.len() - 1].path),
            "ArrowRight" => {
                if let Some(r) = row {
                    if r.is_dir && !r.expanded {
                        state.toggle_folder(&r.path);
                    } else if r.is_dir {
                        if let Some(next) = index.and_then(|i| list.get(i + 1)) {
                            focus_row(&next.path);
                        }
                    }
                }
            }
            "ArrowLeft" => {
                if let Some(r) = row {
                    if r.is_dir && r.expanded {
                        state.toggle_folder(&r.path);
                    } else {
                        let parent = paths::parent(&r.path).to_string();
                        if !parent.is_empty() {
                            focus_row(&parent);
                        }
                    }
                }
            }
            "Enter" | " " => {
                if let Some(r) = row {
                    if r.is_dir && key == " " {
                        state.toggle_folder(&r.path);
                    } else {
                        if r.is_dir {
                            state.toggle_folder(&r.path);
                        }
                        state.go(&r.path);
                    }
                }
            }
            "F2" => {
                if let Some(r) = row.filter(|r| r.level.can_write()) {
                    state.modal.set(Some(Modal::Rename { path: r.path }));
                }
            }
            "Delete" => {
                if let Some(r) = row.filter(|r| r.level.can_write()) {
                    state.modal.set(Some(Modal::Delete { path: r.path }));
                }
            }
            "ContextMenu" | "F10" => {
                if key == "F10" && !e.shift_key() {
                    return;
                }
                if let Some(r) = row {
                    let rect = e
                        .target()
                        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                        .map(|el| el.get_bounding_client_rect());
                    let (x, y) = rect.map(|r| (r.left() as i32 + 40, r.bottom() as i32)).unwrap_or((80, 120));
                    open_menu(x, y, r.path, r.is_dir);
                }
            }
            _ => return,
        }
        e.prevent_default();
    };

    let on_drop = move |e: web_sys::DragEvent, dir: String| {
        e.prevent_default();
        e.stop_propagation();
        drop_target.set(None);
        let Some(dt) = e.data_transfer() else { return };
        if !state.dir_level_untracked(&dir).can_write() {
            state.error_text(tu("error-forbidden"));
            return;
        }
        if let Some(files) = dt.files().filter(|f| f.length() > 0) {
            upload_files(state, dir, files);
        } else if let Ok(from) = dt.get_data(DRAG_TYPE) {
            if !from.is_empty() {
                move_into(state, from, dir);
            }
        }
    };

    let row_view = move |index: usize, row: Row| {
        let path = StoredValue::new(row.path.clone());
        let is_dir = row.is_dir;
        let can_write = row.level.can_write();
        let href = url_for(&state.slug.get_untracked(), &row.path);
        let pad = format!("padding-left:{}px", 6 + row.depth * 14);
        let ext = if is_dir { String::new() } else { paths::extension(&row.path) };
        let show_ext = !is_dir && ext != "md";
        let target_dir = if is_dir { row.path.clone() } else { paths::parent(&row.path).to_string() };
        let target_dir = StoredValue::new(target_dir);
        view! {
            <a
                class="tree-row"
                class:dir=is_dir
                class:file=!is_dir
                class:archived=row.archived
                data-archived=row.archived.then_some("true")
                class:active=move || active.get() == path.get_value()
                class:drop=move || is_dir && drop_target.get().as_deref() == Some(path.get_value().as_str())
                href=href
                role="treeitem"
                aria-expanded=is_dir.then_some(if row.expanded { "true" } else { "false" })
                aria-selected=move || if active.get() == path.get_value() { "true" } else { "false" }
                tabindex=move || {
                    let f = focused.get();
                    let me = path.get_value();
                    if f == me || (f.is_empty() && (active.get() == me || (active.get().is_empty() && index == 0))) { "0" } else { "-1" }
                }
                data-index=index
                data-path=row.path.clone()
                style=pad
                draggable=if can_write { "true" } else { "false" }
                {..aria_level(row.depth + 1)}
                on:click=move |e| {
                    focused.set(path.get_value());
                    if is_dir {
                        // A click on the chevron only folds; on the name it also opens the folder.
                        let on_chevron = e
                            .target()
                            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                            .and_then(|el| el.closest(".chev").ok().flatten())
                            .is_some();
                        state.toggle_folder(&path.get_value());
                        if on_chevron {
                            e.prevent_default();
                        }
                    }
                }
                on:focus=move |_| focused.set(path.get_value())
                on:contextmenu=move |e| {
                    e.prevent_default();
                    e.stop_propagation();
                    open_menu(e.client_x(), e.client_y(), path.get_value(), is_dir);
                }
                on:dragstart=move |e| {
                    if let Some(dt) = e.data_transfer() {
                        let _ = dt.set_data(DRAG_TYPE, &path.get_value());
                        dt.set_effect_allowed("move");
                    }
                }
                on:dragover=move |e| {
                    e.prevent_default();
                    e.stop_propagation();
                    let dir = target_dir.get_value();
                    if drop_target.get_untracked().as_deref() != Some(dir.as_str()) {
                        drop_target.set(Some(dir));
                    }
                }
                on:drop=move |e| on_drop(e, target_dir.get_value())
            >
                <span class="chev">
                    {is_dir.then(|| icon(if row.expanded { "chevron-down" } else { "chevron-right" }))}
                </span>
                <span class="name">{row.name.clone()}</span>
                {show_ext.then(|| view! { <span class="ext">{ext.clone()}</span> })}
                {row.archived.then(|| view! { <span class="lock" title=tr("ui-archived") aria-label=tr("ui-archived")>{icon("archive")}</span> })}
                {row.pinned.then(|| view! { <span class="lock" data-mark="pinned" title=tr("ui-pinned") aria-label=tr("ui-pinned")>{icon("pin")}</span> })}
                {row.restricted.then(|| view! { <span class="lock" title=tr("ui-restricted") aria-label=tr("ui-restricted")>{icon("lock")}</span> })}
            </a>
        }
    };

    // Explorer width: drag the right edge.
    let start_resize = move |e: web_sys::PointerEvent| {
        e.prevent_default();
        dragging_resize.set(true);
        if let Some(target) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
            let _ = target.set_pointer_capture(e.pointer_id());
        }
    };
    let on_resize = move |e: web_sys::PointerEvent| {
        if dragging_resize.get_untracked() {
            // Activity bar (44) + two gaps (6) on the left of the explorer.
            state.set_explorer_width(e.client_x() as f64 - 56.0);
        }
    };

    let host = move || paths::host_of(&state.server_address()).to_string();

    view! {
        <aside class="explorer card" aria-label=tr("ui-explorer")>
            <div class="explorer-head">
                <button
                    class="brain-switch"
                    type="button"
                    aria-haspopup="menu"
                    aria-expanded=move || if switcher.get() { "true" } else { "false" }
                    title=tr("ui-switch-brain")
                    disabled=crate::embed::on()
                    on:click=move |_| switcher.set(true)
                >
                    <span>{move || state.brain().map(|b| b.name).unwrap_or_else(|| t("ui-no-brain"))}</span>
                    {icon("chevron-down")}
                </button>
                <Show when=move || has_archived.get()>
                    <button
                        class="icon-btn boxed"
                        class:on=move || !state.hide_archived.get()
                        type="button"
                        data-action="toggle-archived"
                        aria-pressed=move || if state.hide_archived.get() { "false" } else { "true" }
                        aria-label=move || if state.hide_archived.get() { t("ui-archived-show") } else { t("ui-archived-hide") }
                        title=move || if state.hide_archived.get() { t("ui-archived-show") } else { t("ui-archived-hide") }
                        on:click=move |_| state.set_hide_archived(!state.hide_archived.get_untracked())
                    >
                        {icon("archive")}
                    </button>
                </Show>
                <Show when=move || can_write_somewhere(state)>
                    <button class="icon-btn boxed" type="button" aria-haspopup="menu" aria-label=tr("ui-new") title=tr("ui-new") on:click=move |_| add_menu.set(true)>
                        {icon("plus")}
                    </button>
                </Show>
            </div>
            <Popover open=switcher style="left:62px;top:44px;min-width:220px" label=Signal::derive(|| t("ui-switch-brain"))>
                <BrainMenu />
            </Popover>
            <Popover
                open=add_menu
                style=Signal::derive(move || format!("left:{}px;top:44px", (state.explorer_width.get() as i32 - 100).max(70)))
                label=Signal::derive(|| t("ui-new"))
            >
                <button class="menu-item" role="menuitem" type="button" on:click=move |_| {
                    state.modal.set(Some(Modal::NewNote { dir: default_dir(state, &active.get_untracked()) }));
                }>{icon("note")}{tr("ui-new-note")}</button>
                <button class="menu-item" role="menuitem" type="button" on:click=move |_| {
                    state.modal.set(Some(Modal::NewFolder { dir: default_dir(state, &active.get_untracked()) }));
                }>{icon("folder")}{tr("ui-new-folder")}</button>
                <button class="menu-item" role="menuitem" type="button" on:click=move |_| {
                    pick_upload(default_dir(state, &active.get_untracked()));
                }>{icon("upload")}{tr("ui-upload-files")}</button>
            </Popover>
            <div
                class="tree"
                class:drop-root=move || drop_target.get().as_deref() == Some("")
                role="tree"
                aria-label=tr("ui-files")
                on:keydown=on_key
                on:contextmenu=move |e| {
                    e.prevent_default();
                    open_menu(e.client_x(), e.client_y(), String::new(), true);
                }
                on:dragover=move |e| {
                    {
                        e.prevent_default();
                        if drop_target.get_untracked().as_deref() != Some("") {
                            drop_target.set(Some(String::new()));
                        }
                    }
                }
                on:dragleave=move |e| {
                    if e.target() == e.current_target() {
                        drop_target.set(None);
                    }
                }
                on:dragend=move |_| drop_target.set(None)
                on:drop=move |e| on_drop(e, String::new())
            >
                <Show
                    when=move || state.tree_ready() || (state.brains_loaded.get() && state.brains.with(|b| b.is_empty()))
                    fallback=|| view! { <div style="padding:8px 6px"><crate::components::ui::Skeleton lines=5 /></div> }
                >
                    {move || {
                        let list = rows.get();
                        if list.is_empty() {
                            view! { <p class="info-empty" style="padding:8px 8px">{tr("ui-tree-empty")}</p> }.into_any()
                        } else {
                            list.into_iter().enumerate().map(|(i, row)| row_view(i, row)).collect_view().into_any()
                        }
                    }}
                </Show>
            </div>
            <footer class="explorer-foot">
                <Show
                    when=move || state.desktop.with(|d| d.as_ref().map(|d| d.connected).unwrap_or(false))
                    fallback=move || view! {
                        <Show
                            when=move || state.is_local()
                            fallback=move || view! {
                                <div class="sync" role="status">
                                    <span class="dot" class:ok=move || state.online.get() class:off=move || !state.online.get()></span>
                                    <span>
                                        {move || if state.online.get() { t("ui-synced") } else { t("ui-offline") }} " · v"
                                        {move || state.seq.get()}
                                    </span>
                                </div>
                            }
                        >
                            // Nothing syncs in Local mode: say where the notes are.
                            <a class="sync" href="/settings/device" data-local-mode title=tr("ui-local-limits")>
                                <span class="dot ok"></span>
                                <span>{tr("ui-local-badge")}</span>
                            </a>
                        </Show>
                    }
                >
                    <crate::components::sync::SyncButton on_click=Callback::new(move |_| state.sync_open.set(true)) />
                </Show>
                <div class="host mono" title=move || state.server_address()>{host}</div>
            </footer>
            <div
                class="resizer"
                class:dragging=move || dragging_resize.get()
                role="separator"
                aria-orientation="vertical"
                aria-label=tr("ui-resize")
                on:pointerdown=start_resize
                on:pointermove=on_resize
                on:pointerup=move |_| dragging_resize.set(false)
                on:pointercancel=move |_| dragging_resize.set(false)
            ></div>
        </aside>
    }
}

/// `aria-level` is missing from the typed attributes of the view macro.
fn aria_level(level: usize) -> impl leptos::attr::Attribute {
    leptos::attr::custom::custom_attribute("aria-level", level.to_string())
}

/// Lets other components open the file picker of the explorer.
#[derive(Clone, Copy)]
pub struct UploadPicker(pub Callback<String>);

/// Items of the brain switcher (also used by the mobile title).
#[component]
pub fn BrainMenu() -> impl IntoView {
    let state = app();
    view! {
        <div class="menu-label">{tr("ui-brains")}</div>
        {move || {
            let current = state.slug.get();
            state
                .brains
                .get()
                .into_iter()
                .map(|b| {
                    let on = b.slug == current;
                    view! {
                        <a class="menu-item" role="menuitem" href=url_for(&b.slug, "")>
                            {icon("brain")}
                            <span>{b.name.clone()}{b.encrypted.then(|| view! { <span class="muted" data-badge="encrypted" title=t("ui-brain-encrypted") style="display:inline-grid;vertical-align:middle;margin-left:6px">{icon("lock")}</span> })}</span>
                            {on.then(|| view! { <span class="check">{icon("check")}</span> })}
                        </a>
                    }
                })
                .collect_view()
        }}
        <Show when=move || state.me().map(|m| m.can_create_brain).unwrap_or(false)>
            <div class="menu-sep"></div>
            <button class="menu-item" role="menuitem" type="button" on:click=move |_| state.modal.set(Some(Modal::NewBrain))>
                {icon("plus")}
                {tr("ui-new-brain")}
            </button>
        </Show>
        // Existing notes come in as a new brain, or into the brain that is open.
        <Show when=move || state.me().map(|m| m.can_create_brain).unwrap_or(false) || state.dir_level("").can_write()>
            <button class="menu-item" role="menuitem" type="button" data-action="import" on:click=move |_| state.modal.set(Some(Modal::Import { into: None }))>
                {icon("upload")}
                {tr("ui-import")}
            </button>
        </Show>
        // Desktop app: a brain one owns can be copied to another space.
        <Show when=move || state.is_desktop() && state.brain().is_some_and(|b| b.level >= Level::Owner)>
            <button class="menu-item" role="menuitem" type="button" data-action="copy-brain" on:click=move |_| {
                if let Some(b) = state.brain_untracked() {
                    state.modal.set(Some(Modal::MoveBrain { slug: b.slug, name: b.name }));
                }
            }>
                {icon("copy")}
                {tr("ui-brain-copy")}
            </button>
        </Show>
    }
}

/// The context menu of the tree (right click, long press, keyboard).
#[component]
pub fn TreeMenu() -> impl IntoView {
    let state = app();
    let picker = use_context::<UploadPicker>();
    let close = move || state.menu.set(None);
    let handle = window_event_listener(leptos::ev::keydown, move |e| {
        if e.key() == "Escape" && state.menu.get_untracked().is_some() {
            state.menu.set(None);
        }
    });
    on_cleanup(move || handle.remove());

    move || {
        let menu = state.menu.get()?;
        let path = menu.path.clone();
        let is_root = path.is_empty();
        let level = if menu.is_dir {
            state.dir_level(&path)
        } else {
            state.entry(&path).map(|e| e.level).unwrap_or_default()
        };
        let write = level.can_write();
        let owner = level >= Level::Owner;
        let (x, y) = clamp_position(menu.x, menu.y, 210, if menu.is_dir { 360 } else { 320 });
        let slug = state.slug.get_untracked();
        let link = format!("{}{}", util::origin(), url_for(&slug, &path));
        let download = format!("{}?download=1", api::file_url(&slug, &path));
        let p = StoredValue::new(path.clone());
        let item = move |ico: &'static str, label: &'static str, danger: bool, action: Box<dyn Fn()>| {
            view! {
                <button class="menu-item" class:danger=danger role="menuitem" type="button" on:click=move |_| {
                    close();
                    action();
                }>{icon(ico)}{tr(label)}</button>
            }
        };
        let modal = move |m: Modal| -> Box<dyn Fn()> { Box::new(move || state.modal.set(Some(m.clone()))) };
        Some(view! {
            <div class="menu-backdrop" on:mousedown=move |_| close() on:contextmenu=move |e| {
                e.prevent_default();
                close();
            }></div>
            <div class="menu" role="menu" aria-label=move || if is_root { t("ui-files") } else { ta("ui-actions-for", &[("name", paths::file_name(&p.get_value()))]) } style=format!("left:{x}px;top:{y}px")>
                {(!is_root).then(|| item("file", "ui-open", false, Box::new(move || state.go(&p.get_value()))))}
                {(!menu.is_dir).then(|| item("history", "ui-history", false, Box::new(move || {
                    nav(&crate::pages::history::history_url(&state.slug.get_untracked(), &p.get_value(), None, None));
                })))}
                {(menu.is_dir && !is_root).then(|| item("search", "ui-search-in-folder", false, Box::new(move || {
                    // From the search page, the words already typed are kept.
                    let (at, search) = state.route.get_untracked();
                    let typed = if at.trim_end_matches('/') == "/search" { util::query_param(&search, "q") } else { None };
                    nav(&search_url(typed.as_deref().unwrap_or_default(), &p.get_value()));
                })))}
                {(menu.is_dir && write).then(|| {
                    view! {
                        {item("note", "ui-new-note", false, modal(Modal::NewNote { dir: path.clone() }))}
                        {item("folder", "ui-new-folder", false, modal(Modal::NewFolder { dir: path.clone() }))}
                        {picker.map(|pk| item("upload", "ui-upload-files", false, Box::new(move || pk.0.run(p.get_value()))))}
                        {item("upload", "ui-import-here", false, modal(Modal::Import { into: Some(path.clone()) }))}
                    }
                })}
                {(write && !is_root).then(|| {
                    view! {
                        <div class="menu-sep"></div>
                        {item("pencil", "ui-rename", false, modal(Modal::Rename { path: path.clone() }))}
                        {item("folder", "ui-move-to", false, modal(Modal::Move { path: path.clone() }))}
                    }
                })}
                // Forgetting demotes, never deletes; and only notes, not folders.
                {(write && !menu.is_dir && paths::is_markdown(&path)).then(|| {
                    let entry = state.entry_untracked(&path);
                    let archived = entry.as_ref().is_some_and(|e| e.archived);
                    let pinned = entry.as_ref().is_some_and(|e| e.pinned);
                    view! {
                        // Pinning is the opposite gesture; an archived note is restored first.
                        {if pinned {
                            Some(item("pin", "ui-unpin", false, Box::new(move || state.pin_notes(vec![p.get_value()], false))))
                        } else if !archived {
                            Some(item("pin", "ui-pin", false, Box::new(move || state.pin_notes(vec![p.get_value()], true))))
                        } else {
                            None
                        }}
                        {if archived {
                            item("archive", "ui-restore-note", false, Box::new(move || state.archive_notes(vec![p.get_value()], false)))
                        } else {
                            item("archive", "ui-archive", false, Box::new(move || state.archive_notes(vec![p.get_value()], true)))
                        }}
                        {item("link", "ui-supersede", false, modal(Modal::Supersede { path: path.clone() }))}
                    }
                })}
                <div class="menu-sep"></div>
                {(!menu.is_dir).then(|| view! {
                    <span on:click=move |_| close()>
                        <crate::components::ui::DownloadLink url=download name=paths::file_name(&p.get_value()).to_string() class="menu-item" />
                    </span>
                })}
                {item("link", "ui-copy-link", false, Box::new(move || {
                    util::copy_text(&link);
                    state.success(tu("ui-copied"));
                }))}
                {(menu.is_dir && owner && !state.is_local_untracked()).then(|| item("share", "ui-share", false, modal(Modal::Share { path: path.clone() })))}
                {(write && !is_root).then(|| {
                    view! {
                        <div class="menu-sep"></div>
                        {item("trash", "ui-delete", true, modal(Modal::Delete { path: path.clone() }))}
                    }
                })}
            </div>
        })
    }
}
