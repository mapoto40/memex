//! Encrypted brains: who can open one, and for how long it stays open.
//!
//! The key of an encrypted brain is stored only sealed, once per member.
//! A request opens it with what its session or token carries (see
//! [`KeyHandle`]); the store and the vault then translate names, hashes
//! and contents with the brain's cipher, so that everything above them
//! works on clear values and everything below holds encrypted ones.
//!
//! While a brain is open its keys, its decrypted names and the decrypted
//! pages of its search index are in memory. A brain nobody used for
//! [`ENCRYPTED_IDLE_SECS`] is closed again and all of that is dropped.

use crate::{Event, Service};
use memex_core::perm::Access;
use memex_core::{
    Brain, EncryptionMode, Error, KeyHandle, Level, Principal, Restriction, Result, BRAIN_ENCRYPTION,
};
use memex_crypt::{AccountPublic, BrainCipher, BrainKey};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long an encrypted brain stays open after the last request that used
/// it, in seconds.
pub const ENCRYPTED_IDLE_SECS: u64 = 15 * 60;

/// Setting that asks for a brain to be reconciled with its folder the next
/// time it is opened (set by the maintenance commands, which hold no key).
fn reconcile_flag(brain_id: &str) -> String {
    format!("encrypted_reconcile:{brain_id}")
}

/// The encrypted brains that are open, and when each was last used.
pub(crate) struct OpenBrains {
    last_used: Mutex<HashMap<String, Instant>>,
    idle: Mutex<Duration>,
    /// Held while the folders of a converted brain are swapped.
    pub(crate) swapping: Mutex<()>,
}

impl Default for OpenBrains {
    fn default() -> Self {
        OpenBrains {
            last_used: Mutex::default(),
            idle: Mutex::new(Duration::from_secs(ENCRYPTED_IDLE_SECS)),
            swapping: Mutex::default(),
        }
    }
}

/// Where an account stands with the key of an encrypted brain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyState {
    /// A copy of the key is sealed for the account.
    Ready,
    /// The brain was shared with the account; a member who holds the key
    /// has not been seen since.
    Pending,
    /// The account lost its copy (password reset without the recovery key).
    Lost,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

impl Service {
    /// True when what is stored for this brain is encrypted.
    pub fn is_encrypted(&self, brain: &Brain) -> bool {
        self.store.brain_encrypted(&brain.id).unwrap_or(false)
    }

    /// Where `user_id` stands with the key of an encrypted brain.
    pub fn key_state(&self, brain_id: &str, user_id: &str) -> Result<KeyState> {
        if self.store.sealed_brain_key(brain_id, user_id)?.is_some() {
            Ok(KeyState::Ready)
        } else if self.store.brain_key_requests(brain_id)?.iter().any(|id| id == user_id) {
            Ok(KeyState::Pending)
        } else {
            Ok(KeyState::Lost)
        }
    }

    /// Why `p` cannot open an encrypted brain it is a member of, if it
    /// cannot: the error to answer with.
    pub(crate) fn why_locked(&self, p: &Principal, brain: &Brain) -> Option<Error> {
        self.brain_key(p, brain).err()
    }

    /// The key of an encrypted brain, opened with what `p` carries.
    fn brain_key(&self, p: &Principal, brain: &Brain) -> Result<BrainKey> {
        let no_key = || if p.is_first_party() { Error::brain_locked() } else { Error::brain_reconnect() };
        let handle = p.keys.as_ref().ok_or_else(no_key)?;
        let sealed = match handle {
            KeyHandle::Account(_) => {
                let sealed = self.store.sealed_brain_key(&brain.id, &p.user_id)?;
                if sealed.is_none() {
                    return Err(match self.key_state(&brain.id, &p.user_id)? {
                        KeyState::Pending => Error::brain_key_pending(),
                        _ => Error::brain_key_lost(),
                    });
                }
                sealed
            }
            KeyHandle::Brains(_) => None,
        };
        handle.brain_key(&brain.id, sealed.as_deref()).map_err(|_| no_key())
    }

