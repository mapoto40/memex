//! Desktop and mobile app mode: the UI talks to a local Memex instance that
//! syncs with a remote server. Types of the `/api/v1/desktop/*` contract,
//! the summary shown in the status footer, and parsing of what people paste
//! into the onboarding form.

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Conflict {
    pub path: String,
    pub conflict_path: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct BrainSync {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub pending: u32,
    #[serde(default)]
    pub last_sync: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub conflicts: Vec<Conflict>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct SyncState {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub last_sync: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub brains: Vec<BrainSync>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct DesktopUser {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct DesktopState {
    #[serde(default)]
    pub desktop: bool,
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub server_url: Option<String>,
    /// What the server is; absent while no server is linked, and from a
    /// core that predates the choice.
    #[serde(default, deserialize_with = "known_mode")]
    pub mode: Option<ServerMode>,
    /// Address of the official instance, offered as "Hosted by OpenMemex".
    #[serde(default)]
    pub hosted_url: String,
    #[serde(default)]
    pub user: Option<DesktopUser>,
    #[serde(default)]
    pub local_folder: String,
    /// The folder that holds the notes of every space.
    #[serde(default)]
    pub notes_folder: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub sync: SyncState,
    /// The space the window shows; absent before the first one exists.
    #[serde(default)]
    pub space: Option<String>,
    #[serde(default)]
    pub spaces: Vec<SpaceState>,
    #[serde(default)]
    pub moves: Vec<MoveState>,
}

/// One of the places the app keeps brains in: an account on a server, or
/// this device alone.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct SpaceState {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, deserialize_with = "known_mode")]
    pub mode: Option<ServerMode>,
    #[serde(default)]
    pub server_url: Option<String>,
    #[serde(default)]
    pub user: Option<DesktopUser>,
    #[serde(default)]
    pub connected: bool,
    /// Where its brains are on this device.
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub pending: u32,
    #[serde(default)]
    pub error: Option<String>,
}

impl SpaceState {
    pub fn is_local(&self) -> bool {
        self.mode == Some(ServerMode::Local)
    }

    /// A server space whose session ended: its brains stay, read-only
    /// until the same account signs in again.
    pub fn is_signed_out(&self) -> bool {
        !self.is_local() && !self.connected
    }

    /// The account, as one short line (empty for the Local space).
    pub fn account(&self) -> String {
        if self.is_local() {
            return String::new();
        }
        self.user
            .as_ref()
            .map(|u| if u.email.is_empty() { u.name.clone() } else { u.email.clone() })
            .unwrap_or_default()
    }

    /// The state of the dot next to its name.
    pub fn dot(&self) -> SpaceDot {
        if self.is_local() {
            SpaceDot::Ok
        } else if !self.connected {
            SpaceDot::Off
        } else {
            match self.status.as_str() {
                "offline" => SpaceDot::Off,
                "error" => SpaceDot::Error,
                "syncing" => SpaceDot::Busy,
                _ => SpaceDot::Ok,
            }
        }
    }

    /// The key of the words that say the same as the dot.
    pub fn status_key(&self) -> &'static str {
        if self.is_local() {
            "ui-space-status-local"
        } else if !self.connected {
            "ui-space-status-signed-out"
        } else {
            match self.status.as_str() {
                "offline" => "ui-space-status-offline",
                "error" => "ui-space-status-error",
                "syncing" => "ui-space-status-syncing",
                _ => "ui-space-status-synced",
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceDot {
    Ok,
    Busy,
    Off,
    Error,
}

/// A brain being copied to another space.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct MoveState {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub from_space: String,
    #[serde(default)]
    pub to_space: String,
    #[serde(default)]
    pub to_slug: String,
    #[serde(default)]
    pub remove_source: bool,
    /// `copying`, `uploading`, `done` or `failed`.
    #[serde(default)]
    pub stage: String,
    #[serde(default)]
    pub error: Option<String>,
}

impl MoveState {
    pub fn is_running(&self) -> bool {
        self.stage == "copying" || self.stage == "uploading"
    }
}

/// A request of an AI client waiting for the user's decision in the app.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct AiRequest {
    #[serde(default)]
    pub id: String,
    /// Also shown on the page in the browser, to tell requests apart.
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub client_name: String,
    #[serde(default)]
    pub redirect_host: String,
    /// Came through the tunnel rather than from this device.
    #[serde(default)]
    pub remote: bool,
    #[serde(default)]
    pub expires_at: i64,
}

/// The tunnel that makes the device reachable from the internet.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct AiTunnel {
    /// Tunnels exist on this kind of device (not on phones).
    #[serde(default)]
    pub available: bool,
    /// `cloudflared` is installed on the device.
    #[serde(default)]
    pub cloudflared: bool,
    /// `off`, `quick` or `named`.
    #[serde(default)]
    pub mode: String,
    /// `off`, `starting` or `on`.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default)]
    pub has_token: bool,
    #[serde(default)]
    pub retrying: bool,
}

impl AiTunnel {
    pub fn is_off(&self) -> bool {
        self.status.is_empty() || self.status == "off"
    }
}

/// Local mode: access for AI assistants (`GET /desktop/ai`).
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct AiState {
    /// AI access exists here: Local mode, on a computer.
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub listening: bool,
    #[serde(default)]
    pub port: Option<u16>,
    /// The address for an assistant running on this device.
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub tunnel: AiTunnel,
    #[serde(default)]
    pub requests: Vec<AiRequest>,
}

impl AiState {
    /// The requests the user can still answer at `now`.
    pub fn waiting(&self, now: i64) -> Vec<AiRequest> {
        self.requests.iter().filter(|r| r.expires_at == 0 || r.expires_at > now).cloned().collect()
    }
}

/// What the app works with: a server it mirrors an account of, or this
/// device alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerMode {
    /// The official instance: nothing to type.
    Hosted,
    /// A server whose address the user gives.
    SelfHosted,
    /// No server and no account: the notes stay on this device.
    Local,
}

/// A mode this version does not know reads as none, like an absent one.
fn known_mode<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<ServerMode>, D::Error> {
    let text = Option::<String>::deserialize(de)?;
    Ok(text.as_deref().and_then(ServerMode::parse))
}

impl ServerMode {
    pub fn parse(text: &str) -> Option<ServerMode> {
        ServerMode::ALL.into_iter().find(|mode| mode.as_str() == text)
    }

    pub const ALL: [ServerMode; 3] = [ServerMode::Hosted, ServerMode::SelfHosted, ServerMode::Local];
    /// The modes that link to a server: what Local mode can move to.
    pub const SERVERS: [ServerMode; 2] = [ServerMode::Hosted, ServerMode::SelfHosted];

    /// The value the core expects in `POST /desktop/connect`.
    pub fn as_str(self) -> &'static str {
        match self {
            ServerMode::Hosted => "hosted",
            ServerMode::SelfHosted => "self_hosted",
            ServerMode::Local => "local",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            ServerMode::Hosted => "ui-connect-mode-hosted",
            ServerMode::SelfHosted => "ui-connect-mode-self",
            ServerMode::Local => "ui-connect-mode-local",
        }
    }

    pub fn hint_key(self) -> &'static str {
        match self {
            ServerMode::Hosted => "ui-connect-mode-hosted-hint",
            ServerMode::SelfHosted => "ui-connect-mode-self-hint",
            ServerMode::Local => "ui-connect-mode-local-hint",
        }
    }

    /// Ways to sign in that make sense there. Nobody sets up the official
    /// instance with a setup key.
    pub fn offers_setup_key(self) -> bool {
        self == ServerMode::SelfHosted
    }

    pub fn icon(self) -> &'static str {
        match self {
            ServerMode::Hosted => "globe",
            ServerMode::SelfHosted => "home",
            ServerMode::Local => "device",
        }
    }
}

