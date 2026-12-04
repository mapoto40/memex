## Command-line tools: installer, assistant and maintenance commands.

cli-error = Error:
cli-warning = Warning:
cli-canceled = Canceled. Nothing was changed.

## Prompts

cli-prompt-yes = y
cli-prompt-no = n
cli-prompt-yes-no-error = Please answer y (yes) or n (no).
cli-prompt-select-help = Up/down arrows to move, Enter to choose, Esc to cancel

## Main menu

cli-menu-welcome = Memex { $version } - setup assistant
cli-menu-title = What do you want to do?
cli-menu-install = Install Memex on this machine
cli-menu-update = Update Memex
cli-menu-status = Show the status
cli-menu-backup = Back up
cli-menu-restore = Restore a backup
cli-menu-reset = Reset (lost password, or erase everything)
cli-menu-uninstall = Uninstall
cli-menu-quit = Quit

## Install: questions

cli-install-ask-mode = How will people reach this instance?
cli-install-mode-ip = With the IP address and a port (plain HTTP, simplest)
cli-install-mode-domain = With a domain name (HTTPS)
cli-install-mode-tunnel = Through a tunnel (no open port, works behind a home router)
cli-install-ask-port = Port of the Memex server (default { $port })
cli-install-ask-address = Address people will type to reach this machine
cli-install-ask-domain = Domain name (for example brain.example.com)
cli-install-found-nginx = nginx was found: Memex will be placed behind it.
cli-install-found-apache = Apache was found: Memex will be placed behind it.
cli-install-found-other = Ports 80/443 are used by { $program }: Memex will listen locally and you will point { $program } at it.
cli-install-found-nothing = No web server was found on ports 80/443: Memex will serve the domain itself.
cli-install-ask-https = Set up HTTPS automatically with a free Let's Encrypt certificate?
cli-install-ask-email = E-mail address for certificate expiry notices (optional, Enter to skip)
cli-install-dns-record = Before the certificate can be issued, the domain must lead to this machine. At your domain's DNS provider, create this record: { $domain }  { $type }  { $address }
cli-install-dns-this-machine = the public IP address of this machine
cli-install-dns-ok = { $domain } leads to this machine.
cli-install-dns-unresolved = { $domain } has no DNS record yet (a new record can take a few minutes to be visible).
cli-install-dns-elsewhere = { $domain } leads to { $found }, which is not the address seen on this machine. This is expected behind a load balancer or address translation; otherwise the record is wrong or not updated yet.
cli-install-dns-ask = What now?
cli-install-dns-retry = Check again
cli-install-dns-continue = Continue anyway and request the certificate
cli-install-dns-skip-https = Continue without HTTPS for now
cli-install-tunnel-explain = A tunnel makes Memex reachable from the Internet without opening any port. It uses cloudflared (by Cloudflare), which will be downloaded.
cli-install-ask-tunnel = Which kind of tunnel?
cli-install-tunnel-quick = Quick: no account needed, but the address changes at every restart
cli-install-tunnel-named = Permanent: stable address on your own domain (needs a free Cloudflare account)
cli-install-named-explain = In the Cloudflare dashboard (Zero Trust > Networks > Tunnels), create a tunnel, copy its token, and add a public hostname.
cli-install-ask-token = Tunnel token
cli-install-ask-hostname = Public hostname of the tunnel (for example brain.example.com)
cli-install-ask-overwrite = { $path } already exists and is different. Replace it? (a copy is kept as { $path }.memex.bak)
cli-install-plan-title = Here is what will be done:
cli-install-ask-proceed = Proceed?
cli-install-applying = Installing...

## Install: notes, warnings, errors

