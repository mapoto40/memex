//! Validation of recipient addresses.

use crate::{AddressKind, NotifyError};

/// Checks that `value` is a plausible address of the given kind and returns
/// its normalized form (trimmed; phone numbers without separators).
///
/// Call it when a user saves an address in their preferences; providers call
/// it again before sending.
pub fn validate_address(kind: AddressKind, value: &str) -> Result<String, NotifyError> {
    let value = value.trim();
    match kind {
        AddressKind::Email => email(value),
        AddressKind::Phone => phone(value),
        AddressKind::Telegram => telegram(value),
        AddressKind::None => Ok(String::new()),
    }
}

fn email(value: &str) -> Result<String, NotifyError> {
    value
        .parse::<lettre::Address>()
        .map(|address| address.to_string())
        .map_err(|_| NotifyError::Address(format!("`{value}` is not an e-mail address")))
}

/// E.164: `+`, then 8 to 15 digits, the first one not being zero. Spaces,
/// dots, dashes and parentheses are tolerated and removed.
fn phone(value: &str) -> Result<String, NotifyError> {
    let compact: String = value.chars().filter(|c| !matches!(c, ' ' | '-' | '.' | '(' | ')')).collect();
    let digits = compact.strip_prefix('+').unwrap_or("");
    let valid = (8..=15).contains(&digits.len())
        && digits.bytes().all(|b| b.is_ascii_digit())
        && !digits.starts_with('0');
    if valid {
        Ok(compact)
    } else {
        Err(NotifyError::Address(format!(
            "`{value}` is not a phone number in international format (e.g. +33612345678)"
        )))
    }
}

/// A numeric chat id (negative for groups) or a public `@channelname`.
fn telegram(value: &str) -> Result<String, NotifyError> {
    let numeric = {
        let digits = value.strip_prefix('-').unwrap_or(value);
        (1..=20).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
    };
    let channel = value.strip_prefix('@').is_some_and(|name| {
        (5..=32).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    });
    if numeric || channel {
        Ok(value.to_string())
    } else {
        Err(NotifyError::Address(format!("`{value}` is not a Telegram chat id (e.g. 123456789)")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(kind: AddressKind, value: &str) -> String {
        validate_address(kind, value).unwrap()
    }

    fn rejected(kind: AddressKind, value: &str) {
        assert!(matches!(validate_address(kind, value), Err(NotifyError::Address(_))), "{value:?} accepted");
    }

    #[test]
    fn emails() {
        assert_eq!(ok(AddressKind::Email, " ada@example.org "), "ada@example.org");
        for bad in ["", "ada", "ada@", "@example.org", "ada@exa mple.org", "a@b.org\r\nBcc: x@y.org"] {
            rejected(AddressKind::Email, bad);
        }
    }

    #[test]
    fn phones() {
        assert_eq!(ok(AddressKind::Phone, "+33 6 12 34 56 78"), "+33612345678");
        assert_eq!(ok(AddressKind::Phone, "+1 (415) 555-2671"), "+14155552671");
        for bad in [
            "",
            "0612345678",
            "+0612345678",
            "+33",
            "+33612345678901234",
            "+33abc45678",
            "whatsapp:+33612345678",
        ] {
            rejected(AddressKind::Phone, bad);
        }
    }

    #[test]
    fn telegram_chats() {
        assert_eq!(ok(AddressKind::Telegram, "123456789"), "123456789");
        assert_eq!(ok(AddressKind::Telegram, "-1001234567890"), "-1001234567890");
        assert_eq!(ok(AddressKind::Telegram, "@memex_news"), "@memex_news");
        for bad in ["", "-", "@abc", "ada lovelace", "12a", "https://t.me/x"] {
            rejected(AddressKind::Telegram, bad);
        }
    }

    #[test]
    fn no_address_needed() {
        assert_eq!(ok(AddressKind::None, "anything"), "");
    }
}
