//! Graph view: a force-directed layout drawn on a canvas.

use crate::api;
use crate::components::icons::icon;
use crate::i18n::{ta, tr};
use crate::logic::graph::{adjacency, neighbourhood, node_radius, Sim};
use crate::logic::paths;
use crate::logic::types::*;
use crate::state::{app, url_for};
use crate::util;
use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::collections::HashMap;
use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};

#[derive(Clone, Default)]
struct Colors {
    node: String,
    edge: String,
    text: String,
    accent: String,
    muted: String,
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
        node: read("--muted"),
        edge: read("--border-strong"),
        text: read("--text"),
        accent: read("--accent"),
        muted: read("--faint"),
    }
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
    running: bool,
    fitted: bool,
    touched: bool,
    colors: Colors,
}

impl View {
    fn radius(&self, i: usize) -> f32 {
        node_radius(self.nodes.get(i).map(|n| n.degree).unwrap_or(0))
    }

    fn to_graph(&self, x: f32, y: f32) -> (f32, f32) {
        ((x - self.tx) / self.scale, (y - self.ty) / self.scale)
    }

    fn fit(&mut self) {
        let (x0, y0, x1, y1) = self.sim.bounds();
        let (w, h) = ((x1 - x0).max(40.0), (y1 - y0).max(40.0));
        let margin = 60.0;
        let scale = ((self.width - margin) / w).min((self.height - margin) / h).clamp(0.05, 1.8);
        self.scale = scale;
        self.tx = self.width / 2.0 - (x0 + x1) / 2.0 * scale;
        self.ty = self.height / 2.0 - (y0 + y1) / 2.0 * scale;
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let (gx, gy) = self.to_graph(x, y);
        // A generous target, especially when zoomed out or on touch screens.
        let slack = 6.0 / self.scale;
        self.sim.hit(gx, gy, |i| self.radius(i) + slack)
    }

    fn draw(&self, ctx: &CanvasRenderingContext2d) {
        let _ = ctx.set_transform(self.dpr as f64, 0.0, 0.0, self.dpr as f64, 0.0, 0.0);
        ctx.clear_rect(0.0, 0.0, self.width as f64, self.height as f64);
        let _ = ctx.translate(self.tx as f64, self.ty as f64);
        let _ = ctx.scale(self.scale as f64, self.scale as f64);
        let focus = self.hover.or(match self.drag {
            Drag::Node(i) => Some(i),
            _ => None,
        });
        let near = |i: usize| focus.map(|f| f == i || self.adj[f].contains(&i)).unwrap_or(true);

        ctx.set_line_width((1.0 / self.scale).min(2.0) as f64);
        ctx.set_stroke_style_str(&self.colors.edge);
        ctx.set_global_alpha(if focus.is_some() { 0.25 } else { 0.8 });
        ctx.begin_path();
        for &(a, b) in &self.sim.edges {
            ctx.move_to(self.sim.x[a] as f64, self.sim.y[a] as f64);
            ctx.line_to(self.sim.x[b] as f64, self.sim.y[b] as f64);
        }
        ctx.stroke();
        if let Some(f) = focus {
            ctx.set_global_alpha(1.0);
            ctx.set_stroke_style_str(&self.colors.accent);
            ctx.begin_path();
            for &n in &self.adj[f] {
                ctx.move_to(self.sim.x[f] as f64, self.sim.y[f] as f64);
                ctx.line_to(self.sim.x[n] as f64, self.sim.y[n] as f64);
            }
            ctx.stroke();
        }

        for i in 0..self.sim.len() {
            let r = self.radius(i);
            let (x, y) = (self.sim.x[i] as f64, self.sim.y[i] as f64);
            let is_current = self.current == Some(i);
            ctx.set_global_alpha(if near(i) { 1.0 } else { 0.25 });
            if is_current {
                ctx.set_fill_style_str(&self.colors.accent);
                ctx.set_global_alpha(0.22);
                ctx.begin_path();
                let _ = ctx.arc(x, y, (r + 5.0) as f64, 0.0, std::f64::consts::TAU);
                ctx.fill();
                ctx.set_global_alpha(1.0);
            }
            ctx.set_fill_style_str(if is_current || focus == Some(i) {
                &self.colors.accent
            } else if near(i) && focus.is_some() {
                &self.colors.text
            } else {
                &self.colors.node
            });
            ctx.begin_path();
            let _ = ctx.arc(x, y, r as f64, 0.0, std::f64::consts::TAU);
            ctx.fill();
        }

        // Labels: everything when zoomed in, else only what matters.
        let font = (11.0 / self.scale).clamp(3.0, 40.0);
        ctx.set_font(&format!("{font}px system-ui, sans-serif"));
        ctx.set_text_align("center");
        let show_all = self.scale > 0.85 || self.sim.len() <= 40;
        for i in 0..self.sim.len() {
            let important = self.current == Some(i) || (focus.is_some() && near(i));
            if !(important
                || (show_all && focus.is_none())
                || (focus.is_none() && self.nodes[i].degree >= 6 && self.scale > 0.35))
            {
                continue;
            }
            ctx.set_global_alpha(if important || focus.is_none() { 1.0 } else { 0.3 });
            ctx.set_fill_style_str(if important { &self.colors.text } else { &self.colors.muted });
            let _ = ctx.fill_text(
                &self.nodes[i].title,
                self.sim.x[i] as f64,
                (self.sim.y[i] + self.radius(i) + font + 1.0) as f64,
            );
        }
        ctx.set_global_alpha(1.0);
    }
}

