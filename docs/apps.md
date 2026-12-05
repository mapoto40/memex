# Desktop and mobile apps

The Memex apps keep the brains you can see on a Memex server as ordinary
folders of Markdown files on your device, in step with the server, and
show them in the same interface as the web app, online or not.

| | Systems | Installed from |
| --- | --- | --- |
| Desktop | Linux x86_64 (deb, rpm, AppImage), macOS 11+ (Apple Silicon and Intel), Windows 10/11 x86_64 | the [GitHub release](https://github.com/mlafraise/memex/releases/latest) |
| Mobile | Android 8+ (arm64, x86_64), iOS/iPadOS 16+ | Google Play / TestFlight, or the APK attached to the release |

> Status: the desktop builds are attached to pre-releases and are not yet
> signed; the mobile apps are not published on the stores yet
> ([mobile.md](mobile.md)).

An app is linked to a Memex server and an account on it, or works in
*Local mode*, with no server at all (see *Choosing a server* and *Local
mode*). It is one program: a native window (the
*shell*, `apps/desktop`) around a local Memex instance and the sync
engine (the *core*, [desktop.md](desktop.md)). Sync behavior, conflicts,
read-only folders and the security of the local API are described there
and apply to every app.

Releasing the apps: [desktop-release.md](desktop-release.md) and
[mobile.md](mobile.md).

## Choosing a server

The first screen after the welcome asks where the notes live. There are
three answers:

| | What you give | Signing in |
| --- | --- | --- |
| **Hosted by OpenMemex** | Nothing: the app knows the address of the official instance, `https://app.openmemex.dev`. | Your e-mail and password, or an invitation link. *Create an account* opens the sign-up page of the instance in your browser; confirm your e-mail address there, then sign in from the app. |
| **Self-hosted** | The address of your server, or of your team's, as you type it in a browser. An invitation link works too. | Your e-mail and password, an invitation link, or the setup key of a server that was just installed. |
| **Local** | Nothing, or a name for the history of your notes. | None: there is no server and no account (see *Local mode*). |

The address of the official instance is a single constant in the code
(`memex_core::OFFICIAL_INSTANCE_URL`). When a server does not answer, the
app says so within a few seconds, on the screen where it can be fixed:
the address for a self-hosted server, the sign-in screen for the official
instance (there is no address to correct).

**Changing server.** *Settings → This device* shows the server in use and
which of the two it is. To use another one, disconnect there; the app
then asks the question again. The notes already on the device are kept
aside, not mixed with those of the new account (see *Limits*).

## Local mode

In Local mode the app talks to no server. The notes are plain Markdown
files in the notes folder of the device, one sub-folder per brain, and
nothing leaves the device.

| | In Local mode |
| --- | --- |
| Where the brains live | In the notes folder (see *Where data lives*), `<notes folder>/<brain>`, exactly like the replicas of a connected app. The folder can be moved in *Settings → This device*. |
| Identity | No account. The app keeps a name (default "Local", changed in *Settings → Profile*) that signs the changes in the history. No e-mail address, no password. |
| Brains | Created, renamed and deleted on the device. Deleting moves the folder to `.memex-orphaned/` in the notes folder, without its history; nothing is destroyed until you delete it there. |
| Edits made with other tools | Picked up within seconds (a file watcher, plus a check at startup and every minute), so Obsidian or any editor can work in the same folders. Only the folders of brains created in the app are followed: a folder added by hand next to them is not a brain. |
| History | Recorded as on a server, in the app data folder of the device. It is not part of the notes folder and is not carried over when you connect to a server. |
| Search, links, graph, export | Work as usual, offline. |
| Sharing, members, invitations, other devices | Not available: there is nobody to reach. The interface does not offer them. |
| AI assistants | On a computer: those running on the device, once AI access is turned on; from elsewhere only through a tunnel you open (see below). |
| Notifications, password, account deletion | Not available: there is no account. |
| Backup | Yours to do: copy the notes folder. Nobody else has a copy. |
| Disconnecting | Does not exist: there is nothing to disconnect from. Leaving Local mode means connecting to a server. |

**AI assistants in Local mode.** On a computer, AI assistants can use
the brains of the device through MCP ([mcp.md](mcp.md)). It is off until
you turn on *Settings → This device → AI assistants*; the choice is
remembered.

- **On this device.** The app then shows an address,
  `http://127.0.0.1:<port>/mcp`, to give to an assistant running on the
  same computer (Claude Code, Cursor, Claude Desktop…). It answers this
  device only, and the app says so. The port is kept from one start to
  the next (47821 unless it is taken; the app then keeps the one it
  found).
- **Approval happens in the app.** There is no password in Local mode.
  The assistant opens a page in your browser that only says "approve in
  the Memex app" and shows a short code. The app shows the request, with
  the same code, on whatever screen you are on. *Review* opens the same
  consent screen as on a server: the name of the client, the folders it
  may use, reading or writing, whether it may create brains. Nothing is
  granted before you approve there, and a request left unanswered expires
  after five minutes. The browser page then returns to the assistant by
  itself.
- **Connected AIs** lists the assistants of the device and revokes them,
  as on a server.
- **From the internet, through a tunnel.** Closed unless you open it, in
  the same panel. *Temporary* gives a random `trycloudflare.com` address
  without a Cloudflare account; it changes every time the tunnel starts,
  and the assistant must then be given the new one. *Permanent* uses a
  Cloudflare tunnel of yours: you give its token and its public hostname,
  and point that hostname at `http://127.0.0.1:<port>` in Cloudflare.
  While the tunnel is open the app states that the device is reachable
  from the internet and shows the address to give. Only the endpoint for
  AI assistants is exposed, never the app; approval still happens in the
  app window only. The tunnel stops when you close it, when AI access is
  turned off and when the app quits. It never starts by itself, not even
  at the next start of the app.
- **cloudflared is not downloaded by the app.** The tunnel needs
  `cloudflared` installed on the computer (on the `PATH`, or in the usual
  places of Homebrew and of the Cloudflare installer); without it the
  panel says so and links to Cloudflare's download page.
- **Not on a phone or a tablet.** No assistant runs next to the app there
  and the system suspends it in the background: the app says that AI
  assistants need a computer, or a server.

Connecting the device to a server ends AI access on the device: the
endpoint closes, the assistants approved in Local mode are revoked and
the saved tunnel token is erased. Assistants then connect to the server.

**Connecting to a server later.** *Settings → This device → Connect to a
server…* asks the same question as the first run, without the Local
answer. After you sign in:

- The app first checks that the account may create brains and that its
  quotas (number of brains, storage) can take what the device holds. If
  not, it refuses, says why, and the device stays in Local mode exactly
  as it was.
- It creates one new brain per local brain on the server, owned by the
  account. If one cannot be created, those already created are deleted
  again and the device stays in Local mode.
- Each folder stays on the device and becomes the replica of its new
  brain (renamed if the server gave the brain another address); the sync
  engine uploads the notes. No local brain is quarantined or deleted.
  Should the app stop half-way, it finishes at the next start.
- The history recorded in Local mode is dropped: the history of each
  brain starts again on the server. The notes themselves all are
  uploaded.
- If the app is killed between the creation of the brains on the server
  and the moment it records the link, empty brains may remain on the
  account; the notes are untouched and still in Local mode. Delete the
  empty brains on the server and connect again.

**Choosing Local after having used an account.** The replicas of the
previous account are moved to the quarantine folder, like when changing
account: Local mode starts with no brain and never takes over the copy of
somebody else's brains.

Connected to a server, what works without a connection is reading,
searching and editing the notes already synced; the changes are sent when
the server is back.

## Installing

File names on the release page, for version `X.Y.Z`:

| System | File | Notes |
| --- | --- | --- |
| Windows | `Memex_X.Y.Z_windows_x86_64-setup.exe` | Installs for the current user, no administrator rights. Installs Microsoft's WebView2 runtime if it is missing (already present on Windows 11 and up-to-date Windows 10). |
| macOS, Apple Silicon | `Memex_X.Y.Z_macos_aarch64.dmg` | Open, drag Memex to Applications. |
| macOS, Intel | `Memex_X.Y.Z_macos_x86_64.dmg` | |
| Debian, Ubuntu | `Memex_X.Y.Z_linux_x86_64.deb` | `sudo apt install ./Memex_….deb` |
| Fedora, openSUSE | `Memex_X.Y.Z_linux_x86_64.rpm` | `sudo dnf install ./Memex_….rpm` |
| Other Linux | `Memex_X.Y.Z_linux_x86_64.AppImage` | `chmod +x`, then run. Needs FUSE 2 (`libfuse2`) on some distributions. |
| Android (sideload) | `Memex_X.Y.Z_android.apk` | Allow installation from your browser or file manager when asked. Until the project signs its builds the file is named `…_android-trial.apk`: uninstall it before installing a later version. |

The Linux packages need WebKitGTK 4.1 (Ubuntu 22.04, Debian 12, Fedora 38
or newer); the deb and rpm declare it as a dependency. The tray icon
needs an app-indicator host (present on KDE, Xfce, Cinnamon, Ubuntu's
GNOME; plain GNOME needs the *AppIndicator* extension).

**Unsigned builds.** Until the project signs its builds
([desktop-release.md](desktop-release.md)), the systems warn:

- macOS: "Memex cannot be opened because the developer cannot be
  verified". Right-click the app, *Open*, then *Open* again; on macOS 15
  and later, *System Settings → Privacy & Security → Open Anyway*.
- Windows: SmartScreen shows "Windows protected your PC". *More info*,
  then *Run anyway*.

## Where data lives

| | Notes (default) | App data | Logs |
| --- | --- | --- | --- |
| Linux | `~/Memex` | `~/.local/share/io.github.mlafraise.memex` (`$XDG_DATA_HOME`) | `~/.local/share/io.github.mlafraise.memex/logs` |
| macOS | `~/Memex` | `~/Library/Application Support/io.github.mlafraise.memex` | `~/Library/Logs/io.github.mlafraise.memex` |
| Windows | `%USERPROFILE%\Memex` | `%APPDATA%\io.github.mlafraise.memex` | `%LOCALAPPDATA%\io.github.mlafraise.memex\logs` |
| Android | `Android/data/io.github.mlafraise.memex/files/Documents` on the shared storage | the app's private storage | the app's private storage |
| iOS | the app's *Documents* folder (*Files → On My iPhone → Memex*) | the app's container | the app's container |

- **Notes** are plain files, one folder per brain. On desktop the folder
  can be changed in *Settings → This device*; the app moves the files.
- **App data** holds the local database, the local history, the search
  index, the sync state and `desktop.json` (server address, account, or
  the fact that the app is in Local mode).
  The choice between the official instance and a self-hosted server is
  not stored apart: it is what the server address says.
  Everything in it can be rebuilt from the server and the notes; in
  Local mode the history exists nowhere else.
- **The app token** (the only credential kept) is in the system keychain
  on desktop (Keychain, Credential Manager, Secret Service), and falls
  back to the file `credentials` (owner-only) in the app data folder
  when there is no keychain. On Android and iOS it is always that file,
  inside the app's sandbox.
- **Logs**: `memex.log`, rotated at 2 MB, five files kept. When the app
  cannot start, its error dialog has an *Open logs folder* button.

Uninstalling the app leaves the notes and the app data in place on
desktop. Delete the folders above to remove them; disconnect in
*Settings → This device* first to close the session on the server.

## Tray icon (desktop)

Closing the window does not quit: the app stays in the tray and keeps
syncing. The first time, a notification says so.

The menu, the notification and the app's dialogs are in English or
French, following the language of the connected account.

The icon shows the sync status (a dot: blue while syncing, gray offline,
red on error; on macOS the icon is monochrome and the status is in the
menu). The menu:

| Entry | Effect |
| --- | --- |
| *(status line)* | Up to date, Syncing…, Offline, Sync problem, Not connected, On this device only (Local mode) |
| Open Memex | Shows the window (also: click the icon on Windows and Linux, or launch the app again) |
| Sync now | Runs a sync pass on every brain (disabled while not connected and in Local mode) |
| Open notes folder | Opens the notes folder in the file manager |
| Check for updates… | See below |
| Launch at login | Off by default. Starts the app hidden in the tray when you log in. |
| Quit Memex | Lets running sync passes save their state, then stops |

Only one instance runs: launching the app again shows the window of the
running one.

## Updates

**Desktop.** The app looks for a new version 30 seconds after it starts
and every six hours, by reading
`https://github.com/mlafraise/memex/releases/latest/download/latest.json`.
Nothing but that request leaves the machine (GitHub sees the IP address).
Pre-releases are never offered.

When a version is available, a dialog asks before anything is downloaded.
*Install and restart* downloads the update, verifies its signature
against the public key built into the installed app, installs it and
restarts. An update that is unsigned, signed with another key, or signed
for another version than the one announced is refused. *Later* dismisses
the offer until the next start (or *Check for updates…*).

| Installed from | Updates |
| --- | --- |
| Windows installer, macOS dmg, AppImage | by the app itself |
| deb, rpm | The app tells you a version is available and opens the download page; install the new package. The app cannot replace files owned by the package manager. |

**Mobile.** Updates come from the store (or by installing a newer APK).
The app does not check.

The app and the server are released together and speak a versioned sync
protocol; update both when you can, the server first.

## Deep links

The apps register the `memex://` scheme. One link is understood:

```
memex://connect?server=<address>&invitation=<token>
```

It opens the app on its connection page with the server address and the
invitation filled in; nothing is sent until you confirm. Both parameters
are optional and must be percent-encoded. `server` must be an `http(s)`
address or a bare host name; anything else, and any other `memex://`
link, is ignored.

Example, for an invitation e-mail:

```
memex://connect?server=https%3A%2F%2Fmemex.example.org&invitation=AbC123
```

On Linux the scheme is registered for the user the first time the app
runs (`xdg-mime`); on the other systems by the installer.

## Limits

- **Mobile syncs in the foreground only.** Android and iOS suspend an app
  shortly after it leaves the screen; the local instance and the sync
  engine stop with it. Changes made elsewhere arrive when you open the
  app again (a pass runs at once), and edits made offline are sent then.
  There is no background sync and no push notification.
- **Mobile saves attachments through the system's picker.** *Download*
  on a phone opens the system's "save to" screen instead of writing to a
  downloads folder.
- **Mobile keeps notes in the app's own folder.** They can be reached
  from other apps through the system's file browser (iOS *Files*; on
  Android, a file manager with access to `Android/data`, or a computer
  over USB), but the folder cannot be moved.
- **Linux auto-update is for the AppImage only** (see above).
- **No Linux arm64, no Windows arm64, no 32-bit Android** builds yet.
- **One account per device user.** Connecting to another server or
  account moves the previous replicas to the quarantine folder
  ([desktop.md](desktop.md)). Brains made in Local mode are the
  exception: they are uploaded to the account (see *Local mode*).
- **AI assistants in Local mode: computers only**, and the tunnel needs
  `cloudflared` already installed. A web page of another site (an
  assistant running in a browser tab) cannot use the loopback address; it
  goes through the tunnel (see *Local mode*).
- **The tray needs a host** on Linux (see *Installing*). Without one the
  app still runs in the background after its window is closed; launch it
  again to get the window back.