impl DesktopState {
    pub fn current_space(&self) -> Option<&SpaceState> {
        let id = self.space.as_deref()?;
        self.spaces.iter().find(|s| s.id == id)
    }

    pub fn space_named(&self, id: &str) -> String {
        self.spaces.iter().find(|s| s.id == id).map(|s| s.name.clone()).unwrap_or_default()
    }

    /// The folder the user chose for the notes of every space.
    pub fn notes(&self) -> String {
        if self.notes_folder.is_empty() {
            self.local_folder.clone()
        } else {
            self.notes_folder.clone()
        }
    }

    pub fn has_local_space(&self) -> bool {
        self.spaces.iter().any(SpaceState::is_local)
    }

    /// Local mode: no server, the notes exist on this device only.
    pub fn is_local(&self) -> bool {
        self.mode == Some(ServerMode::Local)
    }
}

/// The mode the connection screen starts with: none until the user
/// chooses, except when a link already names a server, or when the core
/// offers no official instance (an older core).
pub fn initial_mode(linked_server: &str, hosted_url: &str) -> Option<ServerMode> {
    if !linked_server.trim().is_empty() || hosted_url.trim().is_empty() {
        Some(ServerMode::SelfHosted)
    } else {
        None
    }
}

/// Whether the screen can leave the "which server" step: a mode is chosen,
/// and a self-hosted server has a usable address.
pub fn server_step_ready(mode: Option<ServerMode>, typed: &str) -> bool {
    match mode {
        Some(ServerMode::Hosted) | Some(ServerMode::Local) => true,
        Some(ServerMode::SelfHosted) => parse_server(typed).is_valid(),
        None => false,
    }
}

