//! Root component: routing, session gate, global shortcuts.

use crate::components::ui::Toasts;
use crate::i18n;
use crate::logic::paths;
use crate::pages;
use crate::state::{self, app, Session};
use crate::util;
use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::components::Router;
use leptos_router::hooks::{use_location, use_navigate};
use leptos_router::NavigateOptions;
use std::rc::Rc;

/// The screen a URL points to.
#[derive(Debug, Clone, PartialEq)]
pub enum Page {
    Login,
    /// Open registration.
    SignUp,
    /// Landing page of the link that confirms an e-mail address.
    VerifyEmail(String),
    Setup,
    Invite(String),
    Reset(String),
    Consent,
    /// Desktop app, Local mode: the request of an AI client to answer.
    AiRequest(String),
    /// Desktop app: link this device to a server.
    Connect,
    Root,
    /// A note or a folder of a brain (`path` is decoded; empty for the root).
    Brain {
        slug: String,
        path: String,
    },
    Graph {
        slug: String,
    },
    GraphOfLast,
    Search,
    Settings(String),
    Admin(String),
}

impl Page {
    /// Parses a raw (percent-encoded) URL path.
    pub fn parse(raw: &str) -> Page {
        let segments: Vec<String> = raw.split('/').filter(|s| !s.is_empty()).map(paths::decode).collect();
        let seg = |i: usize| segments.get(i).map(String::as_str).unwrap_or("");
        match seg(0) {
            "" => Page::Root,
            "login" => Page::Login,
            "signup" => Page::SignUp,
            "verify-email" => Page::VerifyEmail(seg(1).to_string()),
            "setup" => Page::Setup,
            "invite" => Page::Invite(seg(1).to_string()),
            "reset-password" => Page::Reset(seg(1).to_string()),
            "oauth" => Page::Consent,
            "ai" if seg(1) == "request" && !seg(2).is_empty() => Page::AiRequest(seg(2).to_string()),
            "connect" => Page::Connect,
            "search" => Page::Search,
            "graph" => Page::GraphOfLast,
            "settings" => {
                Page::Settings(if seg(1).is_empty() { "profile".into() } else { seg(1).to_string() })
            }
            "admin" => Page::Admin(if seg(1).is_empty() { "members".into() } else { seg(1).to_string() }),
            "b" if segments.len() >= 2 => {
                let slug = segments[1].clone();
                if segments.len() == 3 && segments[2] == "graph" {
                    Page::Graph { slug }
                } else {
                    Page::Brain { slug, path: segments[2..].join("/") }
                }
            }
            _ => Page::Root,
        }
    }

    fn needs_session(&self) -> bool {
        !matches!(
            self,
            Page::Login
                | Page::SignUp
                | Page::VerifyEmail(_)
                | Page::Setup
                | Page::Invite(_)
                | Page::Reset(_)
                | Page::Connect
        )
    }

    /// Whether another site may show this screen in a frame. Notes, the
    /// graph, search and the sign-in form may; every screen where a click
    /// gives something away (the consent of an AI client, the settings
    /// with their API keys and the deletion of the account, the
    /// administration, the pages that set a password) may not. The server
    /// says the same in the headers of each of these pages; this is for
    /// navigation inside the app, which loads no new page.
    pub fn framable(&self) -> bool {
        matches!(
            self,
            Page::Login
                | Page::Root
                | Page::Brain { .. }
                | Page::Graph { .. }
                | Page::GraphOfLast
                | Page::Search
        )
    }

    fn in_shell(&self) -> bool {
        self.needs_session() && !matches!(self, Page::Consent | Page::AiRequest(_))
    }
}

/// Which top-level layout is shown; changes rarely.
#[derive(Debug, Clone, PartialEq)]
enum Area {
    Login,
    SignUp,
    VerifyEmail(String),
    Setup,
    Invite(String),
    Reset(String),
    Consent,
    AiRequest(String),
    Connect,
    Shell,
}

