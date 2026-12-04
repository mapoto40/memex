//! The full-screen interface of the assistant.
//!
//! The terminal belongs to one thread, which draws the screens of
//! [`model`] with [`view`] and reads the keyboard. A task chosen in a menu
//! runs on a second thread with the ordinary command code; its output and
//! its questions reach the screen through the [`Frontend`] installed here,
//! as messages on a channel. This keeps the interface responsive during
//! long operations (scrolling, Ctrl-C) and the commands unaware of it.
//!
//! The terminal is put back as it was on every way out: normal exit,
//! Ctrl-C, a termination signal, or a panic on either thread.

pub mod model;
pub mod view;

use crate::commands::Context;
use crate::front::{self, Form, Frontend};
use crate::menu;
use crate::setup::wizard::{Canceled, LANGUAGE_QUESTION};
use crate::ui::Ui;
use anyhow::{anyhow, Result};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use model::{Answer, ConfirmState, FormState, List, ListEvent, Nav, NavEvent, Prompt, TaskEvent, TaskScreen};
use ratatui::backend::CrosstermBackend;
use std::io::Stdout;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;
use view::{Header, Screen};

type Terminal = ratatui::Terminal<CrosstermBackend<Stdout>>;

/// Exit status after Ctrl-C, as a shell reports an interrupted program.
const INTERRUPTED: i32 = 130;

/// True while the terminal is in full-screen mode.
static SCREEN_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Held while a frame is written, so that the terminal is never given back
/// in the middle of one.
static DRAWING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Draws one frame, unless the terminal has already been given back (a panic
/// on the task thread does that while the screen loop is still running).
fn paint(terminal: &mut Terminal, render: impl FnOnce(&mut ratatui::Frame)) -> Result<()> {
    let _drawing = DRAWING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if SCREEN_ACTIVE.load(Ordering::SeqCst) {
        terminal.draw(render)?;
    }
    Ok(())
}

/// Puts the terminal back in its normal state. Safe to call from anywhere,
/// any number of times: only the first call after [`enter`] does something.
fn restore() {
    // A frame half written by the other thread would end up on the normal
    // screen, over whatever is reported next. The wait is bounded because the
    // thread that draws may be the very one that is panicking.
    let mut drawing = None;
    for _ in 0..50 {
        match DRAWING.try_lock() {
            Ok(guard) => {
                drawing = Some(guard);
                break;
            }
            Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                drawing = Some(poisoned.into_inner());
                break;
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                std::thread::sleep(Duration::from_millis(4));
            }
        }
    }
    let _drawing = drawing;
    if SCREEN_ACTIVE.swap(false, Ordering::SeqCst) {
        let _ = disable_raw_mode();
        let _ = crossterm::execute!(
            std::io::stdout(),
            event::DisableBracketedPaste,
            LeaveAlternateScreen,
            crossterm::cursor::Show
        );
    }
}

/// Restores the terminal when dropped, whatever the way out.
struct ScreenGuard;

impl Drop for ScreenGuard {
    fn drop(&mut self) {
        restore();
    }
}

/// Switches to the alternate screen, which starts empty and gives the
/// previous content of the terminal back when left.
fn enter() -> Result<(Terminal, ScreenGuard)> {
    // A panic message printed on the alternate screen in raw mode would be
    // lost and leave the shell unusable: restore first, then report.
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore();
            previous(info);
        }));
    });
    enable_raw_mode()?;
    SCREEN_ACTIVE.store(true, Ordering::SeqCst);
    let guard = ScreenGuard;
    // Cleared with a plain escape sequence: `Terminal::clear` first asks the
    // terminal where its cursor is, and fails on those that do not answer
    // (serial consoles, some multiplexers).
    crossterm::execute!(
        std::io::stdout(),
        EnterAlternateScreen,
        crossterm::terminal::Clear(crossterm::terminal::ClearType::All),
        event::EnableBracketedPaste
    )?;
    Ok((Terminal::new(CrosstermBackend::new(std::io::stdout()))?, guard))
}

/// A message from the task thread to the screen.
enum Request {
    Line(String),
    Ask(Prompt, Sender<Answer>),
    Done(Result<()>),
}

