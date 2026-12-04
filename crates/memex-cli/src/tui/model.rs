//! State of the full-screen interface and how keys change it.
//!
//! Nothing here touches the terminal: every screen is a value, a key press
//! is a method call returning what happened, and the tests drive screens
//! exactly like a person would.

use crate::front::{Field, Form};
use crate::menu::{self, Action, Menu, MenuId, Snapshot, Task};
use crate::ui::Ui;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar;

/// One selectable box.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    /// Explanation shown while the box is highlighted.
    pub detail: String,
    /// Why the box cannot be chosen.
    pub disabled: Option<String>,
}

impl Choice {
    pub fn new(label: impl Into<String>) -> Choice {
        Choice { label: label.into(), ..Choice::default() }
    }
}

/// How a list of choices is laid out in the space it gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    pub columns: usize,
    /// Choices per column.
    pub rows: usize,
    /// Each choice has its own border (three lines); otherwise one line
    /// each, in a single scrolling column.
    pub boxed: bool,
}

/// Lines a boxed choice takes.
pub const BOX_HEIGHT: u16 = 3;
/// Narrowest box that still shows a useful part of its label.
const MIN_BOX_WIDTH: u16 = 28;

/// Picks the layout for `count` choices: boxes in as few columns as
/// possible, and plain lines when even three columns of boxes do not fit.
pub fn grid(count: usize, width: u16, height: u16) -> Grid {
    let count = count.max(1);
    let fitting_rows = (height / BOX_HEIGHT) as usize;
    for columns in 1..=3usize {
        let rows = count.div_ceil(columns);
        if rows <= fitting_rows && width / columns as u16 >= MIN_BOX_WIDTH {
            return Grid { columns, rows, boxed: true };
        }
    }
    Grid { columns: 1, rows: count, boxed: false }
}

/// What a key did to a [`List`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListEvent {
    None,
    Chosen(usize),
    Back,
}

/// Choices with one highlighted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct List {
    pub items: Vec<Choice>,
    pub selected: usize,
    /// Says why the last Enter did nothing (a disabled choice).
    pub notice: Option<String>,
}

fn plain(key: &KeyEvent) -> bool {
    !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

impl List {
    pub fn new(items: Vec<Choice>, selected: usize) -> List {
        let selected = selected.min(items.len().saturating_sub(1));
        List { items, selected, notice: None }
    }

    pub fn from_labels(labels: &[String], selected: usize) -> List {
        List::new(labels.iter().map(Choice::new).collect(), selected)
    }

    /// Applies a key. `rows` is the number of choices per column on screen:
    /// Left and Right jump by that much. Up and Down walk through every
    /// choice, column after column, and wrap around.
    pub fn key(&mut self, key: KeyEvent, rows: usize) -> ListEvent {
        let count = self.items.len();
        if count == 0 {
            return if matches!(key.code, KeyCode::Esc) { ListEvent::Back } else { ListEvent::None };
        }
        let rows = rows.max(1);
        let previous = self.selected;
        match key.code {
            KeyCode::Up => self.selected = (self.selected + count - 1) % count,
            KeyCode::Down | KeyCode::Tab => self.selected = (self.selected + 1) % count,
            KeyCode::BackTab => self.selected = (self.selected + count - 1) % count,
            KeyCode::Left => self.selected = self.selected.checked_sub(rows).unwrap_or(self.selected),
            KeyCode::Right if self.selected + rows < count => self.selected += rows,
            // The last column may be shorter: land on its last choice.
            KeyCode::Right if self.selected / rows < (count - 1) / rows => self.selected = count - 1,
            KeyCode::Home => self.selected = 0,
            KeyCode::End => self.selected = count - 1,
            KeyCode::Enter => {
                return match &self.items[self.selected].disabled {
                    Some(reason) => {
                        self.notice = Some(reason.clone());
                        ListEvent::None
                    }
                    None => ListEvent::Chosen(self.selected),
                };
            }
            KeyCode::Esc => return ListEvent::Back,
            KeyCode::Char(c) if plain(&key) => match c {
                'k' => return self.key(KeyCode::Up.into(), rows),
                'j' => return self.key(KeyCode::Down.into(), rows),
                'h' => return self.key(KeyCode::Left.into(), rows),
                'l' => return self.key(KeyCode::Right.into(), rows),
                'g' => return self.key(KeyCode::Home.into(), rows),
                'G' => return self.key(KeyCode::End.into(), rows),
                ' ' => return self.key(KeyCode::Enter.into(), rows),
                'q' => return ListEvent::Back,
                _ => {}
            },
            _ => {}
        }
        if self.selected != previous {
            self.notice = None;
        }
        ListEvent::None
    }

    /// Explanation to show under the list: the refusal of the last Enter,
    /// else the reason a highlighted choice is disabled, else its detail.
    pub fn footnote(&self) -> &str {
        let Some(current) = self.items.get(self.selected) else { return "" };
        self.notice.as_deref().or(current.disabled.as_deref()).unwrap_or(&current.detail)
    }
}

/// What a key did to a [`FormState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormEvent {
    None,
    Submit(Vec<String>),
    Cancel,
}

