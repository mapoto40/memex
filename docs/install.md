# Installing Memex

Memex is a single program, `memex`. Installing it takes one command:

```sh
curl -fsSL https://raw.githubusercontent.com/mapoto40/memex/main/install.sh | sh
```

The script downloads the binary for your machine (Linux, x86_64 or aarch64),
checks its SHA-256, installs it as `/usr/local/bin/memex` and starts the
interactive assistant. The assistant asks a few questions, shows exactly what
it is going to do, and does it. At the end it prints the address of your
instance, a one-time **admin key**, and a link:

```
https://brain.example.com/setup?key=…
```

Open the link to create the administrator account. Everything else (brains,
users, invitations, AI clients, notifications, updates) is configured in the
app.

Supported systems: Debian and Ubuntu first; any Linux with systemd should
work. The assistant speaks English and French (it asks first; `--lang fr` or
`LANG=fr_FR.UTF-8` skips the question).

## The installer script

`install.sh` only fetches the binary. It understands these environment
variables:

| Variable | Effect |
| --- | --- |
| `MEMEX_VERSION` | Install this version (`0.3.1`) instead of the latest release. |
| `MEMEX_BINARY` | Install this local file instead of downloading. |
| `MEMEX_DOWNLOAD_URL` | Base URL holding `memex-<version>-<arch>-unknown-linux-musl.tar.gz` and its `.sha256` (mirrors, tests). |
| `MEMEX_PREFIX` | Install into `$MEMEX_PREFIX/bin` instead of `/usr/local/bin` (no root needed). |
| `MEMEX_NO_RUN` | `1`: install the binary and stop, without starting the assistant. |

It uses `sudo` when it is not run as root. Running it again on an installed
machine replaces the binary in place (see [updates](updates.md) for the
normal way to update).

The script verifies the SHA-256 published next to the archive. That protects
against corrupted downloads, not against a compromised release page; the
cryptographic signature of releases is checked by Memex itself for every
self-update (see [updates](updates.md)). To verify by hand before the first
install, download the archive and its `.minisig` and run
`minisign -V -P <public key> -m <archive>`; the key is listed in
[release.md](release.md).

## The assistant

`memex` with no argument (or `memex setup`) opens a menu: **Install, Update,
Status, Backup, Restore, Reset, Uninstall, Quit**. Every entry is also a
subcommand with flags, so everything can be scripted:

```
memex install     memex update      memex status     memex backup
memex restore     memex reset       memex uninstall  memex reindex
memex admin-key   memex version     memex serve      memex model
```

Run them with `sudo`: the configuration and the data are not readable by
ordinary users.

## Access modes

The first question is how people will reach the instance.

### 1. IP address and port

Plain HTTP on `http://<address>:8787` (the port can be changed). Memex
listens on all interfaces. Simplest, and fine on a home or office network or
behind a VPN — but nothing is encrypted, so do not use it across the
Internet.

### 2. Domain name

The assistant looks at the machine (installed programs, systemd units, and
which program listens on ports 80 and 443, with `ss`) and adapts:

- **nginx is present.** A site file is written
  (`/etc/nginx/sites-available/memex.conf` plus its link in `sites-enabled`
  on Debian/Ubuntu, `/etc/nginx/conf.d/memex.conf` elsewhere), checked with
  `nginx -t`, and nginx is reloaded. The site proxies to
  `127.0.0.1:<port>` with WebSocket support, a 64 MB upload limit, forwarded
  headers, and buffering turned off for the streaming endpoints (`/mcp` and
  `/api/v1/events`). If `certbot` is installed, the assistant offers to run
  `certbot --nginx -d <domain>` to obtain the certificate and switch the
  site to HTTPS.
- **Apache is present.** Same with a virtual host
  (`/etc/apache2/sites-available/memex.conf`, enabled with `a2ensite`, after
  `a2enmod proxy proxy_http proxy_wstunnel headers rewrite`; on Fedora/RHEL
  `/etc/httpd/conf.d/memex.conf`), `apache2ctl configtest`, reload, and
  `certbot --apache`.