/// The [`Frontend`] of the full-screen interface: forwards everything to
/// the thread that owns the terminal and waits for its answers.
struct Remote(Sender<Request>);

impl Remote {
    fn ask(&self, prompt: Prompt) -> Answer {
        let (reply, answer) = channel();
        if self.0.send(Request::Ask(prompt, reply)).is_err() {
            return Answer::Canceled;
        }
        // The screen is gone when nothing answers: same as backing out.
        answer.recv().unwrap_or(Answer::Canceled)
    }
}

impl Frontend for Remote {
    fn line(&self, text: &str) {
        let _ = self.0.send(Request::Line(text.to_string()));
    }

    fn select(&self, title: &str, options: &[String], start: usize) -> Result<usize> {
        let prompt = Prompt::Select { title: title.to_string(), list: List::from_labels(options, start) };
        match self.ask(prompt) {
            Answer::Index(index) => Ok(index),
            _ => Err(Canceled.into()),
        }
    }

    fn confirm(&self, message: &str, default: bool) -> Result<bool> {
        match self.ask(Prompt::Confirm(ConfirmState { message: message.to_string(), yes: default })) {
            Answer::Bool(yes) => Ok(yes),
            _ => Err(Canceled.into()),
        }
    }

    fn form(&self, form: &Form) -> Result<Vec<String>> {
        match self.ask(Prompt::Form(FormState::new(form.clone()))) {
            Answer::Values(values) => Ok(values),
            _ => Err(Canceled.into()),
        }
    }
}

/// Uninstalls the frontend when dropped, so that anything printed after the
/// interface closed goes to the terminal again.
struct FrontendGuard;

impl Drop for FrontendGuard {
    fn drop(&mut self) {
        front::uninstall();
    }
}

fn is_interrupt(key: &KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c' | 'C'))
}

/// Something to react to: a key, pasted text, or nothing within the wait.
enum Input {
    Key(KeyEvent),
    Paste(String),
    Redraw,
    Idle,
    Interrupt,
}

fn next_input(wait: Duration, signaled: &AtomicBool) -> Result<Input> {
    if signaled.load(Ordering::Relaxed) {
        return Ok(Input::Interrupt);
    }
    if !event::poll(wait)? {
        return Ok(Input::Idle);
    }
    Ok(match event::read()? {
        Event::Key(key) if key.kind == KeyEventKind::Release => Input::Idle,
        Event::Key(key) if is_interrupt(&key) => Input::Interrupt,
        Event::Key(key) => Input::Key(key),
        Event::Paste(text) => Input::Paste(text),
        Event::Resize(..) => Input::Redraw,
        _ => Input::Idle,
    })
}

/// First screen: the language, asked in every language at once.
fn pick_language(terminal: &mut Terminal, ui: Ui, signaled: &AtomicBool) -> Result<&'static str> {
    let names: Vec<String> = memex_i18n::LANGS.iter().map(|(_, name)| name.to_string()).collect();
    let start = memex_i18n::LANGS.iter().position(|(code, _)| *code == ui.lang).unwrap_or(0);
    let mut list = List::from_labels(&names, start);
    let header = Header {
        title: ui.ta("cli-status-version", &[("version", crate::VERSION)]),
        status: String::new(),
        line: String::new(),
    };
    let mut dirty = true;
    loop {
        let screen = Screen::Choices { title: LANGUAGE_QUESTION, list: &list, nested: false };
        if std::mem::take(&mut dirty) {
            paint(terminal, |frame| view::draw(frame, &header, &screen, ui))?;
        }
        let size = terminal.size()?;
        let rows = view::metrics(size.width, size.height, &screen).list_rows;
        let input = next_input(Duration::from_millis(250), signaled)?;
        dirty = !matches!(input, Input::Idle);
        match input {
            Input::Key(key) => match list.key(key, rows) {
                ListEvent::Chosen(index) => return Ok(memex_i18n::LANGS[index].0),
                ListEvent::Back => return Err(Canceled.into()),
                ListEvent::None => {}
            },
            Input::Interrupt => return Err(Canceled.into()),
            Input::Paste(_) | Input::Redraw | Input::Idle => {}
        }
    }
}

/// What the interface shows below the header.
enum Showing {
    Menu,
    Task(TaskScreen),
}

