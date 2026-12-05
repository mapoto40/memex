# Desktop app

The desktop app keeps the brains you can see on a Memex server as ordinary
folders on your computer, in step with the server, and shows them in the
same interface as the web app — online or not.

This document describes its headless core, the `memex-desktop` crate. The
window, tray icon and installer (the *shell*) are a thin layer on top of it.

## Architecture

The app is a **local, single-user Memex instance plus a sync engine**.

```
 window ──HTTP──▶ local API front (127.0.0.1, per-launch secret)
                    │
                    ├─ content ─────────▶ local instance (memex-api + memex-service)
                    │                         │ reads and writes
                    │                         ▼
                    │                    ~/Memex/<brain>/ …        ◀── Obsidian, any editor
                    │                         ▲ pull / push
                    ├─ desktop/* ───────▶ sync engine (memex-sync) ◀─▶ remote server
                    │
                    └─ accounts, rights, administration ─────────────▶ remote server
```

- **Local instance.** The real stack (`memex-service` + `memex-api`) runs
  over a local data folder. The web interface is served by it unchanged,
  so the tree, notes, search, graph, backlinks and history work offline.
- **Sync engine.** For each brain the account can see on the server, a
  replica folder is kept in step using the [sync protocol](sync-protocol.md).
  What a pass brings from the server is recorded in the local instance
  with the author, interface (`web`, `mcp`, `sync`…), AI client and time it
  has on the server, so the local history reads like the server's. Edits
  made in the interface land in the same folder and are pushed by the next
  pass. Files edited directly on disk are picked up by a file watcher and
  recorded locally as made via `external`.
- **Local API front.** The only thing that listens on the network. It
  guards access, signs the single local user in implicitly, relays
  everything that concerns the server rather than note content, and exposes
  the `desktop` endpoints.

The local account mirrors the remote one: same id, name, e-mail, language
and role. Its rights on each replica are the server's, folder by folder
(see *Read-only folders*). There is no local password and no login form.

### Local mode

The same local instance can run with no server at all
([apps.md](apps.md), *Local mode*). There is then no sync engine and no
remote server: the front answers everything itself.

- **Storage.** Brains are created by the local instance in the replicas
  folder, `<folder>/<slug>`, with history, index and database in
  `app_data_dir` as for replicas. There is no second storage path.
- **Identity.** A generated local user (role `member`, no e-mail
  address, allowed to create brains) owns every brain. Its name and
  language are the only profile.
- **External edits.** With no sync pass to notice them, a watcher
  (`memex-desktop/src/local.rs`) reconciles each brain with its folder:
  on file events (debounced), at startup, and on the safety poll, which
  first compares names, sizes and timestamps so that an idle folder costs
  one directory walk. Changes are recorded as made via `external`.
- **Deleting a brain** retires it like a replica the account lost: the
  folder goes to `.memex-orphaned/<slug>-<timestamp>/`, the history and
  the index are dropped.
- **Connecting** hands the brains to the account (*Adoption* below).
- **Starting Local mode after an account was used** quarantines the
  replicas that account left, as for another account.

### Adoption of local brains

`POST desktop/connect` from Local mode:

1. signs in, then asks the server whether the account may create brains
   (`GET /me`) and whether its quotas take the number and total size of
   the local brains (`GET /me/usage`). A refusal closes the session just
   opened and changes nothing (`error-adopt-not-allowed`,
   `error-adopt-quota-brains`, `error-adopt-quota-storage`);
2. creates one brain per local brain (`POST /brains`). If one fails, the
   brains already created are deleted and the session is closed;
3. writes `desktop.json` with the connection and a journal (`adopting`:
   local id and slug, remote id and slug, name);
4. for each entry: moves the folder to `.memex-adopt-<remote id>` and
   detaches the local brain (its history and index go); once every
   folder is aside, the local user becomes the account; then each folder
   is moved to the remote slug, attached as the replica of the remote
   brain and reconciled. A folder already at that place and holding files
   is quarantined first, never merged;
5. clears the journal and starts the sync engine, which uploads the
   files as local additions.

Steps 4 and 5 are idempotent and are run again at startup while the
journal is not empty; until then nothing is synced. Connecting as
another account while a journal exists is refused
(`error-adopt-unfinished`). A stop between steps 2 and 3 leaves empty
brains on the server and the device in Local mode, untouched.

### What the shell calls

