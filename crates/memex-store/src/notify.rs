//! Notification channels configured by admins, and per-user preferences.

use crate::{db_err, Store};
use memex_core::Result;
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NotifyChannel {
    pub id: String,
    /// Provider kind: `smtp`, `resend`, `telegram`, `twilio_sms`, `twilio_whatsapp`, `webhook`…
    pub kind: String,
    pub name: String,
    /// Provider configuration (JSON object). Contains secrets: never send to non-admins.
    pub config: serde_json::Value,
    pub enabled: bool,
    pub created_at: i64,
}

fn channel_from(r: &Row<'_>) -> rusqlite::Result<NotifyChannel> {
    let config: String = r.get("config")?;
    Ok(NotifyChannel {
        id: r.get("id")?,
        kind: r.get("kind")?,
        name: r.get("name")?,
        config: serde_json::from_str(&config).unwrap_or(serde_json::Value::Null),
        enabled: r.get::<_, i64>("enabled")? != 0,
        created_at: r.get("created_at")?,
    })
}

impl Store {
    pub fn upsert_notify_channel(&self, c: &NotifyChannel) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO notify_channels(id, kind, name, config, enabled, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET
                    kind = excluded.kind, name = excluded.name, config = excluded.config, enabled = excluded.enabled",
                params![c.id, c.kind, c.name, c.config.to_string(), c.enabled as i64, c.created_at],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn get_notify_channel(&self, id: &str) -> Result<Option<NotifyChannel>> {
        self.conn()
            .query_row("SELECT * FROM notify_channels WHERE id = ?1", params![id], channel_from)
            .optional()
            .map_err(db_err)
    }

    pub fn list_notify_channels(&self) -> Result<Vec<NotifyChannel>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT * FROM notify_channels ORDER BY created_at").map_err(db_err)?;
        let rows = st.query_map([], channel_from).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    pub fn delete_notify_channel(&self, id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM notify_channels WHERE id = ?1", params![id]).map_err(db_err)?;
        Ok(())
    }

    /// `(channel kind, address)` pairs of a user.
    pub fn user_contacts(&self, user_id: &str) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut st = conn
            .prepare("SELECT kind, address FROM user_contacts WHERE user_id = ?1 ORDER BY kind")
            .map_err(db_err)?;
        let rows = st.query_map(params![user_id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Sets (or clears, with an empty address) where a user is reached on a kind of channel.
    pub fn set_user_contact(&self, user_id: &str, kind: &str, address: &str) -> Result<()> {
        let conn = self.conn();
        if address.trim().is_empty() {
            conn.execute(
                "DELETE FROM user_contacts WHERE user_id = ?1 AND kind = ?2",
                params![user_id, kind],
            )
            .map_err(db_err)?;
        } else {
            conn.execute(
                "INSERT INTO user_contacts(user_id, kind, address) VALUES (?1, ?2, ?3)
                 ON CONFLICT(user_id, kind) DO UPDATE SET address = excluded.address",
                params![user_id, kind, address.trim()],
            )
            .map_err(db_err)?;
        }
        Ok(())
    }

    /// `(event, channel_id)` pairs chosen by a user.
    pub fn notify_prefs(&self, user_id: &str) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut st = conn
            .prepare(
                "SELECT event, channel_id FROM notify_prefs WHERE user_id = ?1 ORDER BY event, channel_id",
            )
            .map_err(db_err)?;
        let rows = st.query_map(params![user_id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Replaces all notification preferences of a user.
    pub fn set_notify_prefs(&self, user_id: &str, prefs: &[(String, String)]) -> Result<()> {
        self.tx(|c| {
            c.execute("DELETE FROM notify_prefs WHERE user_id = ?1", params![user_id])?;
            for (event, channel_id) in prefs {
                c.execute(
                    "INSERT OR IGNORE INTO notify_prefs(user_id, event, channel_id)
                     SELECT ?1, ?2, id FROM notify_channels WHERE id = ?3",
                    params![user_id, event, channel_id],
                )?;
            }
            Ok(())
        })
    }

    /// Channels a user chose for `event`. Whether preferences were ever saved
    /// is not tracked: callers fall back to defaults when no row exists.
    pub fn channels_for_event(&self, user_id: &str, event: &str) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut st = conn
            .prepare("SELECT channel_id FROM notify_prefs WHERE user_id = ?1 AND event = ?2")
            .map_err(db_err)?;
        let rows = st.query_map(params![user_id, event], |r| r.get(0)).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::users::tests::user;
    use memex_core::Role;

    #[test]
    fn channels_contacts_prefs() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Member);
        let ch = NotifyChannel {
            id: "c1".into(),
            kind: "webhook".into(),
            name: "Discord".into(),
            config: serde_json::json!({"url": "https://example.test/hook"}),
            enabled: true,
            created_at: 1,
        };
        s.upsert_notify_channel(&ch).unwrap();
        assert_eq!(s.list_notify_channels().unwrap(), vec![ch.clone()]);
        s.set_user_contact(&u.id, "email", "a@x.io").unwrap();
        s.set_user_contact(&u.id, "telegram", "42").unwrap();
        s.set_user_contact(&u.id, "telegram", "").unwrap();
        assert_eq!(s.user_contacts(&u.id).unwrap().len(), 1);
        s.set_notify_prefs(&u.id, &[("invitation".into(), "c1".into()), ("x".into(), "ghost".into())])
            .unwrap();
        assert_eq!(s.notify_prefs(&u.id).unwrap(), vec![("invitation".to_string(), "c1".to_string())]);
        assert_eq!(s.channels_for_event(&u.id, "invitation").unwrap(), vec!["c1"]);
        s.delete_notify_channel("c1").unwrap();
        assert!(s.notify_prefs(&u.id).unwrap().is_empty());
    }
}