- **Nothing listens on 80/443.** Memex serves the domain itself, with HTTPS
  certificates obtained and renewed automatically from Let's Encrypt
  (built-in ACME). The domain must already point to the machine and ports 80
  and 443 must be reachable. If you decline HTTPS, Memex serves plain HTTP on
  port 80.
- **Another program holds the ports** (Caddy, HAProxy, Traefik…). Memex
  listens on `127.0.0.1:<port>` and the assistant tells you what to forward
  to it.

Notes:

- Memex never installs, removes or reconfigures nginx, Apache or certbot
  themselves; it only adds its own site.
- An existing `memex.conf` that differs is never overwritten without asking;
  the previous file is kept as `memex.conf.memex.bak`.
- The web server's configuration is checked (`nginx -t`, `apache2ctl
  configtest`) **before** anything is written. If it is already invalid, the
  installation stops, shows the error and changes nothing: fix it first.
- It is checked again with the Memex site in place. If the web server rejects
  it, the site is removed (and the file it replaced, if any, is put back), so
  your web server is left exactly as it was, and the installation stops.
- The nginx site only listens on IPv6 (`listen [::]:80`) when the machine
  has IPv6 enabled.
- Without certbot the site is written for HTTP and the assistant prints how
  to add HTTPS later: install certbot and its plugin
  (`apt install certbot python3-certbot-nginx` or `python3-certbot-apache`),
  run `certbot --nginx -d <domain>`, set `public_url = "https://<domain>"` in
  `/etc/memex/config.toml`, and `systemctl restart memex`.
- If certbot fails (DNS not ready, port closed), the installation continues
  over HTTP and tells you so; run the certbot command again once fixed.
- `--proxy nginx|apache|none` forces the choice; `--https off` skips HTTPS.

### 3. Tunnel

No open port and no public IP needed: Memex starts
[`cloudflared`](https://github.com/cloudflare/cloudflared), which connects
out to Cloudflare, and people reach the instance through Cloudflare. This is
the only mode in which `cloudflared` is downloaded (the official release
binary, to `/usr/local/bin/cloudflared`; skipped if it is already installed).

- **Quick tunnel** (default). No account. Cloudflare assigns a random
  `https://<words>.trycloudflare.com` address.
  **The address changes every time Memex restarts** (reboot, update, crash):
  links you shared stop working and **AI clients connected over MCP must be
  reconnected with the new address**. `memex status` always shows the
  current one. Quick tunnels have no uptime guarantee. Good for trying Memex,
  not for lasting use.
- **Permanent (named) tunnel.** A stable address on your own domain; needs a
  free Cloudflare account with the domain on it. In the Cloudflare dashboard
  (Zero Trust → Networks → Tunnels) create a tunnel, add a public hostname
  pointing to the service `http://localhost:8787`, and copy the tunnel token.
  The assistant asks for the token and the hostname. The token is stored in
  `/etc/memex/config.toml` (mode 0640) and handed to `cloudflared` through
  its environment, never on a command line.

## What is installed where

| Path | What |
| --- | --- |
| `/var/lib/memex/` | Data directory (mode 0750, owner `memex`): `memex.db`, `brains/`, `history/`, `index/`, `trash/`, `backups/`, and `models/` once [semantic search](semantic-search.md) is enabled. |
| `/var/lib/memex/bin/memex` | The program. It lives here, in a directory the service can write to, so that Memex can update itself. |
| `/usr/local/bin/memex` | Symlink to the program. |
| `/etc/memex/config.toml` | Start-up configuration (mode 0640, `root:memex`). |
| `/etc/systemd/system/memex.service` | The service: runs as user `memex`, restarts always, sandboxed (`ProtectSystem=strict`, `NoNewPrivileges`, `PrivateTmp`, `ProtectHome`, only `/var/lib/memex` writable). `CAP_NET_BIND_SERVICE` is granted only when Memex itself binds a port below 1024. |
| `/var/lib/memex/install-manifest.json` | Record of what the installer created, used by `memex uninstall`. |
| nginx / Apache site | Only in domain mode behind a proxy (see above). |
| `/usr/local/bin/cloudflared` | Only in tunnel modes, only if it was not already installed. |