/// The address sign-in happens on, for display.
pub fn server_address(mode: Option<ServerMode>, typed: &str, hosted_url: &str) -> String {
    match mode {
        Some(ServerMode::Hosted) => hosted_url.trim().trim_end_matches('/').to_string(),
        Some(ServerMode::Local) => String::new(),
        _ => parse_server(typed).url,
    }
}

/// Where an account is created on the official instance: its sign-up page,
/// opened in the browser. Empty when the address is not a web address.
pub fn signup_url(hosted_url: &str) -> String {
    let base = hosted_url.trim().trim_end_matches('/');
    if base.starts_with("https://") || base.starts_with("http://") {
        format!("{base}/signup")
    } else {
        String::new()
    }
}

/// What the shell says about itself (`app_info`). Everything is optional:
/// an older shell that lacks a field behaves like a desktop that can do it all.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AppInfo {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub arch: String,
    /// Phone or tablet: no user-visible folder of notes.
    #[serde(default)]
    pub mobile: bool,
    /// The app can update itself (otherwise a store or a package manager does).
    #[serde(default = "yes")]
    pub self_update: bool,
    /// The shell offers `save_file` (files cannot be downloaded from a mobile web view).
    #[serde(default)]
    pub save_file: bool,
}

fn yes() -> bool {
    true
}

impl Default for AppInfo {
    fn default() -> Self {
        AppInfo {
            version: String::new(),
            platform: String::new(),
            arch: String::new(),
            mobile: false,
            self_update: true,
            save_file: false,
        }
    }
}

/// Answer of the shell's `check_for_updates`.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct UpdateCheck {
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

impl UpdateCheck {
    /// Translation key of the line shown after a check, and its `{ $version }`.
    pub fn message(&self) -> (&'static str, String) {
        match (self.available, self.version.as_deref().filter(|v| !v.is_empty())) {
            (true, Some(v)) => ("ui-device-update-available", v.to_string()),
            (true, None) => ("ui-device-update-available-unknown", String::new()),
            (false, _) => ("ui-device-up-to-date", String::new()),
        }
    }
}

/// Answer of `POST /desktop/open-folder`: the folder for the shell to reveal.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct OpenFolder {
    #[serde(default)]
    pub path: Option<String>,
}

/// How files leave the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Download {
    /// An ordinary `<a download>` link.
    Link,
    /// The shell's `save_file` command.
    Shell,
    /// Not possible here: do not offer it.
    Unavailable,
}

/// A mobile web view ignores download links, so only the shell can save a file there.
pub fn download_method(info: Option<&AppInfo>) -> Download {
    match info {
        Some(i) if i.mobile && i.save_file => Download::Shell,
        Some(i) if i.mobile => Download::Unavailable,
        _ => Download::Link,
    }
}

/// Local-folder controls and "Open folder" only make sense where the user
/// can see the folder.
pub fn has_visible_folder(info: Option<&AppInfo>) -> bool {
    !info.map(|i| i.mobile).unwrap_or(false)
}

/// What the status footer says, most urgent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Summary {
    Offline,
    Error,
    Conflicts(usize),
    Syncing,
    Pending(u32),
    Idle,
}

impl Summary {
    /// Translation key of the short label.
    pub fn label_key(self) -> &'static str {
        match self {
            Summary::Offline => "ui-sync-offline",
            Summary::Error => "ui-sync-error",
            Summary::Conflicts(_) => "ui-sync-conflicts",
            Summary::Syncing => "ui-sync-syncing",
            Summary::Pending(_) => "ui-sync-pending",
            Summary::Idle => "ui-sync-idle",
        }
    }

    /// CSS class of the status dot.
    pub fn tone(self) -> &'static str {
        match self {
            Summary::Offline | Summary::Pending(_) => "warn",
            Summary::Error | Summary::Conflicts(_) => "off",
            Summary::Syncing => "accent",
            Summary::Idle => "ok",
        }
    }

    pub fn count(self) -> u32 {
        match self {
            Summary::Conflicts(n) => n as u32,
            Summary::Pending(n) => n,
            _ => 0,
        }
    }
}

