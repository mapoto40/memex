//! Data exchanged with the REST API (see `docs/api.md`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    #[default]
    None,
    Read,
    Editor,
    Owner,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::None => "none",
            Level::Read => "read",
            Level::Editor => "editor",
            Level::Owner => "owner",
        }
    }

    pub fn parse(s: &str) -> Level {
        match s {
            "read" => Level::Read,
            "editor" => Level::Editor,
            "owner" => Level::Owner,
            _ => Level::None,
        }
    }

    /// Translation key of the level name.
    pub fn label_key(self) -> &'static str {
        match self {
            Level::None => "ui-level-none",
            Level::Read => "ui-level-read",
            Level::Editor => "ui-level-editor",
            Level::Owner => "ui-level-owner",
        }
    }

    pub fn can_write(self) -> bool {
        self >= Level::Editor
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Language {
    pub code: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Status {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub setup_required: bool,
    #[serde(default)]
    pub instance_name: String,
    #[serde(default)]
    pub public_url: String,
    #[serde(default)]
    pub languages: Vec<Language>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct User {
    pub id: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub locale: String,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub created_at: i64,
}

impl User {
    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }
    pub fn is_guest(&self) -> bool {
        self.role == "guest"
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct UserEnvelope {
    pub user: User,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Me {
    pub user: User,
    #[serde(default)]
    pub can_create_brain: bool,
    #[serde(default)]
    pub delegated: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Brain {
    pub id: String,
    pub slug: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub level: Level,
    #[serde(default)]
    pub file_count: usize,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Brains {
    pub brains: Vec<Brain>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct BrainEnvelope {
    pub brain: Brain,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct TreeEntry {
    pub path: String,
    #[serde(default)]
    pub is_dir: bool,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub hash: Option<String>,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub updated_by: Option<String>,
    #[serde(default)]
    pub level: Level,
    #[serde(default)]
    pub restricted: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Tree {
    pub entries: Vec<TreeEntry>,
    #[serde(default)]
    pub seq: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct FileMeta {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct WriteResult {
    pub outcome: String,
    #[serde(default)]
    pub meta: FileMeta,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub conflict_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Deleted {
    #[serde(default)]
    pub deleted: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Change {
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub op: String,
    #[serde(default)]
    pub hash: Option<String>,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub author_id: Option<String>,
    #[serde(default)]
    pub author_name: String,
    #[serde(default)]
    pub via: String,
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub at: i64,
}

impl Change {
    /// The AI client that made the change, if any.
    pub fn ai(&self) -> Option<&str> {
        self.client.as_deref().filter(|c| !c.is_empty())
    }
    /// Who to show: the AI client when there is one, else the author.
    pub fn actor(&self) -> &str {
        self.ai().unwrap_or(&self.author_name)
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Changes {
    #[serde(default)]
    pub changes: Vec<Change>,
    #[serde(default)]
    pub now: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Links {
    #[serde(default)]
    pub outgoing: Vec<String>,
    #[serde(default)]
    pub incoming: Vec<String>,
    #[serde(default)]
    pub unresolved: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct SearchHit {
    pub path: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct SearchHits {
    #[serde(default)]
    pub hits: Vec<SearchHit>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct GraphNode {
    pub path: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub degree: usize,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct GraphEdge {
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct GraphData {
    #[serde(default)]
    pub nodes: Vec<GraphNode>,
    #[serde(default)]
    pub edges: Vec<GraphEdge>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Grant {
    #[serde(default)]
    pub path: String,
    pub user_id: String,
    #[serde(default)]
    pub user_name: String,
    #[serde(default)]
    pub user_email: String,
    #[serde(default)]
    pub level: Level,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Grants {
    #[serde(default)]
    pub grants: Vec<Grant>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Users {
    #[serde(default)]
    pub users: Vec<User>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Restriction {
    pub brain_id: String,
    #[serde(default)]
    pub path: String,
    pub level: Level,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Authorization {
    pub id: String,
    #[serde(default)]
    pub client_name: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub last_used: Option<i64>,
    #[serde(default)]
    pub restrictions: Vec<Restriction>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Authorizations {
    #[serde(default)]
    pub authorizations: Vec<Authorization>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Invitation {
    pub id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub grants: Vec<Restriction>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub max_uses: i64,
    #[serde(default)]
    pub uses: i64,
    #[serde(default)]
    pub revoked: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Invitations {
    #[serde(default)]
    pub invitations: Vec<Invitation>,
    #[serde(default)]
    pub now: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct InvitationCreated {
    pub url: String,
    #[serde(default)]
    pub sent: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct InviteInfo {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub inviter: Option<String>,
    #[serde(default)]
    pub instance_name: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ResetInfo {
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct UrlEnvelope {
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct NotifyEvent {
    pub event: String,
    #[serde(default)]
    pub label_key: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct NotifyChannelRef {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub address_kind: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct NotifyPref {
    pub event: String,
    pub channel_id: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct MyNotifications {
    #[serde(default)]
    pub events: Vec<NotifyEvent>,
    #[serde(default)]
    pub channels: Vec<NotifyChannelRef>,
    #[serde(default)]
    pub contacts: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub prefs: Vec<NotifyPref>,
    #[serde(default)]
    pub customized: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct AdminSettings {
    #[serde(default)]
    pub instance_name: String,
    #[serde(default)]
    pub allow_member_brains: bool,
    #[serde(default)]
    pub update_mode: String,
    #[serde(default)]
    pub public_url: String,
    #[serde(default)]
    pub public_url_is_configured: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct AuditEntry {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub at: i64,
    #[serde(default)]
    pub actor: String,
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Audit {
    #[serde(default)]
    pub entries: Vec<AuditEntry>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct FieldSpec {
    pub name: String,
    #[serde(default)]
    pub label_key: String,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub placeholder: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub options: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ProviderSpec {
    pub kind: String,
    #[serde(default)]
    pub label_key: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub fields: Vec<FieldSpec>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Providers {
    #[serde(default)]
    pub providers: Vec<ProviderSpec>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Channel {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub config: serde_json::Value,
    #[serde(default)]
    pub address_kind: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Channels {
    #[serde(default)]
    pub channels: Vec<Channel>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct OkResult {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct UpdateStatus {
    #[serde(default)]
    pub current: String,
    #[serde(default)]
    pub latest: Option<String>,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub last_checked: Option<i64>,
    #[serde(default)]
    pub notes_url: Option<String>,
    #[serde(default)]
    pub can_self_update: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Health {
    #[serde(default)]
    pub version: String,
}

// ----- OAuth consent ---------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ConsentClient {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub redirect_host: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ConsentFolder {
    pub path: String,
    #[serde(default)]
    pub level: Level,
    #[serde(default)]
    pub partial: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ConsentBrain {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub root_level: Level,
    #[serde(default)]
    pub folders: Vec<ConsentFolder>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ConsentUser {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ConsentError {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub message: String,
}

/// Answer of `GET /oauth/consent`: exactly one of the three shapes.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ConsentInfo {
    #[serde(default)]
    pub client: Option<ConsentClient>,
    #[serde(default)]
    pub can_write: bool,
    #[serde(default)]
    pub user: Option<ConsentUser>,
    #[serde(default)]
    pub brains: Vec<ConsentBrain>,
    #[serde(default)]
    pub error: Option<ConsentError>,
    /// With `error`: where to send the user back, when the client can be trusted.
    #[serde(default)]
    pub return_url: Option<String>,
    /// Only in the answer to the decision (POST).
    #[serde(default)]
    pub redirect: Option<String>,
}

// ----- real-time events ------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    Changed {
        brain_id: String,
        change: Change,
    },
    ScopeChanged {
        #[serde(default)]
        brain_id: Option<String>,
    },
    BrainsChanged,
    PublicUrl {
        url: String,
    },
    Resync,
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_are_ordered() {
        assert!(Level::None < Level::Read && Level::Read < Level::Editor && Level::Editor < Level::Owner);
        assert_eq!(Level::parse("editor"), Level::Editor);
        assert_eq!(Level::parse("???"), Level::None);
        assert_eq!(serde_json::to_string(&Level::Editor).unwrap(), "\"editor\"");
    }

    #[test]
    fn parses_events() {
        let e: ServerEvent = serde_json::from_str(
            r#"{"type":"changed","brain_id":"b1","change":{"seq":4,"path":"a.md","op":"put","hash":"h","prev_hash":null,"size":3,"author_id":"u","author_name":"Thomas","via":"mcp","client":"Claude","commit_oid":null,"at":10}}"#,
        )
        .unwrap();
        match e {
            ServerEvent::Changed { brain_id, change } => {
                assert_eq!(brain_id, "b1");
                assert_eq!(change.actor(), "Claude");
                assert_eq!(change.ai(), Some("Claude"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(serde_json::from_str::<ServerEvent>(r#"{"type":"resync"}"#).unwrap(), ServerEvent::Resync);
        assert_eq!(
            serde_json::from_str::<ServerEvent>(r#"{"type":"brains_changed"}"#).unwrap(),
            ServerEvent::BrainsChanged
        );
        assert_eq!(
            serde_json::from_str::<ServerEvent>(r#"{"type":"public_url","url":"https://x"}"#).unwrap(),
            ServerEvent::PublicUrl { url: "https://x".into() }
        );
        assert_eq!(
            serde_json::from_str::<ServerEvent>(r#"{"type":"new_thing","x":1}"#).unwrap(),
            ServerEvent::Unknown
        );
    }

    #[test]
    fn consent_shapes() {
        let c: ConsentInfo =
            serde_json::from_str(r#"{"error":{"code":"invalid_request","message":"bad"}}"#).unwrap();
        assert_eq!(c.error.unwrap().message, "bad");
        let c: ConsentInfo = serde_json::from_str(r#"{"redirect":"http://x/cb?code=1"}"#).unwrap();
        assert_eq!(c.redirect.as_deref(), Some("http://x/cb?code=1"));
        let c: ConsentInfo =
            serde_json::from_str(r#"{"error":{"code":"invalid_scope","message":"bad"},"return_url":"http://x/cb?error=invalid_scope"}"#).unwrap();
        assert!(c.error.is_some() && c.redirect.is_none());
        assert_eq!(c.return_url.as_deref(), Some("http://x/cb?error=invalid_scope"));
        let c: ConsentInfo = serde_json::from_str(
            r#"{"client":{"id":"c","name":"Claude","kind":"dcr","redirect_host":"claude.ai"},"scope":"read write","can_write":true,
               "user":{"name":"M","email":"m@x"},"brains":[{"id":"b","name":"B","slug":"b","root_level":"owner","folders":[{"path":"Clients","level":"editor","partial":false}]}]}"#,
        )
        .unwrap();
        assert_eq!(c.brains[0].folders[0].level, Level::Editor);
        assert!(c.can_write);
    }
}
