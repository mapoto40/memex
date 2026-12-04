# Releasing the desktop app

The desktop app is built and published by
`.github/workflows/desktop-release.yml`. It rides on the server's release:
pushing a tag `vX.Y.Z` starts `release.yml` (server binaries, creates the
GitHub release) and `desktop-release.yml` (installers, attached to that
same release) side by side. Mobile: [mobile.md](mobile.md). What users
see: [apps.md](apps.md).

Everything below is optional except the version bump: **with no secret at
all the workflow still produces unsigned installers**, with a warning in
each job summary. Add secrets step by step.

| Stage | You provide | Result |
| --- | --- | --- |
| 0 | nothing | Unsigned installers on the release. No auto-update. |
| 1 | updater key | Installed apps update themselves. Still unsigned for the OS. |
| 2 | Apple Developer ID + notarization | macOS opens the app without warnings. |
| 3 | Windows signing | Windows shows the publisher; SmartScreen warnings fade with reputation. |

## Files on the release

```
Memex_X.Y.Z_linux_x86_64.AppImage      (+ .sig)   also the Linux update
Memex_X.Y.Z_linux_x86_64.deb
Memex_X.Y.Z_linux_x86_64.rpm
Memex_X.Y.Z_macos_aarch64.dmg
Memex_X.Y.Z_macos_aarch64.app.tar.gz   (+ .sig)   the macOS update
Memex_X.Y.Z_macos_x86_64.dmg
Memex_X.Y.Z_macos_x86_64.app.tar.gz    (+ .sig)
Memex_X.Y.Z_windows_x86_64-setup.exe   (+ .sig)   also the Windows update
latest.json                                       read by installed apps
```

The names are a contract between `packaging/apps/collect.sh` (which
renames what Tauri produces), `packaging/apps/latest-json.py` (which maps
them to updater platforms) and [apps.md](apps.md). The `.sig` files and
`latest.json` exist only when the updater key is configured.

There is no universal macOS build (it would double the download for a
third, slower build) and no MSI (MSI versions cannot carry a pre-release
suffix such as `-rc.1`).

## Bundle identifier

The apps are identified by `io.github.mlafraise.memex`, set in one place:
`identifier` in `apps/desktop/src-tauri/tauri.conf.json`. Everything else
derives from it: the Android application id and the iOS bundle id, the
macOS bundle id, the data and log folders on every system, the Windows
registry keys, the single-instance lock. The workflows read it from that
file.

It is tied to the GitHub account that hosts the project, which is
something its owner controls without owning a domain. To use a domain
of your own (`org.example.memex`), change that one value **before the
first release**, then update the folder names in [apps.md](apps.md) and
the identifier quoted in [mobile.md](mobile.md):

```sh
grep -rn "io.github.mlafraise.memex" apps docs
```

After a release it must not change. On the stores it cannot (a new
identifier is a new app, without the users of the old one). On desktop
a new identifier means new data folders: installed apps would start
empty, disconnected, next to their old data. Avoid a last segment
named `app`: macOS reads it as a bundle extension.

## Secrets

Repository secrets (*Settings → Secrets and variables → Actions*). A group
that is only half set (a certificate without its password) fails the build
with a message naming what is missing.

