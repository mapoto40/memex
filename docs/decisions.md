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
