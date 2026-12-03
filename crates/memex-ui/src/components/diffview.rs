//! Renders a diff: unified or side by side, with folded unchanged regions.

use crate::i18n::{ta, tr};
use crate::logic::diff::{fold, side_by_side, Block, Diff, Line, NoteDiff, Tag};
use leptos::prelude::*;
use std::collections::HashSet;

/// Rows rendered per part before the rest is cut off: a diff of two
/// unrelated large files would otherwise freeze the page.
const MAX_ROWS: usize = 2500;
const CONTEXT: usize = 3;
const MIN_FOLD: usize = 6;

fn line_text(line: &Line) -> AnyView {
    if line.segments.is_empty() {
        let text = if line.text.is_empty() { " ".to_string() } else { line.text.clone() };
        return view! { <span>{text}</span> }.into_any();
    }
    line.segments
        .iter()
        .map(|s| {
            if s.changed {
                view! { <span class="w">{s.text.clone()}</span> }.into_any()
            } else {
                view! { <span>{s.text.clone()}</span> }.into_any()
            }
        })
        .collect_view()
        .into_any()
}

fn tag_class(tag: Tag) -> &'static str {
    match tag {
        Tag::Equal => "diff-row",
        Tag::Delete => "diff-row del",
        Tag::Insert => "diff-row add",
    }
}

fn sign(tag: Tag) -> &'static str {
    match tag {
        Tag::Equal => " ",
        Tag::Delete => "−",
        Tag::Insert => "+",
    }
}

fn number(n: Option<usize>) -> String {
    n.map(|n| n.to_string()).unwrap_or_default()
}

fn unified_rows(lines: &[Line], start: usize, end: usize) -> AnyView {
    lines[start..end]
        .iter()
        .map(|l| {
            view! {
                <div class=tag_class(l.tag)>
                    <span class="diff-no">{number(l.old_no)}</span>
                    <span class="diff-no">{number(l.new_no)}</span>
                    <span class="diff-sign">{sign(l.tag)}</span>
                    <span class="diff-text">{line_text(l)}</span>
                </div>
            }
        })
        .collect_view()
        .into_any()
}

fn split_rows(lines: &[Line], start: usize, end: usize) -> AnyView {
    let cell = |index: Option<usize>, old_side: bool| match index.map(|i| &lines[i]) {
        Some(l) => {
            let class = match l.tag {
                Tag::Equal => "diff-cell",
                Tag::Delete => "diff-cell del",
                Tag::Insert => "diff-cell add",
            };
            let no = if old_side { l.old_no } else { l.new_no };
            view! {
                <div class=class>
                    <span class="diff-no">{number(no)}</span>
                    <span class="diff-text">{line_text(l)}</span>
                </div>
            }
            .into_any()
        }
        None => view! { <div class="diff-cell none"></div> }.into_any(),
    };
    side_by_side(lines, start, end)
        .into_iter()
        .map(|(left, right)| view! { <div class="diff-pair">{cell(left, true)}{cell(right, false)}</div> })
        .collect_view()
        .into_any()
}

/// One part of a note (properties or text).
#[component]
fn DiffPart(
    diff: Diff,
    #[prop(into)] side: Signal<bool>,
    #[prop(optional)] title: Option<&'static str>,
) -> impl IntoView {
    let opened = RwSignal::new(HashSet::<usize>::new());
    let blocks = fold(&diff.lines, CONTEXT, MIN_FOLD);
    let diff = StoredValue::new(diff);
    let blocks = StoredValue::new(blocks);
    view! {
        <section class="diff-part">
            {title.map(|t| view! { <h3 class="diff-part-title">{tr(t)}</h3> })}
            <div class="diff" class:split=move || side.get() role="table">
                {move || {
                    let split = side.get();
                    let open = opened.get();
                    let mut budget = MAX_ROWS;
                    let mut cut = false;
                    let rows = blocks.with_value(|blocks| diff.with_value(|d| {
                        blocks.iter().map(|block| {
                            let (start, end, folded) = match *block {
                                Block::Shown { start, end } => (start, end, false),
                                Block::Folded { start, end } => (start, end, !open.contains(&start)),
                            };
                            if folded {
                                let count = end - start;
                                return view! {
                                    <button class="diff-fold" type="button" data-action="unfold" on:click=move |_| opened.update(|o| { o.insert(start); })>
                                        {move || ta("ui-diff-unchanged", &[("n", &count.to_string())])}
                                    </button>
                                }.into_any();
                            }
                            if budget == 0 {
                                cut = true;
                                return ().into_any();
                            }
                            let end = end.min(start + budget);
                            budget -= end - start;
                            if split { split_rows(&d.lines, start, end) } else { unified_rows(&d.lines, start, end) }
                        }).collect_view()
                    }));
                    view! {
                        {rows}
                        {cut.then(|| view! { <p class="diff-note">{tr("ui-diff-truncated")}</p> })}
                    }
                }}
            </div>
            {move || diff.with_value(|d| d.newline_changed).then(|| view! { <p class="diff-note">{tr("ui-diff-newline")}</p> })}
        </section>
    }
}

/// "+3 −1" for a diff.
#[component]
pub fn DiffStats(added: usize, removed: usize) -> impl IntoView {
    view! {
        <span class="diff-stats" aria-label=move || ta("ui-diff-stats", &[("added", &added.to_string()), ("removed", &removed.to_string())])>
            <span class="plus" data-stat="added">"+" {added}</span>
            <span class="minus" data-stat="removed">"−" {removed}</span>
        </span>
    }
}

/// The diff of a note: properties (when there are any) then text.
#[component]
pub fn DiffView(diff: NoteDiff, #[prop(into)] side: Signal<bool>) -> impl IntoView {
    if diff.is_unchanged() {
        return view! { <p class="diff-note" data-diff="same">{tr("ui-diff-same")}</p> }.into_any();
    }
    let has_props = diff.properties.is_some();
    let props = diff.properties.filter(|p| !p.is_unchanged());
    let body_changed = !diff.body.is_unchanged();
    view! {
        <div class="diff-view" data-diff="changed">
            {props.map(|p| view! { <DiffPart diff=p side=side title="ui-properties" /> })}
            {body_changed.then(|| {
                let title = has_props.then_some("ui-diff-text");
                match title {
                    Some(t) => view! { <DiffPart diff=diff.body.clone() side=side title=t /> }.into_any(),
                    None => view! { <DiffPart diff=diff.body.clone() side=side /> }.into_any(),
                }
            })}
        </div>
    }
    .into_any()
}
