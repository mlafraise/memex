//! Graph view: a force-directed layout drawn on a canvas.
//!
//! Drawing is the expensive part on large graphs (software rendering in
//! particular), so: edges are one hairline path, nodes are one path per
//! color, label widths are measured once, and nothing is drawn unless the
//! layout moves or the user interacts.

use crate::api;
use crate::components::icons::icon;
use crate::i18n::{t, ta, tr};
use crate::logic::graph::{
    adjacency, fit_view, folder_slots, label_visible, neighborhood, node_radius, place_labels, slot_color,
    top_folder, LabelBox, Padding, Sim, Viewport,
};
use crate::logic::paths;
use crate::logic::types::*;
use crate::state::{app, url_for, Theme};
use crate::util;
use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::collections::{BTreeMap, HashMap, HashSet};
use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};

const LABEL_FONT: &str = "11px Inter, system-ui, -apple-system, 'Segoe UI', sans-serif";
const LABEL_HEIGHT: f32 = 13.0;
/// Color slot of notes at the root of the brain.
const NEUTRAL: usize = usize::MAX;

#[derive(Clone, Default)]
struct Colors {
    neutral: String,
    edge: String,
    text: String,
    accent: String,
    muted: String,
    halo: String,
}

fn colors() -> Colors {
    let read = |name: &str| -> String {
        util::document()
            .and_then(|d| d.document_element())
            .and_then(|el| util::window().and_then(|w| w.get_computed_style(&el).ok().flatten()))
            .and_then(|s| s.get_property_value(name).ok())
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "#888".into())
    };
    Colors {
        neutral: read("--muted"),
        edge: read("--faint"),
        text: read("--text"),
        accent: read("--accent"),
        muted: read("--muted"),
        halo: read("--card"),
    }
}

fn now_ms() -> f64 {
    util::window().and_then(|w| w.performance()).map(|p| p.now()).unwrap_or_else(js_sys::Date::now)
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Pan,
    Node(usize),
}

/// Everything the canvas needs between frames (not reactive).
struct View {
    sim: Sim,
    nodes: Vec<GraphNode>,
    adj: Vec<Vec<usize>>,
    /// Palette slot of each node (`NEUTRAL` for notes at the root).
    slot: Vec<usize>,
    /// CSS color of each palette slot in use.
    palette: HashMap<usize, String>,
    /// Width of each label in CSS pixels, measured once.
    label_w: Vec<f32>,
    current: Option<usize>,
    scale: f32,
    tx: f32,
    ty: f32,
    width: f32,
    height: f32,
    dpr: f32,
    hover: Option<usize>,
    drag: Drag,
    moved: bool,
    last: (f32, f32),
    pointers: Vec<(i32, f32, f32)>,
    /// A frame is scheduled.
    running: bool,
    /// Something changed since the last draw.
    dirty: bool,
    /// The user moved the view: stop fitting it automatically.
    touched: bool,
    colors: Colors,
    mobile: bool,
}

impl View {
    fn radius(&self, i: usize) -> f32 {
        node_radius(self.nodes.get(i).map(|n| n.degree).unwrap_or(0))
    }

    fn to_graph(&self, x: f32, y: f32) -> (f32, f32) {
        ((x - self.tx) / self.scale, (y - self.ty) / self.scale)
    }

    /// Fits the whole graph in the canvas, labels included.
    fn fit(&mut self) {
        let n = self.sim.len();
        // Small graphs are fully labeled: make room for the widest labels.
        let half: Vec<f32> =
            if n <= 40 { self.label_w.iter().map(|w| w / 2.0 + 3.0).collect() } else { vec![8.0; n] };
        let pad =
            Padding { left: 14.0, top: if self.mobile { 96.0 } else { 54.0 }, right: 14.0, bottom: 64.0 };
        let view = Viewport {
            width: self.width,
            height: self.height,
            pad,
            label_below: LABEL_HEIGHT + 12.0,
            max_scale: 1.7,
        };
        let (scale, tx, ty) = fit_view(&self.sim.x, &self.sim.y, &half, view);
        self.scale = scale;
        self.tx = tx;
        self.ty = ty;
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let (gx, gy) = self.to_graph(x, y);
        // A generous target, especially when zoomed out or on touch screens.
        let slack = if self.mobile { 12.0 } else { 6.0 } / self.scale;
        self.sim.hit(gx, gy, |i| self.radius(i) + slack)
    }

    fn focus(&self) -> Option<usize> {
        self.hover.or(match self.drag {
            Drag::Node(i) => Some(i),
            _ => None,
        })
    }

