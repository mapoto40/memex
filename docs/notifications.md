# Notifications

Memex can tell people about things that concern them — an invitation, a
password-reset link, a new access, an AI application connected to their
account — through the channels the administrator has configured: e-mail,
Telegram, SMS, WhatsApp, or a webhook (Discord, Slack, anything that accepts
an HTTP POST).

Everything lives in the `memex-notify` crate, which is deliberately small and
independent of the database:

- a **provider** knows how to deliver a message through one service;
- a **channel** is a provider plus its configuration (credentials, sender);
- an **event** is something worth a message; its text is translated through
  the shared catalogs (`locales/<lang>/notify.ftl`).

The rest of the server decides who receives which event on which channel and
with which address, then calls:

```rust
let message = memex_notify::render(Event::Invitation, "fr", &params);
let channel = memex_notify::build("smtp", &stored_config)?;
channel.send("ada@example.org", &message).await?;
```

## Configuring channels

Channels are managed by an administrator, in two equivalent places: the
**Notifications** page of the administration in the app, and the `memex`
program on the server. Both go through the same code and the same rules, and
write to the same place (the database of the instance, where secrets are
encrypted at rest).

### From the assistant

`sudo memex`, then **Notifications**: the screen lists the channels with
their state, and offers to add one. Adding a channel asks for the provider,
then shows a form with the fields of that provider (those of the tables
below); secrets are masked while typed and never shown again. A channel can
then be edited, turned off and on, tested and removed. An invalid value (a
sender address that is not one, a missing key) is refused in the form, with
the reason.

**Send a test message** asks for a recipient and shows what the provider
answered, success or refusal, which is the quickest way to find a wrong key
or an unverified sender domain.

### From the command line

```sh
# What can be configured, and with which fields
sudo memex notify providers

# Create a channel; the secret comes from the environment
sudo MEMEX_NOTIFY_API_KEY=re_xxxxxxxx memex notify set mail \
    --kind resend --field 'from=Memex <memex@example.org>'

# Check it, with the provider's answer
sudo memex notify test mail --to you@example.org

# Change a field, turn the channel off, list, remove
sudo memex notify set mail --field 'from=Team <team@example.org>'
sudo memex notify set mail --disable
sudo memex notify list
sudo memex notify remove mail --yes
```

| Command | Effect |
| --- | --- |
| `memex notify list` | The channels, their state and their fields. Secrets appear as `********`. |
| `memex notify providers` | The providers and the fields each one takes. |
| `memex notify set <channel>` | Creates the channel (`--kind` is then required) or changes it. `--field KEY=VALUE` is repeatable and an empty value clears the field; `--name` renames; `--enable` and `--disable` switch it. Fields that are not given keep their value. |
| `memex notify test <channel>` | Sends a test message. `--to` is the recipient; by default, the first administrator's address for that kind of channel. |
| `memex notify remove <channel>` | Deletes the channel, after confirmation (`--yes` to skip it). |

`<channel>` is the name of the channel, or its id.

A secret given with `--field` ends up in the shell history and is visible in
the list of processes while the command runs. Pass it in the environment
instead: `MEMEX_NOTIFY_<FIELD>`, with the field name in capitals
(`MEMEX_NOTIFY_API_KEY`, `MEMEX_NOTIFY_PASSWORD`, `MEMEX_NOTIFY_BOT_TOKEN`,
`MEMEX_NOTIFY_AUTH_TOKEN`). In a terminal, `memex notify set <channel>`
without any field opens the form instead.

### No restart needed

The server does not keep channels in its configuration: it reads them from
the database each time it has something to send, and rebuilds a channel when
its settings changed. A channel created, changed, disabled or removed with
`memex notify` — or in the app — is therefore used by the running server from
the next message on. Nothing has to be restarted or reloaded.

## When no channel is configured

Notifications are optional. On an instance without any channel — or when the
recipient has no usable address for the configured ones — nothing is sent:
an administrator generates the link (invitation, password reset) in the app
and passes it on by hand, through whatever means they already use. Every flow
that sends a link therefore also works without this crate being configured.

## Events

