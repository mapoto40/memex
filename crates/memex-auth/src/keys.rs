//! The key pair of an account: created at sign-in, opened with the
//! password, carried by sessions, saved by a recovery key.
//!
//! The password hash that proves who signs in is left as it is. The key
//! that wraps the private key comes from a second, independent Argon2id
//! derivation with its own salt, so nothing about the first is reused.

use crate::crypto::hash_token;
use memex_core::{EncryptionMode, Error, ErrorKind, KeyHandle, Result, User, BRAIN_ENCRYPTION};
use memex_crypt::{derive_password_keys, AccountSecret, KdfParams, RecoveryKey};
use memex_store::{AccountKeys, AuditEntry, Store};

/// What the instance offers (see [`EncryptionMode`]).
pub fn encryption_mode(store: &Store) -> EncryptionMode {
    EncryptionMode::parse(store.get_setting(BRAIN_ENCRYPTION).ok().flatten().as_deref())
}

fn wrap(secret: &AccountSecret, password: &str) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut salt = [0u8; 16];
    rand::fill(&mut salt);
    let keys = derive_password_keys(password.as_bytes(), &salt, KdfParams::OWASP).map_err(Error::internal)?;
    Ok((salt.to_vec(), secret.wrap(&keys.wrapping)))
}

fn unwrap(stored: &AccountKeys, password: &str) -> Option<AccountSecret> {
    let salt: [u8; 16] = stored.key_salt.as_slice().try_into().ok()?;
    let keys = derive_password_keys(password.as_bytes(), &salt, KdfParams::OWASP).ok()?;
    AccountSecret::unwrap(&keys.wrapping, &stored.wrapped_key).ok()
}

fn new_pair(password: &str) -> Result<(AccountSecret, AccountKeys)> {
    let secret = AccountSecret::generate();
    let (key_salt, wrapped_key) = wrap(&secret, password)?;
    let keys = AccountKeys {
        public_key: secret.public().0.to_vec(),
        key_salt,
        wrapped_key,
        recovery_wrapped_key: None,
        recovery_confirmed: false,
    };
    Ok((secret, keys))
}

/// The account key of `user`, opened with the password that was just
/// verified. An account without a key pair gets one when the instance
/// offers encryption, and nothing otherwise.
///
/// A stored key that the right password does not open is left alone and
/// reported as absent: replacing it would make every brain sealed for it
/// unreadable for good.
pub fn unlock(store: &Store, user: &User, password: &str) -> Result<Option<KeyHandle>> {
    match store.account_keys(&user.id)? {
        Some(stored) => {
            let secret = unwrap(&stored, password);
            if secret.is_none() {
                tracing::warn!("the account key of user {} does not open with its password", user.id);
            }
            Ok(secret.map(KeyHandle::account))
        }
        // Also where encryption is no longer offered, for someone an
        // encrypted brain was shared with.
        None if encryption_mode(store).offered() || store.awaits_brain_keys(&user.id)? => {
            let (secret, keys) = new_pair(password)?;
            store.set_account_keys(&user.id, &keys)?;
            Ok(Some(KeyHandle::account(secret)))
        }
        None => Ok(None),
    }
}

/// Attaches a key handle to a session, encrypted under its token.
pub fn bind_session(store: &Store, session_token: &str, handle: &KeyHandle) -> Result<()> {
    store.set_session_key_handle(&hash_token(session_token), &handle.wrap_for_token(session_token.as_bytes()))
}

/// The key handle of a session. A handle that does not open is absent.
pub fn session_keys(store: &Store, session_token: &str) -> Result<Option<KeyHandle>> {
    Ok(store
        .session_key_handle(&hash_token(session_token))?
        .and_then(|wrapped| KeyHandle::unwrap_with_token(session_token.as_bytes(), &wrapped).ok()))
}

/// The account key wrapped again for a new password: what to store with
/// the new password hash, in one write. `current` was verified by the
/// caller. `None` when the account has no key pair, or one that `current`
/// does not open (it is then left as it is).
pub fn rewrapped(store: &Store, user: &User, current: &str, new: &str) -> Result<Option<AccountKeys>> {
    let Some(stored) = store.account_keys(&user.id)? else { return Ok(None) };
    let Some(secret) = unwrap(&stored, current) else {
        tracing::warn!("the account key of user {} does not open with its password", user.id);
        return Ok(None);
    };
    let (key_salt, wrapped_key) = wrap(&secret, new)?;
    Ok(Some(AccountKeys { key_salt, wrapped_key, ..stored }))
}

/// What a password reset does to the account key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResetKeys {
    /// The person typed their recovery key: the account key is kept.
    Recovery(String),
    /// The person accepted to lose their encrypted brains.
    Forfeit,
    /// Nothing was said: refused when there is something to lose.
    Unspecified,
}

