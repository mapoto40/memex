use crate::{require_first_party, Event, Service};
use memex_core::{Error, Grant, Level, NotePath, Principal, Result};
use serde::Serialize;

/// A grant, with the name of the user it applies to.
#[derive(Debug, Clone, Serialize)]
pub struct GrantInfo {
    pub path: String,
    pub user_id: String,
    pub user_name: String,
    pub user_email: String,
    pub level: Level,
}

impl Service {
    /// Grants on the folders the caller owns.
    pub fn list_grants(&self, p: &Principal, brain_id: &str) -> Result<Vec<GrantInfo>> {
        require_first_party(p)?;
        let (brain, access) = self.open_brain(p, brain_id)?;
        let mut out = Vec::new();
        for g in self.store.list_grants(&brain.id)? {
            if access.level(&g.path) < Level::Owner {
                continue;
            }
            if let Some(u) = self.store.get_user(&g.user_id)? {
                out.push(GrantInfo {
                    path: g.path,
                    user_id: u.id,
                    user_name: u.name,
                    user_email: u.email,
                    level: g.level,
                });
            }
        }
        Ok(out)
    }

    /// Sets the level of `user_id` on `path` (and everything below it,
    /// unless a deeper grant says otherwise). Requires owning `path`.
    pub fn set_grant(
        &self,
        p: &Principal,
        brain_id: &str,
        path: &str,
        user_id: &str,
        level: Level,
    ) -> Result<()> {
        require_first_party(p)?;
        let (brain, access) = self.open_brain(p, brain_id)?;
        let path = NotePath::parse(path)?;
        if access.level(path.as_str()) < Level::Owner {
            return Err(Error::forbidden());
        }
        let user = self.store.get_user(user_id)?.ok_or_else(|| Error::not_found("user"))?;
        self.store.set_grant(&Grant {
            brain_id: brain.id.clone(),
            path: path.as_str().to_string(),
            user_id: user.id.clone(),
            level,
        })?;
        self.audit(
            p,
            "grant.set",
            &format!("{}:{}", brain.slug, path),
            &format!("{} → {}", user.email, level.as_str()),
        );
        self.emit(Event::ScopeChanged { brain_id: brain.id, user_id: Some(user.id) });
        Ok(())
    }

    /// Removes an explicit grant; the user falls back to what is inherited.
    pub fn remove_grant(&self, p: &Principal, brain_id: &str, path: &str, user_id: &str) -> Result<()> {
        require_first_party(p)?;
        let (brain, access) = self.open_brain(p, brain_id)?;
        let path = NotePath::parse(path)?;
        if access.level(path.as_str()) < Level::Owner {
            return Err(Error::forbidden());
        }
        self.store.remove_grant(&brain.id, path.as_str(), user_id)?;
        self.audit(p, "grant.removed", &format!("{}:{}", brain.slug, path), user_id);
        self.emit(Event::ScopeChanged { brain_id: brain.id, user_id: Some(user_id.to_string()) });
        Ok(())
    }
}
