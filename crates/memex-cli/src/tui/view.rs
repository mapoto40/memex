//! Drawing of the full-screen interface.
//!
//! The layout is computed by pure functions of the terminal size and the
//! state ([`metrics`] exposes the part the key handlers need), then drawn
//! with `ratatui`. Tests render to an in-memory screen.

use super::model::{
    grid, wrap, Choice, ConfirmState, FormState, Grid, List, Metrics, Nav, Prompt, TaskScreen, BOX_HEIGHT,
};
use crate::menu::Snapshot;
use crate::status::ServiceState;
use crate::ui::Ui;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Padding, Paragraph};
use ratatui::Frame;

/// Widest a box gets: wider ones are harder to scan than to read.
const MAX_BOX_WIDTH: u16 = 64;
/// Marker of the highlighted choice, so that the selection does not depend
/// on colors alone.
const POINTER: &str = "❯ ";
const NO_POINTER: &str = "  ";

/// What the top of every screen shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub title: String,
    /// State of the service, shown at the right of the title.
    pub status: String,
    /// Address of the instance, or that there is none yet.
    pub line: String,
}

impl Header {
    /// Name and version, then the address and the state of the service of
    /// an installed instance.
    pub fn new(snapshot: &Snapshot, ui: Ui) -> Header {
        let title = ui.ta("cli-status-version", &[("version", crate::VERSION)]);
        match &snapshot.url {
            Some(url) if snapshot.installed => {
                let service = match snapshot.service {
                    ServiceState::Active => "cli-status-service-active",
                    ServiceState::Stopped => "cli-status-service-stopped",
                    ServiceState::NotInstalled => "cli-status-service-none",
                };
                Header { title, status: ui.t(service), line: ui.ta("cli-status-url", &[("url", url)]) }
            }
            _ => Header { title, status: String::new(), line: ui.t("cli-tui-not-installed") },
        }
    }
}

/// What is on screen below the header.
pub enum Screen<'a> {
    /// A titled list of choices: a menu, or the language question.
    Choices {
        title: &'a str,
        list: &'a List,
        nested: bool,
    },
    Task(&'a TaskScreen),
}

impl<'a> Screen<'a> {
    pub fn menu(nav: &'a Nav) -> Screen<'a> {
        Screen::Choices { title: &nav.menu.title, list: &nav.list, nested: nav.nested() }
    }
}

fn accent() -> Style {
    Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)
}

fn dim() -> Style {
    Style::new().fg(Color::DarkGray)
}

fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

fn failure() -> Style {
    Style::new().fg(Color::Red)
}

/// Header, body and key-hint line of a screen.
fn parts(area: Rect) -> (Rect, Rect, Rect) {
    // On a very short terminal the header shrinks to a single line.
    let header_height = if area.height >= 14 { 3 } else { 1 }.min(area.height);
    let footer_height = u16::from(area.height > header_height + 1);
    let header = Rect { height: header_height, ..area };
    let footer = Rect { y: area.y + area.height - footer_height, height: footer_height, ..area };
    let body =
        Rect { y: area.y + header_height, height: area.height - header_height - footer_height, ..area };
    (header, body, footer)
}

/// Title, choices and footnote areas of a screen listing `count` choices.
fn choices_areas(body: Rect, count: usize) -> (Rect, Rect, Rect) {
    let inner = Rect { x: body.x + 1, width: body.width.saturating_sub(2), ..body };
    let title = Rect { height: 1.min(inner.height), ..inner };
    let below_title = inner.height - title.height;
    // The explanation of the highlighted choice gets two lines, unless the
    // choices would lose their boxes for it.
    let foot_height = [2u16, 1]
        .into_iter()
        .find(|foot| grid(count, inner.width, below_title.saturating_sub(*foot)).boxed)
        .unwrap_or(1)
        .min(below_title);
    let foot = Rect { y: inner.y + inner.height - foot_height, height: foot_height, ..inner };
    let list = Rect { y: inner.y + title.height, height: below_title - foot_height, ..inner };
    (title, list, foot)
}