/// Work done on the task thread.
type Job<'a> = Box<dyn FnOnce(&Context) -> Result<()> + Send + 'a>;

/// What the interface is opened for.
enum Purpose<'a> {
    /// The menus, until the person leaves them.
    Menus,
    /// One task (its title, its work): the interface closes when it ends.
    Single(String, Job<'a>),
}

/// Runs the interface until the person leaves, or the single task ends.
/// Returns the output to leave on the terminal afterwards, and how the
/// single task ended.
fn interact<'a>(
    terminal: &mut Terminal,
    ctx: &'a Context,
    signaled: &AtomicBool,
    requests: &Receiver<Request>,
    sender: &Sender<Request>,
    purpose: Purpose<'a>,
) -> Result<(Vec<String>, Result<()>)> {
    let ui = ctx.ui;
    let mut snapshot = menu::snapshot(ctx);
    let mut header = Header::new(&snapshot, ui);
    let mut nav = Nav::new(&snapshot, ui);
    let mut showing = Showing::Menu;
    let mut pending: Option<Sender<Answer>> = None;
    let mut kept: Vec<String> = Vec::new();

    std::thread::scope(|scope| -> Result<(Vec<String>, Result<()>)> {
        let mut worker: Option<std::thread::ScopedJoinHandle<'_, ()>> = None;
        let single = matches!(purpose, Purpose::Single(..));
        if let Purpose::Single(title, job) = purpose {
            showing = Showing::Task(TaskScreen::new(title, true));
            worker = Some(start(scope, ctx, job, sender.clone()));
        }
        // Drawn only when something changed: an idle screen must not keep
        // writing to the terminal (slow links, terminal recordings).
        let mut dirty = true;
        loop {
            // Everything the task said since the last turn.
            let stopped = worker.as_ref().is_some_and(|w| w.is_finished());
            loop {
                let request = match requests.try_recv() {
                    Ok(request) => request,
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                };
                let Showing::Task(task) = &mut showing else { continue };
                dirty = true;
                match request {
                    Request::Line(line) => task.log.push(line),
                    Request::Ask(prompt, reply) => {
                        task.prompt = Some(prompt);
                        pending = Some(reply);
                    }
                    // The output of a single task continues on the normal
                    // screen, where it stays: nothing to dismiss here.
                    Request::Done(result) if single => {
                        return Ok((std::mem::take(&mut task.log.lines), result));
                    }
                    Request::Done(result) => {
                        worker = None;
                        task.running = false;
                        task.prompt = None;
                        snapshot = menu::snapshot(ctx);
                        header = Header::new(&snapshot, ui);
                        match result {
                            Ok(()) if task.keep_output => kept = task.log.lines.clone(),
                            Ok(()) => {}
                            // Backing out of a question leads straight back
                            // to the menu the task was started from.
                            Err(e) if e.is::<Canceled>() => {
                                nav.refresh(&snapshot, ui);
                                showing = Showing::Menu;
                            }
                            Err(e) => {
                                task.log.push("");
                                task.log.push(format!("{} {e:#}", ui.t("cli-error")));
                            }
                        }
                    }
                }
            }
            if stopped && worker.is_some() {
                // The task thread ended without reporting: it panicked, and
                // the panic hook already gave the terminal back.
                return Err(anyhow!("the task stopped unexpectedly"));
            }

            let screen = match &showing {
                Showing::Menu => Screen::menu(&nav),
                Showing::Task(task) => Screen::Task(task),
            };
            if std::mem::take(&mut dirty) {
                paint(terminal, |frame| view::draw(frame, &header, &screen, ui))?;
            }
            let size = terminal.size()?;
            let metrics = view::metrics(size.width, size.height, &screen);

            // A running task is polled often so that its output appears as
            // it is produced.
            let wait = Duration::from_millis(if worker.is_some() { 40 } else { 250 });
            let input = next_input(wait, signaled)?;
            dirty = !matches!(input, Input::Idle);
            match input {
                Input::Interrupt => {
                    if worker.is_some() {
                        // The task cannot be stopped cleanly from here: end
                        // the program, as Ctrl-C does in line-by-line mode.
                        restore();
                        std::process::exit(INTERRUPTED);
                    }
                    return Err(Canceled.into());
                }
                Input::Paste(text) => {
                    if let Showing::Task(TaskScreen { prompt: Some(Prompt::Form(form)), .. }) = &mut showing {
                        form.paste(&text);
                    }
                }
                Input::Key(key) => match &mut showing {
                    Showing::Menu => match nav.key(key, metrics.list_rows, &snapshot, ui) {
                        NavEvent::None => {}
                        NavEvent::Quit => return Ok((kept, Ok(()))),
                        NavEvent::Run(task) => {
                            showing = Showing::Task(TaskScreen::new(
                                menu::task_title(&task, ui),
                                task.keep_output(),
                            ));
                            let job: Job = Box::new(move |ctx| menu::run_task(ctx, &task));
                            worker = Some(start(scope, ctx, job, sender.clone()));
                        }
                    },
                    Showing::Task(task) => match task.key(key, &metrics) {
                        TaskEvent::None => {}
                        TaskEvent::Answer(answer) => {
                            if let Some(reply) = pending.take() {
                                let _ = reply.send(answer);
                            }
                        }
                        TaskEvent::Close => {
                            nav.refresh(&snapshot, ui);
                            showing = Showing::Menu;
                        }
                    },
                },
                Input::Redraw | Input::Idle => {}
            }
        }
    })
}