    /// Opens an encrypted brain for a request of `p`, who was found to be
    /// a member: from here on the store and the vault translate for it.
    /// Fails, changing nothing, when `p` carries no key that opens it.
    pub(crate) fn unlock(&self, p: &Principal, brain: &Brain) -> Result<(BrainKey, Arc<BrainCipher>)> {
        let key = self.brain_key(p, brain)?;
        let (cipher, opened_now) = match self.store.open_cipher_of(&brain.id) {
            Some(open) if open.fingerprint() == key.fingerprint() => (open, false),
            // Two different keys for one brain: never guess which is right.
            Some(_) => return Err(Error::undecryptable("this brain")),
            None => {
                // A key that is not the brain's would read nothing and, worse,
                // write what nobody else can read.
                if self.store.key_check(&brain.id)?.as_deref() != Some(key.fingerprint().as_slice()) {
                    return Err(Error::undecryptable("this brain"));
                }
                let cipher = Arc::new(BrainCipher::new(&brain.id, &key));
                // Handles made for an earlier opening hold its cipher.
                self.forget(&brain.id);
                self.store.open_cipher(cipher.clone());
                (cipher, true)
            }
        };
        lock(&self.open_brains.last_used).insert(brain.id.clone(), Instant::now());
        self.share_key_with_waiting(brain, &key)?;
        if opened_now {
            self.finish_conversion(brain)?;
            self.close_idle_except(Some(&brain.id));
            self.catch_up(brain);
        }
        Ok((key, cipher))
    }

    /// Opens a brain that was just converted and builds its index, while
    /// its writers still wait: the first of them finds it ready.
    pub(crate) fn open_converted(&self, brain: &Brain, cipher: Arc<BrainCipher>) {
        self.forget(&brain.id);
        self.store.open_cipher(cipher);
        lock(&self.open_brains.last_used).insert(brain.id.clone(), Instant::now());
        match self.reindex(brain) {
            Ok(_) => {
                let _ = memex_search::mark_rebuilt(&self.index_dir(brain));
            }
            // Closed again: the next opening rebuilds the index.
            Err(e) => {
                tracing::warn!("cannot build the index of encrypted brain {}: {e}", brain.slug);
                self.close_brain(&brain.id);
            }
        }
        self.semantic_wake();
    }

    /// Work that waited for the brain to be open.
    fn catch_up(&self, brain: &Brain) {
        let flag = reconcile_flag(&brain.id);
        if matches!(self.store.get_setting(&flag), Ok(Some(_))) {
            match self.reconcile(&brain.id) {
                Ok(_) => {
                    let _ = self.store.delete_setting(&flag);
                }
                Err(e) => tracing::warn!("cannot reconcile encrypted brain {}: {e}", brain.slug),
            }
        }
        let index_dir = self.index_dir(brain);
        if memex_search::needs_rebuild(&index_dir) {
            let write = self.write_lock(&brain.id);
            let _guard = lock(&write);
            match self.reindex(brain) {
                Ok(_) => {
                    let _ = memex_search::mark_rebuilt(&index_dir);
                }
                Err(e) => tracing::warn!("cannot rebuild the index of encrypted brain {}: {e}", brain.slug),
            }
        }
        // Vectors may be missing for what was written since it was last open.
        self.semantic_wake();
    }

    /// Asks for an encrypted brain to be reconciled with its folder, and
    /// its search index rebuilt, the next time a member opens it. For
    /// commands that run without a key (`memex reindex`, a restore).
    pub fn defer_maintenance(&self, brain: &Brain) -> Result<()> {
        self.store.set_setting(&reconcile_flag(&brain.id), "1")?;
        memex_search::request_rebuild(&self.index_dir(brain))
    }