/// A form being filled in.
#[derive(Debug, Clone, PartialEq)]
pub struct FormState {
    pub title: String,
    pub fields: Vec<Field>,
    pub error: Option<String>,
    /// Index of the field that receives the keys.
    pub focus: usize,
    /// Position of the cursor in the focused field, in characters.
    pub cursor: usize,
}

/// Character shown for each character of a secret.
pub const MASK: char = '•';

impl FormState {
    pub fn new(form: Form) -> FormState {
        let cursor = form.fields.first().map_or(0, |f| f.value.chars().count());
        FormState { title: form.title, fields: form.fields, error: form.error, focus: 0, cursor }
    }

    fn focus_on(&mut self, index: usize) {
        self.focus = index;
        self.cursor = self.fields[index].value.chars().count();
    }

    /// The field as displayed: secrets are replaced by a mask of the same
    /// length, so the screen never carries them.
    pub fn shown(&self, index: usize) -> String {
        let field = &self.fields[index];
        if field.secret {
            field.value.chars().map(|_| MASK).collect()
        } else {
            field.value.clone()
        }
    }

    fn cycle(&mut self, step: isize) {
        let field = &mut self.fields[self.focus];
        let count = field.options.len() as isize;
        let current = field.options.iter().position(|o| *o == field.value).unwrap_or(0) as isize;
        field.value = field.options[(current + step).rem_euclid(count) as usize].clone();
    }

    fn byte_at(&self, position: usize) -> usize {
        let value = &self.fields[self.focus].value;
        value.char_indices().nth(position).map_or(value.len(), |(byte, _)| byte)
    }

    fn insert(&mut self, c: char) {
        let at = self.byte_at(self.cursor);
        self.fields[self.focus].value.insert(at, c);
        self.cursor += 1;
    }

    /// Inserts pasted text in the focused field. Line breaks are dropped:
    /// a pasted key often ends with one, and it must not submit the form.
    pub fn paste(&mut self, text: &str) {
        if self.fields.is_empty() || !self.fields[self.focus].options.is_empty() {
            return;
        }
        text.chars().filter(|c| !c.is_control()).for_each(|c| self.insert(c));
        self.error = None;
    }

