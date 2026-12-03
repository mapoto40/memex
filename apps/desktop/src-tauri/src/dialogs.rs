//! Native message dialogs, in the one shape the app uses: a text, and
//! either a single button or a choice whose first button agrees.

use tauri::AppHandle;

// A phone only ever shows the startup error.
#[cfg_attr(mobile, allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Info,
    Warning,
    Error,
}

pub struct Message {
    pub title: String,
    pub text: String,
    pub kind: Kind,
    /// Labels of the two buttons, the one that agrees first; a single
    /// "OK" when absent.
    pub choice: Option<(String, String)>,
}

/// Shows the dialog and returns at once; `answer` receives `true` when
/// the user agreed.
pub fn show(app: &AppHandle, message: Message, answer: impl FnOnce(bool) + Send + 'static) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let kind = match message.kind {
        Kind::Info => MessageDialogKind::Info,
        Kind::Warning => MessageDialogKind::Warning,
        Kind::Error => MessageDialogKind::Error,
    };
    let buttons = match message.choice {
        Some((accept, dismiss)) => MessageDialogButtons::OkCancelCustom(accept, dismiss),
        None => MessageDialogButtons::Ok,
    };
    app.dialog().message(message.text).title(message.title).kind(kind).buttons(buttons).show(answer);
}

/// Shows the dialog and waits for the answer. Not for the main thread,
/// which is the one that displays it.
pub fn ask(app: &AppHandle, message: Message) -> bool {
    let (sender, receiver) = std::sync::mpsc::channel();
    show(app, message, move |agreed| {
        let _ = sender.send(agreed);
    });
    receiver.recv().unwrap_or(false)
}
