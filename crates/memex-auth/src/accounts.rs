//! First-run bootstrap, login, sessions, invitations and password resets.

use crate::crypto::{check_password_strength, hash_password, hash_token, new_token, verify_password};
use memex_core::{new_id, now, Error, Grant, Principal, Result, Role, User, Via};
use memex_store::{AuditEntry, Invitation, InvitationGrant, Store};

pub const SESSION_TTL: i64 = 30 * 24 * 3600;
pub const RESET_TTL: i64 = 24 * 3600;
const ADMIN_KEY_SETTING: &str = "admin_key_hash";

/// Hash verified when the e-mail is unknown, so that response time does not
/// reveal whether an account exists.
fn dummy_hash() -> &'static str {
    use std::sync::OnceLock;
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| hash_password("memex-dummy-password").unwrap_or_default())
}

fn clean_email(email: &str) -> Result<String> {
    let email = email.trim().to_lowercase();
    let ok = email.len() <= 254
        && email
            .split_once('@')
            .map(|(l, d)| !l.is_empty() && d.contains('.') && !d.starts_with('.'))
            .unwrap_or(false)
        && !email.chars().any(|c| c.is_whitespace() || c.is_control());
    if ok {
        Ok(email)
    } else {
        Err(Error::invalid("error-invalid", "invalid e-mail address"))
    }
}

fn clean_name(name: &str) -> Result<String> {
    let name: String = name.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(Error::invalid("error-invalid", "name must be 1 to 80 characters long"));
    }
    Ok(name)
}

/// True until the first administrator has been created.
pub fn setup_required(store: &Store) -> Result<bool> {
    Ok(store.count_users()? == 0)
}

/// Generates the one-time admin key printed by the installer. Any previous
/// key stops working.
pub fn create_admin_key(store: &Store) -> Result<String> {
    let key = new_token();
    store.set_setting(ADMIN_KEY_SETTING, &hash_token(&key))?;
    Ok(key)
}

pub fn admin_key_is_valid(store: &Store, key: &str) -> Result<bool> {
    Ok(match store.get_setting(ADMIN_KEY_SETTING)? {
        Some(hash) => crate::crypto::constant_time_eq(&hash, &hash_token(key.trim())),
        None => false,
    })
}

/// Creates the first administrator. Requires the admin key, which is
/// destroyed on success.
pub fn bootstrap(
    store: &Store,
    key: &str,
    email: &str,
    name: &str,
    password: &str,
    locale: &str,
) -> Result<User> {
    if !setup_required(store)? {
        return Err(Error::conflict("error-setup-done", "this instance is already set up"));
    }
    if !admin_key_is_valid(store, key)? {
        return Err(Error::new(memex_core::ErrorKind::Forbidden, "error-token-invalid", "invalid admin key"));
    }
    let user = new_user(store, email, name, password, Role::Admin, locale)?;
    store.delete_setting(ADMIN_KEY_SETTING)?;
    audit(store, &user, "setup.bootstrap", &user.email);
    Ok(user)
}

fn new_user(
    store: &Store,
    email: &str,
    name: &str,
    password: &str,
    role: Role,
    locale: &str,
) -> Result<User> {
    check_password_strength(password)?;
    let user = User {
        id: new_id(),
        email: clean_email(email)?,
        name: clean_name(name)?,
        role,
        locale: locale.to_string(),
        disabled: false,
        created_at: now(),
    };
    store.create_user(&user, &hash_password(password)?)?;
    Ok(user)
}

/// Creates an account directly (CLI and tests).
pub fn create_user(
    store: &Store,
    email: &str,
    name: &str,
    password: &str,
    role: Role,
    locale: &str,
) -> Result<User> {
    new_user(store, email, name, password, role, locale)
}

/// Opens a session for `user`. Returns the session token (to put in a cookie).
pub fn open_session(store: &Store, user: &User, user_agent: &str) -> Result<String> {
    let token = new_token();
    let ua: String = user_agent.chars().take(200).collect();
    store.create_session(&hash_token(&token), &user.id, now() + SESSION_TTL, &ua)?;
    Ok(token)
}

