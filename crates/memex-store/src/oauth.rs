//! OAuth 2.1 state: clients, authorizations (consents), codes and tokens.

use crate::{db_err, Store};
use memex_core::{Level, Restriction, Result};
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OAuthClient {
    pub client_id: String,
    /// `dcr` (dynamically registered) or `cimd` (client id metadata document).
    pub kind: String,
    pub name: String,
    pub redirect_uris: Vec<String>,
    pub created_at: i64,
    /// Last time a metadata document was fetched (`cimd` only).
    pub fetched_at: i64,
}

/// A user's consent for one client. Tokens hang off an authorization, so
/// revoking it kills every token at once.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OAuthAuthorization {
    pub id: String,
    pub user_id: String,
    pub client_id: String,
    pub client_name: String,
    pub scope: String,
    pub created_at: i64,
    pub last_used: i64,
    pub revoked: bool,
    /// The user let this client create brains of its own.
    #[serde(default)]
    pub create_brains: bool,
    pub restrictions: Vec<Restriction>,
}

#[derive(Debug, Clone)]
pub struct OAuthCode {
    pub authorization_id: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub challenge: String,
    pub resource: Option<String>,
    pub expires_at: i64,
}

#[derive(Debug, Clone)]
pub struct OAuthToken {
    pub id: String,
    pub authorization_id: String,
    pub access_expires: i64,
    pub refresh_expires: i64,
    pub refresh_used: bool,
}

fn client_from(r: &Row<'_>) -> rusqlite::Result<OAuthClient> {
    let uris: String = r.get("redirect_uris")?;
    Ok(OAuthClient {
        client_id: r.get("client_id")?,
        kind: r.get("kind")?,
        name: r.get("name")?,
        redirect_uris: serde_json::from_str(&uris).unwrap_or_default(),
        created_at: r.get("created_at")?,
        fetched_at: r.get("fetched_at")?,
    })
}

fn token_from(r: &Row<'_>) -> rusqlite::Result<OAuthToken> {
    Ok(OAuthToken {
        id: r.get("id")?,
        authorization_id: r.get("authorization_id")?,
        access_expires: r.get("access_expires")?,
        refresh_expires: r.get("refresh_expires")?,
        refresh_used: r.get::<_, i64>("refresh_used")? != 0,
    })
}

