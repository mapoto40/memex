//! A small floating menu anchored at fixed coordinates.

use leptos::ev;
use leptos::prelude::*;

/// Renders `children` in a menu while `open` is true. A click outside or
/// Esc closes it; so does a click on any item inside.
#[component]
pub fn Popover(
    open: RwSignal<bool>,
    /// CSS position, e.g. `left:52px;bottom:12px`.
    #[prop(into)]
    style: Signal<String>,
    #[prop(into)] label: Signal<String>,
    children: ChildrenFn,
) -> impl IntoView {
    let handle = window_event_listener(ev::keydown, move |e| {
        if e.key() == "Escape" && open.get_untracked() {
            open.set(false);
        }
    });
    on_cleanup(move || handle.remove());
    view! {
        <Show when=move || open.get()>
            <div class="menu-backdrop" on:mousedown=move |_| open.set(false) on:contextmenu=move |e| {
                e.prevent_default();
                open.set(false);
            }></div>
            <div class="menu" role="menu" aria-label=move || label.get() style=move || style.get() on:click=move |_| open.set(false)>
                {children()}
            </div>
        </Show>
    }
}

/// Keeps a menu of the given size inside the window.
pub fn clamp_position(x: i32, y: i32, width: i32, height: i32) -> (i32, i32) {
    let (w, h) = crate::util::window()
        .map(|win| {
            (
                win.inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(1200.0) as i32,
                win.inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(800.0) as i32,
            )
        })
        .unwrap_or((1200, 800));
    (x.min(w - width - 8).max(8), y.min(h - height - 8).max(8))
}
