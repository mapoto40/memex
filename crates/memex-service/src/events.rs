use memex_core::Change;
use serde::Serialize;

/// Something that happened on the instance. Broadcast to every connected
/// client; the transport layer filters events by the listener's rights.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
// Nearly every event is a `Changed`: boxing it would cost an allocation per
// event to save space on the rare small ones.
#[allow(clippy::large_enum_variant)]
pub enum Event {
    /// A file changed. Only deliver to principals who can read `change.path`.
    Changed { brain_id: String, change: Change },
    /// Rights changed on a brain: listeners must refetch what they can see.
    /// `user_id` narrows it to one user when known.
    ScopeChanged { brain_id: String, user_id: Option<String> },
    /// A brain was created, renamed or deleted.
    BrainsChanged,
    /// The public URL of the instance changed (quick tunnel restart).
    PublicUrl { url: String },
}