| Secret | What it is | Where it comes from | Needed for |
| --- | --- | --- | --- |
| `TAURI_SIGNING_PRIVATE_KEY` | Updater private key (the content of the key file, one line) | `cargo tauri signer generate`, below | auto-update |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Its password | chosen at generation; omit for a key without password | auto-update |
| `APPLE_CERTIFICATE` | *Developer ID Application* certificate and key, `.p12`, base64 | Apple Developer account, below | macOS signing |
| `APPLE_CERTIFICATE_PASSWORD` | Password of the `.p12` | chosen at export | macOS signing |
| `APPLE_API_KEY` | App Store Connect API key ID (10 characters) | App Store Connect → *Users and Access → Integrations* | notarization (preferred) |
| `APPLE_API_ISSUER` | Issuer ID (a UUID, same page) | same | notarization (preferred) |
| `APPLE_API_KEY_P8` | Content of the downloaded `AuthKey_<id>.p8` | same; downloadable once | notarization (preferred) |
| `APPLE_ID` | Apple ID e-mail | — | notarization (alternative) |
| `APPLE_PASSWORD` | App-specific password | account.apple.com → *Sign-In and Security* | notarization (alternative) |
| `APPLE_TEAM_ID` | Team ID (10 characters) | developer.apple.com → *Membership* | notarization (alternative); iOS |
| `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET` | App registration allowed to sign | Azure portal → *Microsoft Entra ID → App registrations* | Windows signing (option A) |
| `AZURE_TRUSTED_SIGNING_ENDPOINT` | e.g. `https://weu.codesigning.azure.net` | Trusted Signing account overview | Windows signing (option A) |
| `AZURE_TRUSTED_SIGNING_ACCOUNT` | Trusted Signing account name | same | Windows signing (option A) |
| `AZURE_TRUSTED_SIGNING_PROFILE` | Certificate profile name | same | Windows signing (option A) |
| `WINDOWS_CERTIFICATE` | Code-signing certificate and key, `.pfx`, base64 | a certificate authority | Windows signing (option B) |
| `WINDOWS_CERTIFICATE_PASSWORD` | Password of the `.pfx` | chosen at export | Windows signing (option B) |

Notarization uses the API key when the three `APPLE_API_*` secrets exist,
otherwise the Apple ID. Windows uses Azure when the six `AZURE_*` secrets
exist, otherwise the certificate. The `APPLE_API_*` secrets and
`APPLE_TEAM_ID` are shared with the iOS job ([mobile.md](mobile.md)).

Base64 without line breaks: `base64 -w0 file` (Linux),
`base64 -i file | tr -d '\n'` (macOS),
`[Convert]::ToBase64String([IO.File]::ReadAllBytes("file"))` (PowerShell).

## 1. Updater key (do this first)

Installed apps accept an update only if it is signed with the private key
matching the public key in `apps/desktop/src-tauri/tauri.conf.json`
(`plugins.updater.pubkey`). Until that value is replaced, it is the
placeholder `REPLACE_WITH_THE_UPDATER_PUBLIC_KEY` and the apps do not
look for updates at all.

`packaging/apps/generate-signing-keys.sh` does steps 1 and 3 (and the
Android keystore of [mobile.md](mobile.md)) in one go and writes the
secrets as an env file for `gh secret set -f`. By hand:

1. Generate the pair, with a password:

   ```sh
   cargo install tauri-cli --version '^2' --locked
   cargo tauri signer generate -w ~/memex-updater.key
   ```

2. Put the content of `~/memex-updater.key.pub` (one line) in
   `tauri.conf.json` as `plugins.updater.pubkey`, and commit.
3. Add the secrets `TAURI_SIGNING_PRIVATE_KEY` (content of
   `~/memex-updater.key`) and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
4. Keep the key file and its password offline, in two places.

The workflow refuses to build with the private key set while the public
key is still the placeholder, and its last job verifies every signature
against the public key in `tauri.conf.json` before publishing
`latest.json`.

**This is not the server's minisign key** ([release.md](release.md)), on
purpose:

- The server key signs archives in one final job on one Linux runner.
  The updater key must be present on every build runner (Linux, macOS,
  Windows), next to third-party toolchains and signing tools, because
  the Tauri bundler signs as it bundles. The key with the larger
  exposure must not be the one that can replace every server.
- The formats differ: the updater wants the key file written by
  `tauri signer generate` and signatures that record the app version
  (`requireSignedVersion` in `tauri.conf.json` rejects an update whose
  signature was made for another version).
- Each can be rotated without touching the other.

**Losing or rotating it.** Same rules as the server key: installed apps
trust what was compiled into them. Planned rotation: ship one release
that carries the new public key but is signed with the old private key,
then switch the secrets. Lost key: users must download and install the
next version by hand; say so in the release notes.

## 2. macOS: Developer ID and notarization

Cost: Apple Developer Program, 99 USD per year. Lead time: usually one or
two days for an individual; an organization needs a D-U-N-S number and a
verification call, which can take one to several weeks. Start early. The
same membership covers iOS.

Needs a Mac once, to create the certificate (or `openssl` to create the
signing request elsewhere):

1. Enroll at developer.apple.com/programs.
2. *Certificates, IDs & Profiles → Certificates → +* → **Developer ID
   Application**. Create the signing request with *Keychain Access →
   Certificate Assistant → Request a Certificate from a Certificate
   Authority*, upload it, download the certificate, double-click it.
   Only the *Account Holder* can create this type.