#[component]
pub fn GraphView() -> impl IntoView {
    let state = app();
    let canvas_ref = NodeRef::<leptos::html::Canvas>::new();
    let data = RwSignal::new(None::<GraphData>);
    let local = RwSignal::new(0usize);
    let folder =
        RwSignal::new(util::query_param(&state.route.get_untracked().1, "folder").unwrap_or_default());
    let view_state = StoredValue::new_local(None::<View>);
    let hovering = RwSignal::new(None::<String>);
    let shown = RwSignal::new((0usize, 0usize));

    Effect::new(move |_| {
        let slug = state.slug.get();
        state.seq.track();
        if slug.is_empty() {
            return;
        }
        spawn_local(async move {
            match api::get::<GraphData>(&format!("/brains/{}/graph", paths::encode_segment(&slug))).await {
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

    let context = move || -> Option<(HtmlCanvasElement, CanvasRenderingContext2d)> {
        let canvas: HtmlCanvasElement = canvas_ref.get_untracked()?;
        let ctx = canvas.get_context("2d").ok().flatten()?.dyn_into::<CanvasRenderingContext2d>().ok()?;
        Some((canvas, ctx))
    };

    // Animation: runs only while the layout moves or the pointer drags.
    fn frame(view_state: StoredValue<Option<View>, LocalStorage>, ctx: CanvasRenderingContext2d) {
        let mut again = false;
        let alive = view_state.try_update_value(|v| {
            let Some(v) = v else { return };
            let steps = if v.sim.len() > 600 { 1 } else { 2 };
            let mut moving = false;
            for _ in 0..steps {
                moving |= v.sim.step();
            }
            if !v.touched && (!v.fitted || moving) {
                v.fit();
                v.fitted = true;
            }
            v.draw(&ctx);
            again = moving || v.drag != Drag::None;
            v.running = again;
        });
        if alive.is_some() && again {
            util::request_animation_frame(move || frame(view_state, ctx));
        }
    }

    let kick = move || {
        let Some((_, ctx)) = context() else { return };
        let mut start = false;
        view_state.update_value(|v| {
            if let Some(v) = v {
                if v.running {
                    return;
                }
                v.running = true;
                start = true;
            }
        });
        if start {
            util::request_animation_frame(move || frame(view_state, ctx));
        }
    };

    let resize = move || {
        let Some((canvas, _)) = context() else { return };
        let dpr = util::window().map(|w| w.device_pixel_ratio()).unwrap_or(1.0) as f32;
        let (w, h) = (canvas.client_width() as f32, canvas.client_height() as f32);
        if w < 2.0 || h < 2.0 {
            return;
        }
        canvas.set_width((w * dpr) as u32);
        canvas.set_height((h * dpr) as u32);
        view_state.update_value(|v| {
            if let Some(v) = v {
                v.width = w;
                v.height = h;
                v.dpr = dpr;
                if !v.touched {
                    v.fit();
                }
                v.running = false;
            }
        });
        kick();
    };

    // (Re)build the layout when the data or a filter changes.
    Effect::new(move |_| {
        let Some(graph) = data.get() else { return };
        let depth = local.get();
        let dir = folder.get();
        let current_path = state.last_note.get();
        state.theme.track();
        if canvas_ref.get().is_none() {
            return;
        }
        let index: HashMap<&str, usize> =
            graph.nodes.iter().enumerate().map(|(i, n)| (n.path.as_str(), i)).collect();
        let all_edges: Vec<(usize, usize)> = graph
            .edges
            .iter()
            .filter_map(|e| Some((*index.get(e.source.as_str())?, *index.get(e.target.as_str())?)))
            .collect();
        let mut keep: Vec<bool> = graph.nodes.iter().map(|n| paths::is_within(&n.path, &dir)).collect();
        if depth > 0 {
            if let Some(&start) = index.get(current_path.as_str()) {
                let adj = adjacency(graph.nodes.len(), &all_edges);
                let around = neighbourhood(&adj, start, depth);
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
        let sim = Sim::new(nodes.len(), edges);
        view_state.set_value(Some(View {
            sim,
            nodes,
            adj,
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
            fitted: false,
            touched: false,
            colors: colors(),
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
                let new_scale = (v.scale * factor).clamp(0.05, 6.0);
                let k = new_scale / v.scale;
                v.tx = cx - (cx - v.tx) * k;
                v.ty = cy - (cy - v.ty) * k;
                v.scale = new_scale;
                v.touched = true;
                v.moved = true;
                return;
            }
            let (dx, dy) = (x - v.last.0, y - v.last.1);
            match v.drag {
                Drag::Node(i) => {
                    if dx.abs() + dy.abs() > 2.0 {
                        v.moved = true;
                    }
                    if v.moved {
                        let (gx, gy) = v.to_graph(x, y);
                        v.sim.move_node(i, gx, gy);
                        v.sim.reheat(0.25);
                        v.touched = true;
                    }
                }
                Drag::Pan => {
                    if dx.abs() + dy.abs() > 2.0 || v.moved {
                        v.moved = true;
                        v.tx += dx;
                        v.ty += dy;
                        v.last = (x, y);
                        v.touched = true;
                    }
                }
                Drag::None => {
                    let hit = v.hit(x, y);
                    if hit != v.hover {
                        v.hover = hit;
                        hover_changed = true;
                        hover_path = hit.map(|i| v.nodes[i].path.clone());
                    }
                }
            }
        });
        if hover_changed {
            hovering.set(hover_path);
        }
        // One frame is enough when nothing is animating.
        if let Some((_, ctx)) = context() {
            let mut idle = false;
            view_state.with_value(|v| idle = v.as_ref().map(|v| !v.running).unwrap_or(false));
            if idle {
                view_state.with_value(|v| {
                    if let Some(v) = v {
                        v.draw(&ctx);
                    }
                });
            }
        }
        kick();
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
        if let Some(path) = open {
            state.go(&path);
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
            let new_scale = (v.scale * factor).clamp(0.05, 6.0);
            let k = new_scale / v.scale;
            v.tx = x - (x - v.tx) * k;
            v.ty = y - (y - v.ty) * k;
            v.scale = new_scale;
            v.touched = true;
            v.running = false;
        });
        kick();
    };

    let reset = move |_| {
        view_state.update_value(|v| {
            if let Some(v) = v {
                v.touched = false;
                v.fit();
                v.running = false;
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

    view! {
        <div class="graph">
            <canvas
                node_ref=canvas_ref
                class:hovering=move || hovering.get().is_some()
                role="img"
                aria-label=move || ta("ui-graph-label", &[("nodes", &shown.get().0.to_string()), ("links", &shown.get().1.to_string())])
                data-nodes=move || shown.get().0
                data-hover=move || hovering.get().unwrap_or_default()
                on:pointerdown=pointer_down
                on:pointermove=pointer_move
                on:pointerup=pointer_up
                on:pointercancel=pointer_up
                on:pointerleave=move |_| {
                    view_state.update_value(|v| {
                        if let Some(v) = v {
                            if v.drag == Drag::None {
                                v.hover = None;
                                v.running = false;
                            }
                        }
                    });
                    hovering.set(None);
                    kick();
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
                <button class="btn small" type="button" on:click=reset>{tr("ui-graph-fit")}</button>
            </div>
            <Show when=move || data.get().is_some() && shown.get().0 == 0>
                <div class="empty" style="position:absolute;inset:0;justify-content:center;pointer-events:none">
                    <p class="empty-title">{tr("ui-graph-empty")}</p>
                    <p class="empty-hint">{tr("ui-graph-empty-hint")}</p>
                </div>
            </Show>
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
