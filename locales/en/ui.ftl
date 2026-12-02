## Web UI strings. Keys are identical in every language (cargo xtask i18n-check).
## English is the reference catalogue.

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
ui-version-banner = Version of { $when } by { $who } ({ $ago })
ui-version-banner-plain = You are looking at an earlier version.
ui-version-restore = Restore this version
ui-version-back = Back to the current version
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
ui-audit-hint = Who did what on this instance: sign-ins, sharing, administration.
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