3. In *Keychain Access → My Certificates*, export the certificate **with
   its private key** as `.p12`, with a password.
4. Secrets: `APPLE_CERTIFICATE` (base64 of the `.p12`),
   `APPLE_CERTIFICATE_PASSWORD`.
5. Notarization, preferred: App Store Connect → *Users and Access →
   Integrations → App Store Connect API* → generate a **team** key with
   the *Developer* role. Secrets: `APPLE_API_KEY`, `APPLE_API_ISSUER`,
   `APPLE_API_KEY_P8`. (For iOS uploads the key needs *App Manager*; one
   key with that role serves both.)
   Alternative: `APPLE_ID`, `APPLE_PASSWORD` (app-specific), `APPLE_TEAM_ID`.

What the workflow then does: signs with the hardened runtime and
`apps/desktop/src-tauri/macos/entitlements.plist` (network client and
server only; no sandbox, no JIT exception — the reasons are in the file),
submits to Apple's notary service, staples the ticket, and checks the
result with `codesign --verify`, `stapler validate` and `spctl --assess`.
Notarization usually takes a few minutes; Apple's first notarization for
a new account can take hours.

Certificate only, no notarization credentials: the app is signed but
Gatekeeper still blocks it, and the summary says so.

No certificate: the app is signed *ad hoc* (required for it to run at all
on Apple Silicon) and users must override Gatekeeper ([apps.md](apps.md)).

## 3. Windows: code signing

Two options; the workflow uses whichever has its secrets.

**A. Azure Trusted Signing** (renamed *Artifact Signing* by Microsoft;
recommended when eligible). About 10 USD per month. No hardware token: the
key stays in Azure. Eligibility is restricted (at the time of writing:
organizations in the USA, Canada, the EU and the UK with a verifiable
legal identity, and individuals in the USA and Canada); identity
validation takes from a day to a few weeks. Check the current rules
before counting on it.

1. Azure subscription → create a *Trusted Signing account* → complete
   *Identity validation* → create a *Certificate profile* (Public Trust).
2. *Microsoft Entra ID → App registrations → New*; create a client
   secret; give the app the role *Trusted Signing Certificate Profile
   Signer* on the signing account.
3. Secrets: the six `AZURE_*` values. The endpoint is the one of the
   account's region.

The workflow installs `trusted-signing-cli` (from crates.io) and the
bundler calls it on the app and on the installer.

**B. A certificate from a certificate authority** (OV or EV), roughly 200
to 600 USD per year, days to weeks of validation. Since June 2023
authorities issue these keys on hardware (a USB token or a cloud HSM)
and **do not hand out an exportable `.pfx`**. This option therefore only
fits a certificate you can export, in practice an older one, or a vendor
that offers a downloadable key. With a cloud HSM, use the vendor's
signing tool instead: set `bundle.windows.signCommand` in
`tauri.conf.json` to its command line (`%1` is the file) and provide its
credentials as secrets; `packaging/apps/build-config.py` is where to wire
them.

1. Secrets: `WINDOWS_CERTIFICATE` (base64 of the `.pfx`),
   `WINDOWS_CERTIFICATE_PASSWORD`.

The workflow imports it into the runner's certificate store and the
bundler signs with `signtool` (SHA-256, timestamped by
`http://timestamp.digicert.com`, so signatures outlive the certificate).

**SmartScreen.** A valid signature shows the publisher's name but does
not by itself remove the "Windows protected your PC" screen: reputation
builds with downloads, per certificate (EV certificates no longer skip
this). Expect warnings on the first releases either way; unsigned
builds get them forever.

## 4. Linux

Nothing to provide. The AppImage update is covered by the updater key.
The deb and rpm are not signed: users install a downloaded file, not a
repository. If an apt or dnf repository is published later, sign the
repository metadata (and optionally the rpm with
`TAURI_SIGNING_RPM_KEY`, which the bundler reads).

Linux builds run on Ubuntu 22.04 so that the binary works with glibc 2.35
and newer. The build was only ever run on Ubuntu 24.04: if a dependency
turns out to need newer system libraries than 22.04 has, change the
runner of the Linux entry in the matrix to `ubuntu-24.04` (the packages
then need glibc 2.39: Ubuntu 24.04, Debian 13, Fedora 40 or newer).

