//! The import dialog: a folder or a `.zip` archive of existing notes, into
//! a new brain or a folder of the current one, then the report.
//!
//! In a browser the files of the chosen folder are sent one by one (a few
//! at a time), an archive in one piece. In the desktop app the folder is
//! only named: the app reads it from the disk itself.

use crate::api::{self, ApiError};
use crate::components::icons::icon;
use crate::components::ui::{Dialog, Field, FormError};
use crate::i18n::{t, ta, tr, tu, tua};
use crate::logic::import::{self, ImportAnswer, ImportStatus, Listed};
use crate::logic::paths;
use crate::state::{app, nav, url_for};
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use wasm_bindgen::{JsCast, JsValue};

/// Files sent at the same time.
const UPLOADS: usize = 4;

/// What was chosen in a browser.
#[derive(Clone)]
enum Picked {
    Folder { listed: Listed, files: Vec<web_sys::File> },
    Zip(web_sys::File),
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Choose,
    Running,
    Over,
}

/// What the progress line says.
#[derive(Clone, Copy, PartialEq)]
enum Step {
    Preparing,
    Sending,
    SendingZip,
    Writing,
}

/// What a running import shows of itself, and how it learns that nobody
/// looks any more.
#[derive(Clone)]
struct Watch {
    step: RwSignal<Step>,
    progress: RwSignal<(usize, usize)>,
    alive: Arc<AtomicBool>,
}

impl Watch {
    fn alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    // The dialog may be closed while requests are on their way: its
    // signals are gone then, and nothing must be written to them.
    fn step(&self, step: Step) {
        let _ = self.step.try_set(step);
    }

    fn progress(&self, done: usize, total: usize) {
        let _ = self.progress.try_set((done, total));
    }
}

fn import_path(id: &str, rest: &str) -> String {
    format!("/imports/{}{rest}", paths::encode_segment(id))
}

fn gone() -> ApiError {
    ApiError { code: "error-import-closed".into(), ..Default::default() }
}

/// The path of a file inside the folder that was chosen, that folder
/// included.
fn relative_path(file: &web_sys::File) -> String {
    js_sys::Reflect::get(file, &JsValue::from_str("webkitRelativePath"))
        .ok()
        .and_then(|v| v.as_string())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| file.name())
}

fn picked_folder(list: &web_sys::FileList) -> Option<Picked> {
    let files: Vec<web_sys::File> = (0..list.length()).filter_map(|i| list.get(i)).collect();
    if files.is_empty() {
        return None;
    }
    let named: Vec<(String, u64)> = files.iter().map(|f| (relative_path(f), f.size() as u64)).collect();
    let mut listed = import::list_folder(&named);
    if listed.name.is_empty() {
        listed.name = "Import".to_string();
    }
    Some(Picked::Folder { listed, files })
}

async fn status_of(id: &str) -> Result<ImportStatus, ApiError> {
    api::get::<ImportAnswer>(&import_path(id, "")).await.map(|a| a.import)
}

/// Follows an import that runs on the other side until it is over.
async fn follow(id: &str, watch: &Watch, every: u32) -> Result<ImportStatus, ApiError> {
    loop {
        let status = status_of(id).await?;
        if status.total > 0 {
            watch.step(Step::Writing);
            watch.progress(status.done, status.total);
        }
        if status.is_over() {
            return Ok(status);
        }
        if !watch.alive() {
            return Err(gone());
        }
        util::sleep(every).await;
    }
}