impl SyncState {
    pub fn pending(&self) -> u32 {
        self.brains.iter().map(|b| b.pending).sum()
    }

    /// Every conflict, with the slug of its brain.
    pub fn conflicts(&self) -> Vec<(String, Conflict)> {
        self.brains.iter().flat_map(|b| b.conflicts.iter().map(|c| (b.slug.clone(), c.clone()))).collect()
    }

    pub fn is_offline(&self) -> bool {
        self.status == "offline"
    }

    pub fn summary(&self) -> Summary {
        let conflicts = self.brains.iter().map(|b| b.conflicts.len()).sum::<usize>();
        let failed = self.status == "error" || self.brains.iter().any(|b| b.status == "error");
        let syncing = self.status == "syncing" || self.brains.iter().any(|b| b.status == "syncing");
        if self.is_offline() {
            Summary::Offline
        } else if failed {
            Summary::Error
        } else if conflicts > 0 {
            Summary::Conflicts(conflicts)
        } else if syncing {
            Summary::Syncing
        } else if self.pending() > 0 {
            Summary::Pending(self.pending())
        } else {
            Summary::Idle
        }
    }

    /// Takes a `sync_state` event. A later event always wins, except that an
    /// event without brains (a bare status change) keeps the brains we know.
    pub fn apply(&mut self, next: SyncState) {
        let brains = if next.brains.is_empty() && !self.brains.is_empty() && next.status != "idle" {
            std::mem::take(&mut self.brains)
        } else {
            next.brains.clone()
        };
        *self = SyncState { brains, ..next };
    }

    /// Share of the brains that finished their first sync (0..=1), for the
    /// last onboarding step. No brain yet counts as not started.
    pub fn first_sync_progress(&self) -> f32 {
        if self.brains.is_empty() {
            return if self.status == "idle" && self.last_sync.is_some() { 1.0 } else { 0.0 };
        }
        let done = self.brains.iter().filter(|b| brain_synced(b)).count();
        done as f32 / self.brains.len() as f32
    }

    pub fn first_sync_done(&self) -> bool {
        self.status != "syncing" && self.first_sync_progress() >= 1.0
    }
}

/// A brain whose content is on this device.
pub fn brain_synced(b: &BrainSync) -> bool {
    b.status == "idle" && b.pending == 0 && b.last_sync.is_some()
}

/// What was typed or pasted in the "server address" field.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerInput {
    /// Normalized base URL (`https://host[:port]`), empty when unusable.
    pub url: String,
    /// Invitation token found in a pasted invitation link.
    pub invitation: Option<String>,
    /// Plain HTTP to something that is not this computer.
    pub insecure: bool,
}

impl ServerInput {
    pub fn is_valid(&self) -> bool {
        !self.url.is_empty()
    }
}

fn is_local_host(host: &str) -> bool {
    let name =
        host.rsplit_once(':')
            .map_or(host, |(h, port)| if port.chars().all(|c| c.is_ascii_digit()) { h } else { host });
    let name = name.trim_matches(['[', ']']);
    name == "localhost" || name == "::1" || name.starts_with("127.") || name.ends_with(".localhost")
}

/// Understands `brain.example.org`, `https://brain.example.org/`, a URL with
/// a path, and a full invitation link (`…/invite/<token>`), which also
/// yields the token. Without a scheme, HTTPS is assumed (HTTP for this
/// computer, where nothing else is likely to answer).
pub fn parse_server(input: &str) -> ServerInput {
    let text = input.trim();
    if text.is_empty() || text.chars().any(char::is_whitespace) {
        return ServerInput::default();
    }
    let (scheme, rest) = match text.split_once("://") {
        Some((s, r)) => (s.to_ascii_lowercase(), r),
        None => (String::new(), text),
    };
    if !scheme.is_empty() && scheme != "http" && scheme != "https" {
        return ServerInput::default();
    }
    let (authority, tail) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    // No credentials in the address, and something that looks like a host.
    let host = authority.to_ascii_lowercase();
    let plausible = !host.is_empty()
        && !host.contains('@')
        && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
        && !host.starts_with('.')
        && !host.ends_with('.');
    if !plausible {
        return ServerInput::default();
    }
    let scheme = if !scheme.is_empty() {
        scheme
    } else if is_local_host(&host) {
        "http".to_string()
    } else {
        "https".to_string()
    };
    let path = tail.split(['?', '#']).next().unwrap_or("");
    let invitation =
        path.split('/').skip_while(|s| *s != "invite").nth(1).filter(|t| is_token(t)).map(str::to_string);
    ServerInput {
        insecure: scheme == "http" && !is_local_host(&host),
        url: format!("{scheme}://{host}"),
        invitation,
    }
}

