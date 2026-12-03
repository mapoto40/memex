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
    #[serde(default)]
    pub user: Option<DesktopUser>,
    #[serde(default)]
    pub local_folder: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub sync: SyncState,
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