/// Layout of a question inside its bordered panel.
enum PromptPlan {
    Select { title: Vec<String>, grid: Grid, choices_height: u16 },
    Confirm { message: Vec<String> },
    Form { title: Vec<String>, boxed: bool, error: Vec<String>, fields_height: u16 },
}

impl PromptPlan {
    fn height(&self) -> u16 {
        let inner = match self {
            PromptPlan::Select { title, choices_height, .. } => title.len() as u16 + choices_height,
            PromptPlan::Confirm { message } => message.len() as u16 + BOX_HEIGHT,
            PromptPlan::Form { title, error, fields_height, .. } => {
                title.len() as u16 + fields_height + error.len() as u16
            }
        };
        inner + 2
    }
}

/// Lines a title takes; none when it is empty.
fn title_lines(title: &str, width: usize) -> Vec<String> {
    if title.is_empty() {
        Vec::new()
    } else {
        wrap(title, width)
    }
}

fn plan_prompt(prompt: &Prompt, width: u16, max_height: u16) -> PromptPlan {
    let inner_width = width.saturating_sub(4);
    let text_width = inner_width as usize;
    let room = max_height.saturating_sub(2);
    match prompt {
        Prompt::Select { title, list } => {
            let title = title_lines(title, text_width);
            let available = room.saturating_sub(title.len() as u16);
            let grid = grid(list.items.len(), inner_width, available);
            let wanted = if grid.boxed { grid.rows as u16 * BOX_HEIGHT } else { list.items.len() as u16 };
            PromptPlan::Select { title, grid, choices_height: wanted.min(available).max(1) }
        }
        Prompt::Confirm(confirm) => PromptPlan::Confirm { message: wrap(&confirm.message, text_width) },
        Prompt::Form(form) => {
            let title = title_lines(&form.title, text_width);
            let error = form.error.as_deref().map(|e| wrap(e, text_width)).unwrap_or_default();
            let labels = form.fields.iter().filter(|f| !f.label.is_empty()).count() as u16;
            let boxed_height = labels + form.fields.len() as u16 * BOX_HEIGHT;
            let available = room.saturating_sub((title.len() + error.len()) as u16);
            let boxed = boxed_height <= available;
            let fields_height =
                if boxed { boxed_height } else { (form.fields.len() as u16).min(available).max(1) };
            PromptPlan::Form { title, boxed, error, fields_height }
        }
    }
}

/// Areas of the output and of the question of a task screen.
fn task_areas(body: Rect, screen: &TaskScreen) -> (Rect, Option<(Rect, PromptPlan)>) {
    let Some(prompt) = &screen.prompt else { return (body, None) };
    // The output keeps at least one line inside its border.
    let plan = plan_prompt(prompt, body.width, body.height.saturating_sub(3));
    let height = plan.height().min(body.height);
    let log = Rect { height: body.height - height, ..body };
    let area = Rect { y: body.y + log.height, height, ..body };
    (log, Some((area, plan)))
}

/// Text area inside the bordered, padded output panel.
fn log_inner(log: Rect) -> (usize, usize) {
    (log.width.saturating_sub(4) as usize, log.height.saturating_sub(2) as usize)
}

/// The sizes key handling depends on, for a terminal of `width` x `height`.
pub fn metrics(width: u16, height: u16, screen: &Screen) -> Metrics {
    let (_, body, _) = parts(Rect::new(0, 0, width, height));
    match screen {
        Screen::Choices { list, .. } => {
            let (_, area, _) = choices_areas(body, list.items.len());
            let grid = grid(list.items.len(), area.width, area.height);
            Metrics { list_rows: grid.rows, log_width: 0, log_height: 0 }
        }
        Screen::Task(task) => {
            let (log, prompt) = task_areas(body, task);
            let (log_width, log_height) = log_inner(log);
            let list_rows = match prompt {
                Some((_, PromptPlan::Select { grid, .. })) => grid.rows,
                _ => 1,
            };
            Metrics { list_rows, log_width, log_height }
        }
    }
}