    /// Makes the key of a brain about to be created and seals it for its
    /// creator.
    pub(crate) fn new_brain_key(&self, p: &Principal, brain: &Brain) -> Result<(Vec<u8>, [u8; 16])> {
        let refused = |code: &str, message: &str| Error::new(memex_core::ErrorKind::Forbidden, code, message);
        if !EncryptionMode::parse(self.store.get_setting(BRAIN_ENCRYPTION)?.as_deref()).offered() {
            return Err(refused(
                "error-encryption-disabled",
                "encrypted brains are not offered on this instance",
            ));
        }
        // An AI client holds keys of brains, never the key of an account.
        let secret = p
            .keys
            .as_ref()
            .filter(|_| p.is_first_party())
            .and_then(KeyHandle::account_secret)
            .ok_or_else(Error::brain_locked)?;
        let saved = self.store.account_keys(&p.user_id)?.is_some_and(|keys| keys.recovery_confirmed);
        if !saved {
            return Err(refused(
                "error-recovery-key-required",
                "save your recovery key before creating an encrypted brain",
            ));
        }
        let key = BrainKey::generate();
        let sealed =
            key.seal_for(&secret.public(), &brain.id).map_err(|e| Error::from_crypt(e, "an account key"))?;
        Ok((sealed, key.fingerprint()))
    }

    /// What goes to the trash with an encrypted brain so that it can be
    /// put back: its id and the sealed copies of its key, which open only
    /// with the keys of its members' accounts.
    pub(crate) fn sealed_keys_file(&self, brain: &Brain) -> Result<Option<Vec<u8>>> {
        if !self.is_encrypted(brain) {
            return Ok(None);
        }
        let keys: std::collections::BTreeMap<String, String> = self
            .store
            .sealed_brain_keys(&brain.id)?
            .into_iter()
            .map(|(user, sealed)| (user, sealed.iter().map(|b| format!("{b:02x}")).collect()))
            .collect();
        let file = serde_json::json!({ "brain_id": brain.id, "sealed_keys": keys });
        Ok(Some(serde_json::to_vec_pretty(&file).unwrap_or_default()))
    }

    /// True while the keys of this encrypted brain are in memory.
    pub fn is_open(&self, brain_id: &str) -> bool {
        self.store.open_cipher_of(brain_id).is_some()
    }

    /// Closes an encrypted brain: its keys, its decrypted names, its
    /// search index and its vectors leave memory.
    pub fn close_brain(&self, brain_id: &str) {
        lock(&self.open_brains.last_used).remove(brain_id);
        if self.store.close_cipher(brain_id) {
            self.forget(brain_id);
            self.semantic_forget(brain_id);
        }
    }

    /// Closes the encrypted brains nobody used for the idle delay. Called
    /// when another brain is opened and by the server's periodic upkeep.
    /// Returns how many were closed.
    pub fn close_idle_brains(&self) -> usize {
        self.close_idle_except(None)
    }

    fn close_idle_except(&self, keep: Option<&str>) -> usize {
        let idle = *lock(&self.open_brains.idle);
        let expired: Vec<String> = lock(&self.open_brains.last_used)
            .iter()
            .filter(|(id, used)| used.elapsed() >= idle && keep != Some(id.as_str()))
            .map(|(id, _)| id.clone())
            .collect();
        for id in &expired {
            // A writer holds the brain's lock: let it finish first.
            let write = self.write_lock(id);
            let _guard = lock(&write);
            let still_idle =
                lock(&self.open_brains.last_used).get(id).is_some_and(|used| used.elapsed() >= idle);
            if still_idle {
                self.close_brain(id);
            }
        }
        expired.len()
    }

    /// Changes the idle delay after which an encrypted brain is closed.
    pub fn set_encrypted_idle(&self, idle: Duration) {
        *lock(&self.open_brains.idle) = idle;
    }

    // ----- rights ------------------------------------------------------