| Event | Sent when | Parameters (besides `instance`, `recipient`, `url`) |
|---|---|---|
| `invitation` | someone is invited to create an account | `inviter`, `role` |
| `password_reset` | a password-reset link is issued | — |
| `email_verification` | an address must be confirmed: at sign-up on an instance with open registration, or when it changes there | — |
| `account_exists` | someone signs up with an address that already has an account (sent to that address) | — |
| `share_invitation` | a folder is shared with an address that has no account yet; `url` is the sign-up page | `actor`, `brain` |
| `access_granted` | a user gets access to a brain, a folder or a note | `actor`, `brain`, `path`, `level` |
| `ai_connected` | an AI application (MCP client) is connected to the account; `url` is the page where it can be revoked | `client` |
| `update_available` | a new version of Memex is published (administrators) | `version`, `current` |
| `test` | an administrator presses "Send a test message" | — |

Users choose their channels per event in their preferences, for every event
except `test` and the three that go to a bare e-mail address
(`email_verification`, `account_exists`, `share_invitation`). Those are the
reason [open registration](hosting.md) needs an e-mail channel.

Missing parameters render as empty text, and the sentences built around the
optional ones (`inviter`, `role`, `actor`, `path`, `level`, `current`) are
left out. `instance` defaults to "Memex". Values are inserted as they are:
translate `role` and `level` before passing them.

A rendered message has a subject, a plain-text body (which ends with the link
when there is one), and an HTML body used only by e-mail providers.

## Providers

Each provider is configured with a flat JSON object. Fields marked *secret*
are never sent back to the admin UI: it receives an empty value and a
`<field>_set` flag, and leaving the input empty keeps the stored secret.

Every HTTP call has a 15-second timeout, does not follow redirects, and
reports a non-2xx answer with its status and the beginning of its body.
Secrets and URLs that embed them are never part of an error message.

### `smtp` — e-mail through any SMTP server

| Field | Required | Notes |
|---|---|---|
| `host` | yes | e.g. `smtp.example.org` |
| `port` | no | defaults to `587` |
| `username` | no | leave empty for a relay without authentication |
| `password` | no, *secret* | |
| `from` | yes | `memex@example.org` or `Memex <memex@example.org>` |
| `encryption` | no | `starttls` (default, port 587), `tls` (implicit TLS, port 465) or `none` |

Use the credentials given by your e-mail host or transactional e-mail service
(most of them offer SMTP). `none` sends the password and the messages in
clear text: keep it for a relay on the same machine or private network.
Messages are sent as `multipart/alternative` (plain text and HTML). TLS uses
rustls with the bundled Mozilla root certificates; the 15-second timeout
applies to each step of the SMTP dialogue.

### `resend` — e-mail through Resend

| Field | Required | Notes |
|---|---|---|
| `api_key` | yes, *secret* | starts with `re_` |
| `from` | yes | an address on a domain verified in Resend |
| `api_base` | no | defaults to `https://api.resend.com` |

Create an account on <https://resend.com>, add and verify your domain
(**Domains**), then create a key in **API Keys** — "Sending access" is
enough. Without a verified domain, Resend only delivers to your own address,
from `onboarding@resend.dev`.

### `telegram` — Telegram bot

| Field | Required | Notes |
|---|---|---|
| `bot_token` | yes, *secret* | looks like `123456789:AAF...` |
| `api_base` | no | defaults to `https://api.telegram.org` |