    fn color_of(&self, slot: usize) -> &str {
        self.palette.get(&slot).map(String::as_str).unwrap_or(&self.colors.neutral)
    }

    fn draw(&self, ctx: &CanvasRenderingContext2d) {
        let dpr = self.dpr as f64;
        let _ = ctx.set_transform(dpr, 0.0, 0.0, dpr, 0.0, 0.0);
        ctx.clear_rect(0.0, 0.0, self.width as f64, self.height as f64);
        let _ = ctx.translate(self.tx as f64, self.ty as f64);
        let _ = ctx.scale(self.scale as f64, self.scale as f64);
        let n = self.sim.len();
        let focus = self.focus();
        let near = |i: usize| focus.map(|f| f == i || self.adj[f].contains(&i)).unwrap_or(true);

        // Only what is on screen (plus a margin) gets nodes and labels.
        let margin = 30.0;
        let (vx0, vy0) = self.to_graph(-margin, -margin);
        let (vx1, vy1) = self.to_graph(self.width + margin, self.height + margin);
        let visible = |i: usize| {
            let (x, y) = (self.sim.x[i], self.sim.y[i]);
            x >= vx0 && x <= vx1 && y >= vy0 && y <= vy1
        };

        // Edges: one path, one device pixel wide (wider strokes are an order of
        // magnitude slower without a GPU), fainter when zoomed out or crowded.
        let many = self.sim.edges.len() > 400;
        let hairline = 1.0 / (self.scale * self.dpr);
        ctx.set_line_width(if many { hairline } else { (1.0 / self.scale).min(1.5) } as f64);
        ctx.set_stroke_style_str(&self.colors.edge);
        let crowd = if self.sim.edges.len() > 1500 { 0.75 } else { 1.0 };
        let base_alpha = (0.22 + 0.5 * self.scale).clamp(0.22, 0.75) * crowd;
        ctx.set_global_alpha(if focus.is_some() { (base_alpha * 0.45) as f64 } else { base_alpha as f64 });
        ctx.begin_path();
        for &(a, b) in &self.sim.edges {
            let (ax, ay, bx, by) = (self.sim.x[a], self.sim.y[a], self.sim.x[b], self.sim.y[b]);
            // Skip edges entirely off one side of the screen.
            if (ax < vx0 && bx < vx0)
                || (ax > vx1 && bx > vx1)
                || (ay < vy0 && by < vy0)
                || (ay > vy1 && by > vy1)
            {
                continue;
            }
            ctx.move_to(ax as f64, ay as f64);
            ctx.line_to(bx as f64, by as f64);
        }
        ctx.stroke();
        if let Some(f) = focus {
            ctx.set_global_alpha(0.95);
            ctx.set_line_width((1.4 / self.scale) as f64);
            ctx.set_stroke_style_str(&self.colors.accent);
            ctx.begin_path();
            for &m in &self.adj[f] {
                ctx.move_to(self.sim.x[f] as f64, self.sim.y[f] as f64);
                ctx.line_to(self.sim.x[m] as f64, self.sim.y[m] as f64);
            }
            ctx.stroke();
        }

        // Nodes: one path per color (and per dimmed/normal group).
        let mut groups: BTreeMap<(bool, usize), Vec<usize>> = BTreeMap::new();
        for i in 0..n {
            if visible(i) && self.current != Some(i) {
                groups.entry((near(i), self.slot[i])).or_default().push(i);
            }
        }
        for ((is_near, slot), list) in &groups {
            ctx.set_global_alpha(if *is_near { 1.0 } else { 0.22 });
            ctx.set_fill_style_str(self.color_of(*slot));
            ctx.begin_path();
            for &i in list {
                let (x, y, r) = (self.sim.x[i] as f64, self.sim.y[i] as f64, self.radius(i) as f64);
                ctx.move_to(x + r, y);
                let _ = ctx.arc(x, y, r, 0.0, std::f64::consts::TAU);
            }
            ctx.fill();
        }
        ctx.set_global_alpha(1.0);
        // The current note: accent color with a halo.
        if let Some(c) = self.current {
            let (x, y, r) = (self.sim.x[c] as f64, self.sim.y[c] as f64, self.radius(c).max(4.0) as f64);
            ctx.set_fill_style_str(&self.colors.accent);
            ctx.set_global_alpha(0.25);
            ctx.begin_path();
            let _ = ctx.arc(x, y, r + 5.0 / self.scale.max(0.4) as f64, 0.0, std::f64::consts::TAU);
            ctx.fill();
            ctx.set_global_alpha(1.0);
            ctx.begin_path();
            let _ = ctx.arc(x, y, r, 0.0, std::f64::consts::TAU);
            ctx.fill();
        }
        // The hovered node: a ring in the text color.
        if let Some(f) = focus {
            ctx.set_stroke_style_str(&self.colors.text);
            ctx.set_line_width((1.6 / self.scale) as f64);
            ctx.begin_path();
            let _ = ctx.arc(
                self.sim.x[f] as f64,
                self.sim.y[f] as f64,
                (self.radius(f) + 2.0 / self.scale) as f64,
                0.0,
                std::f64::consts::TAU,
            );
            ctx.stroke();
        }

        // Labels, in screen space: fixed size, never on top of each other.
        let _ = ctx.set_transform(dpr, 0.0, 0.0, dpr, 0.0, 0.0);
        let mut candidates: Vec<LabelBox> = Vec::new();
        let mut push = |i: usize, priority: f32| {
            let w = self.label_w[i];
            let sx = self.sim.x[i] * self.scale + self.tx;
            let sy = self.sim.y[i] * self.scale + self.ty + self.radius(i) * self.scale + 3.0;
            candidates.push(LabelBox {
                node: i,
                x: sx - w / 2.0 - 3.0,
                y: sy,
                w: w + 6.0,
                h: LABEL_HEIGHT + 1.0,
                priority,
            });
        };
        match focus {
            // Hovering: the node, then its neighbors by importance.
            Some(f) => {
                push(f, 3e6);
                if let Some(c) = self.current.filter(|c| *c != f && near(*c)) {
                    push(c, 2e6);
                }
                for &m in &self.adj[f] {
                    if visible(m) && self.current != Some(m) {
                        push(m, 1e3 + self.nodes[m].degree as f32);
                    }
                }
            }
            None => {
                if let Some(c) = self.current.filter(|c| visible(*c)) {
                    push(c, 2e6);
                }
                for i in 0..n {
                    if self.current != Some(i)
                        && visible(i)
                        && label_visible(self.nodes[i].degree, self.scale, n)
                    {
                        push(i, self.nodes[i].degree as f32);
                    }
                }
            }
        }
        // Labels also keep clear of the other nodes, once those are big enough to matter.
        let mut obstacles: Vec<LabelBox> = Vec::new();
        for i in 0..n {
            let r = self.radius(i) * self.scale;
            if r >= 2.5 && visible(i) {
                let (sx, sy) = (self.sim.x[i] * self.scale + self.tx, self.sim.y[i] * self.scale + self.ty);
                obstacles.push(LabelBox {
                    node: i,
                    x: sx - r,
                    y: sy - r,
                    w: 2.0 * r,
                    h: 2.0 * r,
                    priority: 0.0,
                });
            }
        }
        let placed = place_labels(candidates, &obstacles, 260);
        ctx.set_font(LABEL_FONT);
        ctx.set_text_align("center");
        ctx.set_text_baseline("top");
        ctx.set_line_join("round");
        ctx.set_line_width(3.0);
        ctx.set_stroke_style_str(&self.colors.halo);
        // Fewer outlines when there are many labels: they cost as much as the text.
        let outline = placed.len() <= 120;
        for b in &placed {
            let important = b.priority >= 1e3;
            let (x, y) = ((b.x + b.w / 2.0) as f64, (b.y + 1.0) as f64);
            let title = &self.nodes[b.node].title;
            if outline {
                ctx.set_global_alpha(0.85);
                let _ = ctx.stroke_text(title, x, y);
            }
            ctx.set_global_alpha(1.0);
            ctx.set_fill_style_str(if important { &self.colors.text } else { &self.colors.muted });
            let _ = ctx.fill_text(title, x, y);
        }
        ctx.set_global_alpha(1.0);
    }
}