    pub fn key(&mut self, key: KeyEvent) -> FormEvent {
        if key.code == KeyCode::Esc {
            return FormEvent::Cancel;
        }
        if self.fields.is_empty() {
            return if key.code == KeyCode::Enter { FormEvent::Submit(Vec::new()) } else { FormEvent::None };
        }
        let last = self.fields.len() - 1;
        let choice = !self.fields[self.focus].options.is_empty();
        let length = self.fields[self.focus].value.chars().count();
        match key.code {
            // Enter walks down the form and submits from its last field, so
            // that a form can be filled in without leaving the main keys.
            KeyCode::Enter if self.focus == last => {
                return FormEvent::Submit(self.fields.iter().map(|f| f.value.clone()).collect());
            }
            KeyCode::Enter | KeyCode::Down | KeyCode::Tab => self.focus_on((self.focus + 1) % (last + 1)),
            KeyCode::Up | KeyCode::BackTab => self.focus_on((self.focus + last) % (last + 1)),
            KeyCode::Left if choice => self.cycle(-1),
            KeyCode::Right if choice => self.cycle(1),
            KeyCode::Char(' ') if choice => self.cycle(1),
            _ if choice => {}
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(length),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = length,
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                let at = self.byte_at(self.cursor);
                self.fields[self.focus].value.remove(at);
                self.error = None;
            }
            KeyCode::Delete if self.cursor < length => {
                let at = self.byte_at(self.cursor);
                self.fields[self.focus].value.remove(at);
                self.error = None;
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.fields[self.focus].value.clear();
                self.cursor = 0;
                self.error = None;
            }
            KeyCode::Char(c) if plain(&key) => {
                self.insert(c);
                self.error = None;
            }
            _ => {}
        }
        FormEvent::None
    }
}

/// A yes/no question with one answer highlighted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmState {
    pub message: String,
    pub yes: bool,
}

/// The question was backed out of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Canceled;

impl ConfirmState {
    /// `Some(answer)` once answered; an error when backed out of.
    pub fn key(&mut self, key: KeyEvent) -> Result<Option<bool>, Canceled> {
        match key.code {
            KeyCode::Esc => return Err(Canceled),
            KeyCode::Enter => return Ok(Some(self.yes)),
            KeyCode::Left
            | KeyCode::Right
            | KeyCode::Tab
            | KeyCode::BackTab
            | KeyCode::Up
            | KeyCode::Down => self.yes = !self.yes,
            KeyCode::Char(c) if plain(&key) => match c.to_ascii_lowercase() {
                // `o` for "oui": the same letters as the line-by-line prompt.
                'y' | 'o' => return Ok(Some(true)),
                'n' => return Ok(Some(false)),
                'h' | 'l' | 'j' | 'k' => self.yes = !self.yes,
                _ => {}
            },
            _ => {}
        }
        Ok(None)
    }
}

/// Splits `line` into pieces at most `width` columns wide, at spaces when
/// there is one to break at. Never returns nothing: an empty line stays one
/// empty line.
pub fn wrap(line: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let columns_of = |text: &str| text.chars().map(|c| c.width().unwrap_or(0)).sum::<usize>();
    let mut pieces = Vec::new();
    let mut current = String::new();
    let mut columns = 0;
    // Byte offset in `current` just after the last space that follows a
    // word: the indentation of a line is not a place to break it.
    let mut break_at: Option<usize> = None;
    for c in line.chars() {
        let c = if c == '\t' { ' ' } else { c };
        let w = c.width().unwrap_or(0);
        if columns + w > width && !current.is_empty() {
            if c == ' ' {
                // The space that overflows is the break itself.
                pieces.push(std::mem::take(&mut current).trim_end().to_string());
                columns = 0;
                break_at = None;
                continue;
            }
            match break_at {
                Some(at) => {
                    let rest = current.split_off(at);
                    pieces.push(std::mem::replace(&mut current, rest).trim_end().to_string());
                }
                None => pieces.push(std::mem::take(&mut current)),
            }
            columns = columns_of(&current);
            break_at = None;
        }
        current.push(c);
        columns += w;
        if c == ' ' && !current.trim_start().is_empty() {
            break_at = Some(current.len());
        }
    }
    pieces.push(current);
    pieces
}

/// Output of a task, with a scroll position.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Log {
    pub lines: Vec<String>,
    /// How many screen lines above the end the view is; 0 follows the
    /// output as it arrives.
    pub back: usize,
}

impl Log {
    pub fn push(&mut self, line: impl Into<String>) {
        self.lines.push(line.into());
    }

    fn wrapped(&self, width: usize) -> Vec<String> {
        self.lines.iter().flat_map(|line| wrap(line, width)).collect()
    }