fn recovery_invalid() -> Error {
    Error::new(
        ErrorKind::Forbidden,
        "error-recovery-key-invalid",
        "this recovery key is not the one of this account",
    )
}

/// Checks, before a reset link is consumed, that the reset can go through:
/// the recovery key opens the account key, or there is nothing to lose, or
/// the loss was accepted.
pub fn check_reset(store: &Store, user: &User, keys: &ResetKeys) -> Result<()> {
    let Some(stored) = store.account_keys(&user.id)? else { return Ok(()) };
    match keys {
        ResetKeys::Recovery(typed) => recover(&stored, typed).map(|_| ()),
        ResetKeys::Forfeit => Ok(()),
        ResetKeys::Unspecified if store.count_brain_keys(&user.id)? == 0 => Ok(()),
        ResetKeys::Unspecified => Err(Error::new(
            ErrorKind::Conflict,
            "error-recovery-key-needed",
            "this account has encrypted brains: give its recovery key, or accept to lose access to them",
        )),
    }
}

fn recover(stored: &AccountKeys, typed: &str) -> Result<AccountSecret> {
    let key = RecoveryKey::parse(typed).map_err(|_| recovery_invalid())?;
    let wrapped = stored.recovery_wrapped_key.as_deref().ok_or_else(recovery_invalid)?;
    AccountSecret::unwrap_with_recovery(&key, wrapped).map_err(|_| recovery_invalid())
}

/// Sets the password a reset asked for, and what becomes of the account
/// key with it, in one write. With the recovery key the account key is
/// wrapped again under the new password. Without it the key pair is
/// replaced: the brain keys sealed for the old one are dropped, and with
/// them the access to those brains.
pub fn reset(
    store: &Store,
    user: &User,
    new_password: &str,
    password_hash: &str,
    keys: &ResetKeys,
) -> Result<()> {
    let Some(stored) = store.account_keys(&user.id)? else {
        return store.set_password(&user.id, password_hash);
    };
    if let ResetKeys::Recovery(typed) = keys {
        let secret = recover(&stored, typed)?;
        let (key_salt, wrapped_key) = wrap(&secret, new_password)?;
        return store.set_password_and_keys(
            &user.id,
            password_hash,
            &AccountKeys { key_salt, wrapped_key, ..stored },
        );
    }
    let lost = store.count_brain_keys(&user.id)?;
    let (_, fresh) = new_pair(new_password)?;
    store.replace_lost_account_keys(&user.id, password_hash, &fresh)?;
    if lost > 0 {
        let _ = store.audit(&AuditEntry {
            user_id: Some(user.id.clone()),
            actor: user.name.clone(),
            action: "encryption.keys_lost".into(),
            detail: format!("{lost} encrypted brain(s)"),
            ..Default::default()
        });
    }
    Ok(())
}

/// State of the recovery key of an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct KeyStatus {
    /// The account has a key pair.
    pub has_keys: bool,
    /// A recovery key was made and the person confirmed having saved it.
    pub recovery_confirmed: bool,
    /// Encrypted brains whose key this account holds.
    pub encrypted_brains: i64,
}

pub fn key_status(store: &Store, user_id: &str) -> Result<KeyStatus> {
    let stored = store.account_keys(user_id)?;
    Ok(KeyStatus {
        has_keys: stored.is_some(),
        recovery_confirmed: stored.is_some_and(|k| k.recovery_confirmed && k.recovery_wrapped_key.is_some()),
        encrypted_brains: store.count_brain_keys(user_id)?,
    })
}

/// Makes a recovery key for the account and returns it for display: this
/// is the only time it exists outside of the person's hands. It replaces
/// any earlier one and counts once [`confirm_recovery_key`] was called.
pub fn create_recovery_key(store: &Store, user: &User, handle: &KeyHandle) -> Result<String> {
    let secret = handle.account_secret().ok_or_else(Error::forbidden)?;
    let stored = store.account_keys(&user.id)?.ok_or_else(Error::brain_locked)?;
    if stored.public_key != secret.public().0 {
        return Err(Error::brain_locked());
    }
    let key = RecoveryKey::generate();
    store.set_account_keys(
        &user.id,
        &AccountKeys {
            recovery_wrapped_key: Some(secret.wrap_for_recovery(&key)),
            recovery_confirmed: false,
            ..stored
        },
    )?;
    Ok(key.display())
}

