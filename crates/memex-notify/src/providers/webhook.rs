//! Generic HTTP webhook, with ready-made formats for Discord and Slack.

use crate::config::Fields;
use crate::{http, AddressKind, Channel, FieldSpec, Message, NotifyError, ProviderSpec};
use async_trait::async_trait;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;

/// Header carrying `sha256=<hex HMAC-SHA256 of the body>` when a secret is
/// configured.
pub const SIGNATURE_HEADER: &str = "X-Memex-Signature";

const FORMATS: &[&str] = &["json", "discord", "slack"];

/// Specification of the `webhook` provider.
pub const SPEC: ProviderSpec = ProviderSpec {
    kind: "webhook",
    label_key: "notify-provider-webhook",
    address: AddressKind::None,
    fields: &[
        FieldSpec::url("url", "notify-field-url", "https://example.org/hooks/memex").required(),
        FieldSpec::text("format", "notify-field-format", "json").optional().one_of(FORMATS),
        FieldSpec::secret("secret", "notify-field-secret").optional(),
    ],
};

#[derive(Clone, Copy)]
enum Format {
    Json,
    Discord,
    Slack,
}

struct Webhook {
    client: reqwest::Client,
    /// May embed a credential (Discord and Slack URLs do): never log it.
    url: url::Url,
    format: Format,
    secret: Option<String>,
}

/// Builds the channel from its JSON configuration.
pub fn build(config: &Value) -> Result<Box<dyn Channel>, NotifyError> {
    let fields = Fields::new(&SPEC, config)?;
    let url =
        http::checked_url(&fields.require("url")?).map_err(|e| NotifyError::Config(format!("`url`: {e}")))?;
    let format = match fields.one_of("format", FORMATS)? {
        "discord" => Format::Discord,
        "slack" => Format::Slack,
        _ => Format::Json,
    };
    Ok(Box::new(Webhook { client: http::client()?, url, format, secret: fields.get("secret") }))
}

impl Webhook {
    fn payload(&self, message: &Message) -> Value {
        match self.format {
            Format::Json => {
                let mut payload = json!({
                    "subject": message.subject,
                    "text": message.text,
                    "action_url": message.action_url,
                });
                if let Some(event) = message.event {
                    payload["event"] = json!(event);
                }
                payload
            }
            Format::Discord => {
                json!({ "content": format!("**{}**\n{}", message.subject, message.text_with_link()) })
            }
            Format::Slack => {
                json!({ "text": format!("*{}*\n{}", message.subject, message.text_with_link()) })
            }
        }
    }
}

/// `sha256=<hex>` signature of `body`, as sent in [`SIGNATURE_HEADER`].
///
/// Receivers recompute it over the raw request body with the shared secret
/// and compare in constant time.
pub fn signature(secret: &str, body: &[u8]) -> Result<String, NotifyError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .map_err(|e| NotifyError::Config(format!("`secret`: {e}")))?;
    mac.update(body);
    Ok(format!("sha256={}", hex::encode(mac.finalize().into_bytes())))
}