    /// The lines visible in a `width` x `height` area, and how many lines
    /// are hidden above and below it.
    pub fn window(&self, width: usize, height: usize) -> (Vec<String>, usize, usize) {
        let all = self.wrapped(width);
        let hidden = all.len().saturating_sub(height);
        let below = self.back.min(hidden);
        let above = hidden - below;
        (all.into_iter().skip(above).take(height).collect(), above, below)
    }

    /// Applies a scrolling key; returns whether it was one.
    pub fn key(&mut self, key: KeyEvent, width: usize, height: usize) -> bool {
        let hidden = self.wrapped(width).len().saturating_sub(height);
        let page = height.saturating_sub(1).max(1);
        let back = self.back.min(hidden);
        self.back = match key.code {
            KeyCode::Up | KeyCode::Char('k') => back + 1,
            KeyCode::Down | KeyCode::Char('j') => back.saturating_sub(1),
            KeyCode::PageUp => back + page,
            KeyCode::PageDown => back.saturating_sub(page),
            KeyCode::Home | KeyCode::Char('g') => hidden,
            KeyCode::End | KeyCode::Char('G') => 0,
            _ => return false,
        }
        .min(hidden);
        true
    }
}

/// A question asked by the running task.
#[derive(Debug, Clone, PartialEq)]
pub enum Prompt {
    Select { title: String, list: List },
    Confirm(ConfirmState),
    Form(FormState),
}

/// The person's reply to a [`Prompt`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Index(usize),
    Bool(bool),
    Values(Vec<String>),
    Canceled,
}

/// What a key did to a [`TaskScreen`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskEvent {
    None,
    /// The pending question was answered.
    Answer(Answer),
    /// The finished task's output was dismissed.
    Close,
}

/// Sizes the key handlers need from the layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metrics {
    /// Choices per column of the list on screen.
    pub list_rows: usize,
    pub log_width: usize,
    pub log_height: usize,
}

/// A task running, or finished and waiting to be dismissed: its output,
/// and the question it is asking, if any.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskScreen {
    pub title: String,
    pub log: Log,
    pub prompt: Option<Prompt>,
    pub running: bool,
    /// Kept after the interface closes (see [`Task::keep_output`]).
    pub keep_output: bool,
}

impl TaskScreen {
    pub fn new(title: String, keep_output: bool) -> TaskScreen {
        TaskScreen { title, log: Log::default(), prompt: None, running: true, keep_output }
    }

    pub fn key(&mut self, key: KeyEvent, metrics: &Metrics) -> TaskEvent {
        let (width, height) = (metrics.log_width, metrics.log_height);
        let Some(prompt) = &mut self.prompt else {
            if self.log.key(key, width, height) {
                return TaskEvent::None;
            }
            let dismiss = matches!(key.code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q'));
            return if dismiss && !self.running { TaskEvent::Close } else { TaskEvent::None };
        };
        // The output above a question stays scrollable with the page keys,
        // which no prompt uses.
        if matches!(key.code, KeyCode::PageUp | KeyCode::PageDown) {
            self.log.key(key, width, height);
            return TaskEvent::None;
        }
        let answer = match prompt {
            Prompt::Select { list, .. } => match list.key(key, metrics.list_rows) {
                ListEvent::Chosen(index) => Some(Answer::Index(index)),
                ListEvent::Back => Some(Answer::Canceled),
                ListEvent::None => None,
            },
            Prompt::Confirm(confirm) => match confirm.key(key) {
                Ok(Some(yes)) => Some(Answer::Bool(yes)),
                Ok(None) => None,
                Err(Canceled) => Some(Answer::Canceled),
            },
            Prompt::Form(form) => match form.key(key) {
                FormEvent::Submit(values) => Some(Answer::Values(values)),
                FormEvent::Cancel => Some(Answer::Canceled),
                FormEvent::None => None,
            },
        };
        match answer {
            Some(answer) => {
                self.prompt = None;
                // Back to the end of the output: the answer continues it.
                self.log.back = 0;
                TaskEvent::Answer(answer)
            }
            None => TaskEvent::None,
        }
    }
}

/// What a key did to the menus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavEvent {
    None,
    Run(Task),
    Quit,
}