A system user and group `memex` are created. Useful commands:
`systemctl status memex`, `journalctl -u memex -f`, `memex status`.

A consequence of the self-update design: the program file is owned by the
`memex` user. Someone who manages to take over the Memex server process could
replace it, and the replacement would run with your rights the next time you
run `sudo memex …`. If you prefer a root-owned binary, set the update mode to
`manual`, `chown root:root /var/lib/memex/bin /var/lib/memex/bin/memex`, and
update with `sudo memex update`.

## Scripted installation

Passing `--mode` makes `memex install` non-interactive (add `--yes` to skip
the confirmation):

```sh
# IP and port
sudo memex install --mode ip --port 8787 --yes

# Domain, proxy detected automatically, HTTPS when it can be automated
sudo memex install --mode domain --domain brain.example.com --email ops@example.com --yes

# Domain behind nginx, HTTP only
sudo memex install --mode domain --domain brain.example.com --proxy nginx --https off --yes

# Quick tunnel
sudo memex install --mode tunnel-quick --yes

# Permanent tunnel (the token can also come from MEMEX_TUNNEL_TOKEN)
sudo memex install --mode tunnel-named --domain brain.example.com --tunnel-token "$TOKEN" --yes
```

| Flag | Meaning |
| --- | --- |
| `--mode ip\|domain\|tunnel-quick\|tunnel-named` | Access mode. |
| `--domain <name>` | Domain (domain mode) or public hostname (permanent tunnel). |
| `--port <n>` | Port of the Memex server (default 8787). |
| `--email <address>` | Contact for the certificate authority (optional). |
| `--proxy auto\|nginx\|apache\|none` | Reverse proxy in domain mode (default `auto`). |
| `--https auto\|on\|off` | HTTPS in domain mode (default `auto`). |
| `--tunnel-token <token>` | Token of a permanent tunnel. |
| `--public-url <url>` | Address to announce in IP mode (default: detected address). |
| `--data-dir <dir>` | Data directory (default `/var/lib/memex`). |
| `--config <file>` | Configuration file (default `/etc/memex/config.toml`; global flag). |
| `--no-systemd` | Do not install a service; print the command that starts the server (containers). Works without root on a port above 1024. See below. |
| `--no-start` | Install and enable the service without starting it. |
| `--lang en\|fr` | Language of the messages (global flag). |
| `--yes` | Do not ask for confirmation; existing files that differ are backed up and replaced. |

With `--no-systemd` (or on a machine without systemd) no service and no
`memex` system user are created: the server runs as whoever starts it with
the printed command (`/usr/local/bin/memex serve --config /etc/memex/config.toml`
as root), and the data directory (mode 0750) belongs to the user who ran the
installation. The exception is a machine where a `memex` user already exists
(from an earlier installation with the service): the data directory and
everything in it are then given back to `memex`, never left to root, and the
configuration stays readable by the `memex` group. The summary printed at the
end says which case applies.

Running `memex install` again on an installed machine is safe: it rewrites
the configuration (after confirmation), keeps the data, and restarts the
service. No new admin key is generated once an account exists.

## Lost access

- No account was created yet: `sudo memex admin-key` prints a fresh setup
  key and link.
- An administrator forgot their password: `sudo memex reset --password-link`
  prints a single-use link to choose a new one (`--email` selects the
  administrator when there are several).
- Start from scratch: `sudo memex reset --erase` deletes every brain, account
  and setting after two confirmations (non-interactively:
  `--yes --confirm ERASE`). A backup is taken first unless `--no-backup`.

## Uninstalling

```sh
sudo memex uninstall          # keeps the data and the configuration
sudo memex uninstall --purge  # also deletes /var/lib/memex and /etc/memex
```

This stops and removes the service, the program and its symlink, the
nginx/Apache site the installer created (restoring the file it had backed
up, if any), and `cloudflared` if the installer downloaded it. nginx, Apache,
certbot and the certificates certbot obtained are left alone (remove a
certificate with `certbot delete --cert-name <domain>`). `--purge` also
removes the `memex` user if the installer created it; without a terminal it
requires `--yes --confirm ERASE`.
