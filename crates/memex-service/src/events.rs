use memex_core::Change;
use serde::Serialize;

/// Something that happened on the instance. Broadcast to every subscriber
/// of the service; the transport layer decides who hears what, by the
/// listener's rights.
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
    /// A brain was created, renamed or deleted, or the people around one
    /// changed: listeners must refetch their list of brains.
    BrainsChanged {
        /// Ids of the users whose list may have changed; `None` when it
        /// may be anyone's. Never sent to clients: the event tells nothing
        /// but "look again".
        #[serde(skip)]
        users: Option<Vec<String>>,
    },
    /// The public URL of the instance changed (quick tunnel restart).
    PublicUrl { url: String },
}

impl Event {
    /// The brain list of anyone may have changed.
    pub fn brains_changed() -> Event {
        Event::BrainsChanged { users: None }
    }

    /// The brain list of these users may have changed.
    pub fn brains_changed_for(users: Vec<String>) -> Event {
        Event::BrainsChanged { users: Some(users) }
    }
}