fn is_token(text: &str) -> bool {
    text.len() >= 8 && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// What was pasted in the "invitation" field: a bare token, or a full
/// invitation link (then the server comes with it).
pub fn parse_invitation(input: &str) -> Option<(Option<String>, String)> {
    let text = input.trim();
    if is_token(text) {
        return Some((None, text.to_string()));
    }
    let parsed = parse_server(text);
    let token = parsed.invitation?;
    Some((Some(parsed.url), token))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brain(status: &str, pending: u32, synced: bool, conflicts: usize) -> BrainSync {
        BrainSync {
            slug: "b".into(),
            status: status.into(),
            pending,
            last_sync: synced.then_some(100),
            conflicts: (0..conflicts)
                .map(|i| Conflict { path: format!("n{i}.md"), conflict_path: format!("n{i} (conflict).md") })
                .collect(),
            ..Default::default()
        }
    }

    fn state(status: &str, brains: Vec<BrainSync>) -> SyncState {
        SyncState { status: status.into(), last_sync: Some(100), error: None, brains }
    }

    #[test]
    fn the_connection_screen_starts_from_what_is_known() {
        let hosted = "https://app.openmemex.dev";
        // First run: the user chooses.
        assert_eq!(initial_mode("", hosted), None);
        // A link that names a server answers the question.
        assert_eq!(initial_mode("https://brain.example.org", hosted), Some(ServerMode::SelfHosted));
        // A core that offers no official instance: the address field, as before.
        assert_eq!(initial_mode("", ""), Some(ServerMode::SelfHosted));

        assert!(!server_step_ready(None, "brain.example.org"));
        assert!(server_step_ready(Some(ServerMode::Hosted), ""));
        assert!(!server_step_ready(Some(ServerMode::SelfHosted), ""));
        assert!(!server_step_ready(Some(ServerMode::SelfHosted), "two words"));
        assert!(server_step_ready(Some(ServerMode::SelfHosted), "brain.example.org"));

        // Hosted ignores whatever was typed before switching.
        assert_eq!(
            server_address(Some(ServerMode::Hosted), "brain.example.org", "https://app.openmemex.dev/"),
            hosted
        );
        assert_eq!(
            server_address(Some(ServerMode::SelfHosted), "brain.example.org", hosted),
            "https://brain.example.org"
        );
        assert_eq!(server_address(None, "", hosted), "");
    }

    #[test]
    fn modes_and_the_sign_up_page() {
        assert_eq!(ServerMode::Hosted.as_str(), "hosted");
        assert_eq!(ServerMode::SelfHosted.as_str(), "self_hosted");
        for mode in ServerMode::ALL {
            assert_eq!(ServerMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(ServerMode::parse("local"), Some(ServerMode::Local));
        assert_eq!(ServerMode::parse("cloud"), None);
        // Local mode has no server: nothing to type, no address, no key.
        assert!(server_step_ready(Some(ServerMode::Local), ""));
        assert_eq!(server_address(Some(ServerMode::Local), "brain.example.org", "https://x.org"), "");
        assert!(!ServerMode::Local.offers_setup_key());
        assert!(!ServerMode::SERVERS.contains(&ServerMode::Local));
        assert!(!ServerMode::Hosted.offers_setup_key());
        assert!(ServerMode::SelfHosted.offers_setup_key());
        assert_eq!(signup_url("https://app.openmemex.dev"), "https://app.openmemex.dev/signup");
        assert_eq!(signup_url("https://app.openmemex.dev/"), "https://app.openmemex.dev/signup");
        assert_eq!(signup_url("javascript:alert(1)"), "");
        assert_eq!(signup_url(""), "");
        // A mode this version does not know is no mode, not a broken state.
        for raw in [r#"{"desktop":true,"mode":"cloud"}"#, r#"{"desktop":true,"mode":null}"#] {
            assert_eq!(serde_json::from_str::<DesktopState>(raw).unwrap().mode, None, "{raw}");
        }
        let local: DesktopState =
            serde_json::from_str(r#"{"desktop":true,"connected":false,"mode":"local"}"#).unwrap();
        assert!(local.is_local() && !local.connected);
        let s: DesktopState = serde_json::from_str(
            r#"{"desktop":true,"connected":true,"mode":"hosted","hosted_url":"https://app.openmemex.dev"}"#,
        )
        .unwrap();
        assert_eq!((s.mode, s.hosted_url.as_str()), (Some(ServerMode::Hosted), "https://app.openmemex.dev"));
    }

    #[test]
    fn parses_the_contract() {
        let s: DesktopState = serde_json::from_str(
            r#"{"desktop":true,"connected":true,"server_url":"https://brain.example.org","user":{"name":"M","email":"m@x"},
                "local_folder":"/home/m/Memex","version":"0.1.0",
                "sync":{"status":"idle","last_sync":1700000000,"error":null,"brains":[
                  {"id":"1","slug":"agence","name":"Agence","level":"owner","status":"idle","pending":2,"last_sync":null,"error":null,
                   "conflicts":[{"path":"a.md","conflict_path":"a (conflict).md"}]}]}}"#,
        )
        .unwrap();
        assert!(s.desktop && s.connected);
        assert_eq!(s.sync.brains[0].conflicts[0].conflict_path, "a (conflict).md");
        assert_eq!(s.sync.pending(), 2);
        // Not connected yet: most fields are absent or null.
        let s: DesktopState =
            serde_json::from_str(r#"{"desktop":true,"connected":false,"server_url":null,"user":null}"#)
                .unwrap();
        assert!(!s.connected && s.user.is_none() && s.sync.brains.is_empty());
    }

    #[test]
    fn unknown_fields_are_ignored_everywhere() {
        let s: DesktopState = serde_json::from_str(
            r#"{"desktop":true,"connected":true,"language":"fr","future":{"x":1},"user":{"name":"M","email":"m@x","avatar":null},
                "sync":{"status":"idle","paused":false,"brains":[{"slug":"a","status":"idle","pending":0,"bytes":12,"conflicts":[{"path":"a","conflict_path":"b","at":1}]}]}}"#,
        )
        .unwrap();
        assert!(s.connected);
        assert_eq!(s.sync.brains[0].conflicts.len(), 1);
        let i: AppInfo = serde_json::from_str(r#"{"version":"1.2.0","platform":"ios","arch":"aarch64","mobile":true,"self_update":false,"build":42}"#).unwrap();
        assert!(i.mobile && !i.self_update && !i.save_file);
        let u: UpdateCheck =
            serde_json::from_str(r#"{"available":true,"version":"1.3.0","notes":"x","channel":"stable"}"#)
                .unwrap();
        assert_eq!(u.message(), ("ui-device-update-available", "1.3.0".to_string()));
        let o: OpenFolder = serde_json::from_str(r#"{"path":"/home/m/Memex/agence","opened":true}"#).unwrap();
        assert_eq!(o.path.as_deref(), Some("/home/m/Memex/agence"));
        assert_eq!(serde_json::from_str::<OpenFolder>("{}").unwrap().path, None);
    }

    #[test]
    fn shell_capabilities() {
        // No shell at all, or an older one that says little: a full desktop.
        let old: AppInfo = serde_json::from_str("{}").unwrap();
        assert!(old.self_update && !old.mobile);
        assert_eq!(old, AppInfo::default());
        assert_eq!(download_method(None), Download::Link);
        assert_eq!(download_method(Some(&old)), Download::Link);
        assert!(has_visible_folder(None) && has_visible_folder(Some(&old)));
        let phone = AppInfo { mobile: true, self_update: false, ..AppInfo::default() };
        assert_eq!(download_method(Some(&phone)), Download::Unavailable);
        assert!(!has_visible_folder(Some(&phone)));
        let phone_saving = AppInfo { save_file: true, ..phone };
        assert_eq!(download_method(Some(&phone_saving)), Download::Shell);
        // Update check messages.
        assert_eq!(UpdateCheck::default().message().0, "ui-device-up-to-date");
        assert_eq!(
            UpdateCheck { available: true, version: None, notes: None }.message().0,
            "ui-device-update-available-unknown"
        );
        assert_eq!(
            UpdateCheck { available: true, version: Some(String::new()), notes: None }.message().0,
            "ui-device-update-available-unknown"
        );
        assert_eq!(
            UpdateCheck { available: false, version: Some("9".into()), notes: None }.message().0,
            "ui-device-up-to-date"
        );
    }

    #[test]
    fn summary_shows_the_most_urgent_thing() {
        assert_eq!(state("idle", vec![brain("idle", 0, true, 0)]).summary(), Summary::Idle);
        assert_eq!(
            state("idle", vec![brain("idle", 3, true, 0), brain("idle", 1, true, 0)]).summary(),
            Summary::Pending(4)
        );
        assert_eq!(state("syncing", vec![brain("idle", 3, true, 0)]).summary(), Summary::Syncing);
        assert_eq!(state("idle", vec![brain("syncing", 0, true, 0)]).summary(), Summary::Syncing);
        assert_eq!(state("syncing", vec![brain("idle", 0, true, 2)]).summary(), Summary::Conflicts(2));
        assert_eq!(state("idle", vec![brain("error", 0, true, 1)]).summary(), Summary::Error);
        assert_eq!(state("offline", vec![brain("error", 5, true, 1)]).summary(), Summary::Offline);
        assert_eq!(SyncState::default().summary(), Summary::Idle);
        assert_eq!(Summary::Pending(4).count(), 4);
        assert_eq!(Summary::Conflicts(2).count(), 2);
        assert_eq!(Summary::Offline.tone(), "warn");
        assert_eq!(Summary::Idle.label_key(), "ui-sync-idle");
    }

    #[test]
    fn events_replace_the_state_but_keep_known_brains() {
        let mut s = state("idle", vec![brain("idle", 0, true, 0)]);
        // A bare "offline" keeps the list of brains on screen.
        s.apply(SyncState { status: "offline".into(), ..Default::default() });
        assert!(s.is_offline());
        assert_eq!(s.brains.len(), 1);
        // A full event replaces everything.
        s.apply(state("syncing", vec![brain("syncing", 7, false, 0), brain("idle", 0, true, 1)]));
        assert_eq!((s.brains.len(), s.pending()), (2, 7));
        assert_eq!(s.conflicts().len(), 1);
        assert_eq!(s.conflicts()[0].0, "b");
        // AI access: a core that says nothing about it has none.
        let ai: AiState = serde_json::from_str("{}").unwrap();
        assert!(!ai.available && !ai.enabled && ai.tunnel.is_off() && ai.requests.is_empty());
        let ai: AiState = serde_json::from_str(
            r#"{"available":true,"enabled":true,"listening":true,"port":47821,"url":"http://127.0.0.1:47821/mcp","error":null,
                "tunnel":{"available":true,"cloudflared":true,"mode":"quick","status":"on","url":"https://x.trycloudflare.com/mcp","hostname":null,"has_token":false,"retrying":false,"later":1},
                "requests":[{"id":"r1","code":"ABC-123","client_name":"Claude","redirect_host":"127.0.0.1","remote":false,"created_at":10,"expires_at":310},
                            {"id":"r2","code":"DEF-456","client_name":"Other","redirect_host":"x.example","remote":true,"created_at":0,"expires_at":300}]}"#,
        )
        .unwrap();
        assert_eq!(ai.url.as_deref(), Some("http://127.0.0.1:47821/mcp"));
        assert!(!ai.tunnel.is_off() && ai.tunnel.url.is_some());
        // Requests whose time is up are no longer offered.
        assert_eq!(ai.waiting(100).len(), 2);
        assert_eq!(ai.waiting(300).iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["r1"]);
        assert!(ai.waiting(310).is_empty());

        // Disconnected: an idle state without brains really means none.
        s.apply(SyncState { status: "idle".into(), ..Default::default() });
        assert!(s.brains.is_empty());
    }

    #[test]
    fn first_sync_progress() {
        assert_eq!(SyncState::default().first_sync_progress(), 0.0);
        let s = state("syncing", vec![brain("idle", 0, true, 0), brain("syncing", 12, false, 0)]);
        assert_eq!(s.first_sync_progress(), 0.5);
        assert!(!s.first_sync_done());
        let s = state("idle", vec![brain("idle", 0, true, 0), brain("idle", 0, true, 0)]);
        assert!(s.first_sync_done());
        // A server without any brain yet: done once a sync has happened.
        assert!(state("idle", vec![]).first_sync_done());
        assert!(!SyncState { status: "idle".into(), ..Default::default() }.first_sync_done());
    }

    #[test]
    fn server_addresses() {
        let p = |s: &str| parse_server(s);
        assert_eq!(p("brain.example.org").url, "https://brain.example.org");
        assert_eq!(p("  https://Brain.Example.org/  ").url, "https://brain.example.org");
        assert_eq!(p("https://brain.example.org/b/agence/note.md?x=1#y").url, "https://brain.example.org");
        assert_eq!(p("brain.example.org:8443").url, "https://brain.example.org:8443");
        assert_eq!(p("localhost:8787").url, "http://localhost:8787");
        assert_eq!(p("127.0.0.1:8787").url, "http://127.0.0.1:8787");
        assert_eq!(p("http://192.168.1.20:8787").url, "http://192.168.1.20:8787");
        assert!(p("http://192.168.1.20:8787").insecure);
        assert!(p("http://brain.example.org").insecure);
        assert!(
            !p("http://localhost:8787").insecure
                && !p("http://127.0.0.1").insecure
                && !p("https://x.org").insecure
        );
        for bad in [
            "",
            "   ",
            "two words",
            "ftp://x.org",
            "javascript:alert(1)",
            "https://",
            "user:pw@x.org",
            "x.org.",
            "<script>",
        ] {
            assert!(!p(bad).is_valid(), "{bad:?}");
        }
    }

    #[test]
    fn spaces_say_how_they_are_doing() {
        let state: DesktopState = serde_json::from_str(
            r#"{"desktop":true,"connected":true,"mode":"self_hosted","space":"s2","notes_folder":"/notes",
                "local_folder":"/notes/brain.example.org",
                "spaces":[
                  {"id":"s1","name":"Local","mode":"local","connected":false,"folder":"/notes/Local","status":"idle"},
                  {"id":"s2","name":"brain.example.org","mode":"self_hosted","server_url":"https://brain.example.org",
                   "user":{"name":"Ada","email":"ada@example.org"},"connected":true,"status":"syncing","pending":2},
                  {"id":"s3","name":"OpenMemex","mode":"hosted","connected":false,"status":"idle",
                   "user":{"name":"Ada","email":"ada@example.org"}},
                  {"id":"s4","name":"Later","mode":"something_new","connected":true,"status":"offline"}
                ],
                "moves":[{"id":"m1","name":"Notes","from_space":"s1","to_space":"s2","to_slug":"notes",
                          "remove_source":false,"stage":"uploading"}]}"#,
        )
        .unwrap();
        assert_eq!(state.notes(), "/notes");
        assert!(state.has_local_space());
        let current = state.current_space().unwrap();
        assert_eq!(
            (current.id.as_str(), current.dot(), current.status_key()),
            ("s2", SpaceDot::Busy, "ui-space-status-syncing")
        );
        assert_eq!(current.account(), "ada@example.org");
        let local = &state.spaces[0];
        assert!(local.is_local() && !local.is_signed_out());
        assert_eq!(
            (local.dot(), local.status_key(), local.account()),
            (SpaceDot::Ok, "ui-space-status-local", String::new())
        );
        let closed = &state.spaces[2];
        assert!(closed.is_signed_out());
        assert_eq!((closed.dot(), closed.status_key()), (SpaceDot::Off, "ui-space-status-signed-out"));
        assert_eq!(state.spaces[3].status_key(), "ui-space-status-offline");
        assert_eq!(state.space_named("s3"), "OpenMemex");
        assert!(state.moves[0].is_running());
        // A core that predates spaces: one folder, no list.
        let old: DesktopState = serde_json::from_str(r#"{"desktop":true,"local_folder":"/old"}"#).unwrap();
        assert_eq!(old.notes(), "/old");
        assert!(old.current_space().is_none() && old.spaces.is_empty());
    }

    #[test]
    fn invitation_links_fill_both_fields() {
        let link = "https://brain.example.org/invite/AbC123_def-456";
        let parsed = parse_server(link);
        assert_eq!(parsed.url, "https://brain.example.org");
        assert_eq!(parsed.invitation.as_deref(), Some("AbC123_def-456"));
        assert_eq!(
            parse_invitation(&format!(" {link}?lang=fr ")),
            Some((Some("https://brain.example.org".into()), "AbC123_def-456".into()))
        );
        assert_eq!(parse_invitation("AbC123_def-456"), Some((None, "AbC123_def-456".into())));
        assert_eq!(
            parse_invitation("http://localhost:8787/invite/tok_en-12345").unwrap().0.as_deref(),
            Some("http://localhost:8787")
        );
        // Not invitations.
        assert_eq!(parse_invitation("https://brain.example.org/"), None);
        assert_eq!(parse_invitation("https://brain.example.org/invite/"), None);
        assert_eq!(parse_invitation("short"), None);
        assert_eq!(parse_invitation("has spaces in it"), None);
        assert_eq!(parse_server("https://brain.example.org/invite/x y").invitation, None);
        assert_eq!(parse_server("https://x.org/invite/<script>alert(1)").invitation, None);
    }
}