pub fn login(store: &Store, email: &str, password: &str, user_agent: &str) -> Result<(User, String)> {
    let bad =
        || Error::new(memex_core::ErrorKind::Unauthorized, "error-credentials", "wrong e-mail or password");
    match store.get_user_by_email(email)? {
        Some((user, hash)) => {
            if !verify_password(password, &hash) || user.disabled {
                return Err(bad());
            }
            let token = open_session(store, &user, user_agent)?;
            audit(store, &user, "auth.login", "");
            Ok((user, token))
        }
        None => {
            let _ = verify_password(password, dummy_hash());
            Err(bad())
        }
    }
}

pub fn logout(store: &Store, session_token: &str) -> Result<()> {
    store.delete_session(&hash_token(session_token))
}

/// Resolves a session cookie to its user.
pub fn session_user(store: &Store, session_token: &str) -> Result<Option<User>> {
    store.get_session_user(&hash_token(session_token))
}

/// The principal of a first-party (web or app) session.
pub fn first_party(user: &User, via: Via) -> Principal {
    Principal {
        user_id: user.id.clone(),
        user_name: user.name.clone(),
        role: user.role,
        via,
        client: None,
        restrictions: None,
        authorization: None,
        can_write: true,
    }
}

/// Changes a password after checking the current one. Every session of the
/// user is closed; the caller should open a new one.
pub fn change_password(store: &Store, user: &User, current: &str, new: &str) -> Result<()> {
    let hash = store.get_password_hash(&user.id)?.ok_or_else(|| Error::not_found("user"))?;
    if !verify_password(current, &hash) {
        return Err(Error::new(memex_core::ErrorKind::Forbidden, "error-credentials", "wrong password"));
    }
    set_password(store, user, new)
}

fn set_password(store: &Store, user: &User, new: &str) -> Result<()> {
    check_password_strength(new)?;
    store.set_password(&user.id, &hash_password(new)?)?;
    store.delete_user_sessions(&user.id)?;
    audit(store, user, "auth.password_changed", "");
    Ok(())
}

/// Updates name, e-mail and locale of an account. Changing the e-mail
/// address (where reset links are sent) requires the current password.
pub fn update_profile(
    store: &Store,
    user: &User,
    name: &str,
    email: &str,
    locale: &str,
    current_password: Option<&str>,
) -> Result<User> {
    let mut updated = user.clone();
    updated.name = clean_name(name)?;
    updated.email = clean_email(email)?;
    if updated.email != user.email {
        let hash = store.get_password_hash(&user.id)?.unwrap_or_default();
        if !current_password.map(|pw| verify_password(pw, &hash)).unwrap_or(false) {
            return Err(Error::new(memex_core::ErrorKind::Forbidden, "error-credentials", "wrong password"));
        }
    }
    updated.locale = locale.to_string();
    store.update_user(&updated)?;
    Ok(updated)
}

/// Admin action: change role and/or disabled flag. Refuses to leave the
/// instance without an active administrator.
pub fn admin_update_user(
    store: &Store,
    admin: &User,
    target_id: &str,
    role: Role,
    disabled: bool,
) -> Result<User> {
    let mut target = store.get_user(target_id)?.ok_or_else(|| Error::not_found("user"))?;
    let was_active_admin = target.role == Role::Admin && !target.disabled;
    let stays_active_admin = role == Role::Admin && !disabled;
    if was_active_admin && !stays_active_admin && store.count_active_admins()? <= 1 {
        return Err(Error::conflict(
            "error-last-admin",
            "the last administrator cannot be removed or demoted",
        ));
    }
    target.role = role;
    target.disabled = disabled;
    store.update_user(&target)?;
    if disabled {
        store.revoke_invitations_by(&target.id)?;
        store.delete_user_sessions(&target.id)?;
        for a in store.list_oauth_authorizations(&target.id)? {
            store.revoke_oauth_authorization(&a.id)?;
        }
    }
    audit(
        store,
        admin,
        "user.updated",
        &format!("{} role={} disabled={}", target.email, role.as_str(), disabled),
    );
    Ok(target)
}

pub fn admin_delete_user(store: &Store, admin: &User, target_id: &str) -> Result<()> {
    let target = store.get_user(target_id)?.ok_or_else(|| Error::not_found("user"))?;
    if target.role == Role::Admin && !target.disabled && store.count_active_admins()? <= 1 {
        return Err(Error::conflict(
            "error-last-admin",
            "the last administrator cannot be removed or demoted",
        ));
    }
    store.revoke_invitations_by(&target.id)?;
    store.delete_user(&target.id)?;
    audit(store, admin, "user.deleted", &target.email);
    Ok(())
}