/// Where the person is in the menus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nav {
    /// Open menus, the current one last, each with its highlighted entry.
    path: Vec<(MenuId, usize)>,
    pub menu: Menu,
    pub list: List,
}

fn choices(menu: &Menu) -> Vec<Choice> {
    menu.items
        .iter()
        .map(|item| Choice {
            label: item.label.clone(),
            detail: item.detail.clone(),
            disabled: item.disabled.clone(),
        })
        .collect()
}

impl Nav {
    pub fn new(snapshot: &Snapshot, ui: Ui) -> Nav {
        let menu = menu::build(&MenuId::Main, snapshot, ui).expect("the main menu always exists");
        let list = List::new(choices(&menu), 0);
        Nav { path: vec![(MenuId::Main, 0)], menu, list }
    }

    /// The menu on screen.
    pub fn current(&self) -> &MenuId {
        &self.path.last().expect("the main menu is never closed").0
    }

    /// True in a menu opened from another one.
    pub fn nested(&self) -> bool {
        self.path.len() > 1
    }

    /// Rebuilds the menu on screen from a new snapshot (after a task
    /// changed something), closing menus whose subject is gone.
    pub fn refresh(&mut self, snapshot: &Snapshot, ui: Ui) {
        if let Some(last) = self.path.last_mut() {
            last.1 = self.list.selected;
        }
        self.show(snapshot, ui);
    }

    /// Builds the last open menu that still exists, at its recorded position.
    fn show(&mut self, snapshot: &Snapshot, ui: Ui) {
        loop {
            let (id, selected) = self.path.last().expect("the main menu is never closed");
            if let Some(menu) = menu::build(id, snapshot, ui) {
                self.list = List::new(choices(&menu), *selected);
                self.menu = menu;
                return;
            }
            self.path.pop();
        }
    }

    fn close(&mut self, snapshot: &Snapshot, ui: Ui) -> NavEvent {
        if self.path.len() == 1 {
            return NavEvent::Quit;
        }
        self.path.pop();
        self.show(snapshot, ui);
        NavEvent::None
    }

