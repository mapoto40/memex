# Updates

Memex updates itself: it replaces its own program file with the new version
and restarts. No package manager is involved.

## Modes

The update mode is an instance setting (Administration → Updates in the app,
or `sudo memex update --mode <mode>`):

| Mode | Behaviour |
| --- | --- |
| `notify` (default) | Memex checks for new versions and tells administrators once per version. You decide when to install, from the app or with `memex update`. |
| `auto` | New versions are installed as soon as they are seen. |
| `manual` | Memex still checks (so the app can show what is available) but never notifies and never installs by itself. |

The check runs about a minute after the server starts and then every six
hours. It reads the latest release of
[`mapoto40/memex`](https://github.com/mapoto40/memex/releases) from the
GitHub API. No information about your instance is sent other than what any
HTTP request reveals (IP address, `memex/<version>` user agent).

## Updating by hand

```sh
sudo memex update            # shows installed/latest, asks, installs, restarts the service
sudo memex update --check    # only shows whether a new version exists
sudo memex update --yes      # no question (scripts)
```

## What an update does

1. Fetches the release description and compares versions. Nothing happens
   unless the published version is strictly newer.
2. Downloads the archive for this machine
   (`memex-<version>-<arch>-unknown-linux-musl.tar.gz`) and its signature
   (`.minisig`) into memory.
3. **Verifies the signature** ([minisign](https://jedisct1.github.io/minisign/),
   Ed25519) against the public key compiled into the running binary. An
   archive that is unsigned, signed with another key or modified after
   signing is rejected and nothing is changed. The download servers and the
   release feed are not trusted; only the key is.
4. Takes a full backup to `<data_dir>/backups/pre-update-<current version>.tar.gz`
   (see [backups](backup.md); the three most recent are kept). If the backup
   fails, the update is not installed.
5. Unpacks the new program next to the current one and runs
   `<new> --version`: it must start and report exactly the expected version
   (this also defeats replaying an old, validly signed release under a newer
   number).
6. Keeps the current program as `memex.previous` and atomically renames the
   new one over it.
7. Restarts: the server exits and systemd (`Restart=always`) starts the new
   program. Database migrations, if any, run automatically at start.

Clients are disconnected for a few seconds. With a **quick tunnel**, the
restart also changes the public address (see [install](install.md)): prefer
`notify` or `manual` in that mode, or use a permanent tunnel.

## When self-update is not possible

The app (and `memex update`) tell you when the program cannot replace
itself, and why:

- **The program's directory is not writable by the service.** This is the
  case if Memex was not installed with the installer (which puts the program
  in `<data_dir>/bin/`, writable by the `memex` user). Run `sudo memex update`
  instead, or reinstall with the installer.
- **The build has no release key.** Development builds embed a placeholder
  instead of the release public key and refuse every update.

In those cases the `auto` mode behaves like `notify`.

## Rolling back

### Automatically

If the new version fails to start, Memex goes back by itself. Before
restarting into a new version it writes `<data_dir>/update-pending.json`;
the new version deletes that file once it is serving requests. If the
service is started a third time while the file is still there (the new
version crashed twice before getting that far), the previous program is put
back and started instead.

### By hand

```sh
sudo memex update --rollback
```

swaps the program with `memex.previous` and restarts the service. Running it
again swaps back.

### The database

Rolling back the program does not roll back the database. Most updates do not
change the database schema, and then nothing else is needed. If the newer
version had migrated the database, the older program refuses to start with a
message saying the schema is newer than it supports; in that case also
restore the automatic backup:

```sh
sudo memex restore /var/lib/memex/backups/pre-update-<version>.tar.gz
```

Anything written between the update and the rollback is not in that backup;
the data in place before the restore is kept aside (see [backups](backup.md))
so nothing is destroyed.

## Updating without self-update

Running the installer again replaces the binary with the latest release
(checksum verified) and keeps data and configuration:

```sh
curl -fsSL https://raw.githubusercontent.com/mapoto40/memex/main/install.sh | MEMEX_NO_RUN=1 sh
sudo systemctl restart memex
```