#[component]
pub fn App() -> impl IntoView {
    i18n::init();
    crate::embed::init();
    let state = state::init();
    crate::realtime::start_timers();

    // Follow the phone/desktop breakpoint.
    let on_resize = window_event_listener(ev::resize, move |_| {
        let mobile = util::media_matches("(max-width: 720px)");
        if state.mobile.get_untracked() != mobile {
            state.mobile.set(mobile);
        }
    });
    on_cleanup(move || on_resize.remove());

    track_keyboard();

    // Warn before leaving with unsaved changes.
    let on_unload = window_event_listener(ev::beforeunload, move |e| {
        if state.dirty.with_untracked(|d| !d.is_empty()) {
            e.prevent_default();
            e.set_return_value("unsaved");
        }
    });
    on_cleanup(move || on_unload.remove());

    spawn_local(async move {
        state.load_status().await;
    });
    spawn_local(async move {
        state.load_app_info().await;
    });
    spawn_local(async move {
        if state.load_me().await {
            crate::realtime::connect();
            state.load_brains().await;
        }
    });

    view! {
        <Router>
            <Routed />
        </Router>
        <crate::components::ai::AiRequestsBanner />
        <crate::components::spaces::MovesBanner />
        <Toasts />
    }
}

#[component]
fn Routed() -> impl IntoView {
    let state = app();
    let navigate = use_navigate();
    state::set_navigate(Rc::new(move |to: &str, replace: bool| {
        navigate(to, NavigateOptions { replace, scroll: false, ..Default::default() });
    }));

    install_link_handler();

    // The router keeps the path as the browser normalizes it (percent-encoded).
    let location = use_location();
    Effect::new(move |_| {
        let now = (location.pathname.get(), location.search.get().trim_start_matches('?').to_string());
        if state.route.get_untracked() != now {
            state.route.set(now);
        }
    });

    let page = Memo::new(move |_| Page::parse(&state.route.get().0));
    provide_context(page);

    // Session gate and first-time setup.
    Effect::new(move |_| {
        let page = page.get();
        // Desktop app not linked to a server yet: onboarding comes before anything else.
        let (desktop, connected) = state
            .status
            .with(|s| s.as_ref().map(|s| (s.desktop, s.connected || s.local)).unwrap_or((false, true)));
        if desktop && !connected {
            if page != Page::Connect {
                state::nav_replace("/connect");
            }
            return;
        }
        let setup_required = state.status.with(|s| s.as_ref().map(|s| s.setup_required).unwrap_or(false));
        if setup_required {
            if page != Page::Setup {
                state::nav_replace("/setup");
            }
            return;
        }
        if state.session.get() == Session::SignedOut && page.needs_session() {
            let (path, search) = state.route.get_untracked();
            let here = if search.is_empty() { path } else { format!("{path}?{search}") };
            let target = if here == "/" || state::take_signing_out() {
                "/login".to_string()
            } else {
                format!("/login?next={}", util::encode_query(&here))
            };
            state::nav_replace(&target);
        }
    });

    // Ctrl/Cmd+K opens the command palette anywhere in the app.
    let on_key = window_event_listener(ev::keydown, move |e| {
        let shortcut = (e.ctrl_key() || e.meta_key()) && !e.alt_key() && e.key().eq_ignore_ascii_case("k");
        if shortcut
            && !crate::embed::on()
            && matches!(state.session.get_untracked(), Session::SignedIn(_))
            && page.get_untracked().in_shell()
        {
            e.prevent_default();
            state.palette.update(|open| *open = !*open);
        }
    });
    on_cleanup(move || on_key.remove());

    let area = Memo::new(move |_| match page.get() {
        Page::Login => Area::Login,
        Page::SignUp => Area::SignUp,
        Page::VerifyEmail(token) => Area::VerifyEmail(token),
        Page::Setup => Area::Setup,
        Page::Invite(token) => Area::Invite(token),
        Page::Reset(token) => Area::Reset(token),
        Page::Consent => Area::Consent,
        Page::AiRequest(id) => Area::AiRequest(id),
        Page::Connect => Area::Connect,
        _ => Area::Shell,
    });
    let signed_in = Memo::new(move |_| matches!(state.session.get(), Session::SignedIn(_)));

    let framed = crate::embed::framed() && !util::in_shell();
    let refused = Memo::new(move |_| framed && !page.get().framable());
    move || match area.get() {
        _ if refused.get() => view! { <crate::embed::NotInFrame /> }.into_any(),
        Area::Login => view! { <pages::auth::Login /> }.into_any(),
        Area::SignUp => view! { <pages::auth::SignUp /> }.into_any(),
        Area::VerifyEmail(token) => view! { <pages::auth::VerifyEmail token=token /> }.into_any(),
        Area::Setup => view! { <pages::auth::Setup /> }.into_any(),
        Area::Invite(token) => view! { <pages::auth::Invite token=token /> }.into_any(),
        Area::Reset(token) => view! { <pages::auth::Reset token=token /> }.into_any(),
        Area::Consent if signed_in.get() => view! { <pages::consent::Consent /> }.into_any(),
        Area::AiRequest(id) if signed_in.get() => view! { <pages::consent::LocalConsent id=id /> }.into_any(),
        Area::Connect => view! { <pages::connect::Connect /> }.into_any(),
        Area::Shell if signed_in.get() => view! { <pages::shell::Shell /> }.into_any(),
        _ => view! { <BootScreen /> }.into_any(),
    }
}

