## Web UI strings. Keys are identical in every language (cargo xtask i18n-check).
## English is the reference catalog.

# --- General ---
ui-save = Save
ui-saved = Saved.
ui-cancel = Cancel
ui-close = Close
ui-create = Create
ui-delete = Delete
ui-rename = Rename
ui-remove = Remove
ui-edit = Edit
ui-open = Open
ui-done = Done
ui-manage = Manage
ui-copy = Copy
ui-copied = Copied.
ui-copy-link = Copy link
ui-link = Link
ui-download = Download
ui-open-new-tab = Open in a new tab
ui-loading = Loading…
ui-load-more = Load more
ui-optional = (optional)
ui-name = Name
ui-email = E-mail
ui-email-optional = E-mail (optional)
ui-password = Password
ui-new-password = New password
ui-current-password = Current password
ui-password-hint = At least 10 characters.
ui-password-show = Show the password
ui-password-hide = Hide the password
ui-language = Language
ui-status = Status
ui-status-active = Active
ui-status-disabled = Disabled
ui-role = Role
ui-level = Access level
ui-folder = Folder
ui-brain = Brain
ui-you = (you)
ui-more = More
ui-more-actions = More actions
ui-new = New…
ui-details = Details
ui-resize = Resize the explorer
ui-secure-connection = secure connection
ui-days = { $n ->
        [one] { $n } day
       *[other] { $n } days
    }

# --- Relative times ---
ui-time-now = just now
ui-time-minutes = { $n } min ago
ui-time-hours = { $n } h ago
ui-time-yesterday = yesterday
ui-time-days = { $n } days ago
ui-time-months = { $n ->
        [one] { $n } month ago
       *[other] { $n } months ago
    }
ui-time-years = { $n ->
        [one] { $n } year ago
       *[other] { $n } years ago
    }

# --- Roles and access levels ---
ui-role-admin = Administrator
ui-role-member = Member
ui-role-guest = Guest
ui-role-admin-hint = Manages members, brains and the instance.
ui-role-member-hint = Can be given folders, share what they own and invite people.
ui-role-guest-hint = Only sees what is shared with them; cannot invite.
ui-role-of = Role of { $name }
ui-level-none = No access
ui-level-read = Read
ui-level-editor = Read and write
ui-level-owner = Owner
ui-level-for = Access level for { $name }
ui-whole-brain = Whole brain

# --- Sign-in, setup, invitation, password reset ---
ui-login-title = Sign in to { $instance }
ui-login-submit = Sign in
ui-forgot-link = Forgot your password?
ui-forgot-title = Reset your password
ui-forgot-hint = Enter your e-mail address. If an account exists and the instance can send messages, you will receive a link to choose a new password.
ui-forgot-send = Send the link
ui-forgot-sent = If this address has an account, a link is on its way. Nothing received? Ask an administrator for a reset link.
ui-back-to-login = Back to sign-in
ui-setup-title = Welcome to Memex
ui-setup-hint = Create the first administrator account of this instance.
ui-setup-no-key = This instance is not set up yet. Open the setup link printed by the installer (or in the server log): it contains the one-time key that proves you run this server.
ui-setup-submit = Create the administrator account
ui-invite-title = Join { $instance }
ui-invite-hint = { $inviter } invites you.
ui-invite-hint-anon = You have been invited.
ui-invite-role = Your role: { $role }.
ui-invite-submit = Create my account
ui-invite-invalid-title = Invitation not available
ui-reset-title = Choose a new password
ui-reset-hint = For the account { $email }.
ui-reset-submit = Change my password

# --- OAuth consent screen ---
ui-consent-title = { $client } wants to access your brain “{ $brain }”
ui-consent-title-many = { $client } wants to access your brains
ui-consent-signed-in = Signed in as { $name }
ui-consent-change = change
ui-consent-read-write = Read and write
ui-consent-read = Read
ui-consent-not-shared = not shared
ui-consent-explain = { $client } will act on your behalf and will never see more than your own rights. You can revoke this access at any time in Connected AIs.
ui-consent-read-only-scope = This application only asked to read.
ui-consent-create-brains = Can create new brains
ui-ai-create-brains = Can create brains
ui-consent-redirect = After your answer you will be sent back to { $host }.
ui-consent-authorize = Authorize
ui-consent-nothing = You have no brain to share yet.
ui-consent-unknown-client = An application
ui-consent-error-title = This connection request cannot be completed
ui-consent-error-hint = Nothing was shared. You can close this page and start again from the application.
ui-consent-return = Return to { $host }

# --- Shell ---
ui-main-navigation = Main navigation
ui-explorer = Explorer
ui-files = Files
ui-search = Search
ui-graph = Graph
ui-activity = Activity
ui-history = History
ui-members-sharing = Members and sharing
ui-settings = Settings
ui-administration = Administration
ui-account = Account
ui-sign-out = Sign out
ui-home = Home
ui-commands = Commands
ui-open-notes = Open notes
ui-close-tab = Close { $name }
ui-unsaved = Unsaved changes
ui-unsaved-confirm = This note has unsaved changes. Close it anyway?
ui-saving = Saving…
ui-toggle-details = Show or hide the details column
ui-toggle-explorer = Show or hide the explorer
ui-toggle-theme = Switch between dark and light theme
ui-toggle-edit = Switch between reading and editing
ui-synced = Synced
ui-offline = Offline
ui-synced-lower = synced
ui-offline-lower = offline
ui-brains = Brains
ui-switch-brain = Switch brain
ui-no-brain = No brain
ui-new-brain = New brain
ui-new-brain-hint = A brain is a separate space of folders and notes, with its own sharing.
ui-brain-name = Name of the brain
ui-no-brains = No brain yet
ui-no-brains-hint = Create your first brain to start writing notes.
ui-no-brains-guest = Nothing has been shared with you yet. Ask the person who invited you.
ui-brain-missing = This brain does not exist, or you cannot see it
ui-brain-missing-hint = It may have been deleted, or your access was removed.
ui-go-home = Back to home
ui-toast-public-url = The address of this instance changed: { $url }

