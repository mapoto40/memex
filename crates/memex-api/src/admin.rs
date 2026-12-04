//! Administration rules shared by the HTTP API and the `memex` command-line
//! tool: instance settings and notification channels.
//!
//! Both act on the same database, so the validation lives here once. The
//! running server reads settings and channels from the database every time
//! it needs them: a change made from the command line applies immediately,
//! without a restart.

use memex_core::{new_id, now, Error, Result};
use memex_notify::{Event, NotifyError};
use memex_store::{NotifyChannel, Store};
use serde_json::{json, Value};
use std::collections::HashMap;

/// Accepted values of the `update_mode` setting; the second one is the default.
pub const UPDATE_MODES: &[&str] = &["auto", "notify", "manual"];
/// Update mode of an instance that never chose one.
pub const DEFAULT_UPDATE_MODE: &str = "notify";

/// Longest instance or channel name kept.
const NAME_MAX: usize = 60;

fn clean_name(name: &str) -> String {
    name.trim().chars().filter(|c| !c.is_control()).take(NAME_MAX).collect()
}

/// Stores the display name of the instance (trimmed, at most 60 characters).
pub fn set_instance_name(store: &Store, name: &str) -> Result<()> {
    store.set_setting("instance_name", &clean_name(name))
}

/// Stores whether members may create brains.
pub fn set_allow_member_brains(store: &Store, allowed: bool) -> Result<()> {
    store.set_setting("allow_member_brains", if allowed { "true" } else { "false" })
}

/// Stores the update mode after checking it is one of [`UPDATE_MODES`].
pub fn set_update_mode(store: &Store, mode: &str) -> Result<()> {
    if !UPDATE_MODES.contains(&mode) {
        return Err(Error::invalid("error-invalid", "update_mode must be auto, notify or manual"));
    }
    store.set_setting("update_mode", mode)
}

/// What to change on a notification channel; `None` leaves a part as it is.
#[derive(Debug, Clone, Default)]
pub struct ChannelChange {
    pub name: Option<String>,
    /// Provider fields. Secrets left out or empty keep their stored value;
    /// an explicit JSON `null` clears one.
    pub config: Option<Value>,
    pub enabled: Option<bool>,
}

fn check_config(kind: &str, config: &Value) -> Result<()> {
    memex_notify::build(kind, config).map(|_| ()).map_err(|e| Error::invalid("error-invalid", e.to_string()))
}

fn channel_name(name: Option<&str>, fallback: &str) -> String {
    let name = clean_name(name.unwrap_or_default());
    if name.is_empty() {
        fallback.to_string()
    } else {
        name
    }
}

/// Creates a channel of the provider `kind` after validating its
/// configuration. Enabled unless the change says otherwise.
pub fn create_channel(store: &Store, kind: &str, change: ChannelChange) -> Result<NotifyChannel> {
    if memex_notify::provider(kind).is_none() {
        return Err(Error::invalid("error-invalid", "unknown channel kind"));
    }
    let config = memex_notify::merge_config(kind, &json!({}), &change.config.unwrap_or_else(|| json!({})));
    check_config(kind, &config)?;
    let channel = NotifyChannel {
        id: new_id(),
        name: channel_name(change.name.as_deref(), kind),
        kind: kind.to_string(),
        config,
        enabled: change.enabled.unwrap_or(true),
        created_at: now(),
    };
    store.upsert_notify_channel(&channel)?;
    Ok(channel)
}

/// Applies a change to the channel `id`. The resulting configuration is
/// validated before anything is stored.
pub fn update_channel(store: &Store, id: &str, change: ChannelChange) -> Result<NotifyChannel> {
    let mut channel = store.get_notify_channel(id)?.ok_or_else(|| Error::not_found("channel"))?;
    if let Some(new) = &change.config {
        channel.config = memex_notify::merge_config(&channel.kind, &channel.config, new);
        check_config(&channel.kind, &channel.config)?;
    }
    if change.name.is_some() {
        channel.name = channel_name(change.name.as_deref(), &channel.kind);
    }
    if let Some(enabled) = change.enabled {
        channel.enabled = enabled;
    }
    store.upsert_notify_channel(&channel)?;
    Ok(channel)
}

/// Sends the test message through `channel`, built from its stored
/// configuration. The error carries the provider's answer.
pub async fn send_test(
    channel: &NotifyChannel,
    to: &str,
    lang: &str,
    recipient: &str,
    instance: &str,
) -> std::result::Result<(), NotifyError> {
    let params: HashMap<String, String> = [("recipient", recipient), ("instance", instance)]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
    let built = memex_notify::build(&channel.kind, &channel.config)?;
    built.send(to, &memex_notify::render(Event::Test, lang, &params)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_validated_and_secrets_survive_an_edit() {
        let store = Store::memory().unwrap();
        let bad = ChannelChange { config: Some(json!({ "from": "a@example.org" })), ..Default::default() };
        assert!(create_channel(&store, "resend", bad).is_err(), "the API key is required");
        assert!(create_channel(&store, "carrier-pigeon", ChannelChange::default()).is_err());
        assert!(store.list_notify_channels().unwrap().is_empty());

        let created = create_channel(
            &store,
            "resend",
            ChannelChange {
                name: Some("  Mail\u{7} ".into()),
                config: Some(json!({ "api_key": "re_secret", "from": "Memex <memex@example.org>" })),
                enabled: None,
            },
        )
        .unwrap();
        assert_eq!((created.name.as_str(), created.enabled), ("Mail", true));

        // An edit that leaves the secret blank keeps it.
        let edited = update_channel(
            &store,
            &created.id,
            ChannelChange {
                config: Some(json!({ "api_key": "", "from": "ops@example.org" })),
                enabled: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(edited.config, json!({ "api_key": "re_secret", "from": "ops@example.org" }));
        assert!(!edited.enabled);

        // An invalid edit stores nothing.
        let broken =
            ChannelChange { config: Some(json!({ "from": "not an address" })), ..Default::default() };
        assert!(update_channel(&store, &created.id, broken).is_err());
        assert_eq!(store.get_notify_channel(&created.id).unwrap().unwrap(), edited);
        assert!(update_channel(&store, "ghost", ChannelChange::default()).is_err());
    }

    #[test]
    fn settings_are_checked() {
        let store = Store::memory().unwrap();
        assert!(set_update_mode(&store, "sometimes").is_err());
        set_update_mode(&store, "auto").unwrap();
        set_instance_name(&store, &format!("  {}  ", "x".repeat(80))).unwrap();
        set_allow_member_brains(&store, true).unwrap();
        assert_eq!(store.get_setting("update_mode").unwrap().as_deref(), Some("auto"));
        assert_eq!(store.get_setting("instance_name").unwrap().unwrap().len(), 60);
        assert_eq!(store.get_setting("allow_member_brains").unwrap().as_deref(), Some("true"));
    }
}
