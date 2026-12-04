//! Per-account quotas: how many brains a member may create and how much
//! their files may weigh.
//!
//! A brain counts against the account that created it, whoever writes in
//! it afterwards. Administrators are exempt: they run the instance and its
//! disk is theirs. The checks live here so that the web API, MCP and sync
//! cannot disagree.

use crate::Service;
use memex_core::{Brain, Error, ErrorKind, Principal, Result, Role};
use memex_vault::FileOp;
use serde::Serialize;

/// Setting: most brains a member may create (0: no limit).
pub const MAX_BRAINS: &str = "max_brains_per_member";
/// Setting: most storage per member, in MiB (0: no limit).
pub const MAX_STORAGE_MB: &str = "max_storage_mb_per_member";

const MIB: i64 = 1024 * 1024;

/// A brain the account created, with the size of its current files.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct OwnedBrain {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub bytes: i64,
}

/// What an account uses, against what it may use.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Usage {
    pub brains: i64,
    /// 0: no limit.
    pub max_brains: i64,
    pub storage_bytes: i64,
    /// 0: no limit.
    pub max_storage_bytes: i64,
    pub owned: Vec<OwnedBrain>,
}

impl Service {
    /// `(most brains, most bytes)` for an account with this role; 0 where
    /// nothing limits it.
    fn limits(&self, role: Role) -> (i64, i64) {
        if role == Role::Admin {
            return (0, 0);
        }
        (self.setting_int(MAX_BRAINS), self.setting_int(MAX_STORAGE_MB).saturating_mul(MIB))
    }

    /// Usage and limits of the caller's account.
    pub fn usage(&self, p: &Principal) -> Result<Usage> {
        let owned: Vec<OwnedBrain> = self
            .store
            .brains_created_by(&p.user_id)?
            .into_iter()
            .map(|(b, bytes)| OwnedBrain { id: b.id, slug: b.slug, name: b.name, bytes })
            .collect();
        let (max_brains, max_storage_bytes) = self.limits(p.role);
        Ok(Usage {
            brains: owned.len() as i64,
            max_brains,
            storage_bytes: owned.iter().map(|b| b.bytes).sum(),
            max_storage_bytes,
            owned,
        })
    }

    /// Refuses one more brain to an account that reached its limit.
    pub(crate) fn check_brain_quota(&self, p: &Principal) -> Result<()> {
        let (max_brains, _) = self.limits(p.role);
        if max_brains > 0 && self.store.usage_of(&p.user_id)?.0 >= max_brains {
            return Err(Error::new(
                ErrorKind::Forbidden,
                "error-quota-brains",
                format!("this account already has the {max_brains} brains it may create"),
            ));
        }
        Ok(())
    }

    /// Refuses a change that would take the account that created `brain`
    /// over its storage limit. Changes that free space, or leave the size
    /// as it is, always pass: an account over its limit (the limit was
    /// lowered) can still tidy up.
    pub(crate) fn check_storage_quota(&self, brain: &Brain, ops: &[FileOp]) -> Result<()> {
        let max_mb = self.setting_int(MAX_STORAGE_MB);
        if max_mb == 0 || !ops.iter().any(|op| matches!(op, FileOp::Put { .. })) {
            return Ok(());
        }
        // A brain whose creator is gone, or is an administrator, is not
        // limited.
        let bound =
            self.store.get_user(&brain.created_by)?.is_some_and(|creator| creator.role != Role::Admin);
        if !bound {
            return Ok(());
        }
        let mut growth: i64 = 0;
        for op in ops {
            let before = self.store.get_file(&brain.id, op.path().as_str())?.map_or(0, |f| f.size);
            growth += match op {
                FileOp::Put { bytes, .. } => bytes.len() as i64 - before,
                FileOp::Delete { .. } => -before,
            };
        }
        if growth <= 0 {
            return Ok(());
        }
        let (_, used) = self.store.usage_of(&brain.created_by)?;
        if used + growth > max_mb.saturating_mul(MIB) {
            return Err(Error::new(
                ErrorKind::TooLarge,
                "error-quota-storage",
                format!("the storage limit of this account ({max_mb} MiB) is reached"),
            ));
        }
        Ok(())
    }
}
