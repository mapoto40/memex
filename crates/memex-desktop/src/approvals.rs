//! Requests of AI clients waiting for the user's decision in the app.
//!
//! In Local mode there is no password and no browser session, so the
//! consent of the OAuth flow cannot happen in the browser. The browser of
//! the AI client only holds the identifier of a request; the decision is
//! made in the app window and the browser page then collects its outcome,
//! once.
//!
//! A request goes `pending` → `approved` or `refused` → collected, or
//! expires on the way. Nothing here trusts the clock of anyone else: every
//! operation is given the current time.

use memex_auth::oauth::AuthorizeParams;
use serde::Serialize;
use std::collections::HashMap;

/// How long the user has to decide.
pub(crate) const PENDING_TTL: i64 = 5 * 60;
/// How long a decision waits for the browser page to collect it. The
/// authorization code it carries is short-lived too.
pub(crate) const OUTCOME_TTL: i64 = 100;
/// Requests waiting at the same time, per origin (this device, the
/// tunnel): a flood from the internet never takes the place of a request
/// made on this device.
pub(crate) const MAX_PENDING: usize = 8;

/// A validated authorization request, as kept until the decision.
#[derive(Debug, Clone)]
pub(crate) struct Request {
    pub id: String,
    /// Shown on the browser page and in the app, so the user can tell
    /// which request they approve.
    pub code: String,
    pub params: AuthorizeParams,
    /// The address the client used: issuer of everything issued for it.
    pub issuer: String,
    pub client_name: String,
    pub redirect_host: String,
    /// Arrived through the tunnel rather than from this device.
    pub remote: bool,
    pub created_at: i64,
    pub expires_at: i64,
}

/// What the app lists.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Summary {
    pub id: String,
    pub code: String,
    pub client_name: String,
    pub redirect_host: String,
    pub remote: bool,
    pub created_at: i64,
    pub expires_at: i64,
}

impl Request {
    pub fn summary(&self) -> Summary {
        Summary {
            id: self.id.clone(),
            code: self.code.clone(),
            client_name: self.client_name.clone(),
            redirect_host: self.redirect_host.clone(),
            remote: self.remote,
            created_at: self.created_at,
            expires_at: self.expires_at,
        }
    }
}

#[derive(Debug)]
enum Stage {
    Pending,
    /// The decision is being recorded; a second one is refused meanwhile.
    Deciding,
    Decided {
        redirect: String,
        until: i64,
    },
}

#[derive(Debug)]
struct Entry {
    request: Request,
    stage: Stage,
}

/// Why a decision cannot be taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// No such request: never made, already collected, or forgotten.
    Unknown,
    /// The user took too long.
    Expired,
    /// Already approved or refused.
    Decided,
}

/// What the browser page learns when it asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Poll {
    /// Still waiting for the user; `code` is the one the app shows.
    Pending { code: String },
    /// Decided: where to send the browser. Given once.
    Done { redirect: String },
    /// Expired, unknown or already collected: the page cannot tell which,
    /// and has no need to.
    Gone,
}

#[derive(Debug, Default)]
pub(crate) struct Approvals {
    entries: HashMap<String, Entry>,
}

impl Approvals {
    fn purge(&mut self, now: i64) {
        self.entries.retain(|_, e| match &e.stage {
            // Kept a little after the deadline, so a late decision is told
            // "expired" rather than "unknown".
            Stage::Pending | Stage::Deciding => now < e.request.expires_at + PENDING_TTL,
            Stage::Decided { until, .. } => now < *until,
        });
    }

    fn is_waiting(entry: &Entry, now: i64) -> bool {
        matches!(entry.stage, Stage::Pending | Stage::Deciding) && now < entry.request.expires_at
    }