    pub fn key(&mut self, key: KeyEvent, rows: usize, snapshot: &Snapshot, ui: Ui) -> NavEvent {
        match self.list.key(key, rows) {
            ListEvent::None => NavEvent::None,
            ListEvent::Back => self.close(snapshot, ui),
            ListEvent::Chosen(index) => match self.menu.items[index].action.clone() {
                Action::Run(task) => NavEvent::Run(task),
                Action::Quit => NavEvent::Quit,
                Action::Back => self.close(snapshot, ui),
                Action::Open(id) => {
                    self.path.last_mut().expect("the main menu is never closed").1 = index;
                    self.path.push((id, 0));
                    self.show(snapshot, ui);
                    NavEvent::None
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::ServiceState;

    const UI: Ui = Ui { lang: "en" };

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn typed(c: char) -> KeyEvent {
        press(KeyCode::Char(c))
    }

    fn list(count: usize) -> List {
        List::new((0..count).map(|i| Choice::new(format!("choice {i}"))).collect(), 0)
    }

    #[test]
    fn choices_get_boxes_when_they_fit() {
        assert_eq!(grid(4, 80, 20), Grid { columns: 1, rows: 4, boxed: true });
        // Twelve entries on a classic 80x24 terminal: two columns of six.
        assert_eq!(grid(12, 80, 18), Grid { columns: 2, rows: 6, boxed: true });
        assert_eq!(grid(12, 120, 12), Grid { columns: 3, rows: 4, boxed: true });
        // Too narrow for columns, or too short even with three: plain lines.
        assert_eq!(grid(12, 40, 18), Grid { columns: 1, rows: 12, boxed: false });
        assert_eq!(grid(12, 120, 9), Grid { columns: 1, rows: 12, boxed: false });
        assert_eq!(grid(0, 80, 20).rows, 1);
    }

    #[test]
    fn arrows_and_letters_walk_the_list_and_wrap() {
        let mut l = list(5);
        assert_eq!(l.key(press(KeyCode::Down), 5), ListEvent::None);
        assert_eq!(l.key(typed('j'), 5), ListEvent::None);
        assert_eq!(l.selected, 2);
        l.key(typed('k'), 5);
        l.key(press(KeyCode::Up), 5);
        l.key(press(KeyCode::Up), 5);
        assert_eq!(l.selected, 4, "up from the first choice goes to the last");
        l.key(press(KeyCode::Down), 5);
        assert_eq!(l.selected, 0);
        assert_eq!(l.key(press(KeyCode::Enter), 5), ListEvent::Chosen(0));
        assert_eq!(l.key(press(KeyCode::Esc), 5), ListEvent::Back);
        assert_eq!(l.key(typed('q'), 5), ListEvent::Back);
    }

    #[test]
    fn left_and_right_change_column() {
        // Five choices in two columns of three: 0 1 2 | 3 4.
        let mut l = list(5);
        l.key(press(KeyCode::Right), 3);
        assert_eq!(l.selected, 3);
        l.key(press(KeyCode::Left), 3);
        assert_eq!(l.selected, 0);
        l.key(press(KeyCode::Left), 3);
        assert_eq!(l.selected, 0, "nothing on the left");
        l.selected = 2;
        l.key(press(KeyCode::Right), 3);
        assert_eq!(l.selected, 4, "the second column is shorter");
        l.key(press(KeyCode::Right), 3);
        assert_eq!(l.selected, 4, "nothing on the right");
    }

    #[test]
    fn a_disabled_choice_explains_itself_instead_of_being_chosen() {
        let mut l = list(2);
        l.items[1].disabled = Some("install first".into());
        l.items[1].detail = "does things".into();
        l.key(press(KeyCode::Down), 2);
        assert_eq!(l.footnote(), "install first");
        assert_eq!(l.key(press(KeyCode::Enter), 2), ListEvent::None);
        assert_eq!(l.notice.as_deref(), Some("install first"));
        l.key(press(KeyCode::Up), 2);
        assert_eq!(l.notice, None);
    }

    fn form(fields: Vec<Field>) -> FormState {
        FormState::new(Form { title: "t".into(), fields, error: Some("refused".into()) })
    }

    #[test]
    fn text_is_edited_at_the_cursor() {
        let mut f = form(vec![Field::text("name", "memx")]);
        assert_eq!(f.cursor, 4, "the cursor starts after the current value");
        f.key(press(KeyCode::Left));
        f.key(typed('e'));
        assert_eq!(f.fields[0].value, "memex");
        assert_eq!(f.error, None, "typing clears the refusal");
        f.key(press(KeyCode::Home));
        f.key(press(KeyCode::Delete));
        f.key(press(KeyCode::End));
        f.key(press(KeyCode::Backspace));
        assert_eq!(f.fields[0].value, "eme");
        f.key(typed('é'));
        f.key(press(KeyCode::Left));
        f.key(press(KeyCode::Backspace));
        assert_eq!(f.fields[0].value, "emé", "positions are characters, not bytes");
        f.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!((f.fields[0].value.as_str(), f.cursor), ("", 0));
        // Letters that drive lists are plain text here.
        "jkq".chars().for_each(|c| {
            f.key(typed(c));
        });
        assert_eq!(f.key(press(KeyCode::Enter)), FormEvent::Submit(vec!["jkq".into()]));
        assert_eq!(f.key(press(KeyCode::Esc)), FormEvent::Cancel);
    }

    #[test]
    fn secrets_are_masked_and_pasted_without_line_breaks() {
        let mut f = form(vec![Field::secret("API key")]);
        f.paste("re_123\r\n");
        assert_eq!(f.fields[0].value, "re_123");
        assert_eq!(f.shown(0), "••••••");
        assert_eq!(f.key(press(KeyCode::Enter)), FormEvent::Submit(vec!["re_123".into()]));
    }

    #[test]
    fn enter_moves_down_the_form_and_submits_at_the_end() {
        let mut f = form(vec![
            Field::text("host", "smtp.example.org"),
            Field::choice("encryption", "starttls", &["starttls", "tls", "none"]),
            Field::text("from", ""),
        ]);
        assert_eq!(f.key(press(KeyCode::Enter)), FormEvent::None);
        assert_eq!(f.focus, 1);
        // A choice is changed with the arrows; typing does nothing to it.
        f.key(press(KeyCode::Right));
        f.key(typed('x'));
        assert_eq!(f.fields[1].value, "tls");
        f.key(press(KeyCode::Left));
        f.key(press(KeyCode::Left));
        assert_eq!(f.fields[1].value, "none", "choices wrap around");
        f.key(press(KeyCode::Tab));
        f.key(typed('a'));
        f.key(press(KeyCode::BackTab));
        f.key(press(KeyCode::Up));
        assert_eq!(f.focus, 0);
        f.key(press(KeyCode::Up));
        assert_eq!(f.focus, 2, "up from the first field goes to the last");
        assert_eq!(
            f.key(press(KeyCode::Enter)),
            FormEvent::Submit(vec!["smtp.example.org".into(), "none".into(), "a".into()])
        );
    }

    #[test]
    fn confirmation_by_letter_or_by_button() {
        let mut c = ConfirmState { message: "sure?".into(), yes: false };
        assert_eq!(c.key(press(KeyCode::Enter)), Ok(Some(false)), "Enter takes the highlighted answer");
        assert_eq!(c.key(press(KeyCode::Left)), Ok(None));
        assert_eq!(c.key(press(KeyCode::Enter)), Ok(Some(true)));
        assert_eq!(c.key(typed('n')), Ok(Some(false)));
        assert_eq!(c.key(typed('o')), Ok(Some(true)), "oui");
        assert_eq!(c.key(typed('Y')), Ok(Some(true)));
        assert_eq!(c.key(press(KeyCode::Esc)), Err(Canceled));
    }

    #[test]
    fn long_lines_wrap_at_spaces_and_links_stay_whole() {
        assert_eq!(wrap("", 10), [""]);
        assert_eq!(wrap("one two three", 8), ["one two", "three"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        let link = "    https://brain.example.com/setup?key=abcdef";
        let pieces = wrap(link, 30);
        assert_eq!(pieces.concat().trim(), link.trim(), "no space is inserted in the link");
        assert!(pieces.iter().all(|p| p.chars().count() <= 30), "{pieces:?}");
    }

    #[test]
    fn output_follows_the_end_until_scrolled() {
        let mut log = Log::default();
        (0..10).for_each(|i| log.push(format!("line {i}")));
        let (visible, above, below) = log.window(20, 4);
        assert_eq!((visible.first().unwrap().as_str(), above, below), ("line 6", 6, 0));
        assert!(log.key(press(KeyCode::PageUp), 20, 4));
        assert_eq!(log.window(20, 4).0[0], "line 3");
        assert!(log.key(press(KeyCode::Home), 20, 4));
        assert!(log.key(press(KeyCode::Up), 20, 4));
        assert_eq!(
            log.window(20, 4),
            (vec!["line 0".into(), "line 1".into(), "line 2".into(), "line 3".into()], 0, 6)
        );
        log.key(press(KeyCode::End), 20, 4);
        log.push("line 10");
        assert_eq!(log.window(20, 4).0[3], "line 10", "new output is visible when following");
        assert!(!log.key(press(KeyCode::Enter), 20, 4));
    }

    const METRICS: Metrics = Metrics { list_rows: 3, log_width: 40, log_height: 5 };

    #[test]
    fn a_task_asks_then_waits_to_be_dismissed() {
        let mut screen = TaskScreen::new("Install".into(), true);
        // Running, no question: nothing closes it.
        assert_eq!(screen.key(press(KeyCode::Esc), &METRICS), TaskEvent::None);
        assert_eq!(screen.key(press(KeyCode::Enter), &METRICS), TaskEvent::None);

        screen.prompt = Some(Prompt::Select { title: "How?".into(), list: list(3) });
        screen.key(press(KeyCode::Down), &METRICS);
        assert_eq!(screen.key(press(KeyCode::Enter), &METRICS), TaskEvent::Answer(Answer::Index(1)));
        assert_eq!(screen.prompt, None);

        screen.prompt = Some(Prompt::Confirm(ConfirmState { message: "Go?".into(), yes: true }));
        assert_eq!(screen.key(press(KeyCode::Enter), &METRICS), TaskEvent::Answer(Answer::Bool(true)));

        screen.prompt = Some(Prompt::Form(form(vec![Field::text("", "")])));
        screen.key(typed('q'), &METRICS);
        assert_eq!(
            screen.key(press(KeyCode::Enter), &METRICS),
            TaskEvent::Answer(Answer::Values(vec!["q".into()]))
        );

        screen.prompt = Some(Prompt::Form(form(vec![Field::text("", "")])));
        assert_eq!(screen.key(press(KeyCode::Esc), &METRICS), TaskEvent::Answer(Answer::Canceled));

        screen.running = false;
        (0..20).for_each(|i| screen.log.push(format!("{i}")));
        assert_eq!(screen.key(press(KeyCode::PageUp), &METRICS), TaskEvent::None);
        assert!(screen.log.back > 0);
        assert_eq!(screen.key(press(KeyCode::Enter), &METRICS), TaskEvent::Close);
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            installed: true,
            has_data: true,
            service: ServiceState::Active,
            url: Some("https://brain.example.com".into()),
            settings: vec![(crate::settings::Key::UpdateMode, "auto".into())],
            channels: vec![menu::ChannelRow { id: "c1".into(), summary: "Mail".into(), enabled: true }],
        }
    }

    fn go_to(nav: &mut Nav, action: &Action) {
        let index = nav.menu.items.iter().position(|i| i.action == *action).expect("entry exists");
        nav.list.selected = index;
    }

    #[test]
    fn menus_open_close_and_remember_their_position() {
        let snap = snapshot();
        let mut nav = Nav::new(&snap, UI);
        assert_eq!(nav.current(), &MenuId::Main);

        go_to(&mut nav, &Action::Open(MenuId::Notify));
        let position = nav.list.selected;
        assert_eq!(nav.key(press(KeyCode::Enter), 6, &snap, UI), NavEvent::None);
        assert_eq!(nav.current(), &MenuId::Notify);
        assert_eq!(nav.list.selected, 0);

        // Into the channel, then its test.
        assert_eq!(nav.key(press(KeyCode::Enter), 6, &snap, UI), NavEvent::None);
        assert_eq!(nav.current(), &MenuId::Channel("c1".into()));
        let run = nav.key(press(KeyCode::Enter), 6, &snap, UI);
        assert_eq!(run, NavEvent::Run(Task::Channel("c1".into(), crate::notify::ChannelAction::Test)));

        // The channel is removed by a task: its menu closes by itself.
        let without = Snapshot { channels: Vec::new(), ..snap.clone() };
        nav.refresh(&without, UI);
        assert_eq!(nav.current(), &MenuId::Notify);

        // Esc goes back to where the person was, then leaves.
        assert_eq!(nav.key(press(KeyCode::Esc), 6, &without, UI), NavEvent::None);
        assert_eq!((nav.current(), nav.list.selected), (&MenuId::Main, position));
        assert_eq!(nav.key(press(KeyCode::Esc), 6, &without, UI), NavEvent::Quit);
    }

    #[test]
    fn the_back_and_quit_entries_work_like_the_keys() {
        let snap = snapshot();
        let mut nav = Nav::new(&snap, UI);
        go_to(&mut nav, &Action::Open(MenuId::Update));
        nav.key(press(KeyCode::Enter), 6, &snap, UI);
        go_to(&mut nav, &Action::Back);
        assert_eq!(nav.key(press(KeyCode::Enter), 6, &snap, UI), NavEvent::None);
        assert_eq!(nav.current(), &MenuId::Main);
        go_to(&mut nav, &Action::Run(Task::Status));
        assert_eq!(nav.key(press(KeyCode::Enter), 6, &snap, UI), NavEvent::Run(Task::Status));
        go_to(&mut nav, &Action::Quit);
        assert_eq!(nav.key(press(KeyCode::Enter), 6, &snap, UI), NavEvent::Quit);
    }
}
