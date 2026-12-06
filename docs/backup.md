# Backups

## Making a backup

```sh
sudo memex backup                              # /var/lib/memex/backups/memex-<UTC timestamp>.tar.gz
sudo memex backup --output /mnt/nas/memex.tar.gz
```

A backup is a single `.tar.gz` file (readable only by its owner) containing:

| Entry | Content |
| --- | --- |
| `memex.db` | A consistent snapshot of the database (users, rights, settings, file index), taken with SQLite's `VACUUM INTO`. |
| `brains/` | Every brain, as plain Markdown files. An [encrypted brain](encryption.md) is there as ciphertext, names included. |
| `history/` | The version history of every brain (bare git repositories; encrypted objects for an encrypted brain). |
| `config.toml` | The configuration file. It contains the tunnel token if you use a permanent tunnel: treat backups as secrets. |
| `manifest.json` | Archive format, Memex version, database schema version, creation time, number of files. |

The search index is not included: it is rebuilt when restoring. Neither is
the embedding model of [semantic search](semantic-search.md), which stays in
place on the server and can be installed again with `memex model install`;
the vectors computed for the notes are in the database, so they are.

Backups can be made **while the server is running**. The database snapshot is
taken first, then the files are copied; a note written during those seconds
may be in the files but not in the database snapshot, and is then picked up
as an "external change" when the backup is restored. Nothing is lost.

The trash (`trash/`, the brains that were deleted) is not included. A
brain deleted after a backup was made is still in that backup, as a live
brain with its history: emptying the trash, by hand or through
`trash_retention_days` ([hosting](hosting.md)), does not remove it from
backups already made. Data that must be gone for good is gone when the
last backup holding it has expired; restoring an older backup brings it
back.

Copy backups to another machine: a backup that stays on the same disk does
not protect against losing that disk. A nightly job can be as simple as:

```sh
# /etc/cron.d/memex-backup
30 3 * * * root /usr/local/bin/memex backup --output /mnt/nas/memex-$(date +\%F).tar.gz
```

Memex also takes a backup on its own before every update
(`backups/pre-update-<version>.tar.gz`, the three most recent are kept) and
before `memex reset --erase` (`backups/pre-erase-<timestamp>.tar.gz`).

Because brains are plain files and histories are plain git repositories, you
can also read a backup without Memex: `tar -xzf` it and open `brains/` in any
editor.

### The histories on disk

`history/<brain id>.git` is a bare git repository that Memex writes
itself. Each change adds a few small files under `objects/`; once an hour
(and when the server starts) the server gathers those of each history into
a pack file (`objects/pack/pack-*.pack` with its `.idx`), removes the ones
no version refers to any more, and, every eighth pack, rewrites the packs
of a history into one. A history with fewer than 64 loose objects is left
alone. The log says `compacted N histories…` when something was done.

- It runs while people write. A pack is complete, flushed to disk and
  read back before the files it replaces are removed, so stopping the
  server or losing power at any point leaves every version in place; a
  leftover temporary file (`objects/pack/tmp-memex-*`) is removed by a
  later run.
- It never needs a key: the objects of an encrypted brain are moved as
  they are.
- `memex backup` holds `history.lock` in the data directory from its copy
  of the database to the end of its copy of the histories, and compaction
  waits for it (it skips its turn), so an archive never catches objects
  between their loose file and their pack. If you copy the data directory
  with your own tools while the server runs, take the same lock
  (`flock -s /var/lib/memex/history.lock <command>`) or stop the server.
- You can read these repositories with `git` (`git --git-dir … log`).
  **Do not run `git gc`, `git prune` or `git repack -d` in them**: some
  versions — saves of the editor that were read by someone and then
  replaced in the same history entry — are referenced from `memex.db`
  only, and git would discard them as unreachable.

### Encrypted brains

A backup holds encrypted brains exactly as they are on disk: ciphertext,
with the sealed keys of their members in `memex.db`. Nothing in the
archive opens them without a member's password or recovery key, and
`memex backup` never needs a key. After a restore the same accounts open
them with the same passwords.

A backup made **before** a brain was encrypted holds that brain in clear
text. Expire those backups if that matters to you.

## Restoring

```sh
sudo memex restore /path/to/memex-20260131-030000.tar.gz
```

What happens, in order:

1. The whole archive is validated before anything is touched. It is refused
   if it is not a Memex backup, if it was made by a newer Memex than the one
   installed (update first), or if it contains anything suspicious (absolute
   paths, `..`, links, unknown entries).
2. You are asked to confirm (`--yes` skips the question).
3. The service is stopped, if it runs under systemd with this configuration.
4. The current data (`memex.db`, `brains/`, `history/`, `index/`, `trash/`)
   is **moved aside, never deleted**, to `/var/lib/memex.before-restore-<timestamp>/`
   (or `/var/lib/memex/.before-restore-<timestamp>/` when the data directory
   is a mount point). Delete it yourself once you have checked the result.
5. The archive is extracted, the database is migrated to the current schema
   if the backup is older, and the search indexes are rebuilt. The index
   of an encrypted brain cannot be built without its key: it is rebuilt
   when a member next opens the brain.
6. The service is started again.

The program, the existing backups and the active configuration file are not
touched. The configuration from the archive is saved next to the data as
`config.restored.toml` for reference; on a machine that has no configuration
file yet it is installed directly (with `data_dir` pointing at the current
data directory).

### Moving to another machine

1. On the old machine: `sudo memex backup --output memex.tar.gz` and copy
   the file over.
2. On the new machine: install Memex normally (same access mode, or a new
   one), then `sudo memex restore memex.tar.gz`.

Accounts, brains, rights and history come along. Sessions too, so people
stay signed in. If the address of the instance changes, connected AI clients
must be reconnected with the new address.

### Undoing a restore

Stop the service, move the content of the `before-restore-<timestamp>`
directory back into the data directory (replacing `memex.db`, `brains/` and
`history/`, and deleting `index/`), run `sudo memex reindex`, and start the
service.

## Rebuilding the index

`sudo memex reindex` rebuilds the search index of every brain and records
files that were added, changed or removed directly on disk. The service is
stopped for the duration and started again.

Encrypted brains are skipped and marked: their index is rebuilt, and their
files are checked against the database, when a member next opens them.
