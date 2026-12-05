# Mobile apps (Android, iOS)

The mobile apps are the desktop app's crate (`apps/desktop/src-tauri`)
built with Tauri v2 mobile: the same shell, the same core, the same web
interface in its phone layout. This document is for the person who
publishes them. What users see: [apps.md](apps.md). Desktop releases:
[desktop-release.md](desktop-release.md).

**State of this work.** No Android SDK, NDK or Xcode was available where
it was written: the mobile apps have **never been built or run**. The
Rust code type-checks for Android, the phone's startup path (one window,
splash first) was exercised on a Linux desktop build, and the
configuration and the workflow are in place. Budget time for the first
build on each platform; the known risks are listed at the end.

## How mobile differs from desktop

| | Desktop | Mobile |
| --- | --- | --- |
| Notes folder | `~/Memex`, movable | the app's documents folder, fixed |
| App token | system keychain | file in the app's sandbox (see *Credentials*) |
| Sync | while the app runs, window closed or not | **only while the app is on screen** |
| Tray, launch at login, single instance | yes | no (the system handles it) |
| Updates | by the app | by the store |
| Start | a small splash window while the core starts, then the main window | the one window shows the splash at once, the core starts off the main thread, then the window is sent into the app |
| Attachments | the webview downloads; a save dialog follows | the interface calls `save_file`: the system's document picker (see *Saving files*) |
| Native strings | English or French, following the account's language | same (dialogs only) |
| `pick_folder`, `reveal_path` | available | answer an error; `app_info.mobile` is `true` |
| Back button (Android) | — | goes back in the interface's history; at its start, the system's default (leaves the app without closing it on Android 12+) |

**Foreground sync is a platform constraint, not a missing feature.** The
core is a local web server plus a sync engine inside the app's process;
both systems suspend that process shortly after the app leaves the
screen. When the app returns, the shell checks that the local server
still answers and restarts the core if the system closed its socket
(`revive` in `src/lib.rs`), and a sync pass runs. Real background sync
would need a platform background task (WorkManager, `BGTaskScheduler`)
driving the sync engine without the web server; that is a separate piece
of work.

**Network rules.** The window loads `http://127.0.0.1:<port>`:

- Android: `apps/desktop/mobile/android/network_security_config.xml`
  allows cleartext to `127.0.0.1` only; everything else the web view
  loads must be HTTPS.
- iOS: `Info.plist` sets `NSAllowsLocalNetworking`, App Transport
  Security's exception for local addresses only.

The sync engine itself talks to the server with its own TLS stack
(rustls with the Mozilla root certificates, as on desktop): a server
behind a private certificate authority is not reachable from the apps.

**Deep links.** `memex://connect?…` ([apps.md](apps.md)) is declared for
both platforms from `plugins.deep-link.mobile` in `tauri.conf.json`.
Universal links / app links (`https://<your-domain>/connect?…` opening
the app) are optional and need a domain you control: add an entry
`{ "scheme": ["https"], "host": "<domain>", "pathPrefix": ["/connect"] }`
there, serve `/.well-known/assetlinks.json` (Android; contains the SHA-256
of the signing certificate) and `/.well-known/apple-app-site-association`
(iOS; contains `<TeamID>.io.github.mlafraise.memex`) from that domain, and extend
`links::connect_path` to accept that `https` form. Not done: there is no
project domain to associate.

**Credentials.** The app token is kept in a file inside the app's private
storage, not in the Android Keystore or the iOS Keychain. Evaluation:
the official Tauri plugins offer no keychain access (Stronghold is an
encrypted file needing its own password; the biometric plugin only
prompts); the community keychain/keystore plugins are small and
unaudited. The `keyring` crate used on desktop supports the iOS Keychain
but has no Android backend. Trade-off accepted for now: the file is
protected by the system's per-app sandbox (and by iOS data protection
when the device is locked), which holds unless the device is rooted or
jailbroken. Follow-up worth doing: enable the core's `keychain` feature
on iOS.