# --- Explorer and file operations ---
ui-new-note = New note
ui-new-folder = New folder
ui-upload-files = Upload files
ui-move-to = Move to…
ui-share = Share…
ui-restricted = This folder has its own access rules
ui-tree-empty = This brain is empty.
ui-actions-for = Actions for { $name }
ui-create-in = In { $folder }
ui-move-title = Move “{ $name }”
ui-move-here = Move here
ui-filter-folders = Filter folders
ui-move-none = No folder to move to.
ui-delete-title = Delete “{ $name }”?
ui-delete-file-confirm = This file will be deleted for everyone.
ui-delete-folder-confirm = { $n ->
        [one] This folder and the { $n } file it contains will be deleted for everyone.
       *[other] This folder and the { $n } files it contains will be deleted for everyone.
    }
ui-delete-history-hint = Earlier versions stay in the history of the brain.
ui-toast-uploaded = { $n ->
        [one] { $n } file uploaded.
       *[other] { $n } files uploaded.
    }

# --- Notes ---
ui-breadcrumb = Location
ui-properties = Properties
ui-mode-edit = Edit
ui-mode-read = Reading view
ui-read-only = Read only
ui-read-only-hint = You can read this note but not change it.
ui-note-empty = This note is empty. Switch to editing to start writing.
ui-note-empty-ro = This note is empty.
ui-note-missing = This note does not exist
ui-create-note = Create this note
ui-create-missing = “{ $name }” does not exist yet. Create it?
ui-link-unresolved = “{ $name }” does not exist yet.
ui-presence-editing = { $name } is writing…
ui-toast-merged = Someone else changed this note: both edits were merged.
ui-toast-conflict = Your edit overlaps a change made by someone else. Your version was saved as a copy.
ui-toast-conflict-open = Open the copy
ui-version-restore = Restore this version
ui-version-restored = Version restored.
ui-viewer-pdf = PDF document
ui-viewer-unknown = No preview for this type of file

# --- Right column ---
ui-backlinks = Backlinks
ui-backlinks-none = No note links here yet.
ui-outgoing = Outgoing links
ui-unresolved = Unresolved links
ui-unresolved-hint = This note does not exist yet
ui-history-none = No history yet.
ui-show-all = Show all ({ $n })
ui-deleted = deleted
ui-via = { $author } via { $client }
ui-connected-ais = Connected AIs
ui-ais-none = No AI is connected to your account.
ui-ais-how = Connect an AI
ui-ai-active = active
ui-ai-never = never used
ui-activity-none = Nothing has changed yet.
ui-activity-all = All activity

# --- Folder and home screens ---
ui-notes = Notes
ui-folders = Folders
ui-recently-changed = Recently changed
ui-notes-count = { $n ->
        [one] { $n } note
       *[other] { $n } notes
    }
ui-resume = Resume
ui-changed-ago = changed { $ago }
ui-ai-changed-today = { $n ->
        [one] { $name } changed { $n } note today
       *[other] { $name } changed { $n } notes today
    }
ui-private = private
ui-search-placeholder = Search your notes
ui-folder-empty = This folder is empty
ui-folder-empty-hint = Create a note, or drop files onto the explorer.
ui-folder-empty-ro = Nothing has been added here yet.

# --- Command palette and search ---
ui-palette = Command palette
ui-palette-placeholder = Go to a note, search, or type > for commands
ui-palette-results = Results
ui-palette-notes = Notes
ui-palette-search = In the text
ui-palette-commands = Commands
ui-palette-empty = Nothing matches.
ui-palette-navigate = navigate
ui-palette-open = open
ui-open-graph = Open the graph
ui-profile-open = Open the profile note
ui-profile-create = Create the profile note
ui-profile-note-title = Profile
ui-profile-note-hint = Who I am, what I work on, and how I want AI assistants to work with me. Connected assistants read this note first.
ui-open-search = Search in the notes
ui-switch-language = Switch language to { $language }
ui-switch-to-brain = Switch to the brain “{ $brain }”
ui-searching = Searching…
ui-search-in = Full-text search in “{ $brain }”.
ui-search-count = { $n ->
        [one] { $n } result
       *[other] { $n } results
    }
ui-search-none = No result
ui-search-none-hint = Try other words, or fewer of them.

# --- Graph ---
ui-graph-label = { $nodes } notes, { $links } links
ui-graph-scope = Scope of the graph
ui-graph-all = Whole brain
ui-graph-local = Local · { $n }
ui-graph-local-hint = Only the notes within this many links of the current note
ui-graph-folder = Filter by folder
ui-graph-all-folders = All folders
ui-graph-fit = Fit
ui-graph-empty = No note to show
ui-graph-empty-hint = Link notes with [[wiki links]] and they will appear here.
ui-graph-list = Notes of the graph
ui-graph-legend = Folders
ui-graph-root = At the root
ui-graph-legend-hint = Click to hide or show this folder; double-click to show it alone
ui-graph-show-all = Show all

# --- Sharing ---
ui-share-title = Share “{ $folder }”
ui-share-explain = Choose who can open this folder and what they can do in it. Everything inside follows, unless a sub-folder has rules of its own.
ui-share-direct = People with access to this folder
ui-share-direct-none = Nobody has been added to this folder itself.
ui-share-inherited = Inherited from parent folders
ui-share-deeper = Rules on sub-folders
ui-share-from = from { $folder }
ui-share-person = Person
ui-share-pick = Choose a person…
ui-share-add = Add
ui-share-updated = Sharing updated.
ui-share-rules = The rule closest to a note wins: a right given on a sub-folder replaces the one inherited from above. “No access” hides a sub-folder from someone who can see the rest. A folder with rules of its own shows a lock.
ui-share-invite-new = Invite someone new to this folder
ui-share-invite-hint = Creates an invitation for a guest who will only see this folder.
ui-share-brain = Share the whole brain…
ui-sharing-in = Sharing in “{ $brain }”
ui-sharing-hint = Rights given on the folders you own in this brain.
ui-sharing-none = Nothing is shared yet. Right-click a folder and choose “Share…”.

# --- Members and invitations ---
ui-admin-members = Members
ui-admin-invitations = Invitations
ui-member-since = Joined
ui-member-disable = Disable
ui-member-enable = Enable
ui-member-reset-link = Password-reset link
ui-member-reset-explain = Send this link to { $name }: it lets them choose a new password. It works once.
ui-member-delete-confirm = The account will be deleted. Its notes stay in the brains.
ui-member-deleted = Member deleted.
ui-invite-someone = Invite someone
ui-invitation-hint = An invitation is a link. The person who opens it creates their own account.
ui-invitation-expiry = Valid for
ui-invitation-uses = Uses
ui-invitation-grants = Access given
ui-invitation-grants-hint = Folders the new account can open right away. You can add more later from “Share…”.
ui-invitation-add-grant = Add a folder
ui-invitation-send = Send the invitation by e-mail
ui-invitation-send-unavailable = no e-mail channel is configured
ui-invitation-create = Create the invitation
ui-invitation-created = Invitation created
ui-invitation-once = Copy this link now: it is only shown once.
ui-invite-sent = The invitation was sent by e-mail.
ui-invitation-none = No invitation yet.
ui-invitation-revoked = Revoked
ui-invitation-used = Used
ui-invitation-expired = Expired
ui-revoke = Revoke