/// Deletes the caller's own account after checking their password.
///
/// Everything attached to the account goes with it: sessions, AI
/// connections and their tokens, grants, devices and notification
/// preferences are removed with the row, and the invitations they created
/// are revoked. What they wrote stays, and the history keeps their name.
/// The last active administrator cannot leave: nobody could administer the
/// instance afterwards.
pub fn delete_own_account(store: &Store, user: &User, password: &str) -> Result<()> {
    let hash = store.get_password_hash(&user.id)?.ok_or_else(|| Error::not_found("user"))?;
    if !verify_password(password, &hash) {
        return Err(Error::new(memex_core::ErrorKind::Forbidden, "error-credentials", "wrong password"));
    }
    if user.role == Role::Admin && !user.disabled && store.count_active_admins()? <= 1 {
        return Err(Error::conflict(
            "error-last-admin",
            "the last administrator cannot be removed or demoted",
        ));
    }
    store.revoke_invitations_by(&user.id)?;
    store.delete_user(&user.id)?;
    audit(store, user, "user.deleted_own_account", &user.email);
    Ok(())
}

// ----- invitations ------------------------------------------------------

pub struct NewInvitation {
    pub role: Role,
    pub grants: Vec<InvitationGrant>,
    pub email: Option<String>,
    /// Lifetime in seconds.
    pub ttl: i64,
    pub max_uses: i64,
}

/// Creates an invitation link token. Rights of `creator` to hand out the
/// listed grants must have been checked by the caller.
pub fn create_invitation(store: &Store, creator: &User, new: NewInvitation) -> Result<(Invitation, String)> {
    if creator.role == Role::Guest {
        return Err(Error::forbidden());
    }
    if new.role == Role::Admin && creator.role != Role::Admin {
        return Err(Error::forbidden());
    }
    let email = match new.email.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        Some(e) => Some(clean_email(e)?),
        None => None,
    };
    let inv = Invitation {
        id: new_id(),
        role: new.role,
        grants: new.grants,
        email,
        created_by: creator.id.clone(),
        created_at: now(),
        expires_at: now() + new.ttl.clamp(600, 90 * 24 * 3600),
        max_uses: new.max_uses.clamp(1, 1000),
        uses: 0,
        revoked: false,
    };
    let token = new_token();
    store.create_invitation(&inv, &hash_token(&token))?;
    audit(store, creator, "invitation.created", &format!("role={}", inv.role.as_str()));
    Ok((inv, token))
}

/// Looks up a still-valid invitation by its token.
pub fn peek_invitation(store: &Store, token: &str) -> Result<Invitation> {
    let invalid = || {
        Error::new(
            memex_core::ErrorKind::NotFound,
            "error-invitation-invalid",
            "this invitation is no longer valid",
        )
    };
    let inv = store.get_invitation_by_token(&hash_token(token.trim()))?.ok_or_else(invalid)?;
    if !inv.is_valid(now()) {
        return Err(invalid());
    }
    Ok(inv)
}

/// Creates the invited account and applies the invitation's grants.
pub fn accept_invitation(
    store: &Store,
    token: &str,
    email: &str,
    name: &str,
    password: &str,
    locale: &str,
) -> Result<User> {
    let inv = peek_invitation(store, token)?;
    let invalid = || {
        Error::new(
            memex_core::ErrorKind::NotFound,
            "error-invitation-invalid",
            "this invitation is no longer valid",
        )
    };
    // An invitation is only as good as its author is *now*: it dies with
    // the account, and with the rights it was allowed to hand out.
    let creator = store.get_user(&inv.created_by)?.filter(|u| !u.disabled).ok_or_else(invalid)?;
    if creator.role == Role::Guest || (inv.role == Role::Admin && creator.role != Role::Admin) {
        return Err(invalid());
    }
    // Validate the account data before consuming a use.
    check_password_strength(password)?;
    let email = clean_email(email)?;
    clean_name(name)?;
    if store.get_user_by_email(&email)?.is_some() {
        return Err(Error::conflict("error-email-taken", "this e-mail address is already used"));
    }
    if !store.use_invitation(&inv.id)? {
        return Err(Error::new(
            memex_core::ErrorKind::NotFound,
            "error-invitation-invalid",
            "this invitation is no longer valid",
        ));
    }
    let user = new_user(store, &email, name, password, inv.role, locale)?;
    for g in &inv.grants {
        // The brain may have been deleted since the invitation was created,
        // and the author may no longer own the folder.
        let still_owner = creator.role == Role::Admin || {
            let grants = store.user_grants(&g.brain_id, &creator.id)?;
            memex_core::perm::resolve(grants.iter().map(|(p, l)| (p.as_str(), *l)), &g.path)
                >= memex_core::Level::Owner
        };
        if still_owner && store.get_brain(&g.brain_id)?.is_some() {
            store.set_grant(&Grant {
                brain_id: g.brain_id.clone(),
                path: g.path.clone(),
                user_id: user.id.clone(),
                level: g.level,
            })?;
        }
    }
    audit(store, &user, "invitation.accepted", &inv.id);
    Ok(user)
}

