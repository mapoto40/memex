//! Search mode switch (hybrid / exact words / by meaning), shown only when
//! the server offers semantic search.

use crate::i18n::tr;
use crate::logic::paths;
use crate::logic::search::{mode_param, Mode};
use crate::logic::types::SearchHits;
use crate::state::app;
use crate::util;
use leptos::prelude::*;

/// API path of a search in the current mode.
pub fn search_path(slug: &str, query: &str, limit: usize) -> String {
    let state = app();
    let mut url = format!(
        "/brains/{}/search?q={}&limit={limit}",
        paths::encode_segment(slug),
        util::encode_query(query)
    );
    if let Some(mode) = mode_param(state.search_mode.get_untracked(), state.semantic.get_untracked()) {
        url.push_str("&mode=");
        url.push_str(mode);
    }
    url
}

/// Remembers what the answer says about semantic search.
pub fn note_capability(result: &SearchHits) {
    let state = app();
    let available = result.semantic_available.unwrap_or(false);
    if state.semantic.get_untracked() != Some(available) {
        state.semantic.set(Some(available));
    }
}

#[component]
pub fn ModeSwitch() -> impl IntoView {
    let state = app();
    view! {
        <Show when=move || state.semantic.get() == Some(true)>
            <div class="seg mode-switch" role="group" aria-label=tr("ui-search-mode") data-mode-switch>
                {Mode::ALL
                    .into_iter()
                    .map(|mode| {
                        view! {
                            <button
                                type="button"
                                class:on=move || state.search_mode.get() == mode
                                aria-pressed=move || if state.search_mode.get() == mode { "true" } else { "false" }
                                data-mode=mode.as_str()
                                on:click=move |_| state.set_search_mode(mode)
                            >
                                {tr(mode.label_key())}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
        </Show>
    }
}