# --- Administration ---
ui-admin-instance = Instance
ui-instance-name = Name of the instance
ui-allow-member-brains = Members can create brains
ui-public-url = Public address
ui-public-url-configured = Set in the server configuration.
ui-public-url-detected = Detected from this request (not set in the configuration).
ui-brain-id = Identifier
ui-brain-rename = Rename the brain
ui-brain-rename-hint = Links keep working: the identifier in addresses does not change.
ui-brain-delete = Delete this brain
ui-brain-deleted = Brain deleted.
ui-brain-delete-warning = { $n ->
        [one] This brain and its { $n } file will be deleted for everyone. This cannot be undone from here.
       *[other] This brain and its { $n } files will be deleted for everyone. This cannot be undone from here.
    }
ui-brain-delete-type = Type “{ $name }” to confirm
ui-admin-channels = Notification channels
ui-channels-hint = How this instance sends invitations, password resets and alerts.
ui-channels-none = No channel yet. Without one, links are passed on by hand.
ui-channel-add = Add a channel…
ui-channel-name = Name of the channel
ui-channel-secret-kept = •••••• (unchanged)
ui-channel-test = Send a test
ui-channel-test-to = Recipient of the test
ui-channel-test-ok = Test sent: the channel works.
ui-channel-test-failed = The test failed:
ui-channel-delete-confirm = Delete the channel “{ $name }”?
ui-admin-updates = Updates
ui-update-current = Installed version
ui-update-latest = Latest version
ui-update-available = update available
ui-update-uptodate = up to date
ui-update-notes = Release notes
ui-update-checked = Last check
ui-update-never = never
ui-update-mode = Update mode
ui-update-mode-auto = Automatic: install new versions
ui-update-mode-notify = Notify: tell the administrators
ui-update-mode-manual = Manual: do nothing
ui-update-check = Check now
ui-update-install = Install the update
ui-update-confirm = Install the update now? The server restarts and is unavailable for a moment.
ui-update-restarting = The server is restarting. This page reloads by itself when it is back.
ui-update-timeout = The server did not come back in time. Check its logs.
ui-update-manual-hint = This installation cannot update itself (it was not installed by the installer, or its location is read-only). Update it the way you installed it.
ui-admin-audit = Audit log
ui-audit-hint = Who did what on this instance: sign-ins, sharing, administration. While sign-ups are open, entries about other people's brains show that something happened, without the brain, the folder or the person.
ui-audit-none = Nothing recorded yet.
ui-audit-when = When
ui-audit-who = Who
ui-audit-action = Action
ui-audit-target = Target
ui-audit-detail = Detail

# --- User settings ---
ui-settings-profile = Profile
ui-settings-notifications = Notifications
ui-settings-appearance = Appearance
ui-email-change-hint = Changing your e-mail address requires your password.
ui-password-change = Change the password
ui-password-change-hint = Your other sessions will be signed out.
ui-password-changed = Password changed.
ui-notif-contacts = Where to reach you
ui-notif-contacts-hint = Each channel needs its own kind of address.
ui-notif-matrix = What to receive, and where
ui-notif-defaults = With nothing ticked, the defaults apply: important messages reach you on the first channel that can.
ui-notif-event = Event
ui-notif-no-channel = No notification channel
ui-notif-no-channel-hint = An administrator must first configure a channel (e-mail, Telegram…).
ui-ais-explain = Applications that act on your behalf. Each one only sees the folders you ticked when you connected it, never more than your own rights.
ui-ais-how-text = In your AI application (Claude, Claude Code, Cursor…), add a custom connector or MCP server with this address. It opens a consent screen here, where you choose the folders.
ui-ai-connected-on = connected { $when }
ui-ai-last-used = last used { $when }
ui-ai-revoke-confirm = Revoke the access of { $name }? It will have to ask again.
ui-ai-revoked = Access revoked.
ui-theme = Theme
ui-theme-dark = Dark theme
ui-theme-light = Light theme
ui-theme-hint = Dark is the default. Your choice is remembered on this device.

# --- History and diff ---
ui-history-open = Open the history
ui-history-of = History of “{ $name }”
ui-history-versions = Versions
ui-history-count = { $n ->
        [one] { $n } version
       *[other] { $n } versions
    }
ui-history-unavailable = No history available
ui-history-unavailable-hint = Nothing was recorded at this path, or you may not see it. Only the owners of a folder can read the history of a file that is no longer there.
ui-today = Today
ui-via-web = web
ui-via-mcp = AI connection
ui-via-sync = sync
ui-via-cli = command line
ui-via-other = other
ui-via-client = via { $client }
ui-version-current = current
ui-version-created = created
ui-version-nothing = Nothing (before the file existed)
ui-compare-from = From
ui-compare-to = to
ui-compare-current = Compare with the current version
ui-diff-layout = Layout of the comparison
ui-diff-unified = Unified
ui-diff-split = Side by side
ui-diff-unchanged = { $n ->
        [one] Show { $n } unchanged line
       *[other] Show { $n } unchanged lines
    }
ui-diff-stats = { $added } added, { $removed } removed
ui-diff-same = These two versions are identical.
ui-diff-newline = Only the final line break differs.
ui-diff-truncated = The comparison is too long to show in full.
ui-diff-binary = This file is not text: its versions can be downloaded or restored, not compared.
ui-diff-text = Text
ui-restore-title = Restore this version?
ui-restore-explain = The content of this version becomes the newest version of the file. Nothing is erased: the history keeps every version, including the current one.