```rust
pub struct DesktopConfig {
    pub app_data_dir: PathBuf,       // internals (see "Where data lives")
    pub default_brains_dir: PathBuf, // replicas, unless the user chose another folder
    pub allow_insecure: bool,        // accept plain http to non-local servers
    pub secret_store: SecretStoreKind, // Keychain | File
    pub app_version: String,
    pub hosted_url: String,          // the official instance; OFFICIAL_INSTANCE_URL outside tests
}

impl Desktop {
    pub async fn start(config: DesktopConfig) -> anyhow::Result<Desktop>;
    pub fn entry_url(&self) -> String;       // http://127.0.0.1:<port>/desktop/enter?secret=…
    pub fn local_addr(&self) -> SocketAddr;
    pub fn state(&self) -> DesktopState;     // same shape as GET /api/v1/desktop/state
    pub fn subscribe(&self) -> watch::Receiver<DesktopState>;
    pub async fn sync_now(&self);
    pub async fn shutdown(self);
}
```

The shell opens its window on `entry_url()` and uses `subscribe()` for the
tray icon (`DesktopState.language` tells it which language to use for its
own texts). Everything else goes through the local HTTP API, like the web
interface.

`/desktop/enter` accepts an optional `next` parameter, a path of the app
(`/b/agency/Notes/plan.md`) to land on instead of `/`; anything that is not
a same-origin path (`//host`, a full URL) is ignored. **This must be the
window's first navigation, started by the shell itself**: the cookie is
`SameSite=Strict`, so a navigation started from another page (a link, a
redirect from another site) would not carry it afterwards.

To run the core without a window (tests of the interface, debugging):

```sh
cargo run -p memex-desktop --example desktop-headless -- <app-data-dir> <brains-dir> [--allow-insecure] [--hosted-url <address>]
```

It prints the entry URL and runs until interrupted. `--hosted-url` puts
another address in place of the official instance, so that tests never
depend on it.

## Local API

### Routing

Under `/api/v1`:

| Request | Answered by |
|---|---|
| `GET /status` | local instance; adds `"desktop": true`, `"connected"` and `"local"` (Local mode); `setup_required` is always `false` |
| `GET /me` | local instance |
| `GET /brains`, `GET /brains/{b}` | local instance |
| `/brains/{b}/tree`, `/files/…`, `/move`, `/folders`, `/history/…`, `/links/…`, `/search`, `/graph`, `/changes` | local instance |
| `GET /events` (WebSocket) | the front: local events plus `sync_state` |
| `/desktop/…` | the front (see below) |
| `PATCH /me`, `DELETE /me`, `/me/password`, `/me/authorizations…`, `/me/notifications` | remote server |
| `POST /brains`, `PATCH`/`DELETE /brains/{b}`, `/brains/{b}/grants…` | remote server |
| `/users…`, `/invitations…`, `/invite/…`, `/password-reset…`, `/admin/…`, `/oauth/…` | remote server |
| `/auth/…`, `/sync/…` | nobody (404): signing in and out is `desktop/connect` and `desktop/disconnect` |

In Local mode nothing is relayed:

| Request | Answered by |
|---|---|
| `POST /brains`, `PATCH /brains/{b}`, `GET /brains/{b}/export`, `GET /me/usage` | local instance |
| `PATCH /me` (`name`, `locale`) | the front: updates the identity of the device |
| `DELETE /brains/{b}` | the front: retires the brain to the quarantine |
| everything else relayed to a server when connected | nobody: 409 `error-local-mode` |

Outside `/api/v1`, the interface's own files are served locally; `/mcp`,
`/.well-known/…` and the OAuth protocol endpoints (`/oauth/token`,
`/oauth/register`, `/oauth/revoke`) answer 404 — AI clients connect to the
server, not to a desktop. That holds in Local mode too: no AI client can
connect to a device without a server ([apps.md](apps.md) lists what it
would take).

Requests relayed to the remote server carry the user's app token. When the
server cannot be reached they answer **503** with error code
`error-network`; before a connection exists, 409 `error-not-connected`.
After a successful change to brains, rights or the profile, the answer
waits (up to 10 s) for the local instance to catch up, so the page can
refetch at once. After a password change the server issues a new session
for the device; it replaces the app token and never reaches the page.
After `DELETE /me` (the user deletes their account, with their password)
the app disconnects; the replicas stay on disk until the user removes
them.

### Desktop endpoints