    /// The rights of `p` on an encrypted brain. Paths of grants and of
    /// token restrictions are stored encrypted like every other name.
    ///
    /// The administrator role opens nothing here, whatever the instance:
    /// only a grant does. A principal that cannot open the brain is given
    /// rights on nothing in it.
    pub(crate) fn encrypted_access(&self, p: &Principal, brain: &Brain) -> Result<Access> {
        let nothing = || Access::new(&without_restrictions(p), &brain.id, vec![("".into(), Level::None)]);
        if !self.is_open(&brain.id) || self.why_locked(p, brain).is_some() {
            return Ok(nothing().without_admin_rights());
        }
        let cipher = self.store.cipher(&brain.id)?.ok_or_else(Error::brain_locked)?;
        let plain = |stored: &str| cipher.plain_path(stored).map_err(|e| Error::from_crypt(e, "a path"));
        let grants = self
            .store
            .user_grants(&brain.id, &p.user_id)?
            .into_iter()
            .map(|(path, level)| Ok((plain(&path)?, level)))
            .collect::<Result<Vec<_>>>()?;
        let mut seen = p.clone();
        if let Some(restrictions) = &mut seen.restrictions {
            restrictions.retain(|r| r.brain_id == brain.id);
            for r in restrictions.iter_mut() {
                r.path = plain(&r.path)?;
            }
        }
        Ok(Access::new(&seen, &brain.id, grants).without_admin_rights())
    }

    /// Whether `p` holds a grant, and a token restriction if it has any,
    /// that reads something in an encrypted brain. Needs no key: a folder
    /// stays a prefix of what it contains once encrypted.
    pub(crate) fn is_member(&self, p: &Principal, brain: &Brain) -> Result<Access> {
        let grants = self.store.user_grants(&brain.id, &p.user_id)?;
        Ok(Access::new(p, &brain.id, grants).without_admin_rights())
    }

    /// The restrictions of a token on `brain`, with readable paths.
    pub fn restrictions_on(&self, p: &Principal, brain: &Brain) -> Result<Vec<Restriction>> {
        let mut out: Vec<Restriction> =
            p.restrictions.iter().flatten().filter(|r| r.brain_id == brain.id).cloned().collect();
        for r in &mut out {
            r.path = self.plain_path(&brain.id, std::mem::take(&mut r.path))?;
        }
        Ok(out)
    }

    /// Prepares the consent `p` gives to an AI client: the restrictions as
    /// they are stored (paths of encrypted brains in their encrypted
    /// form), and the keys of the encrypted brains they cover, which the
    /// client's tokens will carry.
    pub fn client_consent(
        &self,
        p: &Principal,
        restrictions: Vec<Restriction>,
    ) -> Result<(Vec<Restriction>, Option<KeyHandle>)> {
        let mut keys = std::collections::BTreeMap::new();
        let mut stored = Vec::new();
        for mut r in restrictions {
            let Some(brain) = self.store.get_brain(&r.brain_id)? else { continue };
            if self.is_encrypted(&brain) {
                let (key, cipher) = self.unlock(p, &brain)?;
                r.path = cipher.store_path(&r.path).map_err(|e| Error::from_crypt(e, "a path"))?;
                keys.insert(brain.id.clone(), key);
            }
            stored.push(r);
        }
        Ok((stored, (!keys.is_empty()).then(|| KeyHandle::brains(keys))))
    }

    /// Restrictions as `p`, who gave them, reads them.
    pub fn readable_restrictions(&self, p: &Principal, restrictions: Vec<Restriction>) -> Vec<Restriction> {
        restrictions
            .into_iter()
            .map(|r| Restriction { path: self.readable_path(p, &r.brain_id, r.path), ..r })
            .collect()
    }

    /// A stored grant or restriction path, for display to `p`. The folder
    /// of an encrypted brain that `p` cannot open now is shown as "…".
    pub fn readable_path(&self, p: &Principal, brain_id: &str, stored: String) -> String {
        if stored.is_empty() || !self.store.brain_encrypted(brain_id).unwrap_or(false) {
            return stored;
        }
        self.store
            .get_brain(brain_id)
            .ok()
            .flatten()
            .and_then(|brain| self.unlock(p, &brain).ok())
            .and_then(|(_, cipher)| cipher.plain_path(&stored).ok())
            .unwrap_or_else(|| "\u{2026}".to_string())
    }

