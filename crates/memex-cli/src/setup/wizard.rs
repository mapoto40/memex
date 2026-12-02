//! Interactive prompts of the assistant (thin wrappers over `inquire`).

use super::apply::Interact;
use super::detect::Detected;
use super::plan::{Answers, HttpsChoice, Mode, ProxyChoice};
use super::proxy::normalize_domain;
use crate::ui::Ui;
use anyhow::Result;
use inquire::error::InquireError;
use inquire::{Confirm, CustomType, Select, Text};
use std::io::IsTerminal;
use std::path::Path;

/// The person pressed Esc or Ctrl-C at a prompt.
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelled")
    }
}

impl std::error::Error for Cancelled {}

fn lift<T>(result: Result<T, InquireError>) -> Result<T> {
    match result {
        Ok(value) => Ok(value),
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => Err(Cancelled.into()),
        Err(e) => Err(e.into()),
    }
}

/// True when a person is at the terminal.
pub fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// First question of the assistant: the language.
pub fn choose_language(current: &'static str) -> Result<&'static str> {
    let names: Vec<&str> = memex_i18n::LANGS.iter().map(|(_, name)| *name).collect();
    let start = memex_i18n::LANGS.iter().position(|(code, _)| *code == current).unwrap_or(0);
    let picked = lift(
        Select::new("Language / Langue", names)
            .with_starting_cursor(start)
            .without_help_message()
            .raw_prompt(),
    )?;
    Ok(memex_i18n::LANGS[picked.index].0)
}

/// Asks to pick one of `options`; returns its index.
pub fn select(ui: Ui, message: &str, options: Vec<String>) -> Result<usize> {
    let help = ui.t("cli-prompt-select-help");
    let picked = lift(Select::new(message, options).with_help_message(&help).raw_prompt())?;
    Ok(picked.index)
}

/// Parses a yes/no answer in the supported languages.
fn parse_yes_no(answer: &str) -> Result<bool, ()> {
    match answer.trim().to_lowercase().as_str() {
        "y" | "yes" | "o" | "oui" => Ok(true),
        "n" | "no" | "non" => Ok(false),
        _ => Err(()),
    }
}

/// Asks a yes/no question.
pub fn confirm(ui: Ui, message: &str, default: bool) -> Result<bool> {
    let (yes, no) = (ui.t("cli-prompt-yes"), ui.t("cli-prompt-no"));
    let hint = if default {
        format!("{}/{}", yes.to_uppercase(), no)
    } else {
        format!("{}/{}", yes, no.to_uppercase())
    };
    let error = ui.t("cli-prompt-yes-no-error");
    let formatter = |value: bool| if value { yes.clone() } else { no.clone() };
    let default_formatter = |_: bool| hint.clone();
    lift(
        Confirm::new(message)
            .with_default(default)
            .with_parser(&parse_yes_no)
            .with_formatter(&formatter)
            .with_default_value_formatter(&default_formatter)
            .with_error_message(&error)
            .prompt(),
    )
}

/// Asks for a line of text.
pub fn text(message: &str, default: Option<&str>) -> Result<String> {
    let mut prompt = Text::new(message);
    if let Some(default) = default.filter(|d| !d.is_empty()) {
        prompt = prompt.with_default(default);
    }
    Ok(lift(prompt.prompt())?.trim().to_string())
}

fn ask_port(ui: Ui, default: u16) -> Result<u16> {
    let message = ui.ta("cli-install-ask-port", &[("port", &default.to_string())]);
    let error = ui.t("cli-error-port-invalid");
    loop {
        let port =
            lift(CustomType::<u16>::new(&message).with_default(default).with_error_message(&error).prompt())?;
        if port != 0 {
            return Ok(port);
        }
        println!("{error}");
    }
}

fn ask_domain(ui: Ui, message_key: &str) -> Result<String> {
    loop {
        let answer = text(&ui.t(message_key), None)?;
        match normalize_domain(&answer) {
            Some(domain) => return Ok(domain),
            None => println!("{}", ui.ta("cli-error-domain-invalid", &[("domain", &answer)])),
        }
    }
}

/// Asks how the instance should be reached. `base` carries what was given
/// on the command line (paths, systemd flags).
pub fn ask_install(ui: Ui, det: &Detected, base: Answers) -> Result<Answers> {
    let mut answers = base;
    let choice = select(
        ui,
        &ui.t("cli-install-ask-mode"),
        vec![ui.t("cli-install-mode-ip"), ui.t("cli-install-mode-domain"), ui.t("cli-install-mode-tunnel")],
    )?;
    match choice {
        0 => {
            answers.mode = Mode::Ip;
            answers.port = ask_port(ui, answers.port)?;
            let detected = det.primary_ip.clone().unwrap_or_default();
            let address = text(&ui.t("cli-install-ask-address"), Some(&detected))?;
            if !address.is_empty() && Some(&address) != det.primary_ip.as_ref() {
                let suffix = if answers.port == 80 { String::new() } else { format!(":{}", answers.port) };
                answers.public_url = Some(format!("http://{address}{suffix}"));
            }
        }
        1 => {
            answers.mode = Mode::Domain;
            answers.domain = ask_domain(ui, "cli-install-ask-domain")?;
            answers.proxy = ProxyChoice::Auto;
            // Tell what was found; the plan shown next has the details.
            let holder = det.listeners.get(&80).or_else(|| det.listeners.get(&443)).map(String::as_str);
            let found = match (holder, det.nginx.is_some(), det.apache.is_some()) {
                (Some("nginx"), _, _) | (None, true, _) => ui.t("cli-install-found-nginx"),
                (Some("apache2" | "httpd"), _, _) | (None, false, true) => ui.t("cli-install-found-apache"),
                (Some(other), _, _) if other != "memex" => {
                    ui.ta("cli-install-found-other", &[("program", other)])
                }
                _ => ui.t("cli-install-found-nothing"),
            };
            println!("{found}");
            let direct = holder.is_none() && det.nginx.is_none() && det.apache.is_none();
            let https_question = if direct || det.certbot {
                ui.t("cli-install-ask-https")
            } else {
                // Nothing to automate: the plan explains the manual steps.
                String::new()
            };
            if !https_question.is_empty() {
                if confirm(ui, &https_question, true)? {
                    answers.https = HttpsChoice::On;
                    answers.email = text(&ui.t("cli-install-ask-email"), None)?;
                } else {
                    answers.https = HttpsChoice::Off;
                }
            }
        }
        _ => {
            println!("{}", ui.t("cli-install-tunnel-explain"));
            let kind = select(
                ui,
                &ui.t("cli-install-ask-tunnel"),
                vec![ui.t("cli-install-tunnel-quick"), ui.t("cli-install-tunnel-named")],
            )?;
            if kind == 0 {
                answers.mode = Mode::TunnelQuick;
            } else {
                answers.mode = Mode::TunnelNamed;
                println!("{}", ui.t("cli-install-named-explain"));
                loop {
                    answers.tunnel_token = text(&ui.t("cli-install-ask-token"), None)?;
                    if !answers.tunnel_token.is_empty() {
                        break;
                    }
                }
                answers.domain = ask_domain(ui, "cli-install-ask-hostname")?;
            }
        }
    }
    Ok(answers)
}

/// Asks before replacing files and prints progress.
pub struct Prompting(pub Ui);

impl Interact for Prompting {
    fn confirm_overwrite(&self, path: &Path) -> bool {
        let message = self.0.ta("cli-install-ask-overwrite", &[("path", &path.to_string_lossy())]);
        confirm(self.0, &message, true).unwrap_or(false)
    }

    fn progress(&self, line: &str) {
        println!("  {line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yes_no_in_both_languages() {
        for yes in ["y", "Yes", "o", "OUI", " oui "] {
            assert_eq!(parse_yes_no(yes), Ok(true), "{yes}");
        }
        for no in ["n", "No", "non"] {
            assert_eq!(parse_yes_no(no), Ok(false), "{no}");
        }
        assert!(parse_yes_no("maybe").is_err());
    }
}