All under `/api/v1/desktop/`. Errors use the usual
`{"error": {"kind", "code", "message"}}` shape.

- `GET state`

  ```json
  { "desktop": true, "connected": true, "server_url": "https://memex.example.org",
    "mode": "self_hosted", "hosted_url": "https://app.openmemex.dev",
    "user": { "name": "Ada", "email": "ada@example.org" },
    "local_folder": "/home/ada/Memex", "version": "0.1.0", "language": "en",
    "sync": { "status": "idle", "last_sync": 1764771234, "error": null,
      "brains": [ { "id": "…", "slug": "agency", "name": "Agency", "level": "editor",
                    "status": "idle", "pending": 0, "last_sync": 1764771234, "error": null,
                    "conflicts": [ { "path": "plan.md",
                                     "conflict_path": "plan (conflict Ada 2026-12-03 1432).md",
                                     "kind": "conflict" } ] } ] } }
  ```

  `hosted_url` is the official instance, offered as "Hosted by
  OpenMemex". `mode` is `hosted` when `server_url` is that instance (same
  scheme, host and port), `self_hosted` for any other server, `local` in
  Local mode, `null` while the app is neither connected nor in Local
  mode. For a server it is derived from the address, not stored. In
  Local mode `connected` is `false`, `server_url` is `null`, `user` has
  an empty `email`, and `sync.brains` is empty.

  `status` is `idle`, `syncing`, `offline` or `error`. `pending` counts
  local changes the server does not have yet. `level` is the account's
  level on the root of the brain. `conflicts[].kind` is `conflict` (an
  ordinary file in the brain), `rejected` or `orphaned` (a file in the
  quarantine folder, `conflict_path` then starts with `.memex-orphaned/`
  and is relative to `local_folder`). An entry disappears when the copy is
  deleted or moved. `error` holds an error code; `error-unauthorized` means
  the server closed the session and the user must connect again.

- `POST connect` with `{ "mode"?, "server_url"?, "method", "email",
  "password", "name"?, "invitation"?, "setup_key"? }` → state.
  `mode` is `hosted` (the official instance: `server_url` is ignored, the
  address comes from the app) or `self_hosted` (the default: the address
  in `server_url`). With `"mode": "local"` nothing else is needed:
  `name` (default "Local") and `locale` (`en`, `fr`) describe the
  identity of the device, no server is contacted and the app enters
  Local mode. Called from Local mode with a server mode, it hands the
  local brains to the account (see *Adoption of local brains*).
  `method` is `password` (sign in), `invitation` (accept the invitation —
  `invitation` is the token or the whole link — then sign in) or
  `setup_key` (create the first administrator of a fresh server, then sign
  in). The address is checked first (`GET /api/v1/status`, which
  must answer within twice the connection timeout: 20 s). Without a
  scheme `https://` is assumed; for an address on the local machine or
  network plain `http://` is tried next. Plain HTTP to any other host is
  refused unless `allow_insecure` is set. Error codes: `error-server-url-invalid`,
  `error-server-insecure`, `error-server-unreachable`, `error-server-tls`,
  `error-server-not-memex`, `error-already-connected`, the adoption codes
  (`error-adopt-not-allowed`, `error-adopt-quota-brains`,
  `error-adopt-quota-storage`, `error-adopt-unfinished`), or the server's
  own (`error-credentials`, …).
- `POST disconnect` with `{ "remove_local_data": bool }` → state. Closes
  the session on the server (best effort) and forgets the token. Replicas
  are deleted only when `remove_local_data` is `true`; that includes
  changes not yet synced, so the interface should show `pending` first.
  Refused in Local mode (409 `error-local-mode`): there is no session to
  close, and the notes exist nowhere else.
- `POST sync` and the sync status mean nothing in Local mode: the pass
  has no brain to visit.
- `POST sync` → state, after a pass on every brain (at most 60 s).
- `POST open-folder` with `{ "brain"? }` → `{ "path" }`. The shell reveals
  the folder; the core only says where it is.
- `POST settings` with `{ "local_folder"? }` → state. Moves every replica
  (and the quarantine) to another folder: syncing stops, no local request
  is served during the move, a move that fails half-way is undone.

### Events

`GET /api/v1/events` carries the local instance's events (`changed`,
`scope_changed`, `brains_changed`, `resync`) and, whenever the sync state
changes — and once on connection —
`{"type": "sync_state", "sync": {…same shape as in state…}}`.