fn draw_header(frame: &mut Frame, area: Rect, header: &Header) {
    if area.height < 3 {
        let spans = vec![
            Span::styled(format!(" {} ", header.title), accent()),
            Span::styled(format!(" {}  {}", header.line, header.status), dim()),
        ];
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
        return;
    }
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(dim())
        .title(Span::styled(format!(" {} ", header.title), accent()))
        .padding(Padding::horizontal(1));
    if !header.status.is_empty() {
        block = block.title(Line::from(format!(" {} ", header.status)).right_aligned());
    }
    frame.render_widget(Paragraph::new(header.line.as_str()).block(block), area);
}

fn choice_style(choice: &Choice, selected: bool) -> Style {
    match (selected, choice.disabled.is_some()) {
        (true, false) => accent(),
        (true, true) => dim().add_modifier(Modifier::BOLD),
        (false, true) => dim(),
        (false, false) => Style::new(),
    }
}

fn draw_choices(frame: &mut Frame, area: Rect, list: &List, grid: Grid) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    if !grid.boxed {
        // One line each; the window follows the highlighted choice.
        let height = area.height as usize;
        let first = (list.selected + 1).saturating_sub(height);
        let lines: Vec<Line> = list
            .items
            .iter()
            .enumerate()
            .skip(first)
            .take(height)
            .map(|(index, choice)| {
                let selected = index == list.selected;
                let pointer = if selected { POINTER } else { NO_POINTER };
                Line::styled(format!("{pointer}{}", choice.label), choice_style(choice, selected))
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), area);
        return;
    }
    let width = (area.width / grid.columns as u16).min(MAX_BOX_WIDTH);
    for (index, choice) in list.items.iter().enumerate() {
        let (column, row) = ((index / grid.rows) as u16, (index % grid.rows) as u16);
        let cell =
            Rect { x: area.x + column * width, y: area.y + row * BOX_HEIGHT, width, height: BOX_HEIGHT };
        if cell.y + cell.height > area.y + area.height {
            continue;
        }
        let selected = index == list.selected;
        let style = choice_style(choice, selected);
        let block = Block::bordered()
            .border_type(if selected { BorderType::Thick } else { BorderType::Rounded })
            .border_style(if selected { style } else { dim() });
        let pointer = if selected { POINTER } else { NO_POINTER };
        let label = Line::styled(format!(" {pointer}{}", choice.label), style);
        frame.render_widget(Paragraph::new(label).block(block), cell);
    }
}

fn draw_choices_screen(frame: &mut Frame, body: Rect, title: &str, list: &List) {
    let (title_area, list_area, foot_area) = choices_areas(body, list.items.len());
    frame.render_widget(Paragraph::new(Line::styled(title, bold())), title_area);
    draw_choices(frame, list_area, list, grid(list.items.len(), list_area.width, list_area.height));
    let style = if list.notice.is_some() { failure() } else { dim() };
    let note: Vec<Line> = wrap(list.footnote(), foot_area.width as usize)
        .into_iter()
        .take(foot_area.height as usize)
        .map(|line| Line::styled(line, style))
        .collect();
    frame.render_widget(Paragraph::new(note), foot_area);
}

fn panel<'a>(title: Option<&'a str>, style: Style) -> Block<'a> {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style)
        .padding(Padding::horizontal(1));
    match title {
        Some(title) => block.title(Span::styled(format!(" {title} "), bold())),
        None => block,
    }
}

