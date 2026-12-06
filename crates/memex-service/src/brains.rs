use crate::{require_first_party, Event, Service};
use memex_core::{new_id, now, slugify, Brain, Error, Grant, Level, Principal, Restriction, Result, Role};
use memex_store::AuditEntry;
use serde::Serialize;

/// Detail of the audit entry of a brain that left with its creator's account.
pub const WITH_ACCOUNT: &str = "account deleted";

/// Instance setting: how many days a deleted brain stays in `trash/`
/// before it is destroyed. 0 keeps it for ever.
pub const TRASH_RETENTION_DAYS: &str = "trash_retention_days";

/// When a folder of `trash/` was put there: the time in its name
/// (`<slug>-<seconds>`), or the folder's own date for anything else.
fn trashed_at(entry: &std::fs::DirEntry) -> Option<i64> {
    let name = entry.file_name();
    let stamp = name.to_str().and_then(|n| n.rsplit_once('-')).and_then(|(_, s)| s.parse::<i64>().ok());
    stamp.filter(|s| *s > 0).or_else(|| {
        let modified = entry.metadata().ok()?.modified().ok()?;
        let since = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
        i64::try_from(since.as_secs()).ok()
    })
}

/// A brain as seen by one principal.
#[derive(Debug, Clone, Serialize)]
pub struct BrainInfo {
    #[serde(flatten)]
    pub brain: Brain,
    /// Level of the caller on the root of the brain.
    pub level: Level,
    /// Number of notes and files the caller can read.
    pub file_count: usize,
    /// What is stored for this brain is encrypted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub encrypted: bool,
    /// Code of the reason why the caller, a member of this encrypted
    /// brain, cannot open it now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<String>,
    /// Its encryption was started and interrupted: its owner can ask for
    /// it again. The brain is still clear.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub converting: bool,
}

impl Service {
    /// Brains the principal can see at least part of.
    pub fn list_brains(&self, p: &Principal) -> Result<Vec<BrainInfo>> {
        let mut out = Vec::new();
        for brain in self.store.list_brains()? {
            let encrypted = self.is_encrypted(&brain);
            if encrypted {
                let member = self.is_member(p, &brain)?;
                if !member.any() {
                    continue;
                }
                // Listed even when it cannot be opened, so that its member
                // learns what to do about it.
                if let Err(e) = self.unlock(p, &brain) {
                    out.push(BrainInfo {
                        level: member.level(""),
                        file_count: 0,
                        brain,
                        encrypted,
                        locked: Some(e.code),
                        converting: false,
                    });
                    continue;
                }
            }
            let access = self.access(p, &brain)?;
            if !access.any() {
                continue;
            }
            let file_count =
                self.store.list_files(&brain.id)?.iter().filter(|f| access.can_read(&f.path)).count();
            let converting = !encrypted && self.is_converting(&brain);
            out.push(BrainInfo {
                level: access.level(""),
                file_count,
                brain,
                encrypted,
                locked: None,
                converting,
            });
        }
        Ok(out)
    }