## Security of the local API

A web server on `127.0.0.1` is reachable by every program on the machine
and, indirectly, by every web page open in a browser. Three checks, in
this order, on every request:

1. **Host.** The `Host` header must be exactly `127.0.0.1:<port>` or
   `localhost:<port>`. A page whose domain was re-pointed at 127.0.0.1
   (DNS rebinding) still sends its own name and is refused (403).
2. **Secret.** A 256-bit random value generated at each launch. The shell
   opens `GET /desktop/enter?secret=…`, which sets it as an `HttpOnly`,
   `SameSite=Strict` cookie and redirects to `/`. Any request without it
   gets 401 — including the interface's files and `/health`. The comparison
   is constant-time. The secret only lives in memory.
3. **Origin.** A request that changes state, or opens the event stream,
   and carries an `Origin` other than the app's own is refused (403), on
   top of what `SameSite=Strict` already blocks.

Behind these checks the request is handed to the local instance as the
local user: `Authorization`, `Cookie` and `Origin` sent by the page are
dropped and the local session is added server-side. The page never sees
the app token, the local session or the launch secret.

The port is ephemeral and bound to 127.0.0.1 only.

Not covered: another program running as the same user can read the app's
files (replicas, database, and the token when the file store is used).
Cookies are not isolated by port: do not load other `127.0.0.1` pages in
the app's window.

### Credentials

The app token (`mxs_…`) is the only credential kept. `SecretStore` has two
implementations: the OS keychain (cargo feature `keychain`, enabled by the
shell; falls back to the file when no keychain is available) and a file
`credentials` in the application data folder with mode `0600`. The token
is never logged and never written to `desktop.json`.

## Where data lives

The shell chooses both folders. Internals go to the OS application-data
directory of the app, a folder named after the app's identifier (for
example `io.github.mlafraise.memex`) under the per-OS base path:

| | Base of `app_data_dir` | Replicas (`default_brains_dir`) |
|---|---|---|
| Linux | `$XDG_DATA_HOME` (`~/.local/share`) | `~/Memex` |
| macOS | `~/Library/Application Support` | `~/Memex` |
| Windows | `%APPDATA%` | `%USERPROFILE%\Memex` |

Inside `app_data_dir`:

- `data/` — the local instance: `memex.db`, `history/` (one git
  repository per brain), `index/` (search), `trash/`;
- `sync/` — one state file per brain (`<brain id>.json`: cursor, scope,
  agreed hashes, hash cache, pending notes) and `brains.json`;
- `desktop.json` — server address, account, chosen folder, device id;
  `local` in Local mode, and `adopting` while local brains are being
  handed to a server;
- `credentials` — the app token, when the keychain is not used.

Inside the replicas folder: one folder per brain, named after its slug, and
`.memex-orphaned/` (the quarantine). Everything in `app_data_dir` can be
rebuilt from the server and the replicas; the replicas are plain files.
In Local mode there is no server to rebuild from: the notes are the
files, and the history in `data/history/` exists only there.

## Sync behaviour

A pass on a brain runs at startup, when the server's event stream reports
a change (`changed`, `scope_changed`, `brains_changed`, `resync`), about
one second after files change on disk, right after an edit made in the
interface, every 60 seconds as a safety net, and on demand. Triggers are
coalesced; a brain never runs two passes at once.

- **Offline.** A network failure is a state, not an error: `status`
  becomes `offline`, local edits are counted in `pending` and indexed
  locally, and the engine retries with exponential backoff (1 s doubling to
  60 s). A pass runs as soon as the event stream reconnects. Edits made
  offline are pushed with the hash of the version they started from, so the
  server fast-forwards, merges or keeps both, exactly as described in the
  protocol.
- **Conflicts.** Disjoint Markdown edits are merged (3-way). Overlapping
  edits and non-Markdown files produce a conflict copy
  (`name (conflict <user> <date>).ext`), an ordinary file that syncs to
  every device. Every device lists it in `conflicts` — the list is derived
  from the files named like conflict copies, plus what pushes reported, so
  it survives a restart — until the copy is deleted or renamed. A delete
  never wins over an edit.
- **Renames.** A file or folder renamed locally is sent as a move
  (`POST /brains/{b}/move`): one history, no upload. It is detected when a
  synced path vanished and a new file with the same content appeared in the
  same pass; a whole folder goes as one move when everything in it moved
  together. If the server refuses the move, delete + put is used. A rename
  made elsewhere is applied as a local move when the content matches; if
  the local file holds unsynced edits, they move along and are pushed to
  the new name.