1. In Telegram, talk to [@BotFather](https://t.me/BotFather), send `/newbot`
   and follow the questions. It answers with the bot token.
2. Each recipient must **start a conversation with the bot** (open it and
   press *Start*): a bot cannot write first.
3. Each recipient enters their **chat ID** in their Memex preferences. To find
   it: send any message to the bot, then open
   `https://api.telegram.org/bot<token>/getUpdates` (administrator) and read
   `message.chat.id`; or ask a bot such as `@userinfobot`, which replies with
   your numeric ID. For a group, add the bot to the group and use the group's
   ID (a negative number); for a public channel, `@channelname` works too.

### `twilio_sms` — SMS through Twilio

| Field | Required | Notes |
|---|---|---|
| `account_sid` | yes | starts with `AC` |
| `auth_token` | yes, *secret* | |
| `from` | yes | your Twilio number (`+15551234567`) or an alphanumeric sender ID |
| `api_base` | no | defaults to `https://api.twilio.com` |

The **Account SID** and **Auth Token** are on the home page of the
[Twilio Console](https://console.twilio.com). Buy or pick a number under
**Phone Numbers → Manage → Active numbers**. Recipients enter their phone
number in international format (`+33612345678`). A trial account only sends to
numbers verified in the console, and some countries require a registered
sender. Messages are billed per segment by Twilio.

### `twilio_whatsapp` — WhatsApp through Twilio

Same fields as `twilio_sms`; `from` is your WhatsApp-enabled Twilio number.
Memex adds the `whatsapp:` prefix to both numbers.

Caveats, which come from WhatsApp rather than from Memex:

- **Sandbox.** Until a WhatsApp sender is approved for your account, you can
  only use the Twilio sandbox (**Messaging → Try it out → Send a WhatsApp
  message**): `from` is the sandbox number (`+14155238886`), and every
  recipient must first send the `join <your-code>` message to that number.
  The opt-in expires after 72 hours.
- **24-hour window.** Outside the sandbox, a business can only send free-form
  text to someone who wrote to it during the last 24 hours. Anything else
  must be a template approved by Meta, which Memex does not use. WhatsApp is
  therefore fine for a small team that accepts these limits, and a poor
  choice as the only channel for invitations.

### `webhook` — Discord, Slack, or your own endpoint

| Field | Required | Notes |
|---|---|---|
| `url` | yes | where the message is POSTed |
| `format` | no | `json` (default), `discord` or `slack` |
| `secret` | no, *secret* | signs the body, see below |

A webhook has a fixed destination: there is no per-user address, so it suits
a shared team channel (or your own automation).

- **Discord**: channel settings → **Integrations → Webhooks → New Webhook →
  Copy Webhook URL**. Use `format: discord`. Body: `{"content": "**subject**\ntext"}`.
- **Slack**: create an app on <https://api.slack.com/apps>, enable **Incoming
  Webhooks**, **Add New Webhook to Workspace**, and copy the URL. Use
  `format: slack`. Body: `{"text": "*subject*\ntext"}`.
- **Custom** (`format: json`):

  ```json
  {
    "event": "invitation",
    "subject": "You are invited to join brain.example.org",
    "text": "Hello Ada, ...",
    "action_url": "https://brain.example.org/invite/..."
  }
  ```

  `event` is absent when the message was not rendered from an event, and
  `action_url` is `null` when there is no link.

Webhook URLs are credentials: anyone who knows one can post to the channel.

When `secret` is set, every request carries
`X-Memex-Signature: sha256=<hex>`, the HMAC-SHA256 of the raw request body
keyed with the secret. Verify it on your side before trusting the payload
(compare in constant time):

```python
expected = "sha256=" + hmac.new(secret, request.body, hashlib.sha256).hexdigest()
hmac.compare_digest(expected, request.headers["X-Memex-Signature"])
```

## Adding a provider

Adding a channel or a provider means implementing one trait in one file.

1. **Create `crates/memex-notify/src/providers/<kind>.rs`** with:
   - `pub const SPEC: ProviderSpec` — the identifier, how recipients are
     addressed (`AddressKind`), and the configuration fields. The admin UI
     renders its form from this description; nothing else has to change
     there.
   - `pub fn build(config: &serde_json::Value) -> Result<Box<dyn Channel>, NotifyError>`
     — validates the configuration (`NotifyError::Config`) and returns your
     type implementing `Channel` (`kind()` and `async send(to, message)`).

   `telegram.rs` is a good model for an HTTP API: read the fields with
   `Fields`, send with `http::execute` (timeout, error mapping and secret
   hygiene are handled there), and use `Message::plain()` for services
   without a subject line.
2. **Register it** in `src/providers/mod.rs`: one `pub mod` line and one line
   in `REGISTRY`.
3. **Add the labels** to `locales/en/notify.ftl` and `locales/fr/notify.ftl`
   (`notify-provider-<kind>`, plus a `notify-field-<name>` for each new
   field), and describe the provider in this file.

Give the provider an `api_base` (or `url`) field and test it in the same file
against the local mock server of `test_support`: tests must never need the
network or a real account. `cargo test -p memex-notify` checks that every
label exists, and `cargo test -p memex-i18n` that English and French define
the same keys.
