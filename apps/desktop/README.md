# Memex app (desktop and mobile)

The native shell of the Memex apps: one Tauri v2 crate, `memex-app`, that
builds the desktop apps (Linux, macOS, Windows) and, as a library, the
Android and iOS apps.

It is deliberately thin. Everything that matters (the local instance, the
sync engine, the local API and its security) is in the headless core,
[`crates/memex-desktop`](../../crates/memex-desktop), described in
[docs/desktop.md](../../docs/desktop.md). User-facing documentation is in
[docs/apps.md](../../docs/apps.md); releasing is in
[docs/desktop-release.md](../../docs/desktop-release.md) and
[docs/mobile.md](../../docs/mobile.md).

## How the pieces fit

```
apps/desktop/
  ui/                    splash shown while the core starts (static, no script)
  scripts/icons.sh       regenerates every icon from src-tauri/icons/src/*.svg
  scripts/prepare-*.sh   settings applied to the generated Android / Xcode projects
  mobile/android/        network security config (cleartext to 127.0.0.1 only)
  src-tauri/
    tauri.conf.json      identifier, bundles, updater feed and key, deep-link scheme
    Info.plist           macOS + iOS additions; Info.ios.plist: iOS only
    macos/entitlements.plist
    build.rs             declares the commands to the access control list
    src/lib.rs           startup, core lifecycle, deep links, shutdown
    src/window.rs        main window, navigation guard, downloads, splash
    src/commands.rs      commands callable from the pages
    src/local.rs         the shell's own requests to the local instance
    src/links.rs         validation of deep links, external links, origins (pure)
    src/paths.rs         which paths may be revealed (pure)
    src/strings.rs       native strings, English and French
    src/tray.rs          tray icon and menu (desktop)
    src/updates.rs       update check, prompt, installation (desktop)
```

At startup the shell resolves the OS folders, starts the core off the
main thread, and opens the main window directly on `Desktop::entry_url()`
(`http://127.0.0.1:<port>/desktop/enter?secret=…`), which sets the local
API's cookie and redirects to the interface. A deep link received while
starting rides on that address (`&next=<path>`), so the window reaches
its page in one navigation. The interface is the web UI, unchanged,
served by the core.

On a phone there is a single window: it shows the splash first and is
then sent to the entry address. The entry's cookie is `SameSite=Strict`
and is not sent along a navigation started by another page, so the
first page is a refusal; the shell replaces it at once, from that page,
with the destination (`window::settle`). Set
`MEMEX_APP_DEBUG_SINGLE_WINDOW=1` to run a desktop debug build this way.

The crate is **not a member of the workspace** (it is in `exclude` in the
root `Cargo.toml`) and has its own `Cargo.lock` and `target/`:
`cargo test --workspace` and the static server build never compile GTK or
WebKit. Its version must equal the workspace version; a test checks it.

### Security model

- The window only loads the bundled splash and `http://127.0.0.1:<port>`.
  Any other navigation is blocked and, for `http(s)` and `mailto`, handed
  to the system browser. New-window requests go to the browser too.
- Commands are subject to Tauri's access control list. The only
  capability is created at run time, once the port is known, for the
  exact origin `http://127.0.0.1:<port>` and the window `main`
  (`links::capability`). The bundled splash can call nothing; no plugin
  command is exposed to any page.
- Commands validate their arguments: `open_external` accepts `http`,
  `https` and `mailto` only; `reveal_path` only paths inside the notes
  folder, the app data folder or the logs folder (after resolving links);
  `save_file` only fetches `/api/v1/brains/…` on the local origin.
  No command runs a program chosen by the page.
- `withGlobalTauri` is on because the web UI calls
  `window.__TAURI__.core.invoke`; the asset protocol is off; developer
  tools exist in debug builds only.

### Commands

Called by the web UI through `window.__TAURI__.core.invoke(name, args)`:

| Command | Arguments | Returns |
| --- | --- | --- |
| `app_info` | none | `{ version, platform, arch, mobile, self_update, save_file }` |
| `check_for_updates` | none | `{ available, version?, notes? }`; also shows a native dialog |
| `install_update` | none | nothing; installs the update found by the last check and restarts |
| `open_external` | `{ url }` | nothing |
| `pick_folder` | none | absolute path, or `null` if dismissed (error on mobile) |
| `reveal_path` | `{ path }` | nothing; opens a folder, or selects a file in its folder (error on mobile) |
| `save_file` | `{ url, name }` | `true` if saved, `false` if dismissed; `url` must be a file of a brain on the local origin |

## Development

Prerequisites: the Rust toolchain of the repository, `wasm-bindgen-cli`
(see the root README), the Tauri CLI, and on Linux the WebKitGTK
development packages:

```sh
cargo install tauri-cli --version '^2' --locked
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev \
    librsvg2-dev libsoup-3.0-dev libssl-dev libxdo-dev build-essential pkg-config
```

Run the app:

```sh
cargo xtask ui                      # from the repository root: builds the web UI the core embeds
cd apps/desktop/src-tauri
cargo tauri dev                     # or: cargo run
```

Rebuild the web UI (`cargo xtask ui`) and restart to see interface
changes: the UI is embedded in the binary at compile time. Without it the
core serves a placeholder page.

Checks (what `.github/workflows/desktop-ci.yml` runs):

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
packaging/apps/tests/release-meta-test.sh              # from the repository root
python3 -m unittest discover -s packaging/apps/tests   # from the repository root
```

Bundles for the current system (unsigned):

```sh
cargo tauri build --bundles deb,rpm,appimage   # Linux
cargo tauri build --bundles app,dmg            # macOS
cargo tauri build --bundles nsis               # Windows
```

### Driving a debug build from a script

Debug builds honor three environment variables (release builds do not
contain the code):

- `MEMEX_APP_DEBUG_FILE=<path>`: after each page load, the page address,
  the local port, the entry address (with its secret), the last document
  title and the list of pages loaded so far are written there as JSON;
- `MEMEX_APP_DEBUG_EVAL=<javascript>`: run in each page loaded from the
  local instance; it can report through `document.title`;
- `MEMEX_APP_DEBUG_SINGLE_WINDOW=1`: start as a phone does, with one
  window that shows the splash and is then sent into the app.

Headless run on Linux:

```sh
dbus-run-session -- xvfb-run -a env HOME=/tmp/memex-home MEMEX_APP_DEBUG_FILE=/tmp/memex.json \
    target/debug/memex-app
```

`dbus-run-session` is needed for the single-instance lock; a temporary
`HOME` keeps the run away from your own data.

### Icons

Sources are SVG files in `src-tauri/icons/src/`; `app-icon.svg` is a copy
of the web UI's `icon.svg`. After changing one, run
`apps/desktop/scripts/icons.sh` and commit the generated files.

### Mobile

See [docs/mobile.md](../../docs/mobile.md). In short, on a machine with
the Android SDK and NDK, or a Mac with Xcode:

```sh
cd apps/desktop/src-tauri
cargo tauri android init && ../scripts/prepare-android.sh && cargo tauri android dev
cargo tauri ios init && ../scripts/prepare-ios.sh && cargo tauri ios dev
```

The generated projects (`src-tauri/gen/`) are not committed.