cli-note-plain-http = Plain HTTP: passwords and notes travel unencrypted. Fine on a trusted network; use a domain or a tunnel otherwise.
cli-note-https-manual = HTTPS was not set up because certbot is not installed. To add it: install certbot with its { $plugin } plugin, run `certbot --{ $plugin } -d { $domain }`, then set public_url to https://{ $domain } in { $config } and run `systemctl restart memex`.
cli-note-selinux = If SELinux is enforcing, allow Apache to reach Memex: `setsebool -P httpd_can_network_connect 1`.
cli-note-other-proxy = Ports 80/443 are used by { $program }. Configure it to forward your domain to { $target } (with WebSocket support, without buffering on /mcp and /api/v1/events).
cli-note-acme = Memex will request a certificate for { $domain } when it starts: the domain must already point to this machine, and ports 80 and 443 must be reachable from the Internet.
cli-note-quick-tunnel = Quick tunnel: the public address changes every time Memex restarts. Connected AI clients (MCP) and shared links must then be updated. Choose a permanent tunnel or a domain for lasting use.
cli-note-named-tunnel = In the Cloudflare dashboard, the public hostname { $hostname } of the tunnel must point to the service { $target }.
cli-note-no-systemd = systemd was not found on this machine: no service was installed. Start the server with the command shown below.
cli-warn-file-kept = { $path } was kept as it is; the Memex version was not written.
cli-warn-command-failed = `{ $command }` failed: { $detail }
cli-warn-https-failed = HTTPS could not be set up (`{ $command }` failed: { $detail }). The instance is reachable over HTTP for now; fix the problem and run the command again, then set public_url to https:// in the configuration.
cli-warn-tunnel-url-unknown = The tunnel did not announce its address in time. Run `memex status` in a moment to see it.
cli-error-command-failed = `{ $command }` failed: { $detail }
cli-error-proxy-site-rejected = The web server rejected the Memex site (`{ $command }`): { $detail } - The site was removed and the web server configuration is as it was before. Nothing else was changed in it.
cli-error-proxy-config-invalid = The existing { $program } configuration is already invalid (`{ $command }` fails before Memex changes anything): { $detail } - Fix it, then run the installation again. Nothing was changed.
cli-error-need-root = This needs administrator rights: run it again with sudo (or use --no-systemd to set up without a system service).
cli-error-port-invalid = This is not a valid port (1 to 65535).
cli-error-port-needs-root = Port { $port } can only be used with administrator rights: run with sudo or choose a port above 1024.
cli-error-domain-invalid = "{ $domain }" is not a valid domain name (expected something like brain.example.com).
cli-error-proxy-missing = { $proxy } was requested but is not installed on this machine.
cli-error-ports-busy = Ports 80/443 are already used by { $program }: Memex cannot serve the domain itself. Choose another --proxy or stop that program.
cli-error-token-missing = A permanent tunnel needs its token (--tunnel-token), from the Cloudflare dashboard.
cli-error-arch-unsupported = cloudflared is not available for this processor ({ $arch }). Install it yourself, or use another access mode.
cli-error-mode-required = No terminal to ask questions: pass --mode (ip, domain, tunnel-quick or tunnel-named). See `memex install --help`.
cli-error-need-yes = No terminal to ask for confirmation: pass --yes.
cli-error-need-confirm-word = This deletes data. Without a terminal, confirm with --confirm { $word }.
cli-error-not-interactive = The assistant needs a terminal. Use the subcommands instead (see `memex --help`).
cli-error-no-data = No Memex data was found in { $path }. Is Memex installed? (try `memex install`, or pass --config)
cli-error-config-unreadable = Cannot read { $path }: run this command with sudo.

## Install: summary

cli-summary-title = Memex is installed.
cli-summary-url = Address: { $url }
cli-summary-url-pending = Address: not known yet - run `memex status` in a moment.
cli-summary-quick-warning = This address changes every time Memex restarts; `memex status` always shows the current one.
cli-summary-key = Admin key (single use): { $key }
cli-summary-link-intro = Open this link to create the administrator account:
cli-summary-link-later = Once you know the address, open <address>/setup and paste the key.
cli-summary-already-setup = This instance already has accounts: no admin key was generated. Lost access? Run `memex reset`.
cli-summary-app = Everything else is configured in the app.
cli-summary-healthy = The server is up.
cli-summary-unhealthy = The server did not answer at { $url } yet. Check `memex status` and `journalctl -u memex`.
cli-summary-not-started = The service is enabled but was not started (`systemctl start memex`).
cli-summary-run-manually = Start the server with:
cli-summary-no-user = No system service and no dedicated system user were created: the server runs as the user who starts it.

## Status

cli-status-version = Memex { $version }
cli-status-service-active = Service: running
cli-status-service-stopped = Service: stopped (`systemctl start memex`)
cli-status-service-none = Service: not installed as a system service
cli-status-config = Configuration: { $path }
cli-status-config-missing = Configuration: { $path } (not found, defaults are used)
cli-status-access-quick = Access: quick tunnel, listening on { $listen }
cli-status-access-named = Access: permanent tunnel, listening on { $listen }
cli-status-access-acme = Access: direct with built-in HTTPS, listening on { $listen }
cli-status-access-proxy = Access: behind a reverse proxy, listening on { $listen }
cli-status-access-direct = Access: direct, listening on { $listen }
cli-status-url = Address: { $url }
cli-status-url-changes = (quick tunnel: this address changes every time Memex restarts)
cli-status-data = Data: { $path } ({ $size })
cli-status-counts = Users: { $users }, brains: { $brains }
cli-status-schema = Database schema: version { $version }
cli-status-no-data = No data yet in { $path }.
cli-status-update-mode = Updates: { $mode }
cli-status-update-available = Version { $version } is available: run `memex update`.
cli-status-update-current = Memex is up to date.
cli-status-update-unknown = No update check has been made yet.
cli-status-semantic-on = Semantic search: on (model { $model }, { $notes } notes indexed)
cli-status-semantic-off = Semantic search: off
cli-status-semantic-no-model = Semantic search: on, but the model is not installed (run `memex model install`)
cli-status-health-ok = Health: the server answers at { $url }
cli-status-health-down = Health: no answer at { $url }