fn draw_log(frame: &mut Frame, area: Rect, screen: &TaskScreen, ui: Ui) {
    if area.height < 3 {
        return;
    }
    let (width, height) = log_inner(area);
    let (visible, above, below) = screen.log.window(width, height);
    let mut block = panel(Some(&screen.title), dim());
    if above + below > 0 {
        let position =
            ui.ta("cli-tui-scroll", &[("above", &above.to_string()), ("below", &below.to_string())]);
        block = block.title_bottom(Line::styled(format!(" {position} "), dim()).right_aligned());
    }
    let lines: Vec<Line> = visible.into_iter().map(Line::from).collect();
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_confirm(frame: &mut Frame, inner: Rect, confirm: &ConfirmState, message: &[String], ui: Ui) {
    let text: Vec<Line> = message.iter().map(|l| Line::styled(l.as_str(), bold())).collect();
    frame.render_widget(Paragraph::new(text), inner);
    let buttons = [(true, ui.t("cli-tui-yes")), (false, ui.t("cli-tui-no"))];
    let width = (inner.width / 2).min(20);
    let y = inner.y + message.len() as u16;
    if y + BOX_HEIGHT > inner.y + inner.height {
        return;
    }
    for (index, (value, label)) in buttons.iter().enumerate() {
        let selected = *value == confirm.yes;
        let cell = Rect { x: inner.x + index as u16 * width, y, width, height: BOX_HEIGHT };
        let block = Block::bordered()
            .border_type(if selected { BorderType::Thick } else { BorderType::Rounded })
            .border_style(if selected { accent() } else { dim() });
        let pointer = if selected { POINTER } else { NO_POINTER };
        let style = if selected { accent() } else { Style::new() };
        frame.render_widget(
            Paragraph::new(Line::styled(format!(" {pointer}{label}"), style)).block(block),
            cell,
        );
    }
}

/// The part of `text` to show in `width` columns so that the cursor stays
/// visible, and the cursor's column in it.
fn input_window(text: &str, cursor: usize, width: usize) -> (String, usize) {
    let width = width.max(1);
    let first = (cursor + 1).saturating_sub(width);
    (text.chars().skip(first).take(width).collect(), cursor - first)
}

/// Content of an input: its value (masked for a secret), or its hint.
fn input_line(form: &FormState, index: usize, width: usize) -> (Line<'static>, Option<u16>) {
    let field = &form.fields[index];
    let focused = index == form.focus;
    if !field.options.is_empty() {
        let style = if focused { accent() } else { Style::new() };
        return (Line::styled(format!("‹ {} ›", field.value), style), None);
    }
    if field.value.is_empty() {
        return (Line::styled(field.hint.clone(), dim()), focused.then_some(0));
    }
    let cursor = if focused { form.cursor } else { 0 };
    let (shown, column) = input_window(&form.shown(index), cursor, width);
    (Line::from(shown), focused.then_some(column as u16))
}

fn draw_form(frame: &mut Frame, inner: Rect, form: &FormState, plan: &PromptPlan) {
    let PromptPlan::Form { title, boxed, error, fields_height } = plan else { return };
    let heading: Vec<Line> = title.iter().map(|l| Line::styled(l.as_str(), bold())).collect();
    frame.render_widget(Paragraph::new(heading), inner);
    let top = inner.y + title.len() as u16;
    let bottom = inner.y + inner.height;
    if *boxed {
        let mut y = top;
        for (index, field) in form.fields.iter().enumerate() {
            let focused = index == form.focus;
            if !field.label.is_empty() {
                let style = if focused { accent() } else { Style::new() };
                frame.render_widget(
                    Paragraph::new(Line::styled(field.label.as_str(), style)),
                    Rect { y, height: 1, ..inner },
                );
                y += 1;
            }
            let cell = Rect { y, height: BOX_HEIGHT, width: inner.width.min(MAX_BOX_WIDTH), ..inner };
            if cell.y + cell.height > bottom {
                break;
            }
            let block = Block::bordered()
                .border_type(if focused { BorderType::Thick } else { BorderType::Rounded })
                .border_style(if focused { accent() } else { dim() })
                .padding(Padding::horizontal(1));
            let (line, cursor) = input_line(form, index, cell.width.saturating_sub(4) as usize);
            frame.render_widget(Paragraph::new(line).block(block), cell);
            if let Some(column) = cursor {
                frame.set_cursor_position(Position::new(cell.x + 2 + column, cell.y + 1));
            }
            y += BOX_HEIGHT;
        }
    } else {
        // One line per field; the window follows the focused one.
        let height = *fields_height as usize;
        let first = (form.focus + 1).saturating_sub(height);
        for (row, (index, field)) in form.fields.iter().enumerate().skip(first).take(height).enumerate() {
            let focused = index == form.focus;
            let pointer = if focused { POINTER } else { NO_POINTER };
            let prefix = if field.label.is_empty() {
                pointer.to_string()
            } else {
                format!("{pointer}{}: ", field.label)
            };
            let prefix_width = prefix.chars().count().min(inner.width as usize);
            let (line, cursor) = input_line(form, index, (inner.width as usize).saturating_sub(prefix_width));
            let mut spans = vec![Span::styled(prefix, if focused { accent() } else { Style::new() })];
            spans.extend(line.spans);
            let y = top + row as u16;
            frame.render_widget(Paragraph::new(Line::from(spans)), Rect { y, height: 1, ..inner });
            if let Some(column) = cursor {
                frame.set_cursor_position(Position::new(inner.x + prefix_width as u16 + column, y));
            }
        }
    }
    let error_lines: Vec<Line> = error.iter().map(|l| Line::styled(l.as_str(), failure())).collect();
    let y = top + fields_height;
    if y < bottom {
        frame.render_widget(Paragraph::new(error_lines), Rect { y, height: bottom - y, ..inner });
    }
}

fn draw_prompt(frame: &mut Frame, area: Rect, prompt: &Prompt, plan: &PromptPlan, ui: Ui) {
    let block = panel(None, accent());
    let inner = block.inner(area);
    frame.render_widget(block, area);
    match (prompt, plan) {
        (Prompt::Select { list, .. }, PromptPlan::Select { title, grid, choices_height }) => {
            let heading: Vec<Line> = title.iter().map(|l| Line::styled(l.as_str(), bold())).collect();
            frame.render_widget(Paragraph::new(heading), inner);
            let choices = Rect {
                y: inner.y + title.len() as u16,
                height: (*choices_height).min(inner.height.saturating_sub(title.len() as u16)),
                ..inner
            };
            draw_choices(frame, choices, list, *grid);
        }
        (Prompt::Confirm(confirm), PromptPlan::Confirm { message }) => {
            draw_confirm(frame, inner, confirm, message, ui)
        }
        (Prompt::Form(form), plan @ PromptPlan::Form { .. }) => draw_form(frame, inner, form, plan),
        _ => {}
    }
}

/// Translation key of the key hints for what is on screen.
fn hint_key(screen: &Screen) -> &'static str {
    match screen {
        Screen::Choices { nested: false, .. } => "cli-tui-keys-menu",
        Screen::Choices { nested: true, .. } => "cli-tui-keys-submenu",
        Screen::Task(task) => match &task.prompt {
            Some(Prompt::Select { .. }) => "cli-tui-keys-select",
            Some(Prompt::Confirm(_)) => "cli-tui-keys-confirm",
            Some(Prompt::Form(form)) if form.fields.len() > 1 => "cli-tui-keys-form",
            Some(Prompt::Form(_)) => "cli-tui-keys-input",
            None if task.running => "cli-tui-keys-running",
            None => "cli-tui-keys-done",
        },
    }
}

