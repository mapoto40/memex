# Connecting AIs over MCP

Memex speaks the [Model Context Protocol](https://modelcontextprotocol.io). An AI such as
Claude can connect to your instance and read, search and edit notes **on behalf of one
user, with exactly the rights that user chose to give it**.

## The endpoint

```
https://<host>/mcp
```

- Transport: MCP *streamable HTTP*. The client sends JSON-RPC in `POST` requests.
- Authentication: OAuth 2.1 bearer tokens (`Authorization: Bearer …`). Clients discover
  the authorization server by themselves: an unauthenticated request gets a `401` with
  `WWW-Authenticate: Bearer resource_metadata="https://<host>/.well-known/oauth-protected-resource"`.
  You never copy a token by hand.
- Use the URL without a trailing slash.

## Connecting a client

In every case the flow is the same: you give the client the URL, it opens a browser window
on your Memex instance, you sign in and land on the **consent screen**. There you tick the
brains and folders the AI may see, choose for each whether it may only read or also edit,
and approve.

### Claude (claude.ai and Claude Desktop)

1. Open **Settings → Connectors → Add custom connector**.
2. Name it `Memex` and paste `https://<host>/mcp` as the URL.
3. Click **Connect**. The Memex consent screen opens: tick the folders, approve.
4. In a conversation, enable the connector from the tools menu.

The instance must be reachable from the internet for claude.ai (Anthropic's servers make
the requests, not your browser).

### Claude Code

```sh
claude mcp add --transport http memex https://<host>/mcp
```

Then run `/mcp` inside Claude Code and choose **Authenticate** to go through the consent
screen.

### Cursor

Add the server to `~/.cursor/mcp.json` (or `.cursor/mcp.json` in a project):

```json
{
  "mcpServers": {
    "memex": {
      "url": "https://<host>/mcp"
    }
  }
}
```

Cursor shows a **Needs login** button next to the server; it opens the consent screen.

### Other clients

Any client that supports streamable HTTP with OAuth works the same way. Clients limited to
stdio servers can go through a bridge such as `mcp-remote`.

## Tools

Every tool except `list_brains` and `create_brain` takes a `brain` argument: the brain id or its slug. Paths
are relative to the root of the brain and use `/` (for example `Clients/Martin/brief.md`).

| Tool | What it does |
|---|---|
| `list_brains` | Brains the AI can access: id, slug, name, its permission level, number of readable files. |
| `create_brain` | Creates a new, empty brain (`name`) owned by the user, and opens it to the AI with read and write access. Refused unless the user ticked **Can create new brains** on the consent screen. |
| `list_directory` | Folders and files under a folder (`path`, default: the root; `recursive`, default: false), with size, hash, last change and level. |
| `read_note` | Text of a note with its content hash, last modification time and author. |
| `write_note` | Creates a note or replaces its whole content. With `expected_hash` the write is refused if the note changed since it was read. |
| `edit_note` | Replaces an exact piece of text (`old_text` → `new_text`). The text must occur exactly once unless `replace_all` is set. |
| `append_note` | Adds text at the end of a note; creates the note if it does not exist. |
| `move_path` | Moves or renames a note or a folder. |
| `delete_path` | Deletes a note, or a folder and everything in it; returns the number of files deleted. |
| `create_folder` | Creates an empty folder. |
| `search` | Full-text search (`query`, `limit` default 10, at most 50): path, title and a plain-text excerpt. |
| `semantic_search` | Search by meaning rather than by exact words, across languages (`query`, `limit` default 10, at most 50): `results` with path, title, the most relevant passage (`excerpt`) and a similarity `score`. Only on instances where [semantic search](semantic-search.md) is enabled; elsewhere it answers with an error that tells the AI to use `search`. |
| `get_links` | Outgoing links, backlinks and unresolved wiki links of a note. |
| `recent_changes` | Latest changes in a brain (`limit` default 20): path, operation, author, interface, AI client, time (UTC). |

Results are small JSON objects. When something goes wrong (note not found, no permission,
conflict, no match for an edit…) the tool returns an error message the AI can read and
react to, for example by reading the note again.

Safeguards:

- `edit_note` and `append_note` only write if the note is still the version they read,
  and retry once otherwise, so a simultaneous edit by a human is never overwritten.
- `read_note` refuses binary files and notes larger than 1 MiB (the AI is told to use
  `search` instead).
- `semantic_search` runs entirely on the Memex server: the query and the notes are not
  sent to any embedding service.
- Deleted or overwritten notes stay in the brain's history and can be restored from the
  web interface.

## Permissions

- **Never more than the user.** An AI acts for the user who approved it. Whatever that user
  cannot see or change, the AI cannot either.
- **Per-folder caps chosen at consent.** On the consent screen the user ticks the brains
  and folders to share and picks *read* or *edit* for each. Everything else does not exist
  as far as the AI can tell: it is absent from listings and from the results of both
  search tools (it does not even influence their ranking), and reading it
  answers "not found", exactly like a path that really does not exist.
- **No administration.** A connected AI can never create or delete brains, nor change who
  has access to what, even when the user is an owner or an administrator.
- **Read-only connections.** If the connection was approved without write access, every
  writing tool answers with a permission error.
- **Everything is attributed.** Each change made by an AI is recorded in the history with
  the user's name, the interface (`mcp`) and the name of the AI client.
- **Revocation.** Open **Settings → Connected AIs** in Memex to see every connected client,
  what it may access and when it was last used, and to revoke it. Revocation is immediate:
  the next request of that client is refused.

## Stateless JSON responses and quick tunnels

The endpoint is deliberately simple on the wire:

- It is **stateless**: there is no `Mcp-Session-Id`, every request stands alone, and a tool
  call works without a prior `initialize` on the same connection. The server can restart at
  any time without clients noticing.
- Every `POST` is answered with one plain `application/json` body. The server never opens an
  SSE stream, and a `GET` on the endpoint answers `405 Method Not Allowed` (that is how a
  server tells MCP clients it has no server-to-client stream).

This matters behind proxies that buffer or cut event streams, **Cloudflare Quick Tunnels**
in particular: plain request/response JSON goes through them untouched.

In quick-tunnel mode the public URL (`https://<random-words>.trycloudflare.com`) **changes
every time the server restarts**. The connection configured in the AI client then points to
an address that no longer exists: remove the connector and add it again with the new URL
(`https://<new-host>/mcp`), then approve the consent screen again. For a stable setup use a
named tunnel or your own domain, so that the URL never changes.

## Embedding the endpoint

The endpoint lives in the `memex-mcp` crate:

```rust
let mcp = memex_mcp::router(memex_mcp::McpConfig { service, authenticate, public_url });
let app = axum::Router::new().nest_service("/mcp", mcp);
```

`authenticate` turns a bearer token into a `Principal` (with `via = Mcp`, the client name
and the restrictions chosen at consent) and `public_url` returns the current public base
URL, used in the `WWW-Authenticate` challenge. With `nest_service` both `/mcp` and `/mcp/`
reach the endpoint; with `Router::nest` only `/mcp` does (axum does not route the
trailing-slash form to a nested router).