// ----- password resets --------------------------------------------------

/// Creates a single-use reset token for `user_id`.
pub fn create_password_reset(store: &Store, user_id: &str) -> Result<String> {
    store.get_user(user_id)?.ok_or_else(|| Error::not_found("user"))?;
    let token = new_token();
    store.create_password_reset(&hash_token(&token), user_id, now() + RESET_TTL)?;
    Ok(token)
}

pub fn peek_password_reset(store: &Store, token: &str) -> Result<User> {
    let invalid =
        || Error::new(memex_core::ErrorKind::NotFound, "error-token-invalid", "this link is no longer valid");
    let id = store.peek_password_reset(&hash_token(token.trim()))?.ok_or_else(invalid)?;
    store.get_user(&id)?.ok_or_else(invalid)
}

pub fn reset_password(store: &Store, token: &str, new: &str) -> Result<User> {
    check_password_strength(new)?;
    let invalid =
        || Error::new(memex_core::ErrorKind::NotFound, "error-token-invalid", "this link is no longer valid");
    let id = store.take_password_reset(&hash_token(token.trim()))?.ok_or_else(invalid)?;
    let user = store.get_user(&id)?.ok_or_else(invalid)?;
    set_password(store, &user, new)?;
    // A reset means the account may have been in someone else's hands:
    // AI connections authorized meanwhile must not outlive it.
    for a in store.list_oauth_authorizations(&user.id)? {
        store.revoke_oauth_authorization(&a.id)?;
    }
    Ok(user)
}