# --- Search modes and semantic search ---
ui-search-mode = Search mode
ui-search-mode-hybrid = Hybrid
ui-search-mode-keyword = Exact words
ui-search-mode-semantic = By meaning
ui-search-by-meaning = by meaning
ui-search-try-semantic = Try “By meaning”
ui-admin-semantic = Semantic search
ui-semantic-explain = Finds notes by what they mean, not only by the words they contain. The model runs on your server: nothing is sent elsewhere.
ui-semantic-enable = Enable semantic search
ui-semantic-model-meta = { $size } · { $dimensions } dimensions · license { $license }
ui-semantic-installed = installed
ui-semantic-not-installed = not installed
ui-semantic-downloading = Downloading the model…
ui-semantic-verifying = Verifying the model…
ui-semantic-install-failed = The model could not be installed:
ui-semantic-indexing = Indexing: { $done } of { $total } notes
ui-semantic-indexed = { $done } of { $total } notes indexed ({ $chunks } passages)
ui-semantic-reindex = Rebuild the index
ui-semantic-reindex-confirm = Rebuild the whole semantic index? Search by meaning is incomplete while it runs.
ui-semantic-reindex-started = Indexing started.
ui-semantic-purge = Delete the index and the model
ui-semantic-purge-confirm = Delete the semantic index and the downloaded model? Notes are not touched.
ui-semantic-purged = Index and model deleted.
ui-semantic-purge-hint = Deleting frees the disk space. Notes and exact-word search are not affected.
ui-semantic-unavailable = Not available on this server
ui-semantic-unavailable-hint = This version of the server does not include semantic search.

# --- Desktop and mobile app ---
ui-back = Back
ui-continue = Continue
ui-change = Change…
ui-connect-steps = Steps
ui-connect-welcome = Welcome to Memex
ui-connect-welcome-hint = This app keeps your notes on this device, as plain files, and can keep them in sync with a Memex server. A few questions and you are set.
ui-connect-start = Get started
ui-connect-server-title = Where do your notes live?
ui-connect-server-hint = Its address, as you type it in a browser. You can also paste an invitation link.
ui-connect-server = Server address
ui-connect-server-invalid = This does not look like a server address.
ui-connect-insecure = This address is not encrypted (http). Your password and your notes would travel in the clear: only continue on a network you trust.
ui-connect-invitation-found = Invitation link recognized: the next step is filled in for you.
ui-connect-signin-title = How do you sign in?
ui-connect-have-account = I have an account
ui-connect-have-account-hint = Sign in with your e-mail and password.
ui-connect-have-invitation = I have an invitation link
ui-connect-have-invitation-hint = Create your account from the link you received.
ui-connect-new-server = I am setting up a new server
ui-connect-new-server-hint = Create the first administrator with the key shown by the installer.
ui-connect-invitation = Invitation link or code
ui-connect-setup-key = Setup key
ui-connect-setup-key-hint = Printed by the installer, and in the server log.
ui-connect-submit = Connect
ui-connect-connecting = Connecting…
ui-connect-folder-title = Where should your notes live on this device?
ui-connect-folder-hint = Notes are plain Markdown files in this folder: you can open them with other tools, such as Obsidian.
ui-connect-sync-title = Bringing your notes here…
ui-connect-sync-done = Everything is here
ui-connect-sync-hint = The first sync copies your brains to this device. You can start before it is finished.
ui-connect-sync-none = No brain yet.
ui-connect-open = Open my brain
ui-connect-open-early = Open while it syncs
ui-sync-title = Sync
ui-sync-idle = Up to date
ui-sync-syncing = Syncing…
ui-sync-offline = Offline
ui-sync-error = Sync error
ui-sync-waiting = Waiting for the first sync
ui-sync-pending = { $n ->
        [one] { $n } change to send
       *[other] { $n } changes to send
    }
ui-sync-conflicts = { $n ->
        [one] { $n } conflict
       *[other] { $n } conflicts
    }
ui-sync-offline-banner = You are offline — changes are saved on this computer and will sync when the connection is back.
ui-sync-now = Sync now
ui-sync-open-folder = Open folder
ui-sync-last = Last sync { $when }
ui-sync-never = Never synced
ui-conflicts = Conflicts
ui-conflicts-hint = The same passage was changed here and on the server. Your version was kept in a copy.
ui-conflict-resolve = Resolve
ui-conflict-title = Conflict in “{ $name }”
ui-conflict-explain = Left: the version on the server. Right: yours, kept in a copy. Choose what the note becomes.
ui-conflict-theirs = On the server
ui-conflict-mine = Mine
ui-conflict-keep-mine = Keep mine
ui-conflict-keep-theirs = Keep theirs
ui-conflict-keep-both = Keep both
ui-conflict-open-copy = Open my copy
ui-conflict-resolved = Conflict resolved.
ui-conflict-copy-suffix = my version
ui-needs-connection = Needs a connection.
ui-needs-connection-hint = This screen talks to the server. It will work again when you are back online; your notes stay available meanwhile.
ui-settings-device = This device
ui-device-server = Server
ui-device-folder = Notes folder
ui-device-version = App version
ui-device-up-to-date = You are up to date.
ui-device-update-available = Version { $version } is available.
ui-device-update-available-unknown = A new version is available.
ui-device-update-failed = The update check did not answer. Try again later.
ui-device-update-store = Updates come from the store or the package manager this app was installed with.
ui-file-saved = File saved.
ui-file-save-failed = The file could not be saved.
ui-moved = moved
ui-moved-from = Moved from { $path }
ui-moved-to = Moved to { $path }
ui-delete-account = Delete my account
ui-delete-account-hint = Closes your account on this server for good.
ui-delete-account-explain = Your account, your sessions, your connected AIs and your notification settings are deleted, and so are the brains you created. The notes you wrote in other people's brains stay there. This cannot be undone.
ui-delete-account-type = Type your e-mail address ({ $email }) to confirm
ui-delete-account-confirm = Delete my account for good
ui-delete-account-unavailable = Deleting an account is not available on this server. Ask an administrator.
ui-delete-account-last-admin = You are the last administrator. Name another administrator first, then delete your account.
ui-device-disconnect = Sign out of this space
ui-device-disconnect-hint = Stops syncing this space and signs the app out of its server.
ui-device-disconnect-explain = This space will stop syncing. Nothing changes on the server.
ui-format = Formatting
ui-format-heading = Heading
ui-format-bold = Bold
ui-format-italic = Italic
ui-format-list = List
ui-format-task = Task
ui-format-link = Link to a note