#[async_trait]
impl Channel for Webhook {
    fn kind(&self) -> &'static str {
        SPEC.kind
    }

    /// `to` is ignored: the destination is the configured URL.
    async fn send(&self, _to: &str, message: &Message) -> Result<(), NotifyError> {
        // Serialized once, so the signature covers the exact bytes sent.
        let body =
            serde_json::to_vec(&self.payload(message)).map_err(|e| NotifyError::Transport(e.to_string()))?;
        let mut request =
            self.client.post(self.url.clone()).header(reqwest::header::CONTENT_TYPE, "application/json");
        if let Some(secret) = &self.secret {
            request = request.header(SIGNATURE_HEADER, signature(secret, &body)?);
        }
        http::execute(request.body(body)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{sample_message, MockServer};
    use crate::Event;

    fn url(server: &MockServer) -> String {
        format!("{}/hooks/memex?token=abc", server.url)
    }

    #[tokio::test]
    async fn json_format_is_the_default() {
        let server = MockServer::start(204, "").await;
        let channel = build(&json!({ "url": url(&server) })).unwrap();
        channel.send("ignored", &sample_message()).await.unwrap();

        let request = server.single_request();
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/hooks/memex?token=abc");
        assert_eq!(request.header("content-type"), Some("application/json"));
        assert_eq!(request.header("x-memex-signature"), None);
        assert_eq!(request.header("authorization"), None);
        assert_eq!(
            request.json(),
            json!({
                "event": "test",
                "subject": "Test subject",
                "text": "Plain body",
                "action_url": "https://brain.example.org/go",
            })
        );
    }

    #[tokio::test]
    async fn json_format_without_event_or_link() {
        let server = MockServer::start(200, "ok").await;
        let message = Message { event: None, action_url: None, ..sample_message() };
        build(&json!({ "url": url(&server), "format": "json" })).unwrap().send("", &message).await.unwrap();
        assert_eq!(
            server.single_request().json(),
            json!({ "subject": "Test subject", "text": "Plain body", "action_url": null })
        );
    }

    #[tokio::test]
    async fn body_is_signed_when_a_secret_is_set() {
        let server = MockServer::start(200, "ok").await;
        let channel = build(&json!({ "url": url(&server), "secret": "s3cret" })).unwrap();
        channel.send("", &sample_message()).await.unwrap();

        let request = server.single_request();
        let header = request.header("x-memex-signature").unwrap();
        assert_eq!(header, signature("s3cret", &request.body).unwrap());
        let hex = header.strip_prefix("sha256=").unwrap();
        assert_eq!(hex.len(), 64);
        assert!(hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    }

    #[test]
    fn signature_matches_the_rfc_4231_vector() {
        assert_eq!(
            signature("Jefe", b"what do ya want for nothing?").unwrap(),
            "sha256=5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[tokio::test]
    async fn discord_format() {
        let server = MockServer::start(204, "").await;
        let channel = build(&json!({ "url": url(&server), "format": "discord" })).unwrap();
        channel.send("", &sample_message()).await.unwrap();
        assert_eq!(
            server.single_request().json(),
            json!({ "content": "**Test subject**\nPlain body\n\nhttps://brain.example.org/go" })
        );
    }

    #[tokio::test]
    async fn slack_format() {
        let server = MockServer::start(200, "ok").await;
        let channel = build(&json!({ "url": url(&server), "format": "Slack" })).unwrap();
        channel.send("", &sample_message()).await.unwrap();
        assert_eq!(
            server.single_request().json(),
            json!({ "text": "*Test subject*\nPlain body\n\nhttps://brain.example.org/go" })
        );
    }

    #[tokio::test]
    async fn provider_error_is_reported_with_a_truncated_body() {
        let server = MockServer::start(500, &"x".repeat(5000)).await;
        let error =
            build(&json!({ "url": url(&server) })).unwrap().send("", &sample_message()).await.unwrap_err();
        match error {
            NotifyError::Provider { status, body } => {
                assert_eq!(status, 500);
                assert!(body.chars().count() < 600, "{}", body.len());
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let server = MockServer::start(302, "").await;
        let error =
            build(&json!({ "url": url(&server) })).unwrap().send("", &sample_message()).await.unwrap_err();
        assert!(matches!(error, NotifyError::Provider { status: 302, .. }));
        assert_eq!(server.requests().len(), 1);
    }

    #[test]
    fn config_is_validated() {
        let config_error = |config: Value| matches!(build(&config), Err(NotifyError::Config(_)));
        assert!(config_error(json!({})));
        assert!(config_error(json!({ "url": "" })));
        assert!(config_error(json!({ "url": "discord.com/api/webhooks/1/x" })));
        assert!(config_error(json!({ "url": "file:///etc/passwd" })));
        assert!(config_error(json!({ "url": "https://example.org/hook", "format": "teams" })));
        assert!(build(&json!({ "url": "https://example.org/hook", "format": "", "secret": "" })).is_ok());
    }

    #[test]
    fn rendered_messages_carry_their_event() {
        let message = crate::render(Event::Invitation, "en", &Default::default());
        let channel = Webhook {
            client: http::client().unwrap(),
            url: url::Url::parse("https://example.org/hook").unwrap(),
            format: Format::Json,
            secret: None,
        };
        assert_eq!(channel.payload(&message)["event"], "invitation");
    }
}