impl Store {
    pub fn upsert_oauth_client(&self, c: &OAuthClient) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO oauth_clients(client_id, kind, name, redirect_uris, created_at, fetched_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(client_id) DO UPDATE SET
                    name = excluded.name, redirect_uris = excluded.redirect_uris, fetched_at = excluded.fetched_at",
                params![
                    c.client_id,
                    c.kind,
                    c.name,
                    serde_json::to_string(&c.redirect_uris).unwrap_or_else(|_| "[]".into()),
                    c.created_at,
                    c.fetched_at
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn get_oauth_client(&self, client_id: &str) -> Result<Option<OAuthClient>> {
        self.conn()
            .query_row("SELECT * FROM oauth_clients WHERE client_id = ?1", params![client_id], client_from)
            .optional()
            .map_err(db_err)
    }

    pub fn count_oauth_clients(&self, kind: &str) -> Result<i64> {
        self.conn()
            .query_row("SELECT COUNT(*) FROM oauth_clients WHERE kind = ?1", params![kind], |r| r.get(0))
            .map_err(db_err)
    }

    /// Drops dynamically registered clients that never obtained a consent.
    pub fn purge_unused_oauth_clients(&self, older_than: i64) -> Result<()> {
        self.conn()
            .execute(
                "DELETE FROM oauth_clients WHERE created_at < ?1
                 AND client_id NOT IN (SELECT client_id FROM oauth_authorizations)",
                params![older_than],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn create_oauth_authorization(&self, a: &OAuthAuthorization) -> Result<()> {
        self.tx(|c| {
            c.execute(
                "INSERT INTO oauth_authorizations(id, user_id, client_id, client_name, scope, created_at, create_brains)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![a.id, a.user_id, a.client_id, a.client_name, a.scope, a.created_at, a.create_brains],
            )?;
            for r in &a.restrictions {
                c.execute(
                    "INSERT OR REPLACE INTO oauth_authorization_scopes(authorization_id, brain_id, path, level)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![a.id, r.brain_id, r.path, r.level.as_str()],
                )?;
            }
            Ok(())
        })
    }

    fn load_authorizations(&self, where_clause: &str, arg: &str) -> Result<Vec<OAuthAuthorization>> {
        let conn = self.conn();
        let mut st = conn
            .prepare(&format!(
                "SELECT * FROM oauth_authorizations WHERE {where_clause} ORDER BY created_at DESC"
            ))
            .map_err(db_err)?;
        let mut list: Vec<OAuthAuthorization> = st
            .query_map(params![arg], |r| {
                Ok(OAuthAuthorization {
                    id: r.get("id")?,
                    user_id: r.get("user_id")?,
                    client_id: r.get("client_id")?,
                    client_name: r.get("client_name")?,
                    scope: r.get("scope")?,
                    created_at: r.get("created_at")?,
                    last_used: r.get("last_used")?,
                    revoked: r.get::<_, i64>("revoked")? != 0,
                    create_brains: r.get::<_, i64>("create_brains")? != 0,
                    restrictions: Vec::new(),
                })
            })
            .map_err(db_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_err)?;
        let mut st = conn
            .prepare("SELECT brain_id, path, level FROM oauth_authorization_scopes WHERE authorization_id = ?1 ORDER BY brain_id, path")
            .map_err(db_err)?;
        for a in &mut list {
            a.restrictions = st
                .query_map(params![a.id], |r| {
                    Ok(Restriction {
                        brain_id: r.get(0)?,
                        path: r.get(1)?,
                        level: Level::parse(&r.get::<_, String>(2)?).unwrap_or(Level::None),
                    })
                })
                .map_err(db_err)?
                .collect::<rusqlite::Result<_>>()
                .map_err(db_err)?;
        }
        Ok(list)
    }

    /// Opens one more folder to an existing consent.
    pub fn add_oauth_authorization_scope(&self, id: &str, r: &Restriction) -> Result<()> {
        self.conn()
            .execute(
                "INSERT OR REPLACE INTO oauth_authorization_scopes(authorization_id, brain_id, path, level)
                 VALUES (?1, ?2, ?3, ?4)",
                params![id, r.brain_id, r.path, r.level.as_str()],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn get_oauth_authorization(&self, id: &str) -> Result<Option<OAuthAuthorization>> {
        Ok(self.load_authorizations("id = ?1", id)?.into_iter().next())
    }

    /// Active (non-revoked) authorizations of a user.
    pub fn list_oauth_authorizations(&self, user_id: &str) -> Result<Vec<OAuthAuthorization>> {
        self.load_authorizations("revoked = 0 AND user_id = ?1", user_id)
    }

    /// Revokes a consent and deletes all its tokens and codes.
    pub fn revoke_oauth_authorization(&self, id: &str) -> Result<()> {
        self.tx(|c| {
            c.execute("UPDATE oauth_authorizations SET revoked = 1 WHERE id = ?1", params![id])?;
            c.execute("DELETE FROM oauth_tokens WHERE authorization_id = ?1", params![id])?;
            c.execute("DELETE FROM oauth_codes WHERE authorization_id = ?1", params![id])?;
            Ok(())
        })
    }

    pub fn touch_oauth_authorization(&self, id: &str) -> Result<()> {
        self.conn()
            .execute(
                "UPDATE oauth_authorizations SET last_used = ?2 WHERE id = ?1 AND last_used < ?2 - 60",
                params![id, memex_core::now()],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn create_oauth_code(&self, code_hash: &str, code: &OAuthCode) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO oauth_codes(code_hash, authorization_id, client_id, redirect_uri, challenge, resource, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    code_hash,
                    code.authorization_id,
                    code.client_id,
                    code.redirect_uri,
                    code.challenge,
                    code.resource,
                    code.expires_at
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Consumes an authorization code.
    ///
    /// Returns `Ok(Some(code))` on first use. A second use returns `Ok(None)`
    /// *and revokes the whole authorization*, as required by OAuth 2.1 when a
    /// code is replayed.
    pub fn take_oauth_code(&self, code_hash: &str) -> Result<Option<OAuthCode>> {
        self.tx(|c| {
            let row: Option<(OAuthCode, bool)> = c
                .query_row("SELECT * FROM oauth_codes WHERE code_hash = ?1", params![code_hash], |r| {
                    Ok((
                        OAuthCode {
                            authorization_id: r.get("authorization_id")?,
                            client_id: r.get("client_id")?,
                            redirect_uri: r.get("redirect_uri")?,
                            challenge: r.get("challenge")?,
                            resource: r.get("resource")?,
                            expires_at: r.get("expires_at")?,
                        },
                        r.get::<_, i64>("used")? != 0,
                    ))
                })
                .optional()?;
            match row {
                None => Ok(None),
                Some((code, true)) => {
                    c.execute(
                        "UPDATE oauth_authorizations SET revoked = 1 WHERE id = ?1",
                        params![code.authorization_id],
                    )?;
                    c.execute(
                        "DELETE FROM oauth_tokens WHERE authorization_id = ?1",
                        params![code.authorization_id],
                    )?;
                    Ok(None)
                }
                Some((code, false)) => {
                    c.execute("UPDATE oauth_codes SET used = 1 WHERE code_hash = ?1", params![code_hash])?;
                    if code.expires_at <= memex_core::now() {
                        return Ok(None);
                    }
                    Ok(Some(code))
                }
            }
        })
    }

    pub fn create_oauth_token(
        &self,
        id: &str,
        authorization_id: &str,
        access_hash: &str,
        refresh_hash: &str,
        access_expires: i64,
        refresh_expires: i64,
    ) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO oauth_tokens(id, authorization_id, access_hash, refresh_hash, access_expires, refresh_expires, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, authorization_id, access_hash, refresh_hash, access_expires, refresh_expires, memex_core::now()],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn get_oauth_token_by_access(&self, access_hash: &str) -> Result<Option<OAuthToken>> {
        self.conn()
            .query_row("SELECT * FROM oauth_tokens WHERE access_hash = ?1", params![access_hash], token_from)
            .optional()
            .map_err(db_err)
    }

    pub fn get_oauth_token_by_refresh(&self, refresh_hash: &str) -> Result<Option<OAuthToken>> {
        self.conn()
            .query_row(
                "SELECT * FROM oauth_tokens WHERE refresh_hash = ?1",
                params![refresh_hash],
                token_from,
            )
            .optional()
            .map_err(db_err)
    }

    /// Marks a refresh token as used and expires its access token.
    /// Returns false if it had already been used (replay).
    pub fn consume_oauth_refresh(&self, token_id: &str) -> Result<bool> {
        let n = self
            .conn()
            .execute(
                "UPDATE oauth_tokens SET refresh_used = 1, access_expires = 0 WHERE id = ?1 AND refresh_used = 0",
                params![token_id],
            )
            .map_err(db_err)?;
        Ok(n == 1)
    }

    pub fn delete_oauth_token(&self, token_id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM oauth_tokens WHERE id = ?1", params![token_id]).map_err(db_err)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::users::tests::user;
    use memex_core::{new_id, now, Role};

    fn authz(s: &Store) -> OAuthAuthorization {
        let u = user(s, "a@x.io", Role::Member);
        let a = OAuthAuthorization {
            id: new_id(),
            user_id: u.id,
            client_id: "c".into(),
            client_name: "Claude".into(),
            scope: "brain:read brain:write".into(),
            created_at: now(),
            last_used: 0,
            revoked: false,
            create_brains: false,
            restrictions: vec![Restriction {
                brain_id: "b".into(),
                path: "Clients".into(),
                level: Level::Editor,
            }],
        };
        s.create_oauth_authorization(&a).unwrap();
        a
    }

    #[test]
    fn code_replay_revokes_everything() {
        let s = Store::memory().unwrap();
        let a = authz(&s);
        let code = OAuthCode {
            authorization_id: a.id.clone(),
            client_id: "c".into(),
            redirect_uri: "http://localhost/cb".into(),
            challenge: "ch".into(),
            resource: None,
            expires_at: now() + 60,
        };
        s.create_oauth_code("h", &code).unwrap();
        assert!(s.take_oauth_code("h").unwrap().is_some());
        s.create_oauth_token("t", &a.id, "ah", "rh", now() + 60, now() + 600).unwrap();
        assert!(s.take_oauth_code("h").unwrap().is_none());
        assert!(s.get_oauth_token_by_access("ah").unwrap().is_none());
        assert!(s.get_oauth_authorization(&a.id).unwrap().unwrap().revoked);
    }

    #[test]
    fn authorization_roundtrip_and_revocation() {
        let s = Store::memory().unwrap();
        let a = authz(&s);
        assert_eq!(s.get_oauth_authorization(&a.id).unwrap().unwrap(), a);
        assert_eq!(s.list_oauth_authorizations(&a.user_id).unwrap().len(), 1);
        s.create_oauth_token("t", &a.id, "ah", "rh", now() + 60, now() + 600).unwrap();
        assert!(s.consume_oauth_refresh("t").unwrap());
        assert!(!s.consume_oauth_refresh("t").unwrap());
        s.revoke_oauth_authorization(&a.id).unwrap();
        assert!(s.get_oauth_token_by_refresh("rh").unwrap().is_none());
        assert!(s.list_oauth_authorizations(&a.user_id).unwrap().is_empty());
    }

    #[test]
    fn clients() {
        let s = Store::memory().unwrap();
        let c = OAuthClient {
            client_id: "c1".into(),
            kind: "dcr".into(),
            name: "Claude".into(),
            redirect_uris: vec!["https://claude.ai/api/mcp/auth_callback".into()],
            created_at: 5,
            fetched_at: 0,
        };
        s.upsert_oauth_client(&c).unwrap();
        assert_eq!(s.get_oauth_client("c1").unwrap().unwrap(), c);
        s.purge_unused_oauth_clients(10).unwrap();
        assert!(s.get_oauth_client("c1").unwrap().is_none());
    }
}