**Backups.** A device backup that included the app's private files would
carry the session to wherever it is restored. On Android,
`scripts/prepare-android.sh` sets `android:allowBackup="false"` (the
notes are on the server; nothing is lost). On iOS the app's files are
part of iCloud and computer backups, and nothing excludes the token yet:
moving it to the Keychain (previous paragraph) is the fix. A session can
be closed from the server side at any time.

## Saving files

A phone's webview ignores download links, so the interface asks the
shell: `save_file { url, name }`, offered when `app_info.save_file` is
`true`. The shell checks that the address is a file of a brain on the
local instance, fetches it itself (with the launch secret, obtained
through the entry address, not the webview's cookies), opens the
system's "save to" picker and writes the file where the user points.

Plugins: the official `tauri-plugin-dialog` (save dialog: Android's
*create document* picker, iOS's document export picker) and
`tauri-plugin-fs` (writes to the handle the picker returns). Both are
maintained by the Tauri team with the rest of the plugins used here.
The alternatives were community share-sheet plugins, each a small
single-maintainer project; a share sheet is also the wrong tool for
"keep this file", since it offers apps rather than a place.

## Project identity

Set once in `apps/desktop/src-tauri/tauri.conf.json`:

| Setting | Value | Notes |
| --- | --- | --- |
| `identifier` | `io.github.mlafraise.memex` | Android application id and iOS bundle id. **Cannot be changed after the first store upload.** It is derived from the owner's GitHub account; to use a domain of your own instead, see [desktop-release.md](desktop-release.md#bundle-identifier). |
| `productName` | `Memex` | Name under the icon. |
| `bundle.android.minSdkVersion` | 26 (Android 8.0) | The system WebView is still updated there; the interface needs a recent one. |
| `bundle.iOS.minimumSystemVersion` | 16.0 | The interface uses CSS features Safari gained in 15.4. |

Versions: the stores want a plain `X.Y.Z` and a build number that grows
with every upload. `packaging/apps/release-meta.sh` derives both from
the tag (`v0.2.0-rc.3` → version `0.2.0`, build `20003`; the final
`v0.2.0` → build `20099`), and the workflow passes them to the builds.

## What the workflow does

`.github/workflows/mobile-release.yml` runs on `v*` tags and by hand
(*Actions → Mobile release → Run workflow*; leave the tag empty for a
trial build of a branch that publishes nothing).

The Android and Xcode projects (`src-tauri/gen/`) are not committed.
They are produced by `cargo tauri android init` / `ios init` from the
templates of the Tauri CLI, whose version the workflow pins; a committed
copy would have to be regenerated and re-reviewed at every CLI update,
and they could not be generated or tested where this was written. The
few project-specific settings live in `apps/desktop/scripts/prepare-*.sh`
and `tauri.conf.json`.

**Android job** (Ubuntu): installs JDK 17, the Android SDK and the NDK;
builds the web UI; runs `cargo tauri android init` (the Gradle project,
`src-tauri/gen/android`, is generated, not committed) and
`apps/desktop/scripts/prepare-android.sh` (icons, network security
config, no cloud backup, permission check); builds an APK and an AAB for `arm64-v8a` and
`x86_64`; signs them; checks that the APK requests no permission besides
`INTERNET`; attaches the APK to the GitHub release; uploads the AAB to
the Play *internal testing* track.

**iOS job** (macOS): `cargo tauri ios init`, `scripts/prepare-ios.sh`
(icons), `cargo tauri ios build --export-method app-store-connect`
signed through the App Store Connect API key, upload to TestFlight with
`altool`.

Without secrets:

| Missing | Result |
| --- | --- |
| Android keystore | APK signed with a throwaway key (installable for testing, cannot be upgraded to a real release) and attached to the release as `Memex_X.Y.Z_android-trial.apk`; AAB unsigned, nothing uploaded to Play. Warning in the summary. |
| Play service account | Signed files in the workflow artifacts and on the release; no Play upload. |
| Apple secrets | No iOS app. The job only compiles the Rust code for `aarch64-apple-ios`, and says so in the summary. |

### Secrets

| Secret | What it is | Where it comes from | Needed for |
| --- | --- | --- | --- |
| `ANDROID_KEYSTORE` | Upload keystore (`.jks`), base64 | `keytool`, below | signed Android builds |
| `ANDROID_KEYSTORE_PASSWORD` | Keystore password | chosen at creation | signed Android builds |
| `ANDROID_KEY_ALIAS` | Alias of the key | chosen at creation (`upload`) | signed Android builds |
| `ANDROID_KEY_PASSWORD` | Key password | omit if the same as the keystore's | optional |
| `PLAY_SERVICE_ACCOUNT_JSON` | Service account key, the whole JSON | Google Cloud, below | Play upload |
| `APPLE_API_KEY`, `APPLE_API_ISSUER`, `APPLE_API_KEY_P8` | App Store Connect API key (*App Manager* role) | App Store Connect → *Users and Access → Integrations* | iOS build and TestFlight |
| `APPLE_TEAM_ID` | Team ID (10 characters) | developer.apple.com → *Membership* | iOS build |
| `IOS_CERTIFICATE`, `IOS_CERTIFICATE_PASSWORD`, `IOS_MOBILE_PROVISION` | *Apple Distribution* certificate (`.p12`, base64), its password, App Store provisioning profile (base64) | developer.apple.com → *Certificates, IDs & Profiles* | optional: manual signing |

Repository variable (not secret) `PLAY_RELEASE_STATUS`: `draft`
(default) or `completed`; see *Android* step 7.

## Android

### One-time setup

1. **Play Console account.** play.google.com/console, 25 USD once.
   Identity verification takes a few days. A *personal* account created
   after November 2023 must run a closed test with at least 12 testers
   for 14 days before it may publish to production; an *organization*
   account (needs a D-U-N-S number) does not.
2. **Upload keystore.** Generate, then store the file and its password
   offline in two places:

   ```sh
   keytool -genkeypair -v -keystore memex-upload.jks -alias upload \
       -keyalg RSA -keysize 4096 -validity 10000
   base64 -w0 memex-upload.jks    # → secret ANDROID_KEYSTORE
   ```

   Accept **Play App Signing** when creating the app: Google then holds
   the key users' devices verify, and this keystore is only the *upload*
   key, which Google can reset if it is lost. The APK attached to GitHub
   releases is signed with the upload key directly: it and a Play
   install are signed differently and **cannot update each other**
   (uninstall first; notes in the app's folder are deleted with it, the
   server has them).
3. **Create the app** in Play Console: name *Memex*, type *App*, free.
   The package name is fixed by the first upload: `io.github.mlafraise.memex`.
4. **First upload by hand.** Google's API cannot create the first
   release. Run the workflow, download `Memex_X.Y.Z_android.aab` from
   its artifacts, and upload it in *Testing → Internal testing → Create
   new release*.
5. **Service account for later uploads.** Google Cloud console → create
   a project → enable *Google Play Android Developer API* → *IAM →
   Service accounts → Create* → *Keys → Add key → JSON*. In Play Console
   → *Users and permissions → Invite new users*, invite the service
   account's e-mail with *Release to testing tracks* for this app. Put
   the JSON in `PLAY_SERVICE_ACCOUNT_JSON`. Access can take up to a day
   to become effective.
6. **Store listing and declarations** (below). The app cannot leave
   internal testing without them.
7. While the app has never been reviewed, uploads through the API must
   be drafts (the default here): finish each rollout in Play Console.
   After the first approved release, set the repository variable
   `PLAY_RELEASE_STATUS` to `completed`.

### Store listing assets

| Asset | Format |
| --- | --- |
| App icon | 512 × 512 PNG, 32-bit, up to 1 MB. Export from `apps/desktop/src-tauri/icons/src/app-icon.svg`. |
| Feature graphic | 1024 × 500 PNG or JPEG, no transparency |
| Phone screenshots | 2 to 8, PNG or JPEG, 16:9 or 9:16, each side between 320 and 3840 px |
| Tablet screenshots (7" and 10") | optional, recommended; same format |
| Short description | up to 80 characters |
| Full description | up to 4000 characters |
| Privacy policy | a public URL (required because the app handles account data) |
| Category, contact e-mail | *Productivity*; an address that is read |

Also required: content rating questionnaire (no objectionable content;
the app shows user-provided notes), target audience (not directed at
children), ads declaration (**no ads**), and the declarations Play adds
over time (news, health, financial features: none apply).

### Data safety form

Facts to answer from, all verifiable in the code:

- The publisher of the app receives **nothing**: no analytics, no crash
  reporting, no advertising or third-party SDK, no update check on
  mobile.
- The app sends the account's e-mail address, name and password (at
  sign-in), and the user's notes and attachments, to **the Memex server
  the user typed in**, which the user or their organization operates.
- Transport is HTTPS. Plain HTTP is accepted only for a server on the
  device itself or on the local network.
- Data stays on the device in the app's storage until the user deletes
  the files or uninstalls. Removing a space from the app moves its
  notes aside in that storage; it does not delete them.
- Permissions: `INTERNET` only.

Google counts as "collected" any user data the app transmits off the
device, whoever receives it, so the cautious answers are:

| Question | Answer |
| --- | --- |
| Does the app collect or share user data? | Yes (collects), not shared |
| Data types | *Personal info*: name, e-mail address. *Files and docs* and *App activity → other user-generated content*: the notes. |
| Purpose | App functionality |
| Processed ephemerally? | No |
| Required or optional? | Required |
| Encrypted in transit? | Yes for internet servers; if you want to answer an unqualified "yes", remove the local-network HTTP allowance in the core first |
| Can users request deletion? | Yes. In the app: *Settings → Profile → Delete my account*. Give the web URL described below. |

**Account deletion.** Accepting an invitation creates an account, so
both stores require a way to delete it. The app has one: *Settings →
Profile → Delete my account*, which deletes the account on the server
the user is connected to. That satisfies the in-app half of Google
Play's requirement. Play's *Data safety* form also asks for a **web URL
where deletion can be requested without the app**; you must provide it.
Since accounts live on servers you do not run, the page (on the project
site or in the repository's documentation) should say, in the listing's
languages:

- how to delete the account from the web interface of the user's own
  server (the same *Settings → Profile → Delete my account*);
- that a user who can no longer sign in must ask the administrator of
  that server, and how to reach you if they do not know who that is;
- what deletion removes and what it keeps. Write this from the server's
  actual behavior at the time of the listing (what happens to notes the
  person wrote in shared brains is the question reviewers ask).

The answers above are a judgment call for the publisher; the facts they
rest on are what must stay true.

### Building locally

Any system with JDK 17, Android Studio (SDK, NDK, platform tools) and
`ANDROID_HOME` / `NDK_HOME` set:

```sh
rustup target add aarch64-linux-android x86_64-linux-android
cargo xtask ui --release
cd apps/desktop/src-tauri
cargo tauri android init
../scripts/prepare-android.sh
cargo tauri android dev                                   # emulator or USB device
cargo tauri android build --apk --target aarch64 x86_64   # unsigned release APK
```

Run `prepare-android.sh` again whenever `gen/android` is regenerated.

## iOS

### One-time setup

1. **Apple Developer Program**, 99 USD per year (the membership used for
   the macOS app). Individual: a day or two. Organization: D-U-N-S
   number and verification, one to several weeks.
2. **Bundle ID.** developer.apple.com → *Certificates, IDs & Profiles →
   Identifiers → +* → *App IDs → App* → explicit bundle ID
   `io.github.mlafraise.memex`. No capability needs to be enabled (add *Associated
   Domains* only if you set up universal links).
3. **App record.** App Store Connect → *Apps → +* → *New App*: platform
   iOS, name *Memex* (must be unique on the store; have a fallback),
   primary language, the bundle ID above, SKU `memex-ios`.
4. **API key.** App Store Connect → *Users and Access → Integrations →
   App Store Connect API* → generate a team key with the **App Manager**
   role. Secrets: `APPLE_API_KEY` (key ID), `APPLE_API_ISSUER`,
   `APPLE_API_KEY_P8` (file content; downloadable once), and
   `APPLE_TEAM_ID`. With this key Xcode creates the distribution
   certificate and the provisioning profile by itself.
   If your organization does not allow that (cloud-managed certificates
   need the *Admin* role), sign manually: create an *Apple Distribution*
   certificate and an *App Store* provisioning profile for
   `io.github.mlafraise.memex`, and set `IOS_CERTIFICATE`,
   `IOS_CERTIFICATE_PASSWORD`, `IOS_MOBILE_PROVISION`.
5. **App privacy** (App Store Connect → *App Privacy*): **Data Not
   Collected**. Apple's definition of "collect" is data the developer or
   its partners can access; here everything goes to the user's own
   server. A privacy policy URL is still required.
6. **Export compliance.** `Info.ios.plist` declares
   `ITSAppUsesNonExemptEncryption = false`: the app's only encryption is
   standard TLS (HTTPS) to the server, plus hashing. In the App Store
   Connect questionnaire, the precise answer is that the app uses
   standard encryption algorithms through its own library rather than
   Apple's (the TLS stack is compiled into the app). That is exempt from
   US export documentation, but Apple asks for a French encryption
   declaration when such an app is distributed in France: either file it
   (ANSSI, free, a few weeks) or leave France out of the availability
   list until it is done.

### TestFlight flow

1. Push a tag (or run the workflow by hand with *stores* checked). The
   iOS job uploads the build.
2. Apple processes it (minutes to an hour); it then appears under
   *TestFlight*.
3. *Internal testing* (up to 100 members of your team): available at
   once, no review.
4. *External testing* (up to 10 000 testers, public link possible): the
   first build of each version goes through a short Beta App Review.
5. Release: *App Store → +Version*, select the build, fill the listing,
   submit for review.

Listing assets: screenshots for the 6.9" iPhone (1320 × 2868 or
1290 × 2796), and for the 13" iPad (2064 × 2752 or 2048 × 2732) if iPad
stays enabled; description, keywords, support URL, privacy policy URL.
The icon comes from the build.

### App Review notes

The reviewer cannot use the app without a server. Provide, in *App
Review Information*:

- **A demo server**: a Memex instance reachable over HTTPS that stays up
  during review (reviews are often run from the USA, outside office
  hours), with a brain containing a few notes.
- **A demo account** on it: address, e-mail, password. Write the server
  address in the *Notes* field, with: "Memex is a client for
  self-hosted Memex servers. On first launch enter the server address
  below, choose *I have an account* and sign in with the demo account."
- State that the app has no purchases, no ads and no tracking, and that
  account creation happens only through an invitation issued by a
  server's administrator.

Points a reviewer may raise, and the honest answers:

- *Guideline 5.1.1(v), account deletion.* Apps that let people create an
  account must let them start its deletion in the app. Accepting an
  invitation creates an account; the app offers *Settings → Profile →
  Delete my account*. Say where it is in the review notes, and make
  sure the demo account can reach it (the reviewer may try it: use a
  demo server you can restore).
- *Guideline 4.2, minimum functionality.* The app is not a wrapped
  website: it stores the notes on the device, works offline and syncs.
  Say so.
- *Guideline 2.1, completeness.* A demo server that is down is the most
  common cause of rejection for this kind of app.

### Building locally (needs a Mac)

iOS apps can only be built with Xcode, on macOS. For a maintainer with a
Mac:

```sh
xcode-select --install          # and Xcode itself, from the App Store
brew install cocoapods
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
cargo install tauri-cli --version '^2' --locked
cargo install wasm-bindgen-cli --version 0.2.130 --locked

cargo xtask ui --release
cd apps/desktop/src-tauri
export APPLE_DEVELOPMENT_TEAM=<Team ID>     # sign in to Xcode with the account first
cargo tauri ios init
../scripts/prepare-ios.sh
cargo tauri ios dev                         # simulator, or a connected iPhone
cargo tauri ios build --export-method app-store-connect   # IPA under gen/apple/build
```

`cargo tauri ios dev --open` opens the generated project in Xcode, to
run on a device and read the device log. Upload an IPA by hand with
*Transporter* (App Store) or `xcrun altool --upload-app`.

Without a Mac, the workflow is the only way to build: it runs on
GitHub's macOS runners, signs with the API key, and uploads to
TestFlight; a physical iPhone enrolled in TestFlight is then the test
device. Debugging a failing iOS build without a Mac means reading the
workflow log.

## Known risks for the first builds

What was checked without the platform toolchains:

- **Android, type-check only.** `cargo clippy --lib --target
  aarch64-linux-android -- -D warnings` passes for the shell, in debug
  and release profiles: every dependency, the core and the shell's
  mobile code compile as far as Rust is concerned. This was done with a
  stand-in C toolchain (the host's `clang` targeting Android, with
  glibc's arm64 headers in place of the NDK's), so the C parts of `ring`,
  `blake3` and SQLite were not really built for Android, and nothing
  was linked, packaged or run.

  ```sh
  rustup target add aarch64-linux-android
  sudo apt-get install clang libc6-dev-arm64-cross
  cd apps/desktop/src-tauri
  CC_aarch64_linux_android=clang AR_aarch64_linux_android=llvm-ar \
  CFLAGS_aarch64_linux_android="--target=aarch64-linux-android26 -isystem /usr/aarch64-linux-gnu/include" \
      cargo clippy --lib --target aarch64-linux-android -- -D warnings
  ```

- **iOS, partially.** `cargo check -p memex-desktop --target
  aarch64-apple-ios` type-checks the pure-Rust dependencies that do not
  sit above C code and stops at the build scripts of `ring`, `blake3`
  and `libsqlite3-sys`, which call `xcrun` (Xcode). Nothing above those
  three, and none of the shell, has been compiled for iOS.

| Risk | Where | What to expect |
| --- | --- | --- |
| C code in dependencies | `ring` (TLS), `libsqlite3-sys` (bundled SQLite), `blake3` | Need the NDK's / Xcode's C compiler; all three support both platforms. Should just work in CI. |
| File watcher | `notify` in `memex-sync` | inotify on Android (fine); kqueue on iOS, where watching the app's own folder works but changes made by other apps through *Files* may be missed until the next periodic pass (60 s) |
| Keychain | `keyring` | Not compiled on mobile (the `keychain` feature is desktop-only in the shell's `Cargo.toml`) |
| Listener after suspension | core's local server | iOS may close the listening socket of a suspended app; handled by `revive`, untested |
| Entering the app from the splash | `window::replace`, `window::settle` | The entry cookie is `SameSite=Strict`, so the first page after the splash is a refusal that the shell replaces at once with the app (one extra, invisible-in-history load). Exercised on WebKitGTK in a desktop debug build (`MEMEX_APP_DEBUG_SINGLE_WINDOW=1`); the Android and iOS webviews should behave the same and were not tried. A brief flash of the refusal text is possible. |
| Generated projects | `prepare-android.sh` | Tested against the Android manifest template of Tauri CLI 2.13.0; the CLI version is pinned in the workflow for that reason |
| Saving attachments | `save_file` in `src/commands.rs` | Works on desktop. On mobile it relies on the document picker of `tauri-plugin-dialog` and on `tauri-plugin-fs` to write to what the picker returns (a `content://` handle on Android, a security-scoped URL on iOS): compiled for Android, never run on either. On iOS the picker creates an empty file of the same name in the notes folder first; the shell removes it and avoids names already taken there. |
| Edge-to-edge | Android | The generated activity draws edge to edge; the interface already pads with `env(safe-area-inset-*)`, which the Android web view honors from version 136 |
| 32-bit Android | — | Not built (`armv7`); add the target to the workflow if needed, after checking that the search index builds there |