    /// Records a new request. `None` when too many already wait from the
    /// same origin.
    pub fn create(&mut self, now: i64, mut request: Request) -> Option<Summary> {
        self.purge(now);
        let waiting =
            self.entries.values().filter(|e| e.request.remote == request.remote && Self::is_waiting(e, now));
        if waiting.count() >= MAX_PENDING {
            return None;
        }
        request.created_at = now;
        request.expires_at = now + PENDING_TTL;
        let summary = request.summary();
        self.entries.insert(request.id.clone(), Entry { request, stage: Stage::Pending });
        Some(summary)
    }

    /// The requests the user can still decide, oldest first.
    pub fn pending(&mut self, now: i64) -> Vec<Summary> {
        self.purge(now);
        let mut list: Vec<Summary> = self
            .entries
            .values()
            .filter(|e| matches!(e.stage, Stage::Pending) && now < e.request.expires_at)
            .map(|e| e.request.summary())
            .collect();
        list.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        list
    }

    /// A request the user can still decide.
    pub fn get(&mut self, now: i64, id: &str) -> Result<Request, Refusal> {
        self.purge(now);
        match self.entries.get(id) {
            None => Err(Refusal::Unknown),
            Some(e) if !matches!(e.stage, Stage::Pending) => Err(Refusal::Decided),
            Some(e) if now >= e.request.expires_at => Err(Refusal::Expired),
            Some(e) => Ok(e.request.clone()),
        }
    }

    /// Takes the request for a decision: until [`Approvals::finish`] or
    /// [`Approvals::abort`], nobody else can decide it.
    pub fn begin(&mut self, now: i64, id: &str) -> Result<Request, Refusal> {
        let request = self.get(now, id)?;
        if let Some(entry) = self.entries.get_mut(id) {
            entry.stage = Stage::Deciding;
        }
        Ok(request)
    }

    /// Records the outcome of a decision started with [`Approvals::begin`].
    pub fn finish(&mut self, now: i64, id: &str, redirect: String) {
        if let Some(entry) = self.entries.get_mut(id) {
            if matches!(entry.stage, Stage::Deciding) {
                entry.stage = Stage::Decided { redirect, until: now + OUTCOME_TTL };
            }
        }
    }

    /// The decision could not be recorded: the request waits again.
    pub fn abort(&mut self, id: &str) {
        if let Some(entry) = self.entries.get_mut(id) {
            if matches!(entry.stage, Stage::Deciding) {
                entry.stage = Stage::Pending;
            }
        }
    }