/// Draws a whole screen.
pub fn draw(frame: &mut Frame, header: &Header, screen: &Screen, ui: Ui) {
    let (header_area, body, footer) = parts(frame.area());
    draw_header(frame, header_area, header);
    match screen {
        Screen::Choices { title, list, .. } => draw_choices_screen(frame, body, title, list),
        Screen::Task(task) => {
            let (log, prompt) = task_areas(body, task);
            draw_log(frame, log, task, ui);
            if let (Some((area, plan)), Some(prompt)) = (prompt, &task.prompt) {
                draw_prompt(frame, area, prompt, &plan, ui);
            }
        }
    }
    frame.render_widget(Paragraph::new(Line::styled(format!(" {}", ui.t(hint_key(screen))), dim())), footer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::front::{Field, Form};
    use crate::tui::model::Log;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    const UI: Ui = Ui { lang: "en" };

    /// The screen as text, one string per line.
    pub(crate) fn render(width: u16, height: u16, header: &Header, screen: &Screen) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, header, screen, UI)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect::<String>().trim_end().to_string())
            .collect()
    }

    fn installed() -> Snapshot {
        Snapshot {
            installed: true,
            has_data: true,
            service: ServiceState::Active,
            url: Some("https://brain.example.com".into()),
            settings: Vec::new(),
            channels: Vec::new(),
        }
    }

    fn line_with<'a>(lines: &'a [String], needle: &str) -> &'a str {
        lines
            .iter()
            .find(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("no `{needle}` in:\n{}", lines.join("\n")))
    }

    #[test]
    fn the_main_menu_shows_the_instance_and_boxed_choices() {
        let snap = installed();
        let nav = Nav::new(&snap, UI);
        let header = Header::new(&snap, UI);
        let lines = render(80, 24, &header, &Screen::menu(&nav));
        let text = lines.join("\n");
        assert!(lines[0].contains(concat!("Memex ", env!("CARGO_PKG_VERSION"))), "{text}");
        assert!(text.contains("https://brain.example.com") && text.contains("Service: running"), "{text}");
        // Every entry is on screen, each in its box, the first highlighted.
        for item in &nav.menu.items {
            assert!(text.contains(&item.label), "missing `{}` in:\n{text}", item.label);
        }
        let first = line_with(&lines, &nav.menu.items[0].label);
        assert!(first.contains("┃ ❯ "), "{first}");
        let second = line_with(&lines, &nav.menu.items[1].label);
        assert!(second.contains("│") && !second.contains("❯ Update"), "{second}");
        assert!(lines[23].contains("Enter"), "{text}");
        assert!(
            lines[22].contains(&nav.menu.items[0].detail[..40]),
            "the highlighted entry is explained:\n{text}"
        );
        assert_eq!(metrics(80, 24, &Screen::menu(&nav)).list_rows, 6, "two columns of six");
    }

    #[test]
    fn a_fresh_machine_says_so() {
        let snap = Snapshot::empty();
        let nav = Nav::new(&snap, UI);
        let text = render(80, 24, &Header::new(&snap, UI), &Screen::menu(&nav)).join("\n");
        assert!(text.contains("not installed"), "{text}");
        assert!(text.contains("❯ Install Memex"), "{text}");
        assert!(!text.contains("Uninstall"), "{text}");
    }

    #[test]
    fn a_small_terminal_falls_back_to_plain_lines() {
        let snap = installed();
        let nav = Nav::new(&snap, UI);
        let lines = render(50, 12, &Header::new(&snap, UI), &Screen::menu(&nav));
        let text = lines.join("\n");
        assert!(text.contains("❯ ") && !text.contains("┃"), "{text}");
        assert_eq!(metrics(50, 12, &Screen::menu(&nav)).list_rows, nav.menu.items.len());
    }

    fn task(prompt: Option<Prompt>) -> TaskScreen {
        let mut log = Log::default();
        (1..=30).for_each(|i| log.push(format!("step {i}")));
        TaskScreen { title: "Install".into(), log, prompt, running: true, keep_output: false }
    }

    #[test]
    fn output_scrolls_above_a_question() {
        let snap = installed();
        let header = Header::new(&snap, UI);
        let list =
            List::from_labels(&["With the IP address".to_string(), "With a domain name".to_string()], 1);
        let screen =
            task(Some(Prompt::Select { title: "How will people reach this instance?".into(), list }));
        let lines = render(80, 24, &header, &Screen::Task(&screen));
        let text = lines.join("\n");
        assert!(text.contains("step 30") && !text.contains("step 1 "), "{text}");
        assert!(text.contains("How will people reach this instance?"), "{text}");
        assert!(line_with(&lines, "With a domain name").contains("❯"), "{text}");
        let m = metrics(80, 24, &Screen::Task(&screen));
        assert_eq!(m.list_rows, 2);
        assert!(m.log_height >= 1 && m.log_width == 76, "{m:?}");
        // The position in the output is shown once something is hidden.
        assert!(text.contains("above"), "{text}");
    }

    #[test]
    fn a_form_masks_secrets_and_shows_the_refusal() {
        let snap = installed();
        let header = Header::new(&snap, UI);
        let mut form = FormState::new(Form {
            title: "E-mail (Resend)".into(),
            fields: vec![
                Field::text("Name", "Mail"),
                Field::secret("API key"),
                Field::text("Sender address", "").hint("Memex <memex@example.org>"),
            ],
            error: Some("missing field `from`".into()),
        });
        form.focus = 1;
        form.fields[1].value = "re_secret".into();
        let screen = TaskScreen { log: Log::default(), ..task(Some(Prompt::Form(form))) };
        let text = render(80, 30, &header, &Screen::Task(&screen)).join("\n");
        assert!(text.contains("API key") && text.contains("•••••••••"), "{text}");
        assert!(!text.contains("re_secret"), "the secret must never reach the screen:\n{text}");
        assert!(text.contains("Memex <memex@example.org>"), "the hint fills an empty input:\n{text}");
        assert!(text.contains("missing field `from`"), "{text}");
    }

    #[test]
    fn a_confirmation_has_two_buttons() {
        let snap = installed();
        let confirm = ConfirmState { message: "Apply this plan?".into(), yes: true };
        let screen = task(Some(Prompt::Confirm(confirm)));
        let lines = render(80, 24, &Header::new(&snap, UI), &Screen::Task(&screen));
        let buttons = line_with(&lines, "Yes");
        assert!(buttons.contains("❯ Yes") && buttons.contains("No"), "{buttons}");
    }

    #[test]
    fn nothing_panics_on_tiny_terminals() {
        let snap = installed();
        let nav = Nav::new(&snap, UI);
        let header = Header::new(&snap, UI);
        let form =
            FormState::new(Form { title: "t".into(), fields: vec![Field::text("a", "b"); 9], error: None });
        let screens = [
            task(None),
            task(Some(Prompt::Form(form))),
            task(Some(Prompt::Confirm(ConfirmState { message: "m".repeat(200), yes: false }))),
            task(Some(Prompt::Select {
                title: "t".into(),
                list: List::from_labels(&vec!["x".to_string(); 30], 29),
            })),
        ];
        for (width, height) in [(1, 1), (2, 3), (10, 4), (20, 8), (40, 10), (200, 60)] {
            render(width, height, &header, &Screen::menu(&nav));
            metrics(width, height, &Screen::menu(&nav));
            for screen in &screens {
                render(width, height, &header, &Screen::Task(screen));
                metrics(width, height, &Screen::Task(screen));
            }
        }
    }

    #[test]
    fn long_input_keeps_the_cursor_in_view() {
        assert_eq!(input_window("abcdef", 6, 4), ("def".to_string(), 3));
        assert_eq!(input_window("abcdef", 2, 4), ("abcd".to_string(), 2));
        assert_eq!(input_window("", 0, 4), (String::new(), 0));
    }
}