/// Records that the person says they saved the recovery key they were
/// shown.
pub fn confirm_recovery_key(store: &Store, user: &User) -> Result<()> {
    let stored = store.account_keys(&user.id)?.ok_or_else(recovery_invalid)?;
    if stored.recovery_wrapped_key.is_none() {
        return Err(recovery_invalid());
    }
    store.set_account_keys(&user.id, &AccountKeys { recovery_confirmed: true, ..stored })?;
    let _ = store.audit(&AuditEntry {
        user_id: Some(user.id.clone()),
        actor: user.name.clone(),
        action: "encryption.recovery_key_saved".into(),
        ..Default::default()
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{self, create_password_reset, login, reset_password, reset_password_with};
    use memex_core::Role;
    use memex_crypt::BrainKey;

    const PW: &str = "a-long-password";

    fn instance(mode: &str) -> (Store, User) {
        let store = Store::memory().unwrap();
        if mode != "off" {
            store.set_setting(BRAIN_ENCRYPTION, mode).unwrap();
        }
        let user = accounts::create_user(&store, "ada@example.test", "Ada", PW, Role::Member, "en").unwrap();
        (store, user)
    }

    /// Seals a brain key for the account, as creating an encrypted brain does.
    fn brain_for(store: &Store, user: &User) -> BrainKey {
        let brain = memex_core::Brain {
            id: memex_core::new_id(),
            slug: format!("b{}", memex_core::new_id()),
            name: "B".into(),
            created_by: user.id.clone(),
            created_at: 0,
            seq: 0,
        };
        store.create_brain(&brain).unwrap();
        let key = BrainKey::generate();
        let public: [u8; 32] = store.public_key(&user.id).unwrap().unwrap().try_into().unwrap();
        let sealed = key.seal_for(&memex_crypt::AccountPublic(public), &brain.id).unwrap();
        store.set_sealed_brain_key(&brain.id, &user.id, &sealed).unwrap();
        key
    }

    fn opens(store: &Store, user: &User, session: &str, key: &BrainKey) -> bool {
        let Some(handle) = session_keys(store, session).unwrap() else { return false };
        let brain = &store.brains_created_by(&user.id).unwrap()[0].0;
        let sealed = store.sealed_brain_key(&brain.id, &user.id).unwrap();
        handle
            .brain_key(&brain.id, sealed.as_deref())
            .is_ok_and(|opened| opened.fingerprint() == key.fingerprint())
    }

    #[test]
    fn nothing_happens_while_encryption_is_off() {
        let (store, user) = instance("off");
        let (_, session) = login(&store, &user.email, PW, "").unwrap();
        assert!(store.account_keys(&user.id).unwrap().is_none());
        assert!(session_keys(&store, &session).unwrap().is_none());
        assert_eq!(
            key_status(&store, &user.id).unwrap(),
            KeyStatus { has_keys: false, recovery_confirmed: false, encrypted_brains: 0 }
        );
        // A reset is what it always was.
        let token = create_password_reset(&store, &user.id).unwrap();
        reset_password(&store, &token, "another-long-one").unwrap();
        assert!(store.account_keys(&user.id).unwrap().is_none());
    }

    #[test]
    fn the_key_pair_appears_at_sign_in_and_follows_the_password() {
        let (store, user) = instance("optional");
        assert!(store.account_keys(&user.id).unwrap().is_none());
        let (_, first) = login(&store, &user.email, PW, "").unwrap();
        let stored = store.account_keys(&user.id).unwrap().unwrap();
        let key = brain_for(&store, &user);
        assert!(opens(&store, &user, &first, &key));
        // The next sign-in opens the same key pair, and a session opened
        // without the password opens nothing.
        let (_, second) = login(&store, &user.email, PW, "").unwrap();
        assert_eq!(store.account_keys(&user.id).unwrap().unwrap(), stored);
        assert!(opens(&store, &user, &second, &key));
        let bare = accounts::open_session(&store, &user, "").unwrap();
        assert!(session_keys(&store, &bare).unwrap().is_none());
        // Another token does not open a session's handle.
        let wrapped = store.session_key_handle(&hash_token(&first)).unwrap().unwrap();
        assert!(KeyHandle::unwrap_with_token(second.as_bytes(), &wrapped).is_err());

        accounts::change_password(&store, &user, PW, "another-long-one").unwrap();
        let changed = store.account_keys(&user.id).unwrap().unwrap();
        assert_eq!(changed.public_key, stored.public_key);
        assert_ne!(changed.wrapped_key, stored.wrapped_key);
        assert!(session_keys(&store, &first).unwrap().is_none(), "sessions were closed");
        assert!(login(&store, &user.email, PW, "").is_err());
        let (_, third) = login(&store, &user.email, "another-long-one", "").unwrap();
        assert!(opens(&store, &user, &third, &key));

        // Turning the offer off afterwards keeps what exists working.
        store.set_setting(BRAIN_ENCRYPTION, "off").unwrap();
        let (_, fourth) = login(&store, &user.email, "another-long-one", "").unwrap();
        assert!(opens(&store, &user, &fourth, &key));
    }

    #[test]
    fn a_reset_keeps_the_brains_only_with_the_recovery_key() {
        let (store, user) = instance("default");
        let (_, session) = login(&store, &user.email, PW, "").unwrap();
        let handle = session_keys(&store, &session).unwrap().unwrap();
        let key = brain_for(&store, &user);

        let shown = create_recovery_key(&store, &user, &handle).unwrap();
        assert!(!key_status(&store, &user.id).unwrap().recovery_confirmed);
        confirm_recovery_key(&store, &user).unwrap();
        assert_eq!(
            key_status(&store, &user.id).unwrap(),
            KeyStatus { has_keys: true, recovery_confirmed: true, encrypted_brains: 1 }
        );

        // Neither key nor consent: refused, and the link still works.
        let token = create_password_reset(&store, &user.id).unwrap();
        assert_eq!(
            reset_password(&store, &token, "new-password-1").unwrap_err().code,
            "error-recovery-key-needed"
        );
        let wrong = ResetKeys::Recovery(RecoveryKey::generate().display());
        assert_eq!(
            reset_password_with(&store, &token, "new-password-1", &wrong).unwrap_err().code,
            "error-recovery-key-invalid"
        );
        let garbled = ResetKeys::Recovery("not a key".into());
        assert_eq!(
            reset_password_with(&store, &token, "new-password-1", &garbled).unwrap_err().code,
            "error-recovery-key-invalid"
        );
        assert!(login(&store, &user.email, PW, "").is_ok(), "the password is unchanged");

        // With the recovery key, typed in lower case: everything is kept.
        let typed = ResetKeys::Recovery(shown.to_lowercase());
        reset_password_with(&store, &token, "new-password-1", &typed).unwrap();
        let (_, session) = login(&store, &user.email, "new-password-1", "").unwrap();
        assert!(opens(&store, &user, &session, &key));
        assert!(key_status(&store, &user.id).unwrap().recovery_confirmed);
        assert!(reset_password_with(&store, &token, "new-password-2", &typed).is_err(), "single use");

        // Without it, once the loss is accepted: a new key pair, and the
        // sealed brain key is gone. The account itself works.
        let before = store.account_keys(&user.id).unwrap().unwrap();
        let token = create_password_reset(&store, &user.id).unwrap();
        reset_password_with(&store, &token, "new-password-3", &ResetKeys::Forfeit).unwrap();
        let after = store.account_keys(&user.id).unwrap().unwrap();
        assert_ne!(after.public_key, before.public_key);
        assert!(after.recovery_wrapped_key.is_none() && !after.recovery_confirmed);
        assert_eq!(store.count_brain_keys(&user.id).unwrap(), 0);
        let (_, session) = login(&store, &user.email, "new-password-3", "").unwrap();
        assert!(session_keys(&store, &session).unwrap().is_some());
        assert!(!opens(&store, &user, &session, &key));
        // The old recovery key is worth nothing any more.
        let token = create_password_reset(&store, &user.id).unwrap();
        assert!(reset_password_with(&store, &token, "new-password-4", &typed).is_err());
        // Nothing to lose now: a plain reset goes through.
        reset_password(&store, &token, "new-password-4").unwrap();
    }

    #[test]
    fn the_recovery_key_needs_the_account_key() {
        let (store, user) = instance("optional");
        let other = accounts::create_user(&store, "bob@example.test", "Bob", PW, Role::Member, "en").unwrap();
        let (_, session) = login(&store, &other.email, PW, "").unwrap();
        let theirs = session_keys(&store, &session).unwrap().unwrap();
        login(&store, &user.email, PW, "").unwrap();
        // Someone else's handle, and a token handle, make no recovery key.
        assert!(create_recovery_key(&store, &user, &theirs).is_err());
        let token_handle = KeyHandle::brains(Default::default());
        assert!(create_recovery_key(&store, &user, &token_handle).is_err());
        assert!(confirm_recovery_key(&store, &user).is_err(), "nothing to confirm");
    }

    #[test]
    fn nothing_secret_is_stored_in_clear() {
        let (store, user) = instance("optional");
        let (_, session) = login(&store, &user.email, PW, "").unwrap();
        let handle = session_keys(&store, &session).unwrap().unwrap();
        let secret = handle.account_secret().unwrap();
        let stored = store.account_keys(&user.id).unwrap().unwrap();
        assert_eq!(stored.public_key, secret.public().0);
        // 32 bytes of key, a nonce and a tag; the session handle one more
        // byte for its kind.
        assert_eq!(stored.wrapped_key.len(), 32 + memex_crypt::BOX_OVERHEAD);
        let wrapped = store.session_key_handle(&hash_token(&session)).unwrap().unwrap();
        assert_eq!(wrapped.len(), 33 + memex_crypt::BOX_OVERHEAD);
        // A wrong password opens nothing and replaces nothing.
        assert!(unwrap(&stored, "not-the-password").is_none());
        assert_eq!(store.account_keys(&user.id).unwrap().unwrap(), stored);
    }
}