    /// May this principal create brains?
    ///
    /// A person may when their role allows it. An OAuth client acting for
    /// them may only when, on top of that, the consent says so and the
    /// client was given write access. Whether the account still has room
    /// for one more brain is a separate question, answered by
    /// [`Service::create_brain`].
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
        self.create_brain_with(p, name, false)
    }

    /// Like [`Service::create_brain`]; with `encrypted`, everything the
    /// brain will hold is stored encrypted under a key made here and
    /// sealed for its creator. Only a person signed in with their password
    /// can ask for it, where the instance offers it and once they have
    /// saved their recovery key.
    pub fn create_brain_with(&self, p: &Principal, name: &str, encrypted: bool) -> Result<Brain> {
        if !self.can_create_brain(p) {
            return Err(Error::new(
                memex_core::ErrorKind::Forbidden,
                "error-brain-creation-disabled",
                "creating brains is disabled on this instance",
            ));
        }
        self.check_brain_quota(p)?;
        let name = clean_name(name)?;
        let slug = self.free_slug(&name, p)?;
        let brain =
            Brain { id: new_id(), slug, name, created_by: p.user_id.clone(), created_at: now(), seq: 0 };
        if encrypted {
            let (sealed, fingerprint) = self.new_brain_key(p, &brain)?;
            self.store.create_encrypted_brain(&brain, &sealed, &fingerprint)?;
            self.unlock(p, &brain)?;
            self.vault(&brain)?;
            self.index(&brain)?;
            memex_search::mark_rebuilt(&self.index_dir(&brain))?;
            self.audit(p, "brain.created", &brain.slug, "encrypted");
            self.emit(self.brains_changed_around(&brain.id));
            return Ok(brain);
        }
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
        self.emit(self.brains_changed_around(&brain.id));
        Ok(brain)
    }

    /// A slug nobody uses, derived from the name: "agence", "agence-2", …
    ///
    /// Slugs are unique on the instance, so the plain form tells whether
    /// someone else already has a brain of that name. Where strangers share
    /// the instance (open registration), a member's slug therefore ends
    /// with a few random characters and reveals nothing.
    fn free_slug(&self, name: &str, p: &Principal) -> Result<String> {
        let mut base = slugify(name);
        if self.registration_open() && p.role != Role::Admin {
            let id = new_id();
            // The tail of a UUIDv7 is random.
            let stem: String = base.chars().take(41).collect();
            base = format!("{}-{}", stem.trim_end_matches('-'), &id[id.len() - 6..]);
        }
        let mut slug = base.clone();
        let mut n = 1;
        while self.store.get_brain(&slug)?.is_some() || self.brain_dir_exists(&slug) {
            n += 1;
            slug = format!("{base}-{n}");
        }
        Ok(slug)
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
        self.emit(self.brains_changed_around(&brain.id));
        Ok(brain)
    }

    /// Deletes a brain. Its files and history are moved to `trash/` in the
    /// data directory rather than destroyed, so a mistake can be undone by
    /// whoever operates the server.
    ///
    /// An administrator may delete any brain, including one they cannot
    /// open: removing what should not be hosted does not take reading it.
    pub fn delete_brain(&self, p: &Principal, brain_id: &str) -> Result<()> {
        require_first_party(p)?;
        let brain = if p.is_admin() {
            self.store.get_brain(brain_id)?.ok_or_else(|| Error::not_found("brain"))?
        } else {
            let brain = self.store.get_brain(brain_id)?.ok_or_else(|| Error::not_found("brain"))?;
            // An owner who lost the key of an encrypted brain can still
            // delete it: ownership is read from the grants alone.
            let access =
                if self.is_encrypted(&brain) { self.is_member(p, &brain)? } else { self.access(p, &brain)? };
            if !access.any() {
                return Err(Error::not_found("brain"));
            }
            if access.level("") < Level::Owner {
                return Err(Error::forbidden());
            }
            brain
        };
        // Those who could see it, asked while its grants still exist.
        let event = self.brains_changed_around(&brain.id);
        self.trash(&brain)?;
        self.audit(p, "brain.deleted", &brain.slug, "");
        self.emit(event);
        Ok(())
    }

    /// Moves the files and the history of a brain to `trash/` and forgets
    /// the brain. The caller has checked that this is allowed.
    fn trash(&self, brain: &Brain) -> Result<()> {
        let sealed_keys = self.sealed_keys_file(brain)?;
        self.discard_conversion(brain);
        self.close_brain(&brain.id);
        self.forget(&brain.id);
        let stamp = now();
        let trash = self.data_dir().join("trash").join(format!("{}-{stamp}", brain.slug));
        std::fs::create_dir_all(&trash)?;
        if let Some(keys) = sealed_keys {
            std::fs::write(trash.join("encryption.json"), keys)?;
        }
        let moves = [
            (self.brain_dir(brain), trash.join("files")),
            (self.history_dir(brain), trash.join("history.git")),
        ];
        for (from, to) in moves {
            if from.exists() {
                std::fs::rename(&from, &to)?;
            }
        }
        let _ = std::fs::remove_dir_all(self.index_dir(brain));
        self.store.delete_brain(&brain.id)
    }

    /// Destroys what has been in `trash/` for longer than the retention set
    /// by [`TRASH_RETENTION_DAYS`], as of `now`: the files of each deleted
    /// brain and its history. Its index and database rows went when it was
    /// deleted. Returns the number of brains destroyed; does nothing while
    /// the retention is 0.
    pub fn purge_trash(&self, now: i64) -> Result<usize> {
        let days = self.setting_int(TRASH_RETENTION_DAYS);
        if days == 0 {
            return Ok(0);
        }
        let limit = now.saturating_sub(days.saturating_mul(86_400));
        let Ok(entries) = std::fs::read_dir(self.data_dir().join("trash")) else { return Ok(0) };
        let mut purged = 0;
        for entry in entries.flatten() {
            if !trashed_at(&entry).is_some_and(|at| at <= limit) {
                continue;
            }
            let path = entry.path();
            let removed = if path.is_dir() && !path.is_symlink() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            match removed {
                Ok(()) => purged += 1,
                Err(e) => tracing::warn!("cannot empty the trash: {e}"),
            }
        }
        if purged > 0 {
            // Names of brains can say what they held: only the count is kept.
            let _ = self.store.audit(&AuditEntry {
                actor: "memex".into(),
                action: "trash.purged".into(),
                detail: format!("{purged} brain(s), retention {days} day(s)"),
                ..Default::default()
            });
        }
        Ok(purged)
    }

    /// Moves every brain the caller created to the trash: the step that
    /// precedes the deletion of their account. Their brains would
    /// otherwise stay on the instance with nobody answerable for them.
    /// Returns the slugs of the brains that were removed.
    pub fn trash_brains_created_by(&self, p: &Principal) -> Result<Vec<String>> {
        require_first_party(p)?;
        self.trash_brains_of(p, &p.user_id)
    }

    /// Moves every brain `user_id` created to the trash, on behalf of the
    /// administrator `admin` who is deleting that account. Where
    /// administrators do not open other people's brains, nobody could
    /// reach them afterwards.
    pub fn trash_brains_of_deleted_account(&self, admin: &Principal, user_id: &str) -> Result<Vec<String>> {
        require_first_party(admin)?;
        if !admin.is_admin() {
            return Err(Error::forbidden());
        }
        self.trash_brains_of(admin, user_id)
    }

    fn trash_brains_of(&self, actor: &Principal, user_id: &str) -> Result<Vec<String>> {
        let mut slugs = Vec::new();
        let mut told: Option<Vec<String>> = Some(Vec::new());
        for (brain, _) in self.store.brains_created_by(user_id)? {
            // Those who could see it, asked while its grants still exist.
            told = match (told, self.brain_audience(&brain.id)) {
                (Some(mut users), Ok(more)) => {
                    users.extend(more);
                    Some(users)
                }
                _ => None,
            };
            self.trash(&brain)?;
            self.audit(actor, "brain.deleted", &brain.slug, WITH_ACCOUNT);
            slugs.push(brain.slug);
        }
        if !slugs.is_empty() {
            self.emit(Event::BrainsChanged { users: told });
        }
        Ok(slugs)
    }

    /// Writes the files of a brain that the caller can read to `out`, as a
    /// gzip-compressed tar archive with the brain's slug as top folder.
    /// Returns the number of files written.
    pub fn export(&self, p: &Principal, brain_id: &str, out: impl std::io::Write) -> Result<usize> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        let vault = self.vault(&brain)?;
        let gz = flate2::write::GzEncoder::new(out, flate2::Compression::default());
        let mut archive = tar::Builder::new(gz);
        let mut count = 0;
        // Each version in the archive may come back as the base of an edit.
        self.store.mark_read(&brain.id, None)?;
        for file in self.store.list_files(&brain.id)? {
            if !access.can_read(&file.path) {
                continue;
            }
            let bytes = match memex_core::NotePath::parse(&file.path).and_then(|path| vault.read(&path)) {
                Ok(bytes) => bytes,
                // A file that does not decrypt is not left out in silence.
                Err(e) if e.code == "error-decrypt" => return Err(e),
                // Removed since the index was read: the archive goes without it.
                Err(_) => continue,
            };
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_mtime(file.updated_at.max(0) as u64);
            archive.append_data(&mut header, format!("{}/{}", brain.slug, file.path), bytes.as_slice())?;
            count += 1;
        }
        archive.into_inner().and_then(|gz| gz.finish())?;
        self.audit(p, "brain.exported", &brain.slug, "");
        Ok(count)
    }
}

fn clean_name(name: &str) -> Result<String> {
    let name: String = name.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(Error::invalid("error-invalid", "name must be 1 to 80 characters long"));
    }
    Ok(name)
}