## Backup and restore

cli-backup-done = Backup written to { $path } ({ $size }, { $files } files).
cli-backup-hint = Copy it to another machine: a backup that stays on the same disk does not protect against losing that disk.
cli-restore-ask-file = Backup file to restore
cli-restore-info = This backup was made by Memex { $version } on { $date } and contains { $files } files.
cli-restore-ask = Replace the data in { $path } with this backup? (the current data is moved aside, not deleted)
cli-restore-done = The backup was restored.
cli-restore-previous = The data that was there before is in { $path }. Delete it once you have checked everything.
cli-restore-config-kept = The current configuration was kept; the one from the backup was saved as { $path }.
cli-restore-start-hint = Start the server to use the restored data.
cli-reindex-brain = Brain { $brain }: { $indexed } notes indexed.
cli-reindex-report = Brain { $brain }: { $added } added, { $modified } modified, { $removed } removed on disk; { $indexed } notes indexed.
cli-reindex-done = Done.

## Reset and admin key

cli-admin-key-exists = This instance already has accounts, so the setup key is no longer accepted. If you lost access, run `memex reset`.
cli-reset-ask = What do you need?
cli-reset-option-link = A link to choose a new password for an administrator
cli-reset-option-erase = Erase everything and start from scratch
cli-reset-ask-admin = Which administrator?
cli-reset-link = Password link for { $name } ({ $email }), usable once:
cli-error-reset-choice = Pass --password-link or --erase (see `memex reset --help`).
cli-error-no-admin = This instance has no active administrator. Restore a backup, or erase and start again.
cli-error-no-such-admin = No active administrator has the address { $email }.
cli-error-several-admins = Several administrators exist: pass --email with one of { $emails }.
cli-erase-warning = This permanently deletes every brain, account and setting in { $path }.
cli-erase-ask = Really erase everything?
cli-erase-type-word = Type { $word } (or the address of the instance, { $url }) to confirm
cli-erase-done = Everything was erased. The instance is ready to be set up again.
cli-erase-backup = A backup was taken first: { $path }

## Uninstall

cli-uninstall-ask = Remove Memex from this machine? (service, program and web server configuration created by the installer)
cli-uninstall-ask-data = Also delete all the data in { $path }? This cannot be undone.
cli-uninstall-done = Memex was uninstalled.
cli-uninstall-no-manifest = No installation record was found: only the default service and program files were removed.
cli-uninstall-kept = Your data was kept in { $path } and the configuration in { $config }. Delete them yourself if you no longer need them.

## Update

cli-update-current = Installed version: { $version }
cli-update-none = Memex is up to date.
cli-update-available = Version { $version } is available.
cli-update-notes = Release notes: { $url }
cli-update-ask = Install version { $version } now? (the server restarts; a backup is taken first)
cli-update-installing = Downloading, verifying the signature and installing...
cli-update-done = Version { $version } is installed.
cli-update-restarted = The service was restarted.
cli-update-restart-hint = Restart the server to run the new version.
cli-update-ask-rollback = Return to the version installed before the last update?
cli-update-rolled-back = The previous program was put back (version { $version }).
cli-update-rollback-db = If the newer version had already upgraded the database, also restore the automatic backup found in { $path } (pre-update-*.tar.gz) with `memex restore`.
cli-update-mode-set = Update mode set to { $mode }.
cli-error-update-check = Could not check for updates

## memex model

cli-model-status-enabled = Semantic search: on
cli-model-status-disabled = Semantic search: off
cli-model-status-model = Model: { $name } ({ $dimensions } dimensions, { $size }, license { $license })
cli-model-status-installed = Model files: installed in { $path }
cli-model-status-missing = Model files: not installed (run `memex model install`)
cli-model-status-index = Index: { $notes } notes, { $chunks } passages
cli-model-install-downloading = Downloading { $name } ({ $size })…
cli-model-install-progress = { $percent } %
cli-model-install-verifying = Verifying the model files…
cli-model-install-done = Model { $id } installed in { $path }.
cli-model-install-license = License: { $license }. { $attribution }
cli-model-install-enabled = Semantic search is on. A running server notices within a minute and indexes the notes in the background.
cli-model-remove-ask = Remove the semantic search model and turn semantic search off?
cli-model-remove-done = Model removed. Semantic search is off.
cli-model-remove-none = No model was installed. Semantic search is off.
cli-model-remove-purged = { $chunks } stored vectors were deleted.
cli-model-remove-kept = The vectors already computed were kept (`memex model remove --purge` deletes them).
cli-error-model-source = { $path } does not exist. Give a model directory or a memex-model-*.tar.gz archive.
cli-error-model-install = The model could not be installed: { $error }
