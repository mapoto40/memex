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

## Security review (independent pass before the UI landed)

An adversarial review of the backend found two high-severity authorization
bugs and several smaller ones; all confirmed findings were fixed with
regression tests.

- **`LIKE` was case-insensitive** while paths are case-sensitive: moving or
  deleting `clients` could delete grants (including denials) under
  `Clients`. Fixed with `PRAGMA case_sensitive_like = ON`.
- **Denials are never dropped by a folder move or delete.** `none` grants
  are copied to the destination and kept at the source, and a grant already
  present at a destination is never overwritten. Otherwise the history of
  the old path became readable.
- **The past of a path is for its current readers only if a file still
  lives there**; otherwise for owners. Rights are attached to paths, so the
  history of a vacated path must not be served to whoever can read that
  location today.
- **A link to an unreadable note is reported exactly like a broken link**,
  so links cannot be used to probe which hidden notes exist.
- **Folder move/delete is refused when the caller has a narrower right
  anywhere below**, whether or not that sub-folder holds files.
- **Invitations are re-validated when accepted**: the author must still
  exist, be enabled and still own each folder; disabling or deleting a user
  revokes their invitations.
- **The event stream re-authenticates on every event** and closes when the
  session ends.
- **Consent errors never redirect automatically** (anyone can register a
  client; an automatic error redirect is an open redirector). The page shows
  the error and offers an explicit "return to the application" link.
- **Rate-limit keys only come from the right-most `X-Forwarded-For`** entry
  (behind a trusted proxy) or the socket address. Per-account login limits
  count failures only.
- **Origin check compares the scheme too**; changing the account e-mail
  needs the current password; a password reset revokes AI connections.
- Accepted as is (documented in `docs/security.md`): a sub-folder owner can
  deny the folder to the brain owner; `seq` reveals the volume of hidden
  activity; moving a folder out from under a denied ancestor declassifies
  it (inherent to path-keyed rights — only someone who can write both sides
  can do it).

## Web UI

- **Routes are matched by the app itself** rather than by `leptos_router`'s
  `<Routes>`: note paths contain arbitrary file names and the consent screen
  must keep its query string intact across the login step.
- **The CodeMirror bundle is committed** (`crates/memex-ui/static/editor.js`)
  so building Memex needs no Node toolchain; `docs/ui.md` explains how to
  rebuild it.
- **The reading view never injects note HTML.** Raw HTML in Markdown is
  escaped; only http(s), mailto and in-brain links are allowed.
- **PDFs open in a new tab** instead of inline: file responses are sandboxed
  and cannot be framed, which is what keeps uploaded files from running
  script on the app's origin.
- **Presence is inferred from real changes** ("Claude is writing…" appears
  when another author changed the note in the last minute); there is no
  separate presence protocol in V0.

## Verification

What was run for real, and what could only be simulated in the build
environment (no systemd, no Docker, no public DNS, proxied network):

- Real: the whole test suite; the browser suite in English and French; the
  MCP flow with the official MCP TypeScript SDK; a one-command install in IP
  mode and behind a real nginx on Ubuntu 24.04 (without systemd); backup;
  quick-tunnel URL detection with a stand-in `cloudflared`; a static musl
  release build.
- Simulated only: the systemd unit and service restarts, certbot, Apache
  (templates and command sequence tested, not loaded), a real `cloudflared`,
  real Let's Encrypt issuance, a real signed self-update from GitHub, the
  release workflow, and connecting the actual Claude apps.

## Open questions for the maintainer

1. Members cannot create brains unless an admin enables it. Keep off by default?
2. Instance admins can read every brain. Acceptable, or should "private from
   admins" exist (it would need encryption to be honest)?
3. The self-update public key is a placeholder: generate the minisign key
   pair and set the GitHub secrets (see `docs/release.md`) before the first
   release; until then updates are refused.
4. The binary lives in `<data_dir>/bin` so the service can update itself.
   The alternative (root-owned binary, updates only through `memex update`)
   is safer against a compromised service; which default do you prefer?
5. Quick tunnels change URL at every restart, which disconnects MCP clients.
   Is that acceptable for the default tunnel mode, given it needs no account?

## Licence and contributions (decided by the maintainer)

- **Licence: Functional Source License, `FSL-1.1-ALv2`**, replacing the
  AGPL-3.0 of the first plan. Memex is source-available: free to use,
  modify and self-host, not to be offered as a competing product or
  service; each version becomes Apache 2.0 two years after its release.
- **Contributions require a CLA** (`CLA.md`) that lets the maintainer
  relicense them, including under commercial terms. Signatures are collected
  by the CLA Assistant GitHub Action on the `cla-signatures` branch. The
  agreement text was drafted for this project and has not been reviewed by a
  lawyer.
- **Workflow**: work happens on a branch and reaches `main` through a pull
  request; nothing is pushed to `main` directly.
- **Repository object format is SHA-256**, as required by the hosting
  remote.