# --- Open registration ---
ui-signup-link = Create an account
ui-signup-title = Create your account on { $instance }
ui-signup-hint = We will send you a link to confirm your e-mail address. You can sign in once you have opened it.
ui-signup-submit = Create my account
ui-signup-have-account = I already have an account
ui-signup-leave-empty = Leave this field empty
ui-signup-accept = I accept the conditions of this service:
ui-signup-terms = terms of service
ui-signup-privacy = privacy policy
ui-signup-closed-title = Sign-ups are closed
ui-signup-closed = This instance does not accept sign-ups. Ask one of its members for an invitation.
ui-signup-sent-title = Check your inbox
ui-signup-sent = We sent a link to { $email }. Open it to confirm your address, then sign in. The link works for 24 hours.
ui-verify-resend = Send the link again
ui-verify-resent = If an account is waiting for this address, a new link is on its way.
ui-verify-title = Confirm your address
ui-verify-hint = Type the password of your account on { $instance } (the one you chose when you signed up), then press the button to confirm this e-mail address. If you did not ask for it, close this page: nothing will happen.
ui-verify-wrong-password = Wrong password. Type the one you chose for this account.
ui-verify-confirm = Confirm my address
ui-verify-done-title = Your address is confirmed
ui-verify-done = { $email } is confirmed. You can sign in with it.
ui-verify-continue = Continue
ui-verify-failed-title = This link no longer works
ui-verify-failed = It was already used, or it has expired. Sign in, or ask for a new link from the sign-in page.
ui-email-pending = We sent a link to { $email }. Your address changes once you have opened it.
ui-status-unverified = Address not confirmed

# --- Hosting settings ---
ui-admin-hosting = Sign-ups and limits
ui-admin-hosting-hint = For an instance that people you do not know can join. While sign-ups are open, members do not see the list of accounts: they share a folder by typing the exact e-mail address of a person.
ui-registration = Sign-ups
ui-registration-closed = Closed: by invitation only
ui-registration-open = Open: anyone can create an account
ui-registration-hint = New accounts are members and must confirm their e-mail address. Opening sign-ups also lets members create brains.
ui-registration-needs-email = Open sign-ups need an e-mail channel, to send the confirmation links. Add one here:
ui-max-accounts = Maximum number of accounts
ui-max-brains = Brains per member
ui-max-storage = Storage per member (MiB)
ui-limit-hint = 0 means no limit. Administrators are not limited.
ui-limit-invalid = A limit is a whole number, 0 or more.
ui-terms-url = Terms of service (link)
ui-privacy-url = Privacy policy (link)
ui-legal-hint = When set, the sign-up page shows these links with a box to tick.

# --- Sign-in protection ---
ui-admin-signin = Sign-in protection
ui-admin-signin-hint = Failed sign-ins are counted per client address and per account; successful ones are not. Past a limit, sign-in is refused until the oldest failure is older than the window.
ui-login-attempts = Failed sign-ins per address
ui-login-attempts-hint = Raise it when many people share one address (an office, a school).
ui-login-account-attempts = Failed sign-ins per account
ui-login-account-attempts-hint = What bounds password guessing: keep it low.
ui-login-window = Window (minutes)
ui-login-limit-invalid = Counts go from 1 to 100,000; the window from 1 to 1,440 minutes.

# --- Usage and leaving ---
ui-usage = Usage and data
ui-usage-hint = What counts is the size of the files in the brains you created, including what other people write in them. Brains shared with you count for their owner.
ui-usage-brains = Brains you own
ui-usage-storage = Storage
ui-usage-of = { $used } of { $max }
ui-usage-unlimited = { $used } (no limit)
ui-usage-none = You do not own any brain.
ui-usage-export-hint = Download an archive (.tar.gz) of a brain to keep a copy of everything in it.
ui-delete-account-brains = Deleted with your account, for everyone they are shared with: { $names }. Download their archive first if you want to keep them.

# --- Sharing by e-mail ---
ui-share-email = E-mail address of the person
ui-share-send = Share
ui-share-email-hint = Type the exact address. Someone who has no account yet is invited to create one, and finds the folder once their address is confirmed.
ui-share-email-done = Done. { $email } is told by e-mail.
ui-share-pending = Waiting for an account
ui-share-pending-hint = These addresses have not created or confirmed their account yet. A share that nobody takes up is dropped after 30 days.

# --- Help and feedback ---
ui-help-feedback = Help & feedback
ui-report-bug = Report a bug
ui-suggest-idea = Suggest an idea

ui-member-usage = Usage
ui-member-usage-value = { $n ->
        [one] { $n } brain · { $size }
       *[other] { $n } brains · { $size }
    }
ui-admin-private-brains = Brains of other people
ui-admin-private-brains-hint = Anyone can sign up on this instance, so being an administrator does not open other people's brains: you see yours and those shared with you. This is a rule of the application; whoever controls the server can still read the files on its disk.
ui-admin-remove-brain-address = Address of the brain, or a link to it
ui-admin-remove-brain-hint = To remove content that must not be hosted here, you can delete a brain without opening it. Its files go to the trash folder of the server.
ui-admin-remove-brain-confirm = The brain “{ $address }” and its files will be deleted for everyone. This cannot be undone from here.
ui-admin-instance-brains = All brains of this instance
ui-admin-instance-brains-hint = Every brain hosted here and whose it is. “Private” marks a brain created while sign-ups were open, or by an account created then: administrators see its name and its owners, never its content. Only the brains you can open are links.
ui-admin-instance-brains-none = No brain yet.
ui-admin-brain-owners = Owners
ui-admin-brain-private = Private
ui-admin-brain-private-hint = Created while sign-ups were open, or by an account created then: administrators see its name and its owners, never its content.
ui-registration-admins-hint = While sign-ups are open, administrators do not see other people's brains, and closing them gives that access back at once. The change is written to the audit log.

