//! The note editor: CodeMirror 6, loaded on demand from `/editor.js`
//! (see `crates/memex-ui/editor`). Falls back to a plain `<textarea>` when
//! the bundle cannot be loaded.

use crate::logic::archive;
use crate::logic::paths;
use crate::state::{app, Theme};
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen]
extern "C" {
    /// Set by `boot.js`: `() => import("./editor.js")`.
    #[wasm_bindgen(js_namespace = window, js_name = __memexLoadEditor, catch)]
    fn load_editor() -> Result<js_sys::Promise, JsValue>;

    type EditorModule;

    #[wasm_bindgen(method, catch)]
    fn create(
        this: &EditorModule,
        parent: &web_sys::Element,
        options: &JsValue,
    ) -> Result<EditorHandle, JsValue>;

    type EditorHandle;

    #[wasm_bindgen(method, js_name = getDoc)]
    fn get_doc(this: &EditorHandle) -> String;
    #[wasm_bindgen(method, js_name = setDoc)]
    fn set_doc(this: &EditorHandle, text: &str);
    #[wasm_bindgen(method, js_name = setTheme)]
    fn set_theme(this: &EditorHandle, theme: &str);
    #[wasm_bindgen(method, js_name = setNotes)]
    fn set_notes(this: &EditorHandle, notes: &JsValue);
    #[wasm_bindgen(method, js_name = applyDoc)]
    fn apply_doc(this: &EditorHandle, text: &str);
    #[wasm_bindgen(method, js_name = selectionLines)]
    fn selection_lines(this: &EditorHandle) -> js_sys::Array;
    #[wasm_bindgen(method, js_name = setArchived)]
    fn set_archived(this: &EditorHandle, pairs: &JsValue);
    #[wasm_bindgen(method)]
    fn exec(this: &EditorHandle, command: &str);
    #[wasm_bindgen(method)]
    fn focus(this: &EditorHandle);
    #[wasm_bindgen(method)]
    fn destroy(this: &EditorHandle);
}

/// A live editor and the callbacks it holds on to.
struct Live {
    handle: EditorHandle,
    _on_change: Closure<dyn FnMut()>,
    _on_save: Closure<dyn FnMut()>,
    _on_open: Closure<dyn FnMut(String)>,
}

fn note_list() -> JsValue {
    let list = js_sys::Array::new();
    app().tree.with_untracked(|t| {
        for e in t.iter().filter(|e| !e.is_dir) {
            if paths::is_markdown(&e.path) || paths::file_kind(&e.path) == paths::FileKind::Image {
                list.push(&JsValue::from_str(&e.path));
            }
        }
    });
    list.into()
}

fn set(obj: &js_sys::Object, key: &str, value: &JsValue) {
    let _ = js_sys::Reflect::set(obj, &JsValue::from_str(key), value);
}