    /// What the browser page is told. An outcome is handed over once and
    /// forgotten.
    pub fn poll(&mut self, now: i64, id: &str) -> Poll {
        self.purge(now);
        let Some(entry) = self.entries.get(id) else { return Poll::Gone };
        match &entry.stage {
            Stage::Decided { .. } => match self.entries.remove(id).map(|e| e.stage) {
                Some(Stage::Decided { redirect, .. }) => Poll::Done { redirect },
                _ => Poll::Gone,
            },
            _ if now >= entry.request.expires_at => Poll::Gone,
            _ => Poll::Pending { code: entry.request.code.clone() },
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: &str, remote: bool) -> Request {
        Request {
            id: id.into(),
            code: "ABC-123".into(),
            params: AuthorizeParams::default(),
            issuer: "http://127.0.0.1:1".into(),
            client_name: "Client".into(),
            redirect_host: "127.0.0.1".into(),
            remote,
            created_at: 0,
            expires_at: 0,
        }
    }

    #[test]
    fn a_request_waits_then_is_approved_and_collected_once() {
        let mut all = Approvals::default();
        let made = all.create(100, request("r1", false)).unwrap();
        assert_eq!((made.created_at, made.expires_at), (100, 100 + PENDING_TTL));
        assert_eq!(all.pending(101).len(), 1);
        assert_eq!(all.poll(101, "r1"), Poll::Pending { code: "ABC-123".into() });

        assert_eq!(all.begin(102, "r1").unwrap().id, "r1");
        // Being decided: not listed, not decidable twice, still waiting
        // for the browser.
        assert!(all.pending(102).is_empty());
        assert_eq!(all.begin(102, "r1").unwrap_err(), Refusal::Decided);
        assert_eq!(all.poll(102, "r1"), Poll::Pending { code: "ABC-123".into() });
        all.finish(103, "r1", "http://127.0.0.1:9/cb?code=x".into());

        assert_eq!(all.begin(104, "r1").unwrap_err(), Refusal::Decided);
        assert_eq!(all.poll(104, "r1"), Poll::Done { redirect: "http://127.0.0.1:9/cb?code=x".into() });
        // Replay: the outcome is gone, and so is the request.
        assert_eq!(all.poll(104, "r1"), Poll::Gone);
        assert_eq!(all.begin(104, "r1").unwrap_err(), Refusal::Unknown);
    }

    #[test]
    fn a_refusal_travels_the_same_way() {
        let mut all = Approvals::default();
        all.create(0, request("r1", false)).unwrap();
        all.begin(1, "r1").unwrap();
        all.finish(1, "r1", "http://127.0.0.1:9/cb?error=access_denied".into());
        assert_eq!(
            all.poll(2, "r1"),
            Poll::Done { redirect: "http://127.0.0.1:9/cb?error=access_denied".into() }
        );
    }

    #[test]
    fn a_request_expires_and_cannot_be_decided_afterwards() {
        let mut all = Approvals::default();
        all.create(0, request("r1", false)).unwrap();
        assert!(all.get(PENDING_TTL - 1, "r1").is_ok());
        assert_eq!(all.get(PENDING_TTL, "r1").unwrap_err(), Refusal::Expired);
        assert_eq!(all.begin(PENDING_TTL, "r1").unwrap_err(), Refusal::Expired);
        assert!(all.pending(PENDING_TTL).is_empty());
        assert_eq!(all.poll(PENDING_TTL, "r1"), Poll::Gone);
        // Later it is simply forgotten.
        assert_eq!(all.begin(3 * PENDING_TTL, "r1").unwrap_err(), Refusal::Unknown);
    }

    #[test]
    fn an_outcome_nobody_collects_is_forgotten() {
        let mut all = Approvals::default();
        all.create(0, request("r1", false)).unwrap();
        all.begin(1, "r1").unwrap();
        all.finish(1, "r1", "x".into());
        assert_eq!(all.poll(1 + OUTCOME_TTL, "r1"), Poll::Gone);
    }

    #[test]
    fn a_decision_that_failed_leaves_the_request_waiting() {
        let mut all = Approvals::default();
        all.create(0, request("r1", false)).unwrap();
        all.begin(1, "r1").unwrap();
        all.abort("r1");
        assert_eq!(all.pending(1).len(), 1);
        assert!(all.begin(2, "r1").is_ok());
        // Finishing or aborting what is not being decided changes nothing.
        all.finish(2, "unknown", "x".into());
        all.abort("unknown");
    }

    #[test]
    fn a_flood_from_one_side_leaves_room_for_the_other() {
        let mut all = Approvals::default();
        for n in 0..MAX_PENDING {
            assert!(all.create(n as i64, request(&format!("remote-{n}"), true)).is_some());
        }
        assert!(all.create(10, request("one-too-many", true)).is_none());
        assert!(all.create(10, request("local", false)).is_some());
        // Oldest first.
        assert_eq!(all.pending(11)[0].id, "remote-0");
        // Room comes back when requests are decided or expire.
        all.begin(11, "remote-0").unwrap();
        all.finish(11, "remote-0", "x".into());
        assert!(all.create(12, request("after-a-decision", true)).is_some());
        assert!(all.create(PENDING_TTL + 12, request("after-expiry", true)).is_some());
    }

    #[test]
    fn unknown_identifiers_tell_nothing() {
        let mut all = Approvals::default();
        assert_eq!(all.poll(0, "nope"), Poll::Gone);
        assert_eq!(all.get(0, "nope").unwrap_err(), Refusal::Unknown);
        all.create(0, request("r1", false)).unwrap();
        all.clear();
        assert_eq!(all.poll(0, "r1"), Poll::Gone);
    }
}