ui-connect-mode-hint = Choose where your notes live. With a server, they are kept there, with a copy on this device that stays readable offline. In Local mode they exist on this device only.
ui-connect-mode-hosted = Hosted by OpenMemex
ui-connect-mode-hosted-hint = The official instance ({ $host }). Nothing to install or to type: sign in, or create an account.
ui-connect-mode-self = Self-hosted
ui-connect-mode-self-hint = Your own Memex server, or your team's. You give its address.
ui-connect-hosted-signup-hint = No account yet? Create one in your browser, confirm your e-mail address, then sign in here.
ui-connect-hosted-signup = Create an account on { $host }
ui-connect-hosted-unreachable = { $host } cannot be reached right now. Check your connection, or try again later.
ui-device-change-server-hint = To use another server or another account, add a space: the ones you have stay as they are.
ui-connect-mode-local = Local
ui-connect-mode-local-hint = On this device only. No server and no account; works offline.
ui-connect-local-name = Your name (optional)
ui-connect-local-name-hint = Shown in the history of your notes. It stays on this device.
ui-connect-local-start = Start in Local mode
ui-connect-folder-hint-local = Your notes are plain Markdown files in this folder, one sub-folder per brain. You can open them with other tools, such as Obsidian: the app picks up what they change.
ui-local-title = Local mode
ui-local-badge = On this device only
ui-local-explain = Your notes are plain Markdown files in a folder of this device. Nothing leaves it: there is no server and no account.
ui-local-limits = No sharing, no invitations and no access from another device.
ui-local-ai = AI assistants running on this device can connect, once you turn AI access on in “This device”. From elsewhere, only if you open a tunnel.
ui-ai-title = AI assistants
ui-ai-explain = AI assistants running on this computer (Claude Code, Cursor, Claude Desktop…) can read and write your notes through MCP. Each one asks first: you approve it in this app and choose the folders it may use.
ui-ai-enable = Let AI assistants on this device connect
ui-ai-device-only = Reachable only from this device. The address below answers programs running on this computer; nothing else on the network can reach it.
ui-ai-address = Address to give to the assistant (MCP server, HTTP)
ui-ai-how = The assistant opens a page in your browser and its request appears in this app. Nothing is granted until you approve it here.
ui-ai-off = AI access is off: no assistant can connect, not even from this device.
ui-ai-off-hint = Turn it on in “This device”.
ui-ai-mobile = AI assistants connect to Memex on a computer. In Local mode on a phone or a tablet, they cannot reach these notes.
ui-ais-none-local = No AI is connected to this device.
ui-ai-waiting = Waiting for your answer
ui-ai-request = { $client } asks to use your notes
ui-ai-request-device = Asked from this device
ui-ai-request-remote = Asked from the internet, through the tunnel
ui-ai-request-code = Code shown in the browser: { $code }
ui-ai-review = Review
ui-ai-approved-title = Access approved
ui-ai-approved = { $client } can now use what you chose. The page in the browser continues on its own. You can revoke this access in “Connected AIs”.
ui-ai-refused-title = Access refused
ui-ai-refused = Nothing was shared with { $client }.
ui-ai-back = Back to my notes
ui-ai-tunnel-title = From the internet (tunnel)
ui-ai-tunnel-explain = Closed unless you open it. A tunnel gives this device a public address, so that an assistant running elsewhere (in a browser, on another computer) can reach it. It uses cloudflared, by Cloudflare.
ui-ai-cloudflared-missing = cloudflared is not installed on this computer. Memex does not download it: install it from Cloudflare, then come back here.
ui-ai-cloudflared-link = Install cloudflared
ui-ai-tunnel-quick = Temporary
ui-ai-tunnel-quick-hint = A random address, without a Cloudflare account. It changes every time the tunnel starts.
ui-ai-tunnel-named = Permanent
ui-ai-tunnel-named-hint = Your own Cloudflare tunnel, with a fixed address. In Cloudflare, point its public hostname at { $origin }.
ui-ai-tunnel-hostname = Public hostname
ui-ai-tunnel-token = Tunnel token
ui-ai-tunnel-token-saved = A token is saved on this device. Leave empty to keep it.
ui-ai-tunnel-warning = While the tunnel is open, this device can be reached from the internet. Anyone who knows the address can ask for access; nothing is granted without your approval in this app. Only the endpoint for AI assistants is exposed, never the app itself.
ui-ai-tunnel-open = Open the tunnel
ui-ai-tunnel-close = Close the tunnel
ui-ai-tunnel-on = This device is reachable from the internet. Access still has to be approved in this app.
ui-ai-tunnel-starting = Opening the tunnel…
ui-ai-tunnel-retrying = cloudflared stopped. Trying again…
ui-ai-tunnel-address = Address to give to an assistant elsewhere
ui-ai-tunnel-changes = This address is temporary: it changes every time the tunnel starts, and the assistant must then be given the new one.
ui-ai-tunnel-session = The tunnel closes when you close it or quit the app. It never starts by itself.
ui-local-backup = Nobody else has a copy: back up the notes folder yourself.
ui-local-later = You can add a space on a server later, next to this one, and copy or move your brains to it.
ui-local-needs-server = This needs a Memex server. In Local mode your notes exist on this device only, with no account and nobody to reach. You can connect to a server in “This device”.
ui-local-profile-hint = This name signs your changes in the history of your notes. There is no account: no e-mail address and no password.
ui-local-manage-brains = Manage brains
ui-local-delete-hint = In Local mode the folder is not destroyed: it is moved to “.memex-orphaned” in your notes folder, without its history. Delete it there to free the space.
ui-device-mode = Mode