/// Announces the files of a folder, sends those the server wants, a few
/// at a time, and closes the import.
async fn send_folder(
    mut body: Value,
    listed: Listed,
    files: Vec<web_sys::File>,
    watch: Watch,
) -> Result<ImportStatus, ApiError> {
    body["name"] = json!(listed.name);
    body["hidden"] = json!(listed.hidden);
    body["files"] = listed.files.iter().map(|f| json!({ "path": f.path, "size": f.size })).collect();
    let begun = api::send::<_, ImportAnswer>("POST", "/imports", &body).await?.import;
    let total = begun.upload.len();
    watch.step(Step::Sending);
    watch.progress(0, total);

    let queue = Rc::new(RefCell::new(begun.upload.iter().copied().collect::<VecDeque<usize>>()));
    let failed: Rc<RefCell<Option<ApiError>>> = Rc::default();
    let running = Rc::new(Cell::new(0usize));
    let sent = Rc::new(Cell::new(0usize));
    let listed = Rc::new(listed);
    let files = Rc::new(files);
    for _ in 0..UPLOADS.min(total) {
        running.set(running.get() + 1);
        let (queue, failed, running, sent) = (queue.clone(), failed.clone(), running.clone(), sent.clone());
        let (listed, files, watch, id) = (listed.clone(), files.clone(), watch.clone(), begun.id.clone());
        spawn_local(async move {
            while watch.alive() && failed.borrow().is_none() {
                let Some(index) = queue.borrow_mut().pop_front() else { break };
                let Some(file) = listed.files.get(index).and_then(|f| files.get(f.picked)) else { continue };
                let path = import_path(&id, &format!("/files/{index}"));
                match api::send_body::<ImportAnswer>("PUT", &path, file.clone().into()).await {
                    Ok(_) => {
                        sent.set(sent.get() + 1);
                        watch.progress(sent.get(), total);
                    }
                    Err(e) => *failed.borrow_mut() = Some(e),
                }
            }
            running.set(running.get() - 1);
        });
    }
    while running.get() > 0 {
        util::sleep(40).await;
    }
    let stopped = failed.borrow_mut().take().or_else(|| (!watch.alive()).then(gone));
    if let Some(e) = stopped {
        // What was written stays; the session has no reason to.
        let _ = api::delete(&import_path(&begun.id, "")).await;
        return Err(e);
    }
    watch.step(Step::Writing);
    api::post_empty::<ImportAnswer>(&import_path(&begun.id, "/finish")).await.map(|a| a.import)
}

/// Sends an archive in one piece; the server reads it and answers with
/// the report. Meanwhile its progress is asked for now and then.
async fn send_zip(mut body: Value, file: web_sys::File, watch: Watch) -> Result<ImportStatus, ApiError> {
    body["name"] = json!(import::zip_name(&file.name()));
    let begun = api::send::<_, ImportAnswer>("POST", "/imports", &body).await?.import;
    watch.step(Step::SendingZip);
    let answered = Rc::new(Cell::new(false));
    {
        let (answered, watch, id) = (answered.clone(), watch.clone(), begun.id.clone());
        spawn_local(async move {
            while !answered.get() && watch.alive() {
                util::sleep(700).await;
                if let Ok(status) = status_of(&id).await {
                    if status.total > 0 && !answered.get() {
                        watch.step(Step::Writing);
                        watch.progress(status.done, status.total);
                    }
                }
            }
        });
    }
    let sent = api::send_body::<ImportAnswer>("POST", &import_path(&begun.id, "/zip"), file.into()).await;
    answered.set(true);
    match sent {
        Ok(answer) => Ok(answer.import),
        // The connection gave up before the server did: the import goes
        // on there, and its end can still be read.
        Err(e) if e.status == 0 => follow(&begun.id, &watch, 1000).await,
        Err(e) => Err(e),
    }
}

/// Desktop app: names the folder; the app reads it from the disk.
async fn import_from_disk(mut body: Value, path: String, watch: Watch) -> Result<ImportStatus, ApiError> {
    body["path"] = json!(path);
    let space = api::space();
    if !space.is_empty() {
        body["space"] = json!(space);
    }
    let begun = api::send::<_, ImportAnswer>("POST", "/desktop/import", &body).await?.import;
    follow(&begun.id, &watch, 300).await
}