/// Phones: publishes the height taken by the on-screen keyboard as the CSS
/// variable `--kb`, so the editor and its toolbar stay above it.
fn track_keyboard() {
    use wasm_bindgen::prelude::*;
    use wasm_bindgen::JsCast;
    let Some(window) = util::window() else { return };
    let Ok(viewport) = js_sys::Reflect::get(&window, &JsValue::from_str("visualViewport")) else { return };
    let Ok(target) = viewport.clone().dyn_into::<web_sys::EventTarget>() else { return };
    let update = Closure::<dyn FnMut()>::new(move || {
        let number = |obj: &JsValue, key: &str| {
            js_sys::Reflect::get(obj, &JsValue::from_str(key)).ok().and_then(|v| v.as_f64())
        };
        let Some(window) = util::window() else { return };
        let inner = window.inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
        let visible =
            number(&viewport, "height").unwrap_or(inner) + number(&viewport, "offsetTop").unwrap_or(0.0);
        let keyboard = (inner - visible).max(0.0);
        if let Some(root) = util::document().and_then(|d| d.document_element()) {
            let _ = root.set_attribute("style", &format!("--kb:{keyboard:.0}px"));
            let _ = root.class_list().toggle_with_force("kb-open", keyboard > 120.0);
        }
    });
    let _ = target.add_event_listener_with_callback("resize", update.as_ref().unchecked_ref());
    let _ = target.add_event_listener_with_callback("scroll", update.as_ref().unchecked_ref());
    update.forget();
}

/// Client-side navigation for plain `<a href>` links to our own pages.
///
/// The router only finishes link navigations (updates the address bar) when
/// its `<Routes>` component is used; this app matches routes itself, so it
/// also handles link clicks itself and goes through `use_navigate`. The
/// listener sits on `document`, before the router's own on `window`.
fn install_link_handler() {
    use wasm_bindgen::prelude::*;
    use wasm_bindgen::JsCast;
    let Some(document) = util::document() else { return };
    let handler = Closure::<dyn FnMut(web_sys::MouseEvent)>::new(move |ev: web_sys::MouseEvent| {
        if ev.default_prevented()
            || ev.button() != 0
            || ev.meta_key()
            || ev.ctrl_key()
            || ev.shift_key()
            || ev.alt_key()
        {
            return;
        }
        let anchor = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|el| el.closest("a[href]").ok().flatten())
            .and_then(|el| el.dyn_into::<web_sys::HtmlAnchorElement>().ok());
        let Some(a) = anchor else { return };
        let rel = a.get_attribute("rel").unwrap_or_default();
        let leaves_app = !a.target().is_empty() || a.origin() != util::origin();
        if leaves_app && !a.has_attribute("download") && util::in_shell() {
            // Inside the desktop shell the window must stay on the app.
            ev.prevent_default();
            util::open_external(&a.href());
            return;
        }
        if !a.target().is_empty()
            || a.has_attribute("download")
            || rel.split_whitespace().any(|r| r == "external")
        {
            return;
        }
        if a.origin() != util::origin() {
            return;
        }
        let raw = a.get_attribute("href").unwrap_or_default();
        if raw.starts_with('#') {
            // In-page anchors are handled by whoever rendered them.
            ev.prevent_default();
            return;
        }
        ev.prevent_default();
        state::nav(&format!("{}{}{}", a.pathname(), a.search(), a.hash()));
    });
    let _ = document.add_event_listener_with_callback("click", handler.as_ref().unchecked_ref());
    handler.forget();
}

/// Shown while the session is being checked: same frame as the app, no content.
#[component]
fn BootScreen() -> impl IntoView {
    view! {
        <div class="boot" aria-busy="true">
            <div class="boot-bar card"></div>
            <div class="boot-side card"></div>
            <div class="boot-main card"></div>
        </div>
    }
}