# --- Encrypted brains ---
ui-brain-encrypted = Encrypted
ui-brain-locked = This brain is encrypted
ui-brain-encrypt-option = Encrypt this brain
ui-brain-encrypt-option-hint = Its notes, their names and its history are stored encrypted on the server. Only its members can read them. Losing your password and your recovery key loses the brain.
ui-brain-encrypt-sign-in = Sign out and sign in again to create encrypted brains: your account key is made when you sign in with your password.
ui-brain-encrypt = Encrypt this brain
ui-brain-encrypt-resume = Resume encryption
ui-brain-encrypt-intro = Everything “{ $name }” holds will be stored encrypted on the server, with a key only its members hold.
ui-brain-encrypt-point-access = Only the members of the brain can read it. Administrators of the instance, and anyone holding its disk or a backup, cannot.
ui-brain-encrypt-point-history = Past versions of the notes are not kept: the history starts again from the current files. The list of earlier changes remains, without their contents.
ui-brain-encrypt-point-ai = AI clients connected to this brain must be disconnected and connected again.
ui-brain-encrypt-point-password = If you forget your password and lose your recovery key, nobody can give the brain back to you.
ui-brain-encrypt-point-final = This cannot be undone: an encrypted brain cannot be made clear again. Backups made before today still contain it in clear.
ui-brain-encrypt-understood = I have read this and want to encrypt the brain
ui-brain-encrypt-working = Encrypting… Keep this page open.
ui-brain-encrypted-done = The brain is encrypted.
ui-encryption = Encrypted brains
ui-encryption-hint = Encrypted brains open with a key made from your password when you sign in. The recovery key opens them if you ever reset your password.
ui-encryption-session = This session
ui-encryption-unlocked = Opens your encrypted brains
ui-encryption-locked = Cannot open encrypted brains: sign out and sign in again with your password
ui-encryption-brains = Encrypted brains you can open
ui-recovery-key = Recovery key
ui-recovery-key-saved = Saved
ui-recovery-key-missing = Not saved yet
ui-recovery-key-new = Make a new recovery key
ui-recovery-title = Your recovery key
ui-recovery-intro = Your recovery key is the only way to keep your encrypted brains if you forget your password. Type your password to see it.
ui-recovery-show = Show my recovery key
ui-recovery-warning = Write this key down or store it in a password manager. It is shown only once, and replaces any earlier one. Without it, a password reset loses your encrypted brains for good.
ui-recovery-saved = I have saved my recovery key somewhere safe
ui-recovery-done = Your recovery key is saved.
ui-reset-encrypted-warning = This account has { $n } encrypted brain(s). Their key is protected by your password: to keep them, enter your recovery key. Without it they are lost to this account for good; another member who still holds the key can share them with you again.
ui-reset-recovery-hint = The key you saved when you created your first encrypted brain.
ui-reset-forfeit = I do not have my recovery key and accept losing access to my encrypted brains
ui-admin-brain-encryption = Encrypted brains
ui-admin-brain-encryption-off = Not offered
ui-admin-brain-encryption-optional = Offered when a brain is created
ui-admin-brain-encryption-default = Offered and ticked by default
ui-admin-brain-encryption-hint = An encrypted brain can only be read by its members: not by administrators, and not from the disk or a backup. Someone who loses both their password and their recovery key loses their encrypted brains.

ui-device-disconnect-keeps = The space stays in the app, with its notes on this device: only the same account can sign in to it again. To take it off this device, remove the space.
ui-spaces = Spaces
ui-spaces-hint = A space is an account on a server, or this device alone. Each one keeps its brains in a folder of its own and syncs on its own.
ui-space-add = Add a space…
ui-space-add-title = Add a space
ui-space-add-explain = A space is an account on a server, or this device alone. The new one comes next to the spaces you already have: they stay as they are, and each one syncs on its own.
ui-space-add-brains = Its brains go in a folder of their own inside your notes folder. Nothing goes from one space to another unless you ask: a brain can be copied to another space from the list of brains.
ui-space-remove = Remove this space…
ui-space-remove-short = Remove…
ui-space-remove-title = Remove “{ $space }” from this device?
ui-space-remove-files = No note is deleted. The folders of its brains are moved, as they are, to a folder named “{ $space } (removed …)”, with the date, inside your notes folder ({ $folder }). The app never touches that folder again: keep it, or delete it yourself.
ui-space-remove-server = The app signs out of the server and stops syncing this space. Nothing changes on the server: add the space again and its brains are downloaded again.
ui-space-remove-local = This space exists on this device only. The version history of its brains and the access given to AI assistants are not kept; the notes themselves are, in that folder.
ui-space-remove-pending = Changes not sent to the server yet: { $count }. They stay in the files that are moved aside, and nowhere else.
ui-space-current = Space: { $space }
ui-space-shown = Shown
ui-space-open = Switch
ui-space-status-local = On this device only
ui-space-status-signed-out = Signed out
ui-space-status-offline = Offline
ui-space-status-error = Sync error
ui-space-status-syncing = Syncing…
ui-space-status-synced = Up to date
ui-space-again-title = Sign in again to { $space }
ui-space-again-explain = The notes of this space on this device belong to { $account }: only that account can sign in here again. Until then they are not synced.
ui-space-again-other = To use another account or another server, add a space. To take this one off the device, remove it.
ui-switch-to-space = Switch to the space “{ $space }”
ui-settings-scope-space = These settings belong to the space { $space }.
ui-settings-scope-device = These settings belong to this device, whatever the space.
ui-brain-copy = Copy to another space…
ui-brain-copy-title = Copy “{ $brain }” to another space
ui-brain-copy-to = To the space
ui-brain-copy-explain = A new brain is created in that space and every file of this one is copied to it. The brain stays here, unchanged: from then on they are two separate brains.
ui-brain-copy-history = The version history is not copied: the history of the copy starts now. Neither are the people the brain is shared with, nor empty folders.
ui-brain-copy-checks = The space must be able to take it (the right to create brains, quotas): if it cannot, nothing is changed. The copy goes on if the app is closed in the meantime, and every file is verified before it is said to be done.
ui-brain-copy-move = Then remove the brain from this space
ui-brain-copy-move-explain = Once every file is verified in the other space, this brain leaves this space, with its version history. Its folder is not deleted: it is moved aside, inside your notes folder.
ui-brain-copy-only = A brain kept on a server is only ever copied from here. Once you have checked the copy, delete the original yourself if you no longer want it.
ui-brain-copy-no-space = There is no other space to copy to. Add a space first.
ui-brain-copy-submit = Copy
ui-brain-copy-submit-move = Move
ui-move-copying = Copying “{ $brain }” to { $space }…
ui-move-uploading = Sending “{ $brain }” to { $space }…
ui-move-done = “{ $brain }” was copied to { $space }.
ui-move-done-moved = “{ $brain }” was moved to { $space }.
ui-move-done-hint = Every file was verified.
ui-move-failed = “{ $brain }” could not be copied to { $space }.

