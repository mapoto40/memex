# Sync protocol

Memex clients keep a local copy of the folders they may read and exchange
changes with the server over HTTPS. There is no git on the client side.
The protocol is implemented by `memex-sync` (wire types, server engine and
a headless client used by the tests; the desktop app in V1 builds on it).

## Concepts

- **Sequence number (`seq`)**: every brain has an append-only change log.
  Each change gets the next `seq`. A client remembers the last `seq` it has
  processed (its *cursor*).
- **Content hash**: BLAKE3 of the file content, lowercase hex.
- **Base**: for each synced file the client remembers the hash both sides
  last agreed on. It is sent with every local change so the server can tell
  a fast-forward from a concurrent edit.
- **Scope**: a fingerprint of the caller's rights on the brain. When it
  changes (a grant was added or removed, a folder moved, the role changed),
  incremental pulls are no longer enough and the client takes a snapshot.

A client only ever hears about paths it can read. Gaps in the sequence
numbers it receives are normal.

## Endpoints

All under `/api/v1/sync/{brain}`, authenticated like the rest of the API
(first-party app token or OAuth access token). `{brain}` is an id or a slug.

### `GET /snapshot`

```json
{ "protocol": 1, "seq": 42, "scope": "9f2c…", "roots": ["Clients"],
  "files": [{ "path": "Clients/brief.md", "hash": "…", "size": 120 }] }
```

Everything the caller can read. Used on first sync and whenever `scope`
differs from the one the client stored. Files the client tracks that are
absent from the snapshot were deleted or are no longer visible: the client
removes its copy (unless it was modified locally).

### `GET /changes?since=<cursor>&limit=<n>`

```json
{ "scope": "9f2c…", "cursor": 57, "more": false,
  "changes": [{ "seq": 51, "path": "Clients/brief.md", "op": "put", "hash": "…", "size": 130 },
              { "seq": 57, "path": "old.md", "op": "delete", "hash": null, "size": 0 }] }
```

Changes after `since`, oldest first, filtered by rights. `cursor` is the
value to pass next time; it advances even when every change was filtered
out. A rename appears as a `delete` and a `put` with the same hash.

### `GET /blob?path=<path>&hash=<hash>`

Raw content of `path` at version `hash` (the current one or any past one).
Rights are checked on the path.

### `POST /push`

```json
{ "device_id": "laptop-1", "device_name": "Laptop",
  "ops": [{ "op": "put", "path": "a.md", "base": "<hash or null>", "content": "<base64>" },
          { "op": "delete", "path": "b.md", "base": "<hash>" }] }
```

Each op succeeds or fails on its own; results come back in order:

| `status` | Meaning | Client action |
|---|---|---|
| `ok` | Applied (or already identical). | Record `hash` as the new base. |
| `merged` | The server had moved on; Markdown edits were merged (3-way, using `base`). | Write `content`, record `hash`. |
| `conflict` | Edits overlap (or the file is not Markdown). The server kept its version; the pushed one was saved as `conflict_path`. | Download both. |
| `kept` | A delete was refused because the file changed since `base`. | Download `server_hash`. |
| `error` | Refused: no right, invalid path, too large. | Keep the local file, report. |

Files are limited to 50 MB; content is not chunked in V0.

## Client algorithm

One pass (`SyncClient::sync_once`):

1. Scan the local folder (path → hash).
2. **Pull.** Ask for changes since the cursor. If there is no cursor yet or
   the `scope` changed, take a snapshot instead. For each remote change:
   - local file equals the base (untouched): apply the remote state;
   - local file already equals the remote: just record it;
   - both changed: do nothing now — the push settles it.
3. **Push** every local difference with its base and apply the results.
4. Save cursor, scope and bases.

Rules that make this safe: a locally modified file is never overwritten or
deleted by a pull; a delete never wins over a concurrent edit; paths
received from the server are validated before touching the disk.

## Live updates

`GET /api/v1/events` (WebSocket) tells a connected client that something
changed (`changed`, `scope_changed`); the client then runs a pass. Polling
`/changes` gives the same result without it.

## Not in V0

Empty folders are not synced (folders exist through their files); large
files are not chunked or resumed; there is no end-to-end encryption.