fn start<'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    ctx: &'scope Context,
    job: Job<'scope>,
    sender: Sender<Request>,
) -> std::thread::ScopedJoinHandle<'scope, ()> {
    scope.spawn(move || {
        let result = job(ctx);
        let _ = sender.send(Request::Done(result));
    })
}

/// Opens the full-screen interface for `purpose` and closes it afterwards,
/// leaving on the terminal the output that must outlive it.
fn session<'a>(
    ctx: &'a Context,
    terminal: Terminal,
    guard: ScreenGuard,
    signaled: &AtomicBool,
    purpose: Purpose<'a>,
) -> Result<()> {
    let mut terminal = terminal;
    let (sender, requests) = channel();
    front::install(Arc::new(Remote(sender.clone())));
    let frontend_guard = FrontendGuard;
    let outcome = interact(&mut terminal, ctx, signaled, &requests, &sender, purpose);
    drop(frontend_guard);
    drop(guard);
    // Keys and links shown by a task would vanish with the alternate
    // screen: leave them in the terminal's history.
    let (lines, result) = outcome?;
    for line in lines {
        println!("{line}");
    }
    result
}

/// Notices termination requests so that the loop can restore the terminal
/// before leaving. In raw mode Ctrl-C is a key, not a signal.
struct Signals {
    flag: Arc<AtomicBool>,
    hooks: Vec<signal_hook::SigId>,
}

impl Signals {
    fn watch() -> Result<Signals> {
        let flag = Arc::new(AtomicBool::new(false));
        let mut hooks = Vec::new();
        for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP]
        {
            hooks.push(signal_hook::flag::register(signal, flag.clone())?);
        }
        Ok(Signals { flag, hooks })
    }
}

impl Drop for Signals {
    // Once the interface is closed the signals end the program again.
    fn drop(&mut self) {
        for hook in self.hooks.drain(..) {
            signal_hook::low_level::unregister(hook);
        }
    }
}

/// Opens the full-screen assistant and returns when the person leaves it.
pub fn run(ctx: &mut Context, ask_language: bool) -> Result<()> {
    let signals = Signals::watch()?;
    let (mut terminal, guard) = enter()?;
    if ask_language {
        ctx.ui = Ui { lang: pick_language(&mut terminal, ctx.ui, &signals.flag)? };
        crate::ui::save_language(&ctx.config_path, ctx.ui.lang);
    }
    session(ctx, terminal, guard, &signals.flag, Purpose::Menus)
}

/// Runs one task full screen: its questions are asked on the screens of the
/// interface, and its output is left on the terminal when it ends.
pub fn run_single<'a>(
    ctx: &'a Context,
    title: String,
    job: impl FnOnce(&Context) -> Result<()> + Send + 'a,
) -> Result<()> {
    let signals = Signals::watch()?;
    let (terminal, guard) = enter()?;
    session(ctx, terminal, guard, &signals.flag, Purpose::Single(title, Box::new(job)))
}