# --- Soft forgetting ---
ui-archive = Archive
ui-archived = Archived
ui-restore = Restore
ui-restore-note = Restore from the archive
ui-archived-show = Show archived notes
ui-archived-hide = Hide archived notes
ui-note-archived = This note is archived. It stays here, but search and the graph leave it out.
ui-toast-archived = { $n ->
    [one] Note archived. Nothing was deleted.
   *[other] { $n } notes archived. Nothing was deleted.
}
ui-toast-restored = { $n ->
    [one] Note restored.
   *[other] { $n } notes restored.
}
ui-supersede = Replaced by…
ui-supersede-title = Which note replaces “{ $name }”?
ui-supersede-hint = The old note stays here. Search leaves it out, and whoever opens it is pointed to the new one.
ui-supersede-none = No other note.
ui-supersede-confirm = Mark as replaced
ui-toast-superseded = Marked as replaced.
ui-superseded-by = This note was replaced by
ui-superseded-by-missing = This note was replaced by “{ $name }”, which is not here.
ui-filter-notes = Filter notes
ui-archived-passage = Archived passage
ui-archive-selection = Archive the selected lines, or restore them (on a heading: its whole section)
ui-passage-archived = Passage archived. It stays in the note.
ui-passage-restored = Passage restored.
ui-search-include-archived = Include archived notes and passages
ui-search-in-folder = Search in this folder
ui-search-folder-idle = Full-text search in the folder “{ $folder }”.
ui-search-folder-chip = Search limited to the folder “{ $folder }”
ui-search-folder-clear = Search the whole brain
ui-graph-include-archived = Archived notes
ui-graph-include-archived-hint = Also show archived notes and their links
ui-to-sort = To sort
ui-to-sort-hint = Notes that nobody modified or opened for { $days } days. Archive what is no longer current: nothing is deleted, and nothing is archived for you.
ui-to-sort-hint-encrypted = Notes that nobody modified for { $days } days. This brain is encrypted, so Memex does not record which notes are opened. Archive what is no longer current: nothing is deleted.
ui-to-sort-none = Nothing to sort.
ui-to-sort-pick = Select “{ $name }”
ui-to-sort-modified = modified { $when }
ui-to-sort-read = opened { $when } ({ $n }×)
ui-to-sort-never-read = no recorded opening
ui-to-sort-count = { $n ->
    [one] 1 note
   *[other] { $n } notes
} · { $picked } selected
ui-to-sort-more = { $n ->
    [one] And 1 more.
   *[other] And { $n } more.
}
ui-select-all = Select all
ui-archive-selected = Archive the selection ({ $n })
ui-pin = Pin
ui-unpin = Unpin
ui-pinned = Pinned
ui-pinned-hint = Pinned: never proposed for sorting, and not archived until someone unpins it.
ui-toast-pinned = Note pinned. It will not be proposed for sorting or archived.
ui-toast-unpinned = Note unpinned.
ui-via-api = API key
ui-login-link-ready = Continue to sign in.
ui-login-link-continue = Continue
ui-api-keys = API keys
ui-api-keys-explain = A key lets a program use the Memex API as you, within the actions and the folders you choose. It never does more than you can do yourself, and stops working if you revoke it.
ui-api-keys-none = No API key yet.
ui-api-key-new = New API key
ui-api-key-name = Name
ui-api-key-scopes = What the key may do
ui-api-key-folders = Folders
ui-api-key-folders-hint = Where the key may read or write notes. Leave the folder empty for a whole brain. Encrypted brains cannot be opened with a key.
ui-api-key-folder-placeholder = Folder (empty: whole brain)
ui-api-key-add-folder = Add folder
ui-api-key-create = Create key
ui-api-key-made = Copy this key now: it will not be shown again.
ui-api-key-revoke-confirm = Revoke the key “{ $name }”? Programs that use it stop working at once.
ui-api-key-revoked = Key revoked
ui-scope-notes-read = read notes in the folders below
ui-scope-notes-write = read and write notes in the folders below
ui-scope-invitations-create = invite people
ui-scope-login-links-create = sign in the people it invited (administrators only)
ui-scope-webhooks-manage = manage webhooks
ui-scope-other = other
ui-not-in-frame = This page cannot be used inside another site.
ui-not-in-frame-open = Open Memex

# --- Import of existing notes ---
ui-import = Import notes…
ui-import-here = Import here…
ui-import-title = Import existing notes
ui-import-intro = Bring in an Obsidian vault, a folder of Markdown files or a Notion export. The original is only read: nothing in it is changed or moved.
ui-import-to = Import into
ui-import-to-new = A new brain, named after the folder or the archive
ui-import-to-here = “{ $folder }”, in a new folder named after the source
ui-import-choose-folder = Choose a folder…
ui-import-choose-zip = Choose a .zip file…
ui-import-drop = You can also drop a .zip file here.
ui-import-path = Folder on this computer
ui-import-path-hint = The full path of a folder, or of a .zip file.
ui-import-selected-folder = { $n ->
        [one] “{ $name }”: { $n } file
       *[other] “{ $name }”: { $n } files
    }
ui-import-selected-zip = “{ $name }” ({ $size } MB)
ui-import-limits = At most 50,000 files and 2 GB in all, 50 MB per file. Hidden files and folders (.obsidian, .git, .trash…) are left out, and nothing that already exists is replaced.
ui-import-start = Import
ui-import-sending = Sending the files: { $done } of { $total }
ui-import-sending-zip = Sending the archive…
ui-import-writing = Importing: { $done } of { $total }
ui-import-preparing = Reading the source…
ui-import-keep-open = Keep this window open until the import is over.
ui-import-done = { $n ->
        [one] { $n } file imported into “{ $brain }”.
       *[other] { $n } files imported into “{ $brain }”.
    }
ui-import-failed = The import stopped: { $reason }
ui-import-partial = What was imported before that stays in the brain.
ui-import-renamed = { $n ->
        [one] { $n } file imported under another name
       *[other] { $n } files imported under another name
    }
ui-import-renamed-why = Names cannot hold : ? * " < > | or end with a dot: these characters became “-”, and two files never get the same name.
ui-import-skipped = { $n ->
        [one] { $n } file left out
       *[other] { $n } files left out
    }
ui-import-links-rewritten = { $n ->
        [one] { $n } link now points to the new name of its note.
       *[other] { $n } links now point to the new names of their notes.
    }
ui-import-links-left = { $n ->
        [one] { $n } link to a renamed note could not be rewritten with certainty and was left as written, in:
       *[other] { $n } links to renamed notes could not be rewritten with certainty and were left as written, in:
    }
ui-import-notion = This is a Notion export: the identifiers at the end of the names were removed, and the links follow.
ui-import-truncated = Only the first items of each list are shown.
ui-import-open = Open
ui-import-reason-hidden = hidden files and folders
ui-import-reason-system = files of the system or of an editor
ui-import-reason-unsafe-path = a path that leaves the imported folder
ui-import-reason-symlink = a symbolic link
ui-import-reason-encrypted = protected by a password
ui-import-reason-too-large = over 50 MB
ui-import-reason-invalid-name = no valid name could be made
ui-import-reason-exists = this name is already taken in the brain
ui-import-reason-identical = already in the brain, identical
ui-import-reason-forbidden = you cannot write there
ui-import-reason-unreadable = could not be read
ui-import-reason-not-received = was not sent
ui-import-reason-other = left out