/// The outcome of an import, for whoever asked for it.
fn report_view(status: ImportStatus) -> impl IntoView {
    let report = status.report.clone().unwrap_or_default();
    let brain = status.brain.clone().map(|b| b.name).unwrap_or_default();
    let failure = status.error.clone().map(|e| {
        let reason = ApiError { code: e.code, message: e.message, ..Default::default() }.text();
        ta("ui-import-failed", &[("reason", &reason)])
    });
    let failed = failure.is_some();
    let n = |count: usize| count.to_string();
    // Hidden files first: they are the many, and the expected.
    let mut reasons: Vec<(String, usize)> = report.skipped_reasons.clone().into_iter().collect();
    reasons.sort_by_key(|(reason, count)| (reason != "hidden", std::cmp::Reverse(*count)));
    view! {
        <div class="import-report" data-import="report" data-state=status.state.clone()>
            {failure.map(|text| view! {
                <p class="form-error" role="alert" data-import="failed">{text}</p>
                <p class="muted">{tr("ui-import-partial")}</p>
            })}
            {(!failed || report.imported > 0).then(|| view! {
                <p class="notice ok" data-import="imported" data-count=report.imported>
                    {ta("ui-import-done", &[("n", &n(report.imported)), ("brain", &brain)])}
                </p>
            })}
            {report.notion.then(|| view! { <p class="muted" data-import="notion">{tr("ui-import-notion")}</p> })}
            {(report.links_rewritten > 0).then(|| view! {
                <p data-import="links-rewritten" data-count=report.links_rewritten>
                    {ta("ui-import-links-rewritten", &[("n", &n(report.links_rewritten))])}
                </p>
            })}
            {(report.renamed > 0).then(|| view! {
                <details class="import-list" data-import="renamed" data-count=report.renamed open=true>
                    <summary>{ta("ui-import-renamed", &[("n", &n(report.renamed))])}</summary>
                    <p class="muted">{tr("ui-import-renamed-why")}</p>
                    <ul>
                        {report.renamed_files.iter().map(|r| view! {
                            <li><span class="mono">{r.from.clone()}</span>" → "<span class="mono">{r.to.clone()}</span></li>
                        }).collect_view()}
                    </ul>
                </details>
            })}
            {(report.skipped > 0).then(|| view! {
                <details class="import-list" data-import="skipped" data-count=report.skipped open=!report.skipped_files.is_empty()>
                    <summary>{ta("ui-import-skipped", &[("n", &n(report.skipped))])}</summary>
                    <ul data-import="reasons">
                        {reasons.iter().map(|(reason, count)| view! {
                            <li data-reason=reason.clone()>{t(import::reason_key(reason))}": "{*count}</li>
                        }).collect_view()}
                    </ul>
                    <ul>
                        {report.skipped_files.iter().map(|s| view! {
                            <li><span class="mono">{s.path.clone()}</span>" — "{t(import::reason_key(&s.reason))}</li>
                        }).collect_view()}
                    </ul>
                </details>
            })}
            {(report.links_left > 0).then(|| view! {
                <details class="import-list" data-import="links-left" data-count=report.links_left open=true>
                    <summary>{ta("ui-import-links-left", &[("n", &n(report.links_left))])}</summary>
                    <ul>
                        {report.links_left_in.iter().map(|path| view! { <li><span class="mono">{path.clone()}</span></li> }).collect_view()}
                    </ul>
                </details>
            })}
            {report.truncated.then(|| view! { <p class="muted">{tr("ui-import-truncated")}</p> })}
        </div>
    }
}

/// `webkitdirectory` is missing from the typed attributes of the view macro.
fn whole_folder() -> impl leptos::attr::Attribute {
    leptos::attr::custom::custom_attribute("webkitdirectory", "")
}

