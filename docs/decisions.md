# Decision log

Doubts met while building Memex, the option retained, and why. Newest entries
at the bottom of each section. Entries marked **OPEN** are assumptions waiting
for the maintainer's confirmation.

## Architecture

- **Service layer crate (`memex-service`).** The plan listed no crate for the
  code shared by REST, MCP and sync. Rather than letting `memex-api` own it,
  a dedicated synchronous crate holds every operation (authorize → vault →
  store → index → events). REST, MCP and sync are thin adapters, which is what
  guarantees they enforce the same rights.
- **Synchronous core, async edges.** Store, vault, search and service are
  plain blocking Rust; HTTP handlers call them through `spawn_blocking`.
  SQLite and the filesystem are blocking anyway, and tests need no runtime.
- **Git history lives outside the brain folder.** Each brain is a plain folder
  (`brains/<slug>/`, Obsidian-compatible) and its history is a bare repository
  in `history/<id>.git`. Trees are built directly with `gix` (no index, no
  working tree), one commit per change. The folder stays clean and nothing in
  it can be mistaken for a repository by other tools.
- **Content hash is BLAKE3; git object ids are only an internal pointer.**
  The `changes` table maps `(path, hash)` to the git blob, which is how the
  base version of a 3-way merge is read back.
- **Brain slug is immutable** and is the folder name on disk; the display name
  can change freely.
- **Web UI is built without Trunk.** `cargo xtask ui` runs
  `cargo build --target wasm32-unknown-unknown` then `wasm-bindgen`, so the
  only extra tool is `wasm-bindgen-cli`.
- **One i18n mechanism everywhere.** `memex-i18n` embeds the Fluent
  catalogues and is used by the UI (WASM), the CLI and notification templates,
  instead of `leptos-fluent` for the UI and something else for the rest. A unit
  test fails when a key is missing in a translation.

## Permissions

- **Grants are keyed by path** (validated). Moving or renaming a folder
  rewrites grants and OAuth caps in the same SQLite transaction.
- **A parent of a readable folder is listed but not readable.** A guest with
  access to `Clients/Martin` sees `Clients` as a folder containing only
  `Martin`.
- **Instance admins can read every brain.** They administer the server and
  could read the files on disk anyway; pretending otherwise would be
  misleading.
- **OAuth clients are capped at `editor`.** A delegated client can never
  change grants or delete a brain, even for an owner or admin.

## Open questions

(see the end of this file — appended as they come up)

## API and sessions

- **CSRF defence is `SameSite=Lax` + an `Origin` check**, not a token.
  State-changing requests authenticated by cookie must carry no `Origin` or
  our own. The WebSocket handshake is checked the same way.
- **Unreadable means missing.** A path the caller cannot read answers 404,
  never 403, across REST, MCP and sync, so folder names do not leak.
- **Files are never served as active content.** Notes and attachments come
  from the same origin as the app, so every file response carries a
  `sandbox` CSP, `nosniff`, and anything that is not a known-safe type is a
  download.
- **Admin key and setup link.** The key is single-use and stored hashed. If
  the server starts on an empty instance with no key at all (run without the
  installer), it creates one and logs the setup link.
- **Members cannot create brains by default** (`allow_member_brains` is off);
  an admin turns it on in the settings. **OPEN**: flip the default?
- **Deleting a brain moves it to `trash/`** in the data directory instead of
  destroying it. Emptying the trash is left to the administrator.

## OAuth and MCP

- **Opaque tokens, hashed at rest**, 1 h access / 30 days refresh with
  rotation. Reusing a refresh token or an authorization code revokes the
  whole consent.
- **Consent is per folder.** The screen lists top-level folders (plus the
  whole brain); what is ticked becomes a cap stored with the consent. The
  effective right is always min(user right, cap), evaluated at each request.
- **Client registration**: Client ID Metadata Documents first (fetched with
  SSRF guards and cached for an hour), Dynamic Client Registration as the
  fallback. Only public clients (`token_endpoint_auth_method: none`).
- **MCP is stateless and answers in plain JSON** (rmcp streamable HTTP with
  no session manager and `json_response`), because Cloudflare quick tunnels
  break SSE. Consequence: no server-initiated notifications.
- **A session cookie is not accepted on `/mcp`**; only OAuth access tokens.
- **Secret-bearing notifications never go to shared channels.** Invitation
  and password-reset messages are only sent to personal addresses, never to
  a team webhook.

## Sync

- **A scope fingerprint replaces "rights changed" bookkeeping.** Instead of
  logging synthetic events per user, every sync answer carries a hash of the
  caller's rights; when it changes the client takes a snapshot.
- **Empty folders are not synced** (they exist on the server's disk only).
- **Push content is base64 in JSON**, not chunked. Simple and enough for
  50 MB files; revisit with the desktop app.

## Process

- **Step order.** Search (step 7) was built before the service layer (step 4)
  because the latter depends on it; OAuth logic (step 8) landed with accounts
  (step 2) and its endpoints with the REST API. Notifications, backup and
  self-update were added to the plan after validation and have their own
  commits.