- **Read-only folders.** Each snapshot carries the account's level on
  every folder where it changes; the local account gets exactly those
  rights, so the interface does not offer, and the local API refuses (403),
  what the server would refuse. A file edited directly on disk in a
  read-only folder is rolled back: the refused content is kept in the
  quarantine as `name (rejected <date>).ext`, the file returns to the
  server's version, and the brain's `conflicts` lists it with kind
  `rejected`.
- **Rights withdrawn.** When the account's rights change the replica takes
  a snapshot. Files that are no longer visible are deleted if they were
  unmodified; a file with unsynced edits is moved to the quarantine and
  listed with kind `orphaned`. A brain that disappears entirely is removed;
  if it held anything the server never received, the whole folder is moved
  to the quarantine as `<slug>-<timestamp>` instead. Rights given back
  bring the files back from the server.
- **Another account.** Connecting as a different account (or to another
  server) moves the replicas of the previous one to the quarantine: they
  are neither shown to, nor uploaded by, the new account. Brains made in
  Local mode are not replicas of anybody's brains and are adopted
  instead.

### The quarantine folder

`.memex-orphaned/`, next to the brain folders, receives every file that
had to leave a replica while holding content the server does not have:

- `.memex-orphaned/<slug>/…` — refused edits and files from withdrawn
  folders, at their original relative path;
- `.memex-orphaned/<slug>-<timestamp>/` — whole replicas, and brains
  deleted in Local mode.

It is never synced, never indexed and never emptied by the app.

### Files that are not synced

The same rules decide what the local instance shows: a file that never
syncs is not indexed, listed in the tree or recorded in the local history.

- anything the server refuses as a path: `.git`, `.memex`, `.trash`,
  names with control characters, a leading or trailing space, a trailing
  dot;
- `.DS_Store`, `Thumbs.db`;
- editor swap, lock and temporary files: `*.swp`, `~$*`, `.~lock.*`,
  `*.tmp`;
- `.obsidian/workspace*.json` (per-device window layout). The rest of
  `.obsidian/` syncs like any file;
- symbolic links (neither followed nor synced).

## Safety rules

The sync engine holds to these whatever the server, the network or the
user do; each has tests.

- A pull never deletes or overwrites a locally modified file. The check is
  repeated just before each replacement, against the size and timestamp
  seen by the scan.
- Nothing received from the server is written outside the replica: paths,
  brain ids and slugs are validated, symbolic links are not followed.
- An interrupted pass leaves a state from which the next one converges.
  State files are written whole, flushed and renamed. Dying after writing
  a file but before saving the state is harmless: the next pass finds the
  file already equal to the server's. A push whose answer was lost is
  repeated without creating a second conflict copy.
- A state file that is missing, empty or corrupt is "no state": the
  replica is compared with a snapshot. Files in step are recognised as
  such; files that are merely behind are updated.
- After convergence a pass is a no-op: two devices do not send each other
  the same change for ever.
- Connecting from Local mode never quarantines or deletes a local brain.
  Every refusal happens before a folder is touched; once folders move,
  the journal in `desktop.json` lets the next start finish the job.

## Limits

- Empty folders are not synced (folders exist through their files).
- The history recorded in Local mode is not uploaded when the device
  connects to a server; it is dropped with the local brain.
- Local mode has no MCP endpoint and no tunnel.
- 50 MB per file; larger files stay local and are reported
  (`error-too-large`).
- Files are not chunked or resumed; there is no end-to-end encryption.
- A file saved by another program in the instant between the engine's last
  check and its replacement can still be overwritten; the previous server
  version stays in history, the local one does not. This is the only
  such window: recording a change found on disk (reconciliation) never
  writes to the brain folder, it only adds the bytes it read to the
  history and the index. If the file changes again while it is being
  recorded, the recorded version is simply one step behind until the next
  pass.
- A conflict copy, a merge result or a file restored after a refused
  delete reaches the replica during the push; the local history shows
  those as `external` rather than under the server author's name.
- A file that exists only locally when its sync state is lost and that the
  server had deleted is uploaded again.
- On case-insensitive file systems, two server files whose names differ
  only by case cannot both exist locally; the second is not downloaded.
- Rights attached to a folder follow a local rename only when the whole
  folder is moved in one pass.
