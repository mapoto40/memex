//! How the commands talk to the person at the terminal.
//!
//! Commands never print or prompt directly: they call [`say`] and the
//! prompts of [`crate::setup::wizard`]. By default those write lines to the
//! standard output and ask line by line. While the full-screen interface
//! runs, it installs a [`Frontend`] that receives the same lines and
//! questions and shows them on its own screens, so every command works in
//! both modes without knowing which one is active.

use anyhow::Result;
use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

/// One input of a [`Form`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Field {
    pub label: String,
    /// Initial value; for a secret, always empty (secrets are never shown).
    pub value: String,
    /// Masked while typing.
    pub secret: bool,
    /// Example or explanation shown while the input is empty.
    pub hint: String,
    /// When not empty, the value is picked among these instead of typed.
    pub options: Vec<String>,
}

impl Field {
    pub fn text(label: impl Into<String>, value: impl Into<String>) -> Field {
        Field { label: label.into(), value: value.into(), ..Field::default() }
    }

    pub fn secret(label: impl Into<String>) -> Field {
        Field { label: label.into(), secret: true, ..Field::default() }
    }

    pub fn choice(label: impl Into<String>, value: impl Into<String>, options: &[&str]) -> Field {
        Field {
            label: label.into(),
            value: value.into(),
            options: options.iter().map(|o| o.to_string()).collect(),
            ..Field::default()
        }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Field {
        self.hint = hint.into();
        self
    }
}

/// A set of inputs filled in together.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Form {
    pub title: String,
    pub fields: Vec<Field>,
    /// Why the previous answers were refused.
    pub error: Option<String>,
}

/// A place that shows lines and asks questions on behalf of the commands.
/// Prompts fail with [`crate::setup::wizard::Canceled`] when the person
/// backs out.
pub trait Frontend: Send + Sync {
    fn line(&self, text: &str);
    fn select(&self, title: &str, options: &[String], start: usize) -> Result<usize>;
    fn confirm(&self, message: &str, default: bool) -> Result<bool>;
    /// Returns one value per field, in order.
    fn form(&self, form: &Form) -> Result<Vec<String>>;
}

static ACTIVE: RwLock<Option<Arc<dyn Frontend>>> = RwLock::new(None);
static PLAIN: AtomicBool = AtomicBool::new(false);

/// The frontend installed by the full-screen interface, if it is running.
pub fn active() -> Option<Arc<dyn Frontend>> {
    ACTIVE.read().unwrap_or_else(|p| p.into_inner()).clone()
}

/// Routes output and prompts to `frontend` until [`uninstall`] is called.
pub fn install(frontend: Arc<dyn Frontend>) {
    *ACTIVE.write().unwrap_or_else(|p| p.into_inner()) = Some(frontend);
}

/// Returns to line-by-line output and prompts.
pub fn uninstall() {
    *ACTIVE.write().unwrap_or_else(|p| p.into_inner()) = None;
}

/// `--plain`: never open the full-screen interface.
pub fn force_plain() {
    PLAIN.store(true, Ordering::Relaxed);
}

/// Shows one line of output (several when `text` holds line breaks).
pub fn say(text: &str) {
    match active() {
        Some(frontend) => text.split('\n').for_each(|line| frontend.line(line)),
        None => {
            use std::io::Write;
            // `memex … | head` closes the pipe early: stop quietly, as other
            // command-line tools do, instead of the panic `println!` raises.
            if writeln!(std::io::stdout(), "{text}").is_err() {
                std::process::exit(0);
            }
        }
    }
}

/// Shows a line that is not part of the result (warnings, errors).
pub fn complain(text: &str) {
    match active() {
        Some(frontend) => text.split('\n').for_each(|line| frontend.line(line)),
        None => eprintln!("{text}"),
    }
}

/// True when questions can be asked: a person is at the terminal, or the
/// full-screen interface is showing.
pub fn interactive() -> bool {
    active().is_some() || (std::io::stdin().is_terminal() && std::io::stdout().is_terminal())
}

/// Whether the full-screen interface should be used, given what the
/// terminal says about itself.
fn fullscreen_wanted(plain: bool, terminal: bool, term: Option<&str>) -> bool {
    // "dumb" terminals (and those that do not name themselves) cannot move
    // the cursor: only the line-by-line mode works there.
    !plain && terminal && term.is_some_and(|t| !t.is_empty() && t != "dumb")
}

/// True when the full-screen interface can and should be shown.
pub fn fullscreen() -> bool {
    fullscreen_wanted(
        PLAIN.load(Ordering::Relaxed),
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        std::env::var("TERM").ok().as_deref(),
    )
}

/// Shows `form` until `validate` accepts the answers, telling each time why
/// they were refused. Typed values are kept between attempts, except
/// secrets in line-by-line mode, which are asked again.
pub fn fill<T>(mut form: Form, validate: impl Fn(&[String]) -> Result<T, String>) -> Result<T> {
    loop {
        let values = crate::setup::wizard::form(&form)?;
        match validate(&values) {
            Ok(accepted) => return Ok(accepted),
            Err(message) => {
                if active().is_none() {
                    complain(&message);
                }
                for (field, value) in form.fields.iter_mut().zip(values) {
                    field.value = value;
                }
                form.error = Some(message);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fullscreen_needs_a_capable_terminal() {
        assert!(fullscreen_wanted(false, true, Some("xterm-256color")));
        assert!(!fullscreen_wanted(true, true, Some("xterm-256color")), "--plain");
        assert!(!fullscreen_wanted(false, false, Some("xterm-256color")), "piped");
        assert!(!fullscreen_wanted(false, true, Some("dumb")));
        assert!(!fullscreen_wanted(false, true, Some("")));
        assert!(!fullscreen_wanted(false, true, None));
    }
}
