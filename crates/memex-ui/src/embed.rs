//! Memex inside another application's page (`docs/integrations.md`).
//!
//! Two separate things live here:
//!
//! - the **embedded mode**, asked for with `?embed=1`: Memex's own
//!   navigation is hidden. It is remembered for the browsing context (the
//!   frame, or the tab) so that it lasts across navigation in the app;
//! - what a page does when it finds itself **in a frame**, asked for or
//!   not: the screens where a click gives something away refuse to show,
//!   and the framing page is told which note is open.

use crate::logic::types::{embed_param, EmbedMessage};
use crate::state::app;
use crate::util;
use leptos::prelude::*;

const KEY: &str = "memex-embed";

thread_local! {
    static EMBED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn session_storage() -> Option<web_sys::Storage> {
    util::window().and_then(|w| w.session_storage().ok().flatten())
}

/// Reads `?embed=` and what the browsing context remembers, and marks the
/// document so that the style sheet hides the navigation.
pub fn init() {
    let query = util::window().and_then(|w| w.location().search().ok()).unwrap_or_default();
    let asked = embed_param(&query);
    let remembered = session_storage().and_then(|s| s.get_item(KEY).ok().flatten()).as_deref() == Some("1");
    let on = asked.unwrap_or(remembered);
    if let Some(storage) = session_storage() {
        let _ = if on { storage.set_item(KEY, "1") } else { storage.remove_item(KEY) };
    }
    EMBED.with(|e| e.set(on));
    if let Some(root) = util::document().and_then(|d| d.document_element()) {
        let _ = root.class_list().toggle_with_force("embed", on);
    }
}

/// Whether the embedded mode is on.
pub fn on() -> bool {
    EMBED.with(|e| e.get())
}

/// Whether this page is shown inside another page.
pub fn framed() -> bool {
    let Some(window) = util::window() else { return false };
    match window.parent() {
        Ok(Some(parent)) => !js_sys::Object::is(&parent, &window),
        // No parent to compare with: assume the worst.
        _ => true,
    }
}

/// Tells the framing page that a note was opened or saved. The message
/// goes to the origins the instance lists in `frame_ancestors` and to no
/// other: the browser only delivers it if the parent is one of them.
/// Nothing is sent outside the embedded mode, or to `*`.
pub fn tell(kind: &'static str, brain: &str, path: &str, hash: Option<&str>) {
    if !on() || !framed() {
        return;
    }
    let message = EmbedMessage { source: "memex", kind, brain, path, hash };
    let Ok(text) = serde_json::to_string(&message) else { return };
    leptos::task::spawn_local(async move {
        let state = app();
        // The list comes with the status of the instance, which may still
        // be on its way when the first note opens.
        for _ in 0..50 {
            if state.status.with_untracked(|s| s.is_some()) {
                break;
            }
            gloo_timers::future::TimeoutFuture::new(100).await;
        }
        let origins = state
            .status
            .with_untracked(|s| s.as_ref().map(|s| s.frame_ancestors.clone()).unwrap_or_default());
        let Some(parent) = util::window().and_then(|w| w.parent().ok().flatten()) else { return };
        let Ok(value) = js_sys::JSON::parse(&text) else { return };
        for origin in origins {
            let _ = parent.post_message(&value, &origin);
        }
    });
}

/// Shown in place of a screen that must not be used inside a frame.
#[component]
pub fn NotInFrame() -> impl IntoView {
    use crate::i18n::tr;
    let href = util::window().and_then(|w| w.location().href().ok()).unwrap_or_default();
    view! {
        <div class="auth" data-state="not-in-frame">
            <div class="auth-card card">
                <p>{tr("ui-not-in-frame")}</p>
                <a class="btn primary" href=href target="_blank" rel="noopener external">{tr("ui-not-in-frame-open")}</a>
            </div>
        </div>
    }
}