fn audit(store: &Store, user: &User, action: &str, detail: &str) {
    let _ = store.audit(&AuditEntry {
        user_id: Some(user.id.clone()),
        actor: user.name.clone(),
        action: action.to_string(),
        detail: detail.to_string(),
        ..Default::default()
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use memex_core::Level;

    const PW: &str = "a-long-password";

    fn setup() -> (Store, User) {
        let store = Store::memory().unwrap();
        let key = create_admin_key(&store).unwrap();
        let admin = bootstrap(&store, &key, "Admin@Example.test", "Admin", PW, "en").unwrap();
        (store, admin)
    }

    #[test]
    fn bootstrap_is_single_use() {
        let store = Store::memory().unwrap();
        assert!(setup_required(&store).unwrap());
        let key = create_admin_key(&store).unwrap();
        assert_eq!(
            bootstrap(&store, "wrong", "a@b.io", "A", PW, "en").unwrap_err().code,
            "error-token-invalid"
        );
        assert_eq!(
            bootstrap(&store, &key, "a@b.io", "A", "short", "en").unwrap_err().code,
            "error-password-weak"
        );
        let admin = bootstrap(&store, &key, "a@b.io", "A", PW, "en").unwrap();
        assert_eq!(admin.role, Role::Admin);
        assert_eq!(bootstrap(&store, &key, "c@b.io", "C", PW, "en").unwrap_err().code, "error-setup-done");
        assert!(!admin_key_is_valid(&store, &key).unwrap());
    }

    #[test]
    fn login_logout() {
        let (store, admin) = setup();
        assert_eq!(admin.email, "admin@example.test");
        assert_eq!(
            login(&store, "admin@example.test", "nope-nope-nope", "").unwrap_err().code,
            "error-credentials"
        );
        assert_eq!(login(&store, "ghost@example.test", PW, "").unwrap_err().code, "error-credentials");
        let (_, token) = login(&store, "ADMIN@example.test", PW, "ua").unwrap();
        assert_eq!(session_user(&store, &token).unwrap().unwrap().id, admin.id);
        logout(&store, &token).unwrap();
        assert!(session_user(&store, &token).unwrap().is_none());
    }

    #[test]
    fn password_change_closes_sessions() {
        let (store, admin) = setup();
        let (_, token) = login(&store, &admin.email, PW, "").unwrap();
        assert!(change_password(&store, &admin, "wrong-wrong-wrong", "another-long-one").is_err());
        change_password(&store, &admin, PW, "another-long-one").unwrap();
        assert!(session_user(&store, &token).unwrap().is_none());
        assert!(login(&store, &admin.email, "another-long-one", "").is_ok());
    }

    #[test]
    fn invitation_flow() {
        let (store, admin) = setup();
        let brain = memex_core::Brain {
            id: new_id(),
            slug: "b".into(),
            name: "B".into(),
            created_by: admin.id.clone(),
            created_at: now(),
            seq: 0,
        };
        store.create_brain(&brain).unwrap();
        let (inv, token) = create_invitation(
            &store,
            &admin,
            NewInvitation {
                role: Role::Guest,
                grants: vec![InvitationGrant {
                    brain_id: brain.id.clone(),
                    path: "Clients".into(),
                    level: Level::Read,
                }],
                email: None,
                ttl: 3600,
                max_uses: 1,
            },
        )
        .unwrap();
        assert_eq!(peek_invitation(&store, &token).unwrap().id, inv.id);
        // A failed attempt (weak password) does not burn the invitation.
        assert!(accept_invitation(&store, &token, "g@x.io", "Guest", "short", "fr").is_err());
        let guest = accept_invitation(&store, &token, "g@x.io", "Guest", PW, "fr").unwrap();
        assert_eq!(guest.role, Role::Guest);
        assert_eq!(
            store.user_grants(&brain.id, &guest.id).unwrap(),
            vec![("Clients".to_string(), Level::Read)]
        );
        assert_eq!(
            accept_invitation(&store, &token, "h@x.io", "H", PW, "en").unwrap_err().code,
            "error-invitation-invalid"
        );

        // Guests cannot invite; members cannot invite admins.
        let n = |role| NewInvitation { role, grants: vec![], email: None, ttl: 3600, max_uses: 1 };
        assert!(create_invitation(&store, &guest, n(Role::Guest)).is_err());
        let member = create_user(&store, "m@x.io", "M", PW, Role::Member, "en").unwrap();
        assert!(create_invitation(&store, &member, n(Role::Admin)).is_err());
        assert!(create_invitation(&store, &member, n(Role::Member)).is_ok());
    }

    #[test]
    fn invitation_dies_with_its_author_or_their_rights() {
        let (store, admin) = setup();
        let brain = memex_core::Brain {
            id: new_id(),
            slug: "b".into(),
            name: "B".into(),
            created_by: admin.id.clone(),
            created_at: now(),
            seq: 0,
        };
        store.create_brain(&brain).unwrap();
        let member = create_user(&store, "m@x.io", "M", PW, Role::Member, "en").unwrap();
        let own = Grant {
            brain_id: brain.id.clone(),
            path: "Team".into(),
            user_id: member.id.clone(),
            level: Level::Owner,
        };
        store.set_grant(&own).unwrap();
        let invite = || {
            create_invitation(
                &store,
                &member,
                NewInvitation {
                    role: Role::Member,
                    grants: vec![InvitationGrant {
                        brain_id: brain.id.clone(),
                        path: "Team".into(),
                        level: Level::Owner,
                    }],
                    email: None,
                    ttl: 3600,
                    max_uses: 5,
                },
            )
            .unwrap()
            .1
        };
        // The author lost the folder: the account is created without the grant.
        let token = invite();
        store.remove_grant(&brain.id, "Team", &member.id).unwrap();
        let a = accept_invitation(&store, &token, "a@x.io", "A", PW, "en").unwrap();
        assert!(store.user_grants(&brain.id, &a.id).unwrap().is_empty());
        // The author was disabled: the link is dead.
        store.set_grant(&own).unwrap();
        let token = invite();
        admin_update_user(&store, &admin, &member.id, Role::Member, true).unwrap();
        assert_eq!(
            accept_invitation(&store, &token, "b@x.io", "B", PW, "en").unwrap_err().code,
            "error-invitation-invalid"
        );
        // E-mail change needs the password.
        assert!(update_profile(&store, &admin, "Admin", "new@x.io", "en", None).is_err());
        assert!(update_profile(&store, &admin, "Admin", "new@x.io", "en", Some("nope-nope-nope")).is_err());
        assert!(update_profile(&store, &admin, "Renamed", &admin.email, "fr", None).is_ok());
        assert!(update_profile(&store, &admin, "Admin", "new@x.io", "en", Some(PW)).is_ok());
    }

    #[test]
    fn last_admin_is_protected() {
        let (store, admin) = setup();
        assert_eq!(
            admin_update_user(&store, &admin, &admin.id, Role::Member, false).unwrap_err().code,
            "error-last-admin"
        );
        assert_eq!(
            admin_update_user(&store, &admin, &admin.id, Role::Admin, true).unwrap_err().code,
            "error-last-admin"
        );
        assert_eq!(admin_delete_user(&store, &admin, &admin.id).unwrap_err().code, "error-last-admin");
        let other = create_user(&store, "o@x.io", "O", PW, Role::Admin, "en").unwrap();
        admin_update_user(&store, &other, &admin.id, Role::Member, false).unwrap();
    }

    #[test]
    fn password_reset_flow() {
        let (store, admin) = setup();
        let token = create_password_reset(&store, &admin.id).unwrap();
        assert_eq!(peek_password_reset(&store, &token).unwrap().id, admin.id);
        assert!(reset_password(&store, &token, "short").is_err());
        reset_password(&store, &token, "brand-new-password").unwrap();
        assert!(reset_password(&store, &token, "brand-new-password2").is_err());
        assert!(login(&store, &admin.email, "brand-new-password", "").is_ok());
    }

    #[test]
    fn a_user_can_delete_their_own_account() {
        let (store, admin) = setup();
        // The only administrator cannot leave, right password or not.
        assert_eq!(
            delete_own_account(&store, &admin, "wrong-password").unwrap_err().code,
            "error-credentials"
        );
        assert_eq!(delete_own_account(&store, &admin, PW).unwrap_err().code, "error-last-admin");

        let member = create_user(&store, "lin@example.test", "Lin", PW, Role::Member, "en").unwrap();
        let session = open_session(&store, &member, "browser").unwrap();
        let brain = memex_core::Brain {
            id: memex_core::new_id(),
            slug: "b".into(),
            name: "B".into(),
            created_by: admin.id.clone(),
            created_at: 0,
            seq: 0,
        };
        store.create_brain(&brain).unwrap();
        store
            .set_grant(&memex_core::Grant {
                brain_id: brain.id.clone(),
                path: String::new(),
                user_id: member.id.clone(),
                level: Level::Editor,
            })
            .unwrap();
        store.touch_device("device-1", &member.id, "Laptop").unwrap();
        let invitation =
            NewInvitation { role: Role::Guest, grants: vec![], email: None, ttl: 3600, max_uses: 1 };
        let (_, token) = create_invitation(&store, &member, invitation).unwrap();

        let wrong = delete_own_account(&store, &member, "not-the-password").unwrap_err();
        assert_eq!(
            (wrong.kind, wrong.code.as_str()),
            (memex_core::ErrorKind::Forbidden, "error-credentials")
        );
        assert!(session_user(&store, &session).unwrap().is_some());

        delete_own_account(&store, &member, PW).unwrap();
        assert!(store.get_user(&member.id).unwrap().is_none());
        assert!(session_user(&store, &session).unwrap().is_none());
        assert!(store.user_grants(&brain.id, &member.id).unwrap().is_empty());
        assert!(store.list_devices(&member.id).unwrap().is_empty());
        assert!(peek_invitation(&store, &token).is_err());
        assert!(login(&store, "lin@example.test", PW, "browser").is_err());
        let audit = store.list_audit(None, 10).unwrap();
        assert!(audit
            .iter()
            .any(|a| a.action == "user.deleted_own_account" && a.detail == "lin@example.test"));

        // With a second administrator, the first one may leave.
        let other = create_user(&store, "second@example.test", "Second", PW, Role::Admin, "en").unwrap();
        delete_own_account(&store, &admin, PW).unwrap();
        assert_eq!(delete_own_account(&store, &other, PW).unwrap_err().code, "error-last-admin");
    }
}