/// `text` is the source of truth shared with the note view: the editor
/// writes to it on every change, and re-reads it when `remote_rev` changes
/// (the note was reloaded or merged on the server). Each change of
/// `archive` archives the selected lines, or restores the archived
/// passage the cursor is in.
#[component]
pub fn Editor(
    text: RwSignal<String>,
    remote_rev: RwSignal<u32>,
    archive: RwSignal<u32>,
    #[prop(into)] on_change: Callback<()>,
    #[prop(into)] on_save: Callback<()>,
    #[prop(into)] on_open_link: Callback<String>,
    #[prop(into)] label: String,
) -> impl IntoView {
    let state = app();
    let host = NodeRef::<leptos::html::Div>::new();
    let live = StoredValue::new_local(None::<Live>);
    let fallback = RwSignal::new(false);
    let ready = RwSignal::new(false);
    let alive = StoredValue::new(true);
    let label = StoredValue::new(label);
    let area = NodeRef::<leptos::html::Textarea>::new();

    Effect::new(move |started: Option<bool>| {
        if started == Some(true) {
            return true;
        }
        let Some(parent) = host.get() else { return false };
        spawn_local(async move {
            let module = match load_editor() {
                Ok(promise) => JsFuture::from(promise).await.ok(),
                Err(_) => None,
            };
            if !alive.try_get_value().unwrap_or(false) {
                return;
            }
            let Some(module) = module else {
                fallback.set(true);
                return;
            };
            let module: EditorModule = module.unchecked_into();
            let on_change_js = Closure::<dyn FnMut()>::new(move || {
                let doc = live.try_with_value(|l| l.as_ref().map(|l| l.handle.get_doc())).flatten();
                if let Some(doc) = doc {
                    text.set(doc);
                    on_change.run(());
                }
            });
            let on_save_js = Closure::<dyn FnMut()>::new(move || on_save.run(()));
            let on_open_js =
                Closure::<dyn FnMut(String)>::new(move |target: String| on_open_link.run(target));
            let options = js_sys::Object::new();
            set(&options, "doc", &JsValue::from_str(&text.get_untracked()));
            set(&options, "theme", &JsValue::from_str(state.theme.get_untracked().as_str()));
            set(&options, "notes", &note_list());
            set(&options, "label", &JsValue::from_str(&label.get_value()));
            set(&options, "onChange", on_change_js.as_ref());
            set(&options, "onSave", on_save_js.as_ref());
            set(&options, "onOpenLink", on_open_js.as_ref());
            let element: &web_sys::Element = parent.as_ref();
            match module.create(element, &options) {
                Ok(handle) => {
                    handle.focus();
                    live.set_value(Some(Live {
                        handle,
                        _on_change: on_change_js,
                        _on_save: on_save_js,
                        _on_open: on_open_js,
                    }));
                    ready.set(true);
                }
                Err(_) => fallback.set(true),
            }
        });
        true
    });

    // The note changed on the server: show the new text, keeping the cursor.
    Effect::new(move |prev: Option<u32>| {
        let rev = remote_rev.get();
        if prev.is_some() && prev != Some(rev) {
            let doc = text.get_untracked();
            live.with_value(|l| {
                if let Some(l) = l {
                    l.handle.set_doc(&doc);
                }
            });
        }
        rev
    });

    Effect::new(move |_| {
        let theme = state.theme.get();
        if ready.get() {
            live.with_value(|l| {
                if let Some(l) = l {
                    l.handle.set_theme(if theme == Theme::Light { "light" } else { "dark" });
                }
            });
        }
    });

    // Archived passages are shown muted.
    Effect::new(move |_| {
        let pairs = text.with(|t| archive::archived_lines(t));
        if ready.get() {
            let list: js_sys::Array = pairs.into_iter().map(JsValue::from).collect();
            live.with_value(|l| {
                if let Some(l) = l {
                    l.handle.set_archived(&list);
                }
            });
        }
    });

    // Archive the selection, or restore the passage it is in.
    Effect::new(move |prev: Option<u32>| {
        let asked = archive.get();
        if prev.is_none() || prev == Some(asked) {
            return asked;
        }
        let source = text.get_untracked();
        let lines = if fallback.get_untracked() {
            area.get_untracked().map(|el| {
                let at = |units: Result<Option<u32>, JsValue>| {
                    archive::byte_of_utf16(&source, units.ok().flatten().unwrap_or(0) as usize)
                };
                archive::lines_of_selection(&source, at(el.selection_start()), at(el.selection_end()))
            })
        } else {
            live.with_value(|l| {
                l.as_ref().map(|l| {
                    let lines = l.handle.selection_lines();
                    let line = |i: u32| lines.get(i).as_f64().unwrap_or(0.0) as usize;
                    (line(0), line(1))
                })
            })
        };
        let Some((first, last)) = lines else { return asked };
        match archive::toggle_selection(&source, first, last) {
            Ok(done) => {
                let restored = matches!(done, archive::Toggled::Restored(_));
                let new = done.into_text();
                if fallback.get_untracked() {
                    text.set(new);
                    on_change.run(());
                } else {
                    // Reported back through `onChange`, like something typed.
                    live.with_value(|l| {
                        if let Some(l) = l {
                            l.handle.apply_doc(&new);
                        }
                    });
                }
                state.info(crate::i18n::tu(if restored {
                    "ui-passage-restored"
                } else {
                    "ui-passage-archived"
                }));
            }
            Err(key) => state.error_text(crate::i18n::tu(key)),
        }
        asked
    });

    // Wiki-link completion follows the tree.
    Effect::new(move |_| {
        state.tree.track();
        if ready.get() {
            let notes = note_list();
            live.with_value(|l| {
                if let Some(l) = l {
                    l.handle.set_notes(&notes);
                }
            });
        }
    });

    on_cleanup(move || {
        alive.set_value(false);
        let mut taken = None;
        live.try_update_value(|l| taken = l.take());
        if let Some(l) = taken {
            l.handle.destroy();
        }
    });

    view! {
        <Show
            when=move || !fallback.get()
            fallback=move || view! {
                <textarea
                    class="editor-fallback"
                    node_ref=area
                    aria-label=label.get_value()
                    prop:value=move || text.get()
                    on:input=move |e| {
                        text.set(event_target_value(&e));
                        on_change.run(());
                    }
                    on:keydown=move |e| {
                        if (e.ctrl_key() || e.meta_key()) && e.key().eq_ignore_ascii_case("s") {
                            e.prevent_default();
                            on_save.run(());
                        }
                    }
                ></textarea>
            }
        >
            <div class="editor-host" node_ref=host></div>
            // Phones have no keyboard shortcuts: the common marks sit above the keyboard.
            <Show when=move || state.mobile.get() && ready.get()>
                <div class="format-bar" role="toolbar" aria-label=crate::i18n::tr("ui-format")>
                    {[
                        ("heading", "ui-format-heading", "H"),
                        ("bold", "ui-format-bold", "B"),
                        ("italic", "ui-format-italic", "I"),
                        ("list", "ui-format-list", "•"),
                        ("task", "ui-format-task", "☐"),
                        ("link", "ui-format-link", "[[ ]]"),
                    ]
                        .into_iter()
                        .map(|(command, label, glyph)| {
                            view! {
                                <button
                                    type="button"
                                    class="format-btn"
                                    data-format=command
                                    aria-label=crate::i18n::tr(label)
                                    title=crate::i18n::tr(label)
                                    // Keep the focus (and the keyboard) in the editor.
                                    on:pointerdown=move |e| e.prevent_default()
                                    on:click=move |_| {
                                        live.with_value(|l| {
                                            if let Some(l) = l {
                                                l.handle.exec(command);
                                            }
                                        });
                                    }
                                >
                                    {glyph}
                                </button>
                            }
                        })
                        .collect_view()}
                </div>
            </Show>
        </Show>
    }
}
