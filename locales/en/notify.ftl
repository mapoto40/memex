## Notifications: message templates, and labels of the channel settings.
## Parameters are documented on `memex_notify::render`.

# --- Shared by every message ---
notify-greeting = Hello { $recipient },
notify-greeting-anon = Hello,
notify-link-hint = If the button does not work, copy this link into your browser:
notify-footer = This message was sent automatically by { $instance }.

# --- Invitation ---
notify-invitation-subject = You are invited to join { $instance }
notify-invitation-body = { $inviter } invites you to join { $instance }, a shared space for Markdown notes. Open the link to create your account.
notify-invitation-body-anon = You are invited to join { $instance }, a shared space for Markdown notes. Open the link to create your account.
notify-invitation-role = Your role: { $role }.
notify-invitation-action = Create my account

# --- Password reset ---
notify-password-reset-subject = Reset your password on { $instance }
notify-password-reset-body = A password reset was requested for your account on { $instance }. Open the link to choose a new password. If you did not ask for it, ignore this message: your password stays the same.
notify-password-reset-action = Choose a new password

# --- E-mail confirmation ---
notify-email-verification-subject = Confirm your e-mail address on { $instance }
notify-email-verification-body = Open the link to confirm that this address is yours and use it for your account on { $instance }. The link works once, for 24 hours. If you did not ask for it, ignore this message: nothing will happen.
notify-email-verification-action = Confirm my address

# --- Sign-up with an address that already has an account ---
notify-account-exists-subject = You already have an account on { $instance }
notify-account-exists-body = Someone, probably you, tried to create an account on { $instance } with this address, which already has one. Nothing was changed. If you forgot your password, ask for a new one from the sign-in page.
notify-account-exists-action = Sign in

# --- Folder shared with someone who has no account yet ---
notify-share-invitation-subject = “{ $brain }” was shared with you on { $instance }
notify-share-invitation-body = { $actor } shared the brain “{ $brain }” with you on { $instance }, a shared space for Markdown notes.
notify-share-invitation-body-anon = The brain “{ $brain }” was shared with you on { $instance }, a shared space for Markdown notes.
notify-share-invitation-how = Create an account with this e-mail address to open it: it will be waiting for you once your address is confirmed.
notify-share-invitation-action = Create my account

# --- Access granted ---
notify-access-granted-subject = You now have access to “{ $brain }” on { $instance }
notify-access-granted-body = { $actor } gave you access to the brain “{ $brain }”.
notify-access-granted-body-anon = You now have access to the brain “{ $brain }”.
notify-access-granted-path = Shared item: { $path }
notify-access-granted-level = Access level: { $level }
notify-access-granted-action = Open in Memex

# --- AI client connected ---
notify-ai-connected-subject = { $client } is now connected to your account on { $instance }
notify-ai-connected-body = The application “{ $client }” was just connected to your account on { $instance }. It can read and edit your notes within the access you approved. If this was not you, revoke its access right away.
notify-ai-connected-action = Manage connected applications

# --- Update available ---
notify-update-available-subject = Memex { $version } is available
notify-update-available-body = A new version of Memex is available for { $instance }: { $version }.
notify-update-available-current = Installed version: { $current }
notify-update-available-action = See what is new

# --- Test message ---
notify-test-subject = Test message from { $instance }
notify-test-body = This is a test message. If you can read it, this notification channel works.

## Events, as listed in the notification preferences.
notify-event-invitation = Invitation to join the instance
notify-event-password-reset = Password reset
notify-event-email-verification = Confirmation of an e-mail address
notify-event-account-exists = Sign-up with an address that already has an account
notify-event-share-invitation = Folder shared with someone who has no account yet
notify-event-access-granted = Access to a brain, a folder or a note
notify-event-ai-connected = AI application connected to the account
notify-event-update-available = New version of Memex available
notify-event-test = Test message

## Providers, as listed in the channel settings.
notify-provider-smtp = E-mail (SMTP)
notify-provider-resend = E-mail (Resend)
notify-provider-telegram = Telegram
notify-provider-twilio-sms = SMS (Twilio)
notify-provider-twilio-whatsapp = WhatsApp (Twilio)
notify-provider-webhook = Webhook (Discord, Slack or custom)

## What a user must provide to be reached on a channel.
notify-address-email = E-mail address
notify-address-phone = Phone number, in international format
notify-address-telegram = Telegram chat ID
notify-address-none = No address needed

## Configuration fields of the providers.
notify-field-host = Server
notify-field-port = Port
notify-field-username = Username
notify-field-password = Password
notify-field-from = Sender address
notify-field-encryption = Encryption
notify-field-api-key = API key
notify-field-api-base = API URL (leave empty for the default)
notify-field-bot-token = Bot token
notify-field-account-sid = Account SID
notify-field-auth-token = Auth token
notify-field-from-number = Sender number
notify-field-url = Webhook URL
notify-field-format = Format
notify-field-secret = Signing secret