Pre-release packages: for `dpkg`, version `0.2.0-rc.1` is *newer* than
`0.2.0` (the suffix is read as a package revision). Whoever installed a
pre-release deb must remove it (`sudo apt remove memex`) before
installing the final one. The AppImage and the other systems compare
versions as the project does.

## Cutting a release

In addition to the steps of [release.md](release.md):

1. Set the same version in the root `Cargo.toml`
   (`[workspace.package] version`) **and** in
   `apps/desktop/src-tauri/Cargo.toml` (`[package] version`).
2. Refresh both lock files and commit them:

   ```sh
   cargo build
   (cd apps/desktop/src-tauri && cargo metadata --format-version 1 > /dev/null)
   ```

3. Check before tagging:

   ```sh
   packaging/apps/release-meta.sh v0.2.0 --check
   (cd apps/desktop/src-tauri && cargo metadata --locked --format-version 1 > /dev/null)
   ```

4. Tag and push, as for the server. The desktop workflow then:
   - checks the tag against both versions and the app's lock file;
   - on each platform: builds the web UI (`cargo xtask ui --release`),
     decides how to sign from the secrets present
     (`packaging/apps/build-config.py`), runs `cargo tauri build`,
     verifies the signature, and gathers the installers;
   - waits for the GitHub release created by `release.yml` (it never
     creates it: see `packaging/apps/wait-release.sh`), then uploads the
     installers of every platform that built;
   - only if **all** platforms built: assembles `latest.json`, verifies
     the signatures, uploads it last.
5. Read the job summaries: each build states how it was signed and what
   is missing.

A tag with a suffix (`v0.2.0-rc.1`) is a pre-release for both workflows:
installed apps never see it, because they read the `latest.json` of the
*latest* release, which GitHub never points at a pre-release.

Between the moment `release.yml` publishes the release and the moment
`latest.json` is uploaded (up to about an hour), the latest release has
no `latest.json`: an app checking in that window reports that it could
not check, and tries again later.

### If something fails

- **One platform failed.** The other installers are published;
  `latest.json` is not, so no app is told about the release. Fix, then
  *Actions → Desktop release → Run workflow* with the tag: it rebuilds
  everything for that tag and replaces the files.
- **The server workflow failed.** There is no release to attach to; the
  desktop workflow's upload job waits 90 minutes, then fails. Fix the
  server release, then run the desktop workflow by hand for the tag.
- **Secrets were added after a release.** Run the workflow by hand for
  that tag: the installers are replaced by signed ones.

## Testing an unsigned build

1. Push a pre-release tag (`v0.2.0-rc.1`) with no signing secret. It
   exercises both workflows end to end and reaches no installed server
   or app.
2. Install from the release page; see [apps.md](apps.md) for the
   Gatekeeper and SmartScreen overrides.
3. To test auto-update before buying certificates, stage 1 is enough:
   configure the updater key, release `rc.1`, install it, release a
   final version, and use *Check for updates…* in the tray menu. (An
   app only sees final releases.)

Locally, without GitHub:

```sh
cargo xtask ui --release
cd apps/desktop/src-tauri
cargo tauri build --bundles deb,rpm,appimage    # or app,dmg / nsis
```

## What was and was not exercised

Run by hand, on Linux x86_64 (Ubuntu 24.04):

- the debug build, its tests and lints; the app under a virtual display
  (startup, local API guarded by its secret, single instance, a deep
  link reaching its page in one navigation, hide to tray, downloads,
  `save_file`, French dialogs once a French account is connected, the
  startup-failure dialog, clean stop on `SIGTERM`), also connected to a
  real server on the same machine;
- `cargo tauri build` for deb, rpm and AppImage, unsigned and with a
  throwaway updater key; `collect.sh`, `latest-json.py` and the minisign
  verification on the resulting files;
- an update end to end: an installed AppImage offered a newer version
  from a local feed, installed it after the prompt and restarted; the
  same update with one byte changed was refused.

Never executed: the three workflows themselves (they pass `actionlint`),
the macOS and Windows builds, code signing, notarization, the release
upload steps, and the tray icon on a real desktop (the test display has
no tray). Expect to fix details on the first pre-release tag; that is
what it is for.