    /// The form under which a path of this brain is stored: itself for a
    /// clear brain. An encrypted brain must be open.
    pub fn stored_path(&self, brain_id: &str, path: &str) -> Result<String> {
        match self.store.cipher(brain_id)? {
            None => Ok(path.to_string()),
            Some(cipher) => cipher.store_path(path).map_err(|e| Error::from_crypt(e, "a path")),
        }
    }

    /// The path a stored path stands for.
    pub fn plain_path(&self, brain_id: &str, stored: String) -> Result<String> {
        match self.store.cipher(brain_id)? {
            None => Ok(stored),
            Some(cipher) => cipher.plain_path(&stored).map_err(|e| Error::from_crypt(e, "a path")),
        }
    }

    /// How the audit log names a place in a brain: without the path when
    /// the brain is encrypted.
    pub(crate) fn audit_target(&self, brain: &Brain, path: &str) -> String {
        if self.is_encrypted(brain) {
            brain.slug.clone()
        } else {
            format!("{}:{}", brain.slug, path)
        }
    }

    // ----- members -----------------------------------------------------

    /// After `p` changed the grants of `user_id`: gives or takes back
    /// their copy of the key of an encrypted brain.
    pub(crate) fn settle_member(&self, p: &Principal, brain: &Brain, user_id: &str) -> Result<()> {
        if !self.is_encrypted(brain) {
            return Ok(());
        }
        let (key, _) = self.unlock(p, brain)?;
        self.settle_key(brain, &key, user_id)
    }

    fn public_key_of(&self, user_id: &str) -> Result<Option<AccountPublic>> {
        Ok(self
            .store
            .public_key(user_id)?
            .and_then(|bytes| <[u8; 32]>::try_from(bytes.as_slice()).ok())
            .map(AccountPublic))
    }

    /// Brings the key of an encrypted brain in line with the grants of
    /// `user_id`, on behalf of a member who holds it: someone who can read
    /// part of the brain gets a sealed copy (at once if they have a key
    /// pair, as soon as possible otherwise), someone who no longer can
    /// loses theirs.
    pub(crate) fn settle_key(&self, brain: &Brain, key: &BrainKey, user_id: &str) -> Result<()> {
        let grants = self.store.user_grants(&brain.id, user_id)?;
        if !grants.iter().any(|(_, level)| *level >= Level::Read) {
            return self.store.delete_sealed_brain_key(&brain.id, user_id);
        }
        if self.store.sealed_brain_key(&brain.id, user_id)?.is_some() {
            return Ok(());
        }
        match self.public_key_of(user_id)? {
            Some(public) => {
                let sealed =
                    key.seal_for(&public, &brain.id).map_err(|e| Error::from_crypt(e, "an account key"))?;
                self.store.set_sealed_brain_key(&brain.id, user_id, &sealed)
            }
            None => self.store.request_brain_key(&brain.id, user_id),
        }
    }

    /// Seals the key for the members who were waiting for it and have a
    /// key pair by now.
    fn share_key_with_waiting(&self, brain: &Brain, key: &BrainKey) -> Result<()> {
        for user_id in self.store.brain_key_requests(&brain.id)? {
            self.settle_key(brain, key, &user_id)?;
            if self.store.sealed_brain_key(&brain.id, &user_id)?.is_some() {
                self.emit(Event::ScopeChanged { brain_id: brain.id.clone(), user_id: Some(user_id) });
            }
        }
        Ok(())
    }
}

/// `p` without the restrictions of its token, when there is nothing to cap.
fn without_restrictions(p: &Principal) -> Principal {
    Principal { restrictions: None, ..p.clone() }
}

#[cfg(test)]
mod tests;
