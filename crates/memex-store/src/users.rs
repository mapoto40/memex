//! Users, sessions, brains, grants, invitations, devices.

use crate::{db_err, Store};
use memex_core::{Brain, Error, Grant, Level, Result, Role, User};
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

fn user_from(r: &Row<'_>) -> rusqlite::Result<User> {
    Ok(User {
        id: r.get("id")?,
        email: r.get("email")?,
        name: r.get("name")?,
        role: Role::parse(&r.get::<_, String>("role")?).unwrap_or(Role::Guest),
        locale: r.get("locale")?,
        disabled: r.get::<_, i64>("disabled")? != 0,
        created_at: r.get("created_at")?,
    })
}

fn brain_from(r: &Row<'_>) -> rusqlite::Result<Brain> {
    Ok(Brain {
        id: r.get("id")?,
        slug: r.get("slug")?,
        name: r.get("name")?,
        created_by: r.get("created_by")?,
        created_at: r.get("created_at")?,
        seq: r.get("seq")?,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Invitation {
    pub id: String,
    pub role: Role,
    /// Grants handed to the new account: `(brain_id, path, level)`.
    pub grants: Vec<InvitationGrant>,
    pub email: Option<String>,
    pub created_by: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub max_uses: i64,
    pub uses: i64,
    pub revoked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InvitationGrant {
    pub brain_id: String,
    #[serde(default)]
    pub path: String,
    pub level: Level,
}

impl Invitation {
    pub fn is_valid(&self, now: i64) -> bool {
        !self.revoked && self.uses < self.max_uses && self.expires_at > now
    }
}

fn invitation_from(r: &Row<'_>) -> rusqlite::Result<Invitation> {
    let grants: String = r.get("grants")?;
    Ok(Invitation {
        id: r.get("id")?,
        role: Role::parse(&r.get::<_, String>("role")?).unwrap_or(Role::Guest),
        grants: serde_json::from_str(&grants).unwrap_or_default(),
        email: r.get("email")?,
        created_by: r.get("created_by")?,
        created_at: r.get("created_at")?,
        expires_at: r.get("expires_at")?,
        max_uses: r.get("max_uses")?,
        uses: r.get("uses")?,
        revoked: r.get::<_, i64>("revoked")? != 0,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub created_at: i64,
    pub last_seen: i64,
}

impl Store {
    // ----- users ------------------------------------------------------

    pub fn create_user(&self, user: &User, password_hash: &str) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO users(id, email, name, password_hash, role, locale, disabled, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    user.id,
                    user.email,
                    user.name,
                    password_hash,
                    user.role.as_str(),
                    user.locale,
                    user.disabled as i64,
                    user.created_at
                ],
            )
            .map_err(|e| match db_err(e) {
                e if e.code == "error-exists" => {
                    Error::conflict("error-email-taken", "this e-mail address is already used")
                }
                e => e,
            })?;
        Ok(())
    }

    pub fn get_user(&self, id: &str) -> Result<Option<User>> {
        self.conn()
            .query_row("SELECT * FROM users WHERE id = ?1", params![id], user_from)
            .optional()
            .map_err(db_err)
    }

    /// Returns the user and its password hash.
    pub fn get_user_by_email(&self, email: &str) -> Result<Option<(User, String)>> {
        self.conn()
            .query_row("SELECT * FROM users WHERE email = ?1", params![email.trim()], |r| {
                Ok((user_from(r)?, r.get::<_, String>("password_hash")?))
            })
            .optional()
            .map_err(db_err)
    }

    pub fn list_users(&self) -> Result<Vec<User>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT * FROM users ORDER BY name COLLATE NOCASE").map_err(db_err)?;
        let rows = st.query_map([], user_from).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    pub fn count_users(&self) -> Result<i64> {
        self.conn().query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0)).map_err(db_err)
    }

    pub fn count_active_admins(&self) -> Result<i64> {
        self.conn()
            .query_row("SELECT COUNT(*) FROM users WHERE role = 'admin' AND disabled = 0", [], |r| r.get(0))
            .map_err(db_err)
    }

    pub fn update_user(&self, user: &User) -> Result<()> {
        self.conn()
            .execute(
                "UPDATE users SET email = ?2, name = ?3, role = ?4, locale = ?5, disabled = ?6 WHERE id = ?1",
                params![
                    user.id,
                    user.email,
                    user.name,
                    user.role.as_str(),
                    user.locale,
                    user.disabled as i64
                ],
            )
            .map_err(|e| match db_err(e) {
                e if e.code == "error-exists" => {
                    Error::conflict("error-email-taken", "this e-mail address is already used")
                }
                e => e,
            })?;
        Ok(())
    }

    pub fn set_password(&self, user_id: &str, password_hash: &str) -> Result<()> {
        self.conn()
            .execute("UPDATE users SET password_hash = ?2 WHERE id = ?1", params![user_id, password_hash])
            .map_err(db_err)?;
        Ok(())
    }

    pub fn get_password_hash(&self, user_id: &str) -> Result<Option<String>> {
        self.conn()
            .query_row("SELECT password_hash FROM users WHERE id = ?1", params![user_id], |r| r.get(0))
            .optional()
            .map_err(db_err)
    }

    pub fn delete_user(&self, id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM users WHERE id = ?1", params![id]).map_err(db_err)?;
        Ok(())
    }

    // ----- sessions ---------------------------------------------------

    pub fn create_session(
        &self,
        token_hash: &str,
        user_id: &str,
        expires_at: i64,
        user_agent: &str,
    ) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO sessions(token_hash, user_id, created_at, expires_at, user_agent)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![token_hash, user_id, memex_core::now(), expires_at, user_agent],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Returns the user owning a live session.
    pub fn get_session_user(&self, token_hash: &str) -> Result<Option<User>> {
        self.conn()
            .query_row(
                "SELECT u.* FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.token_hash = ?1 AND s.expires_at > ?2 AND u.disabled = 0",
                params![token_hash, memex_core::now()],
                user_from,
            )
            .optional()
            .map_err(db_err)
    }

    pub fn delete_session(&self, token_hash: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM sessions WHERE token_hash = ?1", params![token_hash])
            .map_err(db_err)?;
        Ok(())
    }

    pub fn delete_user_sessions(&self, user_id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM sessions WHERE user_id = ?1", params![user_id]).map_err(db_err)?;
        Ok(())
    }

    /// Removes expired sessions, codes and reset tokens.
    pub fn purge_expired(&self) -> Result<()> {
        let now = memex_core::now();
        let conn = self.conn();
        conn.execute("DELETE FROM sessions WHERE expires_at <= ?1", params![now]).map_err(db_err)?;
        conn.execute("DELETE FROM oauth_codes WHERE expires_at <= ?1", params![now - 3600])
            .map_err(db_err)?;
        conn.execute("DELETE FROM oauth_tokens WHERE refresh_expires <= ?1", params![now]).map_err(db_err)?;
        conn.execute("DELETE FROM password_resets WHERE expires_at <= ?1", params![now]).map_err(db_err)?;
        Ok(())
    }

    // ----- password resets -------------------------------------------

    pub fn create_password_reset(&self, token_hash: &str, user_id: &str, expires_at: i64) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO password_resets(token_hash, user_id, expires_at) VALUES (?1, ?2, ?3)",
                params![token_hash, user_id, expires_at],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Atomically consumes a reset token and returns the user id it was for.
    pub fn take_password_reset(&self, token_hash: &str) -> Result<Option<String>> {
        self.tx(|c| {
            let user: Option<String> = c
                .query_row(
                    "SELECT user_id FROM password_resets WHERE token_hash = ?1 AND used = 0 AND expires_at > ?2",
                    params![token_hash, memex_core::now()],
                    |r| r.get(0),
                )
                .optional()?;
            if user.is_some() {
                c.execute("UPDATE password_resets SET used = 1 WHERE token_hash = ?1", params![token_hash])?;
            }
            Ok(user)
        })
    }

    /// Checks a reset token without consuming it.
    pub fn peek_password_reset(&self, token_hash: &str) -> Result<Option<String>> {
        self.conn()
            .query_row(
                "SELECT user_id FROM password_resets WHERE token_hash = ?1 AND used = 0 AND expires_at > ?2",
                params![token_hash, memex_core::now()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    // ----- brains -----------------------------------------------------

    pub fn create_brain(&self, brain: &Brain) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO brains(id, slug, name, created_by, created_at, seq) VALUES (?1, ?2, ?3, ?4, ?5, 0)",
                params![brain.id, brain.slug, brain.name, brain.created_by, brain.created_at],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn get_brain(&self, id: &str) -> Result<Option<Brain>> {
        self.conn()
            .query_row("SELECT * FROM brains WHERE id = ?1 OR slug = ?1", params![id], brain_from)
            .optional()
            .map_err(db_err)
    }

    pub fn list_brains(&self) -> Result<Vec<Brain>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT * FROM brains ORDER BY name COLLATE NOCASE").map_err(db_err)?;
        let rows = st.query_map([], brain_from).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    pub fn rename_brain(&self, id: &str, name: &str) -> Result<()> {
        self.conn()
            .execute("UPDATE brains SET name = ?2 WHERE id = ?1", params![id, name])
            .map_err(db_err)?;
        Ok(())
    }

    pub fn delete_brain(&self, id: &str) -> Result<()> {
        self.tx(|c| {
            c.execute("DELETE FROM oauth_authorization_scopes WHERE brain_id = ?1", params![id])?;
            c.execute("DELETE FROM brains WHERE id = ?1", params![id])?;
            Ok(())
        })
    }

    // ----- grants -----------------------------------------------------

    pub fn set_grant(&self, g: &Grant) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO grants(brain_id, path, user_id, level) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(brain_id, path, user_id) DO UPDATE SET level = excluded.level",
                params![g.brain_id, g.path, g.user_id, g.level.as_str()],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn remove_grant(&self, brain_id: &str, path: &str, user_id: &str) -> Result<()> {
        self.conn()
            .execute(
                "DELETE FROM grants WHERE brain_id = ?1 AND path = ?2 AND user_id = ?3",
                params![brain_id, path, user_id],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn list_grants(&self, brain_id: &str) -> Result<Vec<Grant>> {
        let conn = self.conn();
        let mut st = conn
            .prepare("SELECT brain_id, path, user_id, level FROM grants WHERE brain_id = ?1 ORDER BY path, user_id")
            .map_err(db_err)?;
        let rows = st
            .query_map(params![brain_id], |r| {
                Ok(Grant {
                    brain_id: r.get(0)?,
                    path: r.get(1)?,
                    user_id: r.get(2)?,
                    level: Level::parse(&r.get::<_, String>(3)?).unwrap_or(Level::None),
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// `(path, level)` entries of one user on one brain.
    pub fn user_grants(&self, brain_id: &str, user_id: &str) -> Result<Vec<(String, Level)>> {
        let conn = self.conn();
        let mut st = conn
            .prepare("SELECT path, level FROM grants WHERE brain_id = ?1 AND user_id = ?2")
            .map_err(db_err)?;
        let rows = st
            .query_map(params![brain_id, user_id], |r| {
                Ok((r.get::<_, String>(0)?, Level::parse(&r.get::<_, String>(1)?).unwrap_or(Level::None)))
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Ids of the users holding at least one grant on the brain.
    pub fn brain_user_ids(&self, brain_id: &str) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut st =
            conn.prepare("SELECT DISTINCT user_id FROM grants WHERE brain_id = ?1").map_err(db_err)?;
        let rows = st.query_map(params![brain_id], |r| r.get(0)).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Makes every grant located at or below `from` apply at the same place
    /// under `to`, in one transaction (OAuth caps included).
    ///
    /// Two rules keep a move from widening anyone's access:
    /// - a grant already present at the destination is kept as it is;
    /// - `none` grants are *copied*, not moved: the old path stays denied, so
    ///   its history remains hidden from the people it was hidden from.
    pub fn rebase_grants(&self, brain_id: &str, from: &str, to: &str) -> Result<()> {
        self.tx(|c| {
            let skip = from.len() as i64 + 1;
            c.execute(
                "INSERT OR IGNORE INTO grants(brain_id, path, user_id, level)
                 SELECT brain_id, ?3 || substr(path, ?4), user_id, level FROM grants
                 WHERE brain_id = ?1 AND (path = ?2 OR path LIKE ?5 ESCAPE '\\')",
                params![brain_id, from, to, skip, like_prefix(from)],
            )?;
            c.execute(
                "DELETE FROM grants WHERE brain_id = ?1 AND level != 'none'
                 AND (path = ?2 OR path LIKE ?3 ESCAPE '\\')",
                params![brain_id, from, like_prefix(from)],
            )?;
            c.execute(
                "INSERT OR IGNORE INTO oauth_authorization_scopes(authorization_id, brain_id, path, level)
                 SELECT authorization_id, brain_id, ?3 || substr(path, ?4), level FROM oauth_authorization_scopes
                 WHERE brain_id = ?1 AND (path = ?2 OR path LIKE ?5 ESCAPE '\\')",
                params![brain_id, from, to, skip, like_prefix(from)],
            )?;
            c.execute(
                "DELETE FROM oauth_authorization_scopes
                 WHERE brain_id = ?1 AND (path = ?2 OR path LIKE ?3 ESCAPE '\\')",
                params![brain_id, from, like_prefix(from)],
            )?;
            Ok(())
        })
    }

    /// Removes grants at or below `path` after a folder deletion — except
    /// `none` grants, which keep hiding the deleted folder's history.
    pub fn delete_grants_under(&self, brain_id: &str, path: &str) -> Result<()> {
        self.tx(|c| {
            c.execute(
                "DELETE FROM grants WHERE brain_id = ?1 AND level != 'none'
                 AND (path = ?2 OR path LIKE ?3 ESCAPE '\\')",
                params![brain_id, path, like_prefix(path)],
            )?;
            c.execute(
                "DELETE FROM oauth_authorization_scopes
                 WHERE brain_id = ?1 AND (path = ?2 OR path LIKE ?3 ESCAPE '\\')",
                params![brain_id, path, like_prefix(path)],
            )?;
            Ok(())
        })
    }

    /// Revokes every pending invitation created by a user.
    pub fn revoke_invitations_by(&self, user_id: &str) -> Result<()> {
        self.conn()
            .execute("UPDATE invitations SET revoked = 1 WHERE created_by = ?1", params![user_id])
            .map_err(db_err)?;
        Ok(())
    }

    /// Number of devices registered by a user.
    pub fn count_devices(&self, user_id: &str) -> Result<i64> {
        self.conn()
            .query_row("SELECT COUNT(*) FROM devices WHERE user_id = ?1", params![user_id], |r| r.get(0))
            .map_err(db_err)
    }

    // ----- invitations ------------------------------------------------

    pub fn create_invitation(&self, inv: &Invitation, token_hash: &str) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO invitations(id, token_hash, role, grants, email, created_by, created_at, expires_at, max_uses)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    inv.id,
                    token_hash,
                    inv.role.as_str(),
                    serde_json::to_string(&inv.grants).unwrap_or_else(|_| "[]".into()),
                    inv.email,
                    inv.created_by,
                    inv.created_at,
                    inv.expires_at,
                    inv.max_uses
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn get_invitation_by_token(&self, token_hash: &str) -> Result<Option<Invitation>> {
        self.conn()
            .query_row(
                "SELECT * FROM invitations WHERE token_hash = ?1",
                params![token_hash],
                invitation_from,
            )
            .optional()
            .map_err(db_err)
    }

    pub fn list_invitations(&self) -> Result<Vec<Invitation>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT * FROM invitations ORDER BY created_at DESC").map_err(db_err)?;
        let rows = st.query_map([], invitation_from).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    pub fn revoke_invitation(&self, id: &str) -> Result<()> {
        self.conn()
            .execute("UPDATE invitations SET revoked = 1 WHERE id = ?1", params![id])
            .map_err(db_err)?;
        Ok(())
    }

    /// Atomically consumes one use of a valid invitation. False when it is
    /// expired, revoked or exhausted.
    pub fn use_invitation(&self, id: &str) -> Result<bool> {
        let n = self
            .conn()
            .execute(
                "UPDATE invitations SET uses = uses + 1
                 WHERE id = ?1 AND revoked = 0 AND uses < max_uses AND expires_at > ?2",
                params![id, memex_core::now()],
            )
            .map_err(db_err)?;
        Ok(n == 1)
    }

    // ----- devices ----------------------------------------------------

    pub fn touch_device(&self, id: &str, user_id: &str, name: &str) -> Result<()> {
        let now = memex_core::now();
        self.conn()
            .execute(
                "INSERT INTO devices(id, user_id, name, created_at, last_seen) VALUES (?1, ?2, ?3, ?4, ?4)
                 ON CONFLICT(id) DO UPDATE SET last_seen = excluded.last_seen, name = excluded.name
                 WHERE devices.user_id = excluded.user_id",
                params![id, user_id, name, now],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn list_devices(&self, user_id: &str) -> Result<Vec<Device>> {
        let conn = self.conn();
        let mut st = conn
            .prepare("SELECT id, user_id, name, created_at, last_seen FROM devices WHERE user_id = ?1 ORDER BY last_seen DESC")
            .map_err(db_err)?;
        let rows = st
            .query_map(params![user_id], |r| {
                Ok(Device {
                    id: r.get(0)?,
                    user_id: r.get(1)?,
                    name: r.get(2)?,
                    created_at: r.get(3)?,
                    last_seen: r.get(4)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }
}

/// `LIKE` pattern matching everything strictly below `path`.
pub(crate) fn like_prefix(path: &str) -> String {
    let escaped = path.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    if escaped.is_empty() {
        "%".to_string()
    } else {
        format!("{escaped}/%")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use memex_core::{new_id, now};

    pub(crate) fn user(store: &Store, email: &str, role: Role) -> User {
        let u = User {
            id: new_id(),
            email: email.into(),
            name: email.split('@').next().unwrap().into(),
            role,
            locale: "en".into(),
            disabled: false,
            created_at: now(),
        };
        store.create_user(&u, "hash").unwrap();
        u
    }

    pub(crate) fn brain(store: &Store, slug: &str, by: &User) -> Brain {
        let b = Brain {
            id: new_id(),
            slug: slug.into(),
            name: slug.into(),
            created_by: by.id.clone(),
            created_at: now(),
            seq: 0,
        };
        store.create_brain(&b).unwrap();
        b
    }

    #[test]
    fn users_and_sessions() {
        let s = Store::memory().unwrap();
        let u = user(&s, "A@x.io", Role::Admin);
        assert_eq!(
            s.create_user(&User { id: new_id(), ..u.clone() }, "h").unwrap_err().code,
            "error-email-taken"
        );
        assert_eq!(s.get_user_by_email("a@X.io").unwrap().unwrap().0.id, u.id);
        s.create_session("t1", &u.id, now() + 100, "ua").unwrap();
        s.create_session("t2", &u.id, now() - 1, "ua").unwrap();
        assert!(s.get_session_user("t1").unwrap().is_some());
        assert!(s.get_session_user("t2").unwrap().is_none());
        let mut d = u.clone();
        d.disabled = true;
        s.update_user(&d).unwrap();
        assert!(s.get_session_user("t1").unwrap().is_none());
        assert_eq!(s.count_active_admins().unwrap(), 0);
    }

    #[test]
    fn grants_rebase_is_segment_aware() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Member);
        let b = brain(&s, "b", &u);
        for p in ["Clients", "Clients/Martin", "ClientsOld", "Other"] {
            s.set_grant(&Grant {
                brain_id: b.id.clone(),
                path: p.into(),
                user_id: u.id.clone(),
                level: Level::Read,
            })
            .unwrap();
        }
        s.rebase_grants(&b.id, "Clients", "Archive/Clients").unwrap();
        let mut paths: Vec<_> = s.user_grants(&b.id, &u.id).unwrap().into_iter().map(|(p, _)| p).collect();
        paths.sort();
        assert_eq!(paths, vec!["Archive/Clients", "Archive/Clients/Martin", "ClientsOld", "Other"]);
        s.delete_grants_under(&b.id, "Archive").unwrap();
        assert_eq!(s.user_grants(&b.id, &u.id).unwrap().len(), 2);
    }

    #[test]
    fn prefix_matching_is_case_sensitive_and_keeps_denies() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Member);
        let b = brain(&s, "b", &u);
        let g =
            |p: &str, level| Grant { brain_id: b.id.clone(), path: p.into(), user_id: u.id.clone(), level };
        s.set_grant(&g("", Level::Editor)).unwrap();
        s.set_grant(&g("Clients/Secret", Level::None)).unwrap();
        s.set_grant(&g("Clients/Open", Level::Read)).unwrap();
        // A lower-case look-alike must not touch `Clients/…`.
        s.rebase_grants(&b.id, "tmp", "clients").unwrap();
        s.delete_grants_under(&b.id, "clients").unwrap();
        assert_eq!(s.user_grants(&b.id, &u.id).unwrap().len(), 3);
        // Moving the real folder: the deny is copied and stays at the source.
        s.rebase_grants(&b.id, "Clients", "Archive").unwrap();
        let mut got = s.user_grants(&b.id, &u.id).unwrap();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("".to_string(), Level::Editor),
                ("Archive/Open".to_string(), Level::Read),
                ("Archive/Secret".to_string(), Level::None),
                ("Clients/Secret".to_string(), Level::None),
            ]
        );
        // A grant already at the destination is never overwritten by a move.
        s.set_grant(&g("Other/Secret", Level::Editor)).unwrap();
        s.rebase_grants(&b.id, "Other", "Archive").unwrap();
        assert!(s.user_grants(&b.id, &u.id).unwrap().contains(&("Archive/Secret".to_string(), Level::None)));
        // Deleting keeps denies only.
        s.delete_grants_under(&b.id, "Archive").unwrap();
        let mut got: Vec<_> = s.user_grants(&b.id, &u.id).unwrap().into_iter().map(|(p, _)| p).collect();
        got.sort();
        assert_eq!(got, vec!["", "Archive/Secret", "Clients/Secret"]);
        // Case-sensitive file listing too.
        assert_eq!(like_prefix("a_b%"), "a\\_b\\%/%");
    }

    #[test]
    fn invitations_are_consumed_atomically() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Admin);
        let inv = Invitation {
            id: new_id(),
            role: Role::Member,
            grants: vec![InvitationGrant { brain_id: "b".into(), path: "".into(), level: Level::Read }],
            email: None,
            created_by: u.id.clone(),
            created_at: now(),
            expires_at: now() + 1000,
            max_uses: 1,
            uses: 0,
            revoked: false,
        };
        s.create_invitation(&inv, "th").unwrap();
        let got = s.get_invitation_by_token("th").unwrap().unwrap();
        assert_eq!(got.grants, inv.grants);
        assert!(s.use_invitation(&inv.id).unwrap());
        assert!(!s.use_invitation(&inv.id).unwrap());
    }

    #[test]
    fn password_reset_single_use() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Member);
        s.create_password_reset("r", &u.id, now() + 100).unwrap();
        assert_eq!(s.peek_password_reset("r").unwrap().as_deref(), Some(u.id.as_str()));
        assert_eq!(s.take_password_reset("r").unwrap().as_deref(), Some(u.id.as_str()));
        assert!(s.take_password_reset("r").unwrap().is_none());
    }
}
