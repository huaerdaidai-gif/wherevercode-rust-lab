use wc_audit::AuditLog;
use wc_storage::Store;

use crate::RuntimeError;

const NAMESPACE: &str = "runtime-audit";
const PRIMARY_KEY: &str = "primary";
const BACKUP_KEY: &str = "backup";

/// An [`AuditLog`] persisted through a [`Store`] in two slots.
///
/// Append order is backup-then-primary, memory last: a crash or
/// write failure between slots leaves at least one slot holding a
/// complete, verifying log, and memory never claims an entry that
/// did not reach the primary slot.
pub struct PersistentAudit<S: Store> {
    store: S,
    log: AuditLog,
    recovered_from_backup: bool,
}

fn parse_and_verify(bytes: &[u8]) -> Result<AuditLog, RuntimeError> {
    let log = AuditLog::from_bytes(bytes).map_err(RuntimeError::AuditDecode)?;
    log.verify()
        .map_err(|seq| RuntimeError::AuditVerify { seq })?;
    Ok(log)
}

impl<S: Store> PersistentAudit<S> {
    /// Open (or start) the persisted log.
    ///
    /// - Neither slot present: empty log, nothing written yet.
    /// - Primary parses and verifies: used as-is.
    /// - Primary missing/corrupt but backup verifies: backup is
    ///   used, the primary slot is repaired from it, and
    ///   [`Self::recovered_from_backup`] reports `true`.
    /// - Both present and neither verifies: fails closed with
    ///   [`RuntimeError::CorruptAudit`], overwriting nothing.
    pub fn open(store: S) -> Result<Self, RuntimeError> {
        let primary = store.get(NAMESPACE, PRIMARY_KEY)?;
        let backup = store.get(NAMESPACE, BACKUP_KEY)?;
        match (primary, backup) {
            (None, None) => Ok(Self {
                store,
                log: AuditLog::new(),
                recovered_from_backup: false,
            }),
            (Some(bytes), backup) => match parse_and_verify(&bytes) {
                Ok(log) => Ok(Self {
                    store,
                    log,
                    recovered_from_backup: false,
                }),
                Err(primary_err) => match backup {
                    Some(backup_bytes) => match parse_and_verify(&backup_bytes) {
                        Ok(log) => {
                            store.put(NAMESPACE, PRIMARY_KEY, backup_bytes)?;
                            Ok(Self {
                                store,
                                log,
                                recovered_from_backup: true,
                            })
                        }
                        Err(backup_err) => Err(RuntimeError::CorruptAudit {
                            primary: primary_err.to_string(),
                            backup: backup_err.to_string(),
                        }),
                    },
                    None => Err(primary_err),
                },
            },
            (None, Some(backup_bytes)) => {
                let log = parse_and_verify(&backup_bytes)?;
                store.put(NAMESPACE, PRIMARY_KEY, backup_bytes)?;
                Ok(Self {
                    store,
                    log,
                    recovered_from_backup: true,
                })
            }
        }
    }

    pub fn log(&self) -> &AuditLog {
        &self.log
    }

    /// Whether this open recovered from the backup slot.
    pub fn recovered_from_backup(&self) -> bool {
        self.recovered_from_backup
    }

    pub fn into_store(self) -> S {
        self.store
    }

    /// Append one entry and persist it before returning. On any
    /// store failure the in-memory log is unchanged, so the caller
    /// may retry the same append.
    pub fn append(
        &mut self,
        at: u64,
        actor: impl Into<String>,
        action: impl Into<String>,
        detail: impl Into<String>,
    ) -> Result<u64, RuntimeError> {
        let mut next = self.log.clone();
        let seq = next.append(at, actor, action, detail).seq();
        let bytes = next.to_bytes();
        self.store.put(NAMESPACE, BACKUP_KEY, bytes.clone())?;
        self.store.put(NAMESPACE, PRIMARY_KEY, bytes)?;
        self.log = next;
        Ok(seq)
    }
}