/// Imports existing notes. `into`: the folder of the current brain the
/// dialog was opened on ("Import here"), if any.
#[component]
pub fn ImportDialog(into: Option<String>) -> impl IntoView {
    let state = app();
    let desktop = state.is_desktop_untracked();
    let slug = state.slug.get_untracked();
    let can_new = state.me_untracked().map(|m| m.can_create_brain).unwrap_or(false);
    // Somewhere to import to in the brain that is open.
    let here = match &into {
        Some(dir) => Some(dir.clone()),
        None => (!slug.is_empty() && state.dir_level_untracked("").can_write()).then(String::new),
    };
    let can_here = here.is_some();
    let here = StoredValue::new(here.unwrap_or_default());
    let slug = StoredValue::new(slug);
    let here_label = move || {
        let dir = here.get_value();
        if dir.is_empty() {
            state.brain_untracked().map(|b| b.name).unwrap_or_else(|| "/".into())
        } else {
            dir
        }
    };

    let new_brain = RwSignal::new(can_new && (into.is_none() || !can_here));
    let phase = RwSignal::new(Phase::Choose);
    let error = RwSignal::new(None::<String>);
    let picked = StoredValue::new_local(None::<Picked>);
    // What was chosen, in words.
    let chosen = RwSignal::new(None::<String>);
    let path = RwSignal::new(String::new());
    let outcome = RwSignal::new(None::<ImportStatus>);
    let step = RwSignal::new(Step::Preparing);
    let progress = RwSignal::new((0usize, 0usize));
    let alive = Arc::new(AtomicBool::new(true));
    {
        let alive = alive.clone();
        on_cleanup(move || alive.store(false, Ordering::Relaxed));
    }
    let watch = StoredValue::new(Watch { step, progress, alive });

    let close = move || state.modal.set(None);
    let folder_input = NodeRef::<leptos::html::Input>::new();
    let zip_input = NodeRef::<leptos::html::Input>::new();

    let choose = move |choice: Option<Picked>| {
        let Some(choice) = choice else { return };
        error.set(None);
        chosen.set(Some(match &choice {
            Picked::Folder { listed, .. } => tua(
                "ui-import-selected-folder",
                &[("name", &listed.name), ("n", &listed.files.len().to_string())],
            ),
            Picked::Zip(file) => tua(
                "ui-import-selected-zip",
                &[("name", &file.name()), ("size", &import::megabytes(file.size()))],
            ),
        }));
        picked.set_value(Some(choice));
    };
    let choose_zip = move |file: Option<web_sys::File>| match file {
        Some(file) if import::is_zip(&file.name()) => choose(Some(Picked::Zip(file))),
        Some(_) => error.set(Some(tu("error-import-zip"))),
        None => {}
    };
    let files_of = |e: &web_sys::Event| {
        e.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()).and_then(|i| i.files())
    };

    // Desktop app: the system's dialog names the folder.
    let pick_on_disk = move |_| {
        spawn_local(async move {
            let Some(answer) = util::shell_call("pick_folder", &JsValue::UNDEFINED).await else { return };
            if let Some(folder) = answer.as_string().filter(|p| !p.is_empty()) {
                let _ = path.try_set(folder);
            }
        });
    };

    let ready = move || {
        if desktop {
            !path.get().trim().is_empty()
        } else {
            chosen.get().is_some()
        }
    };

    let start = move |_| {
        if phase.get_untracked() != Phase::Choose {
            return;
        }
        let into_new = new_brain.get_untracked() || !can_here;
        let body = if into_new {
            json!({})
        } else {
            json!({ "brain": slug.get_value(), "folder": here.get_value() })
        };
        let watch = watch.get_value();
        let source = if desktop { None } else { picked.get_value() };
        let typed = path.get_untracked().trim().to_string();
        if (desktop && typed.is_empty()) || (!desktop && source.is_none()) {
            return;
        }
        error.set(None);
        step.set(Step::Preparing);
        progress.set((0, 0));
        phase.set(Phase::Running);
        spawn_local(async move {
            let ran = match source {
                _ if desktop => import_from_disk(body, typed, watch.clone()).await,
                Some(Picked::Folder { listed, files }) => {
                    send_folder(body, listed, files, watch.clone()).await
                }
                Some(Picked::Zip(file)) => send_zip(body, file, watch.clone()).await,
                None => return,
            };
            // New notes, and maybe a new brain, whoever still watches.
            state.load_brains().await;
            let current = state.slug.get_untracked();
            let touched = ran.as_ref().ok().and_then(|s| s.brain.as_ref()).is_some_and(|b| b.slug == current);
            if touched {
                state.load_tree().await;
            }
            if !watch.alive() {
                return;
            }
            match ran {
                Ok(status) => {
                    let _ = outcome.try_set(Some(status));
                    let _ = phase.try_set(Phase::Over);
                }
                Err(e) => {
                    let _ = error.try_set(Some(e.text()));
                    let _ = phase.try_set(Phase::Choose);
                }
            }
        });
    };

    let open_result = move |_| {
        if let Some(status) = outcome.get_untracked() {
            if let Some(brain) = status.brain {
                let folder = status.report.map(|r| r.folder).unwrap_or_default();
                state.expand_to(&paths::join(&folder, "x"));
                nav(&url_for(&brain.slug, &folder));
            }
        }
        close();
    };

    let progress_line = move || {
        let (done, total) = progress.get();
        let args = [("done", done.to_string()), ("total", total.to_string())];
        let args: Vec<(&str, &str)> = args.iter().map(|(k, v)| (*k, v.as_str())).collect();
        match step.get() {
            Step::Preparing => t("ui-import-preparing"),
            Step::SendingZip => t("ui-import-sending-zip"),
            Step::Sending => ta("ui-import-sending", &args),
            Step::Writing => ta("ui-import-writing", &args),
        }
    };

    view! {
        <Dialog title=Signal::derive(|| t("ui-import-title")) on_close=move |_| close() wide=true>
            <div class="form" data-form="import" data-phase=move || match phase.get() {
                Phase::Choose => "choose",
                Phase::Running => "running",
                Phase::Over => "over",
            }>
                <Show when=move || phase.get() == Phase::Choose>
                    <p class="muted">{tr("ui-import-intro")}</p>
                    <div class="field" role="radiogroup" aria-label=tr("ui-import-to")>
                        <span class="field-label">{tr("ui-import-to")}</span>
                        {can_new.then(|| view! {
                            <label class="check">
                                <input type="radio" name="import-to" value="new" prop:checked=move || new_brain.get() on:change=move |_| new_brain.set(true) />
                                <span>{tr("ui-import-to-new")}</span>
                            </label>
                        })}
                        {can_here.then(|| view! {
                            <label class="check">
                                <input type="radio" name="import-to" value="here" prop:checked=move || !new_brain.get() on:change=move |_| new_brain.set(false) />
                                <span>{move || ta("ui-import-to-here", &[("folder", &here_label())])}</span>
                            </label>
                        })}
                    </div>
                    {if desktop {
                        view! {
                            // Without the shell there is no dialog to open: the path is typed.
                            {util::in_shell().then(|| view! {
                                <div class="import-pick">
                                    <button class="btn" type="button" data-action="import-pick-folder" on:click=pick_on_disk>
                                        {icon("folder")}{tr("ui-import-choose-folder")}
                                    </button>
                                </div>
                            })}
                            <Field label="ui-import-path" value=path name="import-path" hint=Signal::derive(|| t("ui-import-path-hint")) />
                        }.into_any()
                    } else {
                        view! {
                            <input
                                node_ref=folder_input
                                type="file"
                                multiple
                                hidden
                                aria-hidden="true"
                                tabindex="-1"
                                data-import="folder"
                                {..whole_folder()}
                                on:change=move |e| {
                                    if let Some(list) = files_of(&e) {
                                        choose(picked_folder(&list));
                                    }
                                }
                            />
                            <input
                                node_ref=zip_input
                                type="file"
                                accept=".zip,application/zip"
                                hidden
                                aria-hidden="true"
                                tabindex="-1"
                                data-import="zip"
                                on:change=move |e| choose_zip(files_of(&e).and_then(|list| list.get(0)))
                            />
                            <div
                                class="import-pick"
                                on:dragover=move |e| e.prevent_default()
                                on:drop=move |e| {
                                    e.prevent_default();
                                    e.stop_propagation();
                                    choose_zip(e.data_transfer().and_then(|dt| dt.files()).and_then(|list| list.get(0)));
                                }
                            >
                                <button class="btn" type="button" data-action="import-pick-folder" on:click=move |_| {
                                    if let Some(input) = folder_input.get_untracked() {
                                        input.set_value("");
                                        input.click();
                                    }
                                }>{icon("folder")}{tr("ui-import-choose-folder")}</button>
                                <button class="btn" type="button" data-action="import-pick-zip" on:click=move |_| {
                                    if let Some(input) = zip_input.get_untracked() {
                                        input.set_value("");
                                        input.click();
                                    }
                                }>{icon("upload")}{tr("ui-import-choose-zip")}</button>
                                <span class="muted">{tr("ui-import-drop")}</span>
                            </div>
                            <Show when=move || chosen.get().is_some()>
                                <p class="notice" data-import="selected">{move || chosen.get().unwrap_or_default()}</p>
                            </Show>
                        }.into_any()
                    }}
                    <p class="muted" data-import="limits">{tr("ui-import-limits")}</p>
                    <FormError error=error />
                    <div class="dialog-actions">
                        <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                        <button class="btn primary" type="button" data-action="import-start" disabled=move || !ready() on:click=start>
                            {tr("ui-import-start")}
                        </button>
                    </div>
                </Show>
                <Show when=move || phase.get() == Phase::Running>
                    <div class="import-progress" role="status" data-import="progress">
                        <p>{progress_line}</p>
                        {move || {
                            let (done, total) = progress.get();
                            if total == 0 {
                                view! { <progress></progress> }.into_any()
                            } else {
                                view! { <progress max=total.to_string() value=done.to_string()></progress> }.into_any()
                            }
                        }}
                        <p class="muted">{tr("ui-import-keep-open")}</p>
                    </div>
                </Show>
                <Show when=move || phase.get() == Phase::Over>
                    {move || outcome.get().map(report_view)}
                    <div class="dialog-actions">
                        <button class="btn" type="button" data-action="import-close" on:click=move |_| close()>{tr("ui-close")}</button>
                        <Show when=move || outcome.get().is_some_and(|s| s.brain.is_some())>
                            <button class="btn primary" type="button" data-action="import-open" on:click=open_result>
                                {tr("ui-import-open")}
                            </button>
                        </Show>
                    </div>
                </Show>
            </div>
        </Dialog>
    }
}
