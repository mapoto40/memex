use crate::{require_first_party, Event, Service};
use memex_core::{new_id, now, slugify, Brain, Error, Grant, Level, Principal, Restriction, Result, Role};
use serde::Serialize;

/// A brain as seen by one principal.
#[derive(Debug, Clone, Serialize)]
pub struct BrainInfo {
    #[serde(flatten)]
    pub brain: Brain,
    /// Level of the caller on the root of the brain.
    pub level: Level,
    /// Number of notes and files the caller can read.
    pub file_count: usize,
}

impl Service {
    /// Brains the principal can see at least part of.
    pub fn list_brains(&self, p: &Principal) -> Result<Vec<BrainInfo>> {
        let mut out = Vec::new();
        for brain in self.store.list_brains()? {
            let access = self.access(p, &brain)?;
            if !access.any() {
                continue;
            }
            let file_count =
                self.store.list_files(&brain.id)?.iter().filter(|f| access.can_read(&f.path)).count();
            out.push(BrainInfo { level: access.level(""), file_count, brain });
        }
        Ok(out)
    }

    /// May this principal create brains?
    ///
    /// A person may when their role allows it. An OAuth client acting for
    /// them may only when, on top of that, the consent says so and the
    /// client was given write access.
    pub fn can_create_brain(&self, p: &Principal) -> bool {
        let role_allows = match p.role {
            Role::Admin => true,
            Role::Member => self.setting_bool("allow_member_brains", false),
            Role::Guest => false,
        };
        role_allows && (p.is_first_party() || self.client_may_create_brains(p))
    }

    fn client_may_create_brains(&self, p: &Principal) -> bool {
        let Some(id) = p.authorization.as_deref() else { return false };
        p.can_write
            && matches!(
                self.store.get_oauth_authorization(id),
                Ok(Some(a)) if a.create_brains && !a.revoked && a.user_id == p.user_id
            )
    }

    /// Creates a brain owned by the caller. Created through an OAuth client,
    /// the brain is also opened to that client, which could not see it
    /// otherwise.
    pub fn create_brain(&self, p: &Principal, name: &str) -> Result<Brain> {
        if !self.can_create_brain(p) {
            return Err(Error::new(
                memex_core::ErrorKind::Forbidden,
                "error-brain-creation-disabled",
                "creating brains is disabled on this instance",
            ));
        }
        let name = clean_name(name)?;
        // Find a free slug: "agence", "agence-2", …
        let base = slugify(&name);
        let mut slug = base.clone();
        let mut n = 1;
        while self.store.get_brain(&slug)?.is_some() || self.brain_dir_exists(&slug) {
            n += 1;
            slug = format!("{base}-{n}");
        }
        let brain =
            Brain { id: new_id(), slug, name, created_by: p.user_id.clone(), created_at: now(), seq: 0 };
        self.store.create_brain(&brain)?;
        self.store.set_grant(&Grant {
            brain_id: brain.id.clone(),
            path: String::new(),
            user_id: p.user_id.clone(),
            level: Level::Owner,
        })?;
        if let Some(id) = p.authorization.as_deref() {
            self.store.add_oauth_authorization_scope(
                id,
                &Restriction { brain_id: brain.id.clone(), path: String::new(), level: Level::Editor },
            )?;
        }
        self.vault(&brain)?;
        self.audit(p, "brain.created", &brain.slug, "");
        self.emit(Event::BrainsChanged);
        Ok(brain)
    }

    fn brain_dir_exists(&self, slug: &str) -> bool {
        self.brains_dir().join(slug).exists()
    }

    pub fn rename_brain(&self, p: &Principal, brain_id: &str, name: &str) -> Result<Brain> {
        require_first_party(p)?;
        let (mut brain, access) = self.open_brain(p, brain_id)?;
        if access.level("") < Level::Owner {
            return Err(Error::forbidden());
        }
        brain.name = clean_name(name)?;
        self.store.rename_brain(&brain.id, &brain.name)?;
        self.audit(p, "brain.renamed", &brain.slug, &brain.name);
        self.emit(Event::BrainsChanged);
        Ok(brain)
    }

    /// Deletes a brain. Its files and history are moved to `trash/` in the
    /// data directory rather than destroyed, so a mistake can be undone by
    /// an administrator.
    pub fn delete_brain(&self, p: &Principal, brain_id: &str) -> Result<()> {
        require_first_party(p)?;
        let (brain, access) = self.open_brain(p, brain_id)?;
        if access.level("") < Level::Owner {
            return Err(Error::forbidden());
        }
        self.forget(&brain.id);
        let stamp = now();
        let trash = self.data_dir().join("trash").join(format!("{}-{stamp}", brain.slug));
        std::fs::create_dir_all(&trash)?;
        let moves = [
            (self.brain_dir(&brain), trash.join("files")),
            (self.history_dir(&brain), trash.join("history.git")),
        ];
        for (from, to) in moves {
            if from.exists() {
                std::fs::rename(&from, &to)?;
            }
        }
        let _ = std::fs::remove_dir_all(self.index_dir(&brain));
        self.store.delete_brain(&brain.id)?;
        self.audit(p, "brain.deleted", &brain.slug, "");
        self.emit(Event::BrainsChanged);
        Ok(())
    }
}

fn clean_name(name: &str) -> Result<String> {
    let name: String = name.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(Error::invalid("error-invalid", "name must be 1 to 80 characters long"));
    }
    Ok(name)
}