/// A folder of the legend.
#[derive(Clone, PartialEq)]
struct LegendEntry {
    folder: String,
    count: usize,
    slot: usize,
}

#[component]
pub fn GraphView() -> impl IntoView {
    let state = app();
    let canvas_ref = NodeRef::<leptos::html::Canvas>::new();
    let data = RwSignal::new(None::<GraphData>);
    let include_archived = RwSignal::new(false);
    let local = RwSignal::new(0usize);
    let folder =
        RwSignal::new(util::query_param(&state.route.get_untracked().1, "folder").unwrap_or_default());
    let hidden = RwSignal::new(HashSet::<String>::new());
    let view_state = StoredValue::new_local(None::<View>);
    let positions = StoredValue::new_local(HashMap::<String, (f32, f32)>::new());
    let hovering = RwSignal::new(None::<String>);
    let shown = RwSignal::new((0usize, 0usize));
    let settled = RwSignal::new(false);
    let selected = RwSignal::new(None::<(String, String)>);

    Effect::new(move |_| {
        let slug = state.slug.get();
        state.seq.track();
        let archived = include_archived.get();
        if slug.is_empty() {
            return;
        }
        spawn_local(async move {
            let query = if archived { "?include_archived=true" } else { "" };
            match api::get::<GraphData>(&format!("/brains/{}/graph{query}", paths::encode_segment(&slug)))
                .await
            {
                Ok(g) => {
                    if data.try_get_untracked().map(|old| old.as_ref() != Some(&g)).unwrap_or(false) {
                        data.set(Some(g));
                    }
                }
                Err(e) => {
                    state.error(&e);
                    data.set(Some(GraphData::default()));
                }
            }
        });
    });

    // Top-level folders, their sizes and colors (stable: derived from the names).
    let legend = Memo::new(move |_| {
        let Some(graph) = data.get() else { return Vec::new() };
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for n in &graph.nodes {
            *counts.entry(top_folder(&n.path).to_string()).or_default() += 1;
        }
        let names: Vec<&str> = counts.keys().filter(|k| !k.is_empty()).map(String::as_str).collect();
        let slots = folder_slots(&names);
        let mut out: Vec<LegendEntry> = names
            .iter()
            .zip(slots)
            .map(|(name, slot)| LegendEntry { folder: name.to_string(), count: counts[*name], slot })
            .collect();
        out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.folder.cmp(&b.folder)));
        if let Some(root) = counts.get("") {
            out.push(LegendEntry { folder: String::new(), count: *root, slot: NEUTRAL });
        }
        out
    });

    let context = move || -> Option<(HtmlCanvasElement, CanvasRenderingContext2d)> {
        let canvas: HtmlCanvasElement = canvas_ref.get_untracked()?;
        let ctx = canvas.get_context("2d").ok().flatten()?.dyn_into::<CanvasRenderingContext2d>().ok()?;
        Some((canvas, ctx))
    };

    // One frame: advance the layout within a time budget, draw if something
    // changed, and ask for another frame only while the layout still moves.
    fn frame(
        view_state: StoredValue<Option<View>, LocalStorage>,
        ctx: CanvasRenderingContext2d,
        settled: RwSignal<bool>,
    ) {
        let mut again = false;
        let mut done = false;
        let alive = view_state.try_update_value(|v| {
            let Some(v) = v else { return };
            let start = now_ms();
            let mut moving = false;
            let mut steps = 0;
            while steps < 6 {
                if !v.sim.step() {
                    break;
                }
                moving = true;
                steps += 1;
                if now_ms() - start > 7.0 {
                    break;
                }
            }
            if moving && !v.touched {
                v.fit();
            }
            if moving || v.dirty {
                v.draw(&ctx);
                v.dirty = false;
            }
            again = moving;
            v.running = again;
            done = v.sim.settled();
        });
        if alive.is_none() {
            return;
        }
        if again {
            util::request_animation_frame(move || frame(view_state, ctx, settled));
        } else if done && settled.try_get_untracked() == Some(false) {
            settled.set(true);
        }
    }

    // Asks for a redraw (and resumes the layout if it has energy).
    let kick = move || {
        let Some((_, ctx)) = context() else { return };
        let mut start = false;
        view_state.update_value(|v| {
            if let Some(v) = v {
                v.dirty = true;
                if !v.running {
                    v.running = true;
                    start = true;
                }
            }
        });
        if start {
            util::request_animation_frame(move || frame(view_state, ctx, settled));
        }
    };

    let resize = move || {
        let Some((canvas, _)) = context() else { return };
        // More than two device pixels per CSS pixel only costs time here.
        let dpr = (util::window().map(|w| w.device_pixel_ratio()).unwrap_or(1.0) as f32).clamp(1.0, 2.0);
        let (w, h) = (canvas.client_width() as f32, canvas.client_height() as f32);
        if w < 2.0 || h < 2.0 {
            return;
        }
        let (pw, ph) = ((w * dpr) as u32, (h * dpr) as u32);
        if canvas.width() != pw || canvas.height() != ph {
            canvas.set_width(pw);
            canvas.set_height(ph);
        }
        view_state.update_value(|v| {
            if let Some(v) = v {
                v.width = w;
                v.height = h;
                v.dpr = dpr;
                if !v.touched {
                    v.fit();
                }
            }
        });
        kick();
    };

    // (Re)build the layout when the data or a filter changes.
    Effect::new(move |_| {
        let Some(graph) = data.get() else { return };
        let depth = local.get();
        let dir = folder.get();
        let hide = hidden.get();
        let current_path = state.last_note.get();
        let dark = state.theme.get() == Theme::Dark;
        let entries = legend.get();
        let Some((_, ctx)) = canvas_ref.get().and_then(|_| context()) else { return };

        let index: HashMap<&str, usize> =
            graph.nodes.iter().enumerate().map(|(i, n)| (n.path.as_str(), i)).collect();
        let all_edges: Vec<(usize, usize)> = graph
            .edges
            .iter()
            .filter_map(|e| Some((*index.get(e.source.as_str())?, *index.get(e.target.as_str())?)))
            .collect();
        let mut keep: Vec<bool> = graph
            .nodes
            .iter()
            .map(|n| paths::is_within(&n.path, &dir) && !hide.contains(top_folder(&n.path)))
            .collect();
        if depth > 0 {
            if let Some(&start) = index.get(current_path.as_str()) {
                let adj = adjacency(graph.nodes.len(), &all_edges);
                let around = neighborhood(&adj, start, depth);
                for (k, a) in keep.iter_mut().zip(around) {
                    *k = *k && a;
                }
            }
        }
        let mut remap = vec![usize::MAX; graph.nodes.len()];
        let mut nodes = Vec::new();
        for (i, n) in graph.nodes.iter().enumerate() {
            if keep[i] {
                remap[i] = nodes.len();
                nodes.push(n.clone());
            }
        }
        let edges: Vec<(usize, usize)> = all_edges
            .iter()
            .filter(|(a, b)| remap[*a] != usize::MAX && remap[*b] != usize::MAX)
            .map(|(a, b)| (remap[*a], remap[*b]))
            .collect();
        // Sizes follow the links that are actually shown.
        let adj = adjacency(nodes.len(), &edges);
        for (i, n) in nodes.iter_mut().enumerate() {
            n.degree = adj[i].len();
        }
        let current = nodes.iter().position(|n| n.path == current_path);
        shown.set((nodes.len(), edges.len()));

        // Colors by top-level folder.
        let slot_of: HashMap<&str, usize> = entries.iter().map(|e| (e.folder.as_str(), e.slot)).collect();
        let slot: Vec<usize> =
            nodes.iter().map(|n| slot_of.get(top_folder(&n.path)).copied().unwrap_or(NEUTRAL)).collect();
        let palette: HashMap<usize, String> = entries
            .iter()
            .filter(|e| e.slot != NEUTRAL)
            .map(|e| (e.slot, slot_color(e.slot, dark)))
            .collect();

        // Label widths are measured once per layout, not at every frame.
        ctx.set_font(LABEL_FONT);
        let label_w: Vec<f32> = nodes
            .iter()
            .map(|n| ctx.measure_text(&n.title).map(|m| m.width() as f32).unwrap_or(60.0))
            .collect();

        // Keep the positions of what was already laid out.
        // Notes of the same folder (two levels: "Clients/Boulangerie Martin") pull together.
        let mut group_ids: HashMap<String, u32> = HashMap::new();
        let groups: Vec<u32> = nodes
            .iter()
            .map(|n| {
                let dir = paths::parent(&n.path);
                let key: String = dir.split('/').take(2).collect::<Vec<_>>().join("/");
                let next = group_ids.len() as u32;
                *group_ids.entry(key).or_insert(next)
            })
            .collect();
        let mut sim = Sim::with_groups(nodes.len(), edges, &groups);
        let mut known = 0;
        positions.update_value(|old| {
            view_state.with_value(|v| {
                if let Some(v) = v {
                    for (i, n) in v.nodes.iter().enumerate() {
                        old.insert(n.path.clone(), (v.sim.x[i], v.sim.y[i]));
                    }
                }
            });
            for (i, n) in nodes.iter().enumerate() {
                if let Some(&(x, y)) = old.get(&n.path) {
                    sim.seed(i, x, y);
                    known += 1;
                }
            }
        });
        if !nodes.is_empty() && known == nodes.len() {
            // Same notes as before (theme change, a filter removed): a short touch-up.
            sim.alpha = 0.25;
        }
        settled.set(false);
        view_state.set_value(Some(View {
            sim,
            nodes,
            adj,
            slot,
            palette,
            label_w,
            current,
            scale: 1.0,
            tx: 0.0,
            ty: 0.0,
            width: 800.0,
            height: 600.0,
            dpr: 1.0,
            hover: None,
            drag: Drag::None,
            moved: false,
            last: (0.0, 0.0),
            pointers: Vec::new(),
            running: false,
            dirty: true,
            touched: false,
            colors: colors(),
            mobile: state.mobile.get_untracked(),
        }));
        resize();
    });

    let on_resize = window_event_listener(ev::resize, move |_| resize());
    on_cleanup(move || on_resize.remove());

    let local_pos = move |e: &web_sys::PointerEvent| -> (f32, f32) {
        let rect = canvas_ref.get_untracked().map(|c| c.get_bounding_client_rect());
        match rect {
            Some(r) => (e.client_x() as f32 - r.left() as f32, e.client_y() as f32 - r.top() as f32),
            None => (e.offset_x() as f32, e.offset_y() as f32),
        }
    };

    let pointer_down = move |e: web_sys::PointerEvent| {
        let (x, y) = local_pos(&e);
        if let Some(c) = canvas_ref.get_untracked() {
            let _ = c.set_pointer_capture(e.pointer_id());
        }
        view_state.update_value(|v| {
            let Some(v) = v else { return };
            v.pointers.push((e.pointer_id(), x, y));
            v.moved = false;
            v.last = (x, y);
            if v.pointers.len() == 1 {
                match v.hit(x, y) {
                    Some(i) => {
                        v.drag = Drag::Node(i);
                        v.sim.pinned = Some(i);
                    }
                    None => v.drag = Drag::Pan,
                }
            } else {
                // Second finger: pinch instead of dragging a node.
                v.drag = Drag::Pan;
                v.sim.pinned = None;
            }
        });
        kick();
    };

    let pointer_move = move |e: web_sys::PointerEvent| {
        let (x, y) = local_pos(&e);
        let mut hover_path = None;
        let mut hover_changed = false;
        let mut redraw = false;
        view_state.update_value(|v| {
            let Some(v) = v else { return };
            let before: Vec<(i32, f32, f32)> = v.pointers.clone();
            if let Some(p) = v.pointers.iter_mut().find(|p| p.0 == e.pointer_id()) {
                p.1 = x;
                p.2 = y;
            }
            if v.pointers.len() >= 2 && before.len() >= 2 {
                let dist = |p: &[(i32, f32, f32)]| {
                    ((p[0].1 - p[1].1).powi(2) + (p[0].2 - p[1].2).powi(2)).sqrt().max(1.0)
                };
                let factor = dist(&v.pointers) / dist(&before);
                let (cx, cy) =
                    ((v.pointers[0].1 + v.pointers[1].1) / 2.0, (v.pointers[0].2 + v.pointers[1].2) / 2.0);
                let new_scale = (v.scale * factor).clamp(0.03, 6.0);
                let k = new_scale / v.scale;
                v.tx = cx - (cx - v.tx) * k;
                v.ty = cy - (cy - v.ty) * k;
                v.scale = new_scale;
                v.touched = true;
                v.moved = true;
                redraw = true;
                return;
            }
            let (dx, dy) = (x - v.last.0, y - v.last.1);
            match v.drag {
                Drag::Node(i) => {
                    if dx.abs() + dy.abs() > 3.0 {
                        v.moved = true;
                    }
                    if v.moved {
                        let (gx, gy) = v.to_graph(x, y);
                        v.sim.move_node(i, gx, gy);
                        v.sim.reheat(0.2);
                        v.touched = true;
                        redraw = true;
                    }
                }
                Drag::Pan => {
                    if dx.abs() + dy.abs() > 3.0 || v.moved {
                        v.moved = true;
                        v.tx += dx;
                        v.ty += dy;
                        v.last = (x, y);
                        v.touched = true;
                        redraw = true;
                    }
                }
                Drag::None => {
                    let hit = v.hit(x, y);
                    if hit != v.hover {
                        v.hover = hit;
                        hover_changed = true;
                        hover_path = hit.map(|i| v.nodes[i].path.clone());
                        redraw = true;
                    }
                }
            }
        });
        if hover_changed {
            hovering.set(hover_path);
        }
        if redraw {
            kick();
        }
    };

    let pointer_up = move |e: web_sys::PointerEvent| {
        let mut open = None;
        view_state.update_value(|v| {
            let Some(v) = v else { return };
            v.pointers.retain(|p| p.0 != e.pointer_id());
            if let (Drag::Node(i), false) = (v.drag, v.moved) {
                open = v.nodes.get(i).map(|n| n.path.clone());
            }
            if v.pointers.is_empty() {
                v.drag = Drag::None;
                v.sim.pinned = None;
            } else if let Some(p) = v.pointers.first() {
                v.last = (p.1, p.2);
            }
        });
        match open {
            // A tap on a phone selects (there is no hover to preview with); the card below opens.
            Some(path) if state.mobile.get_untracked() => {
                let mut title = String::new();
                view_state.update_value(|v| {
                    if let Some(v) = v {
                        let index = v.nodes.iter().position(|n| n.path == path);
                        title = index.map(|i| v.nodes[i].title.clone()).unwrap_or_default();
                        v.hover = index;
                    }
                });
                hovering.set(Some(path.clone()));
                selected.set(Some((path, title)));
                kick();
            }
            Some(path) => state.go(&path),
            None => {
                if selected.get_untracked().is_some() {
                    view_state.update_value(|v| {
                        if let Some(v) = v {
                            v.hover = None;
                        }
                    });
                    hovering.set(None);
                    selected.set(None);
                }
                kick();
            }
        }
    };

    let wheel = move |e: web_sys::WheelEvent| {
        e.prevent_default();
        let rect = canvas_ref.get_untracked().map(|c| c.get_bounding_client_rect());
        let (x, y) = match rect {
            Some(r) => (e.client_x() as f32 - r.left() as f32, e.client_y() as f32 - r.top() as f32),
            None => (0.0, 0.0),
        };
        view_state.update_value(|v| {
            let Some(v) = v else { return };
            let factor = (-e.delta_y() as f32 * 0.0015).exp();
            let new_scale = (v.scale * factor).clamp(0.03, 6.0);
            let k = new_scale / v.scale;
            v.tx = x - (x - v.tx) * k;
            v.ty = y - (y - v.ty) * k;
            v.scale = new_scale;
            v.touched = true;
        });
        kick();
    };

    let reset = move |_| {
        view_state.update_value(|v| {
            if let Some(v) = v {
                v.touched = false;
                v.fit();
            }
        });
        kick();
    };

    let folders = Memo::new(move |_| {
        state.tree.with(|t| {
            t.iter()
                .filter(|e| e.is_dir && e.path.matches('/').count() < 2)
                .map(|e| e.path.clone())
                .collect::<Vec<_>>()
        })
    });
    let has_current = move || !state.last_note.get().is_empty();
    let dark = move || state.theme.get() == Theme::Dark;

    // Legend: click hides or shows a folder, double-click shows it alone.
    let toggle = move |name: String| {
        hidden.update(|h| {
            if !h.remove(&name) {
                h.insert(name);
            }
        });
    };
    let isolate = move |name: String| {
        let all: Vec<String> = legend.get_untracked().into_iter().map(|e| e.folder).collect();
        hidden.update(|h| {
            let alone = all.iter().all(|f| *f == name || h.contains(f)) && !h.contains(&name);
            h.clear();
            if !alone {
                h.extend(all.into_iter().filter(|f| *f != name));
            }
        });
    };

    view! {
        <div class="graph">
            <canvas
                node_ref=canvas_ref
                class:hovering=move || hovering.get().is_some()
                role="img"
                aria-label=move || ta("ui-graph-label", &[("nodes", &shown.get().0.to_string()), ("links", &shown.get().1.to_string())])
                data-nodes=move || shown.get().0
                data-hover=move || hovering.get().unwrap_or_default()
                data-settled=move || if settled.get() { "true" } else { "false" }
                on:pointerdown=pointer_down
                on:pointermove=pointer_move
                on:pointerup=pointer_up
                on:pointercancel=pointer_up
                on:pointerleave=move |_| {
                    // A node selected by a tap stays highlighted.
                    if selected.get_untracked().is_some() {
                        return;
                    }
                    let mut changed = false;
                    view_state.update_value(|v| {
                        if let Some(v) = v {
                            if v.drag == Drag::None && v.hover.is_some() {
                                v.hover = None;
                                changed = true;
                            }
                        }
                    });
                    if changed {
                        hovering.set(None);
                        kick();
                    }
                }
                on:wheel=wheel
            ></canvas>
            <div class="graph-tools">
                <Show when=move || state.mobile.get()>
                    <a class="icon-btn boxed" href=move || url_for(&state.slug.get(), "") aria-label=tr("ui-home")>{icon("chevron-left")}</a>
                </Show>
                <div class="seg" role="group" aria-label=tr("ui-graph-scope")>
                    <button type="button" class:on=move || local.get() == 0 aria-pressed=move || if local.get() == 0 { "true" } else { "false" } on:click=move |_| local.set(0)>
                        {tr("ui-graph-all")}
                    </button>
                    <button type="button" class:on=move || local.get() == 1 disabled=move || !has_current() aria-pressed=move || if local.get() == 1 { "true" } else { "false" } title=tr("ui-graph-local-hint") on:click=move |_| local.set(1)>
                        {move || ta("ui-graph-local", &[("n", "1")])}
                    </button>
                    <button type="button" class:on=move || local.get() == 2 disabled=move || !has_current() aria-pressed=move || if local.get() == 2 { "true" } else { "false" } title=tr("ui-graph-local-hint") on:click=move |_| local.set(2)>
                        {move || ta("ui-graph-local", &[("n", "2")])}
                    </button>
                </div>
                <select class="select" aria-label=tr("ui-graph-folder") on:change=move |e| folder.set(event_target_value(&e)) prop:value=move || folder.get()>
                    <option value="">{tr("ui-graph-all-folders")}</option>
                    {move || folders.get().into_iter().map(|f| {
                        let selected = folder.get_untracked() == f;
                        view! { <option value=f.clone() selected=selected>{f.clone()}</option> }
                    }).collect_view()}
                </select>
                <button
                    class="btn small toggle"
                    class:on=move || include_archived.get()
                    type="button"
                    data-action="include-archived"
                    aria-pressed=move || if include_archived.get() { "true" } else { "false" }
                    title=tr("ui-graph-include-archived-hint")
                    on:click=move |_| include_archived.update(|on| *on = !*on)
                >
                    {tr("ui-graph-include-archived")}
                </button>
                <button class="btn small" type="button" data-action="fit" on:click=reset>{tr("ui-graph-fit")}</button>
            </div>
            <Show when=move || data.get().is_some() && shown.get().0 == 0>
                <div class="empty" style="position:absolute;inset:0;justify-content:center;pointer-events:none">
                    <p class="empty-title">{tr("ui-graph-empty")}</p>
                    <p class="empty-hint">{tr("ui-graph-empty-hint")}</p>
                </div>
            </Show>
            {move || selected.get().map(|(path, title)| {
                let href = url_for(&state.slug.get_untracked(), &path);
                view! {
                    <div class="graph-card card" data-graph-card role="status">
                        <span class="grow names">
                            <strong>{title}</strong>
                            <small>{paths::parent(&path).to_string()}</small>
                        </span>
                        <a class="btn primary" href=href data-action="open-selected">{tr("ui-open")}</a>
                    </div>
                }
            })}
            <div class="graph-legend" role="group" aria-label=tr("ui-graph-legend")>
                {move || {
                    let is_dark = dark();
                    legend
                        .get()
                        .into_iter()
                        .map(|entry| {
                            let name = StoredValue::new(entry.folder.clone());
                            let color = if entry.slot == NEUTRAL { "var(--muted)".to_string() } else { slot_color(entry.slot, is_dark) };
                            let label = if entry.folder.is_empty() { t("ui-graph-root") } else { entry.folder.clone() };
                            view! {
                                <button
                                    type="button"
                                    class="legend-item"
                                    class:off=move || hidden.with(|h| h.contains(&name.get_value()))
                                    aria-pressed=move || if hidden.with(|h| h.contains(&name.get_value())) { "false" } else { "true" }
                                    title=tr("ui-graph-legend-hint")
                                    data-folder=entry.folder.clone()
                                    on:click=move |_| toggle(name.get_value())
                                    on:dblclick=move |_| isolate(name.get_value())
                                >
                                    <span class="swatch" style=format!("background:{color}")></span>
                                    <span class="legend-name">{label}</span>
                                    <span class="legend-count">{entry.count}</span>
                                </button>
                            }
                        })
                        .collect_view()
                }}
                <Show when=move || hidden.with(|h| !h.is_empty())>
                    <button type="button" class="legend-item reset" data-action="legend-reset" on:click=move |_| hidden.set(HashSet::new())>
                        {tr("ui-graph-show-all")}
                    </button>
                </Show>
            </div>
            <div class="graph-stats">
                {move || ta("ui-graph-label", &[("nodes", &shown.get().0.to_string()), ("links", &shown.get().1.to_string())])}
                {move || hovering.get().map(|p| format!(" · {p}"))}
            </div>
            // The same notes as a list, for keyboard and screen-reader users.
            <ul class="sr-only" aria-label=tr("ui-graph-list")>
                {move || data.get().map(|g| g.nodes.into_iter().take(300).map(|n| view! {
                    <li><a href=url_for(&state.slug.get_untracked(), &n.path)>{n.title.clone()}</a></li>
                }).collect_view())}
            </ul>
        </div>
    }
}
