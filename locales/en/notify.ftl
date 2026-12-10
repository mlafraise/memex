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

# --- Change of the account's address, told to the address it had ---
notify-email-change-requested-subject = A change of e-mail address was requested on { $instance }
notify-email-change-requested-body = Someone who knows your password asked to replace the e-mail address of your account on { $instance } with { $address }. Nothing changes until the link sent to that address is opened.
notify-email-change-requested-how = If this was you, there is nothing to do. If it was not, sign in and change your password now: that cancels the change.
notify-email-change-requested-action = Sign in
notify-email-changed-subject = The e-mail address of your account on { $instance } changed
notify-email-changed-body = The e-mail address of your account on { $instance } is now { $address }. Messages about the account, password-reset links included, are no longer sent to this address.
notify-email-changed-how = If this was you, there is nothing to do. If it was not, contact the people who run { $instance } without delay.

# --- Folder shared with someone who has no account yet ---
# The recipient has no account: the subject carries no text chosen by a
# member, and the names in the body stay between quotation marks.
notify-share-invitation-subject = A brain was shared with you on { $instance }
notify-share-invitation-body = Someone who signs as “{ $actor }” shared with you a brain they named “{ $brain }” on { $instance }, a shared space for Markdown notes.
notify-share-invitation-body-anon = A brain named “{ $brain }” was shared with you on { $instance }, a shared space for Markdown notes.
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
notify-event-email-change-requested = Change of e-mail address requested
notify-event-email-changed = E-mail address of the account changed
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
