//! Turning a clear brain into an encrypted one.
//!
//! The clear files stay where they are, and the brain stays clear, until
//! an encrypted copy of every file exists next to them and was read back
//! and compared. Only then does one database transaction switch the brain
//! over; the folders are swapped after it and the clear ones removed.
//! Interrupted before the switch, nothing has changed and the conversion
//! is started again by asking for it again. Interrupted after it, the
//! swap is finished the next time the service starts or the brain is
//! opened; that part needs no key.
//!
//! The history does not come along: its past versions are clear text, and
//! rewriting every one of them would keep the brain locked for as long.
//! The encrypted brain starts a new history with the current files. The
//! list of earlier changes remains, without their contents.

use crate::{require_first_party, Event, Service};
use memex_core::{content_hash, Brain, Error, Level, NotePath, Principal, Result};
use memex_crypt::{BrainCipher, BrainKey};
use memex_store::{ENC_CONVERTING, ENC_ENCRYPTED};
use memex_vault::{Author, FileOp, Vault};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where a conversion can be cut short, to test what an interruption
/// leaves behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    /// The encrypted copy is complete; the brain is still clear.
    BeforeSwitch,
    /// The database says encrypted; the folders are not swapped yet.
    AfterSwitch,
}

fn beside(dir: &Path, suffix: &str) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    dir.with_file_name(name)
}

/// The encrypted copy being made of a folder.
fn incoming(dir: &Path) -> PathBuf {
    beside(dir, ".encrypting")
}

/// The clear folder on its way out.
fn outgoing(dir: &Path) -> PathBuf {
    beside(dir, ".clear")
}

fn remove_dir(dir: &Path) -> Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

impl Service {
    /// True while a conversion of this brain was started and has not
    /// reached its switch.
    pub fn is_converting(&self, brain: &Brain) -> bool {
        self.store.enc_state(&brain.id).is_ok_and(|state| state == ENC_CONVERTING)
    }

    /// Encrypts a clear brain. Reserved to its owner, signed in with their
    /// password, where the instance offers encryption and once their
    /// recovery key is saved. Writers wait until it is done. There is no
    /// way back.
    pub fn encrypt_brain(&self, p: &Principal, brain_id: &str) -> Result<Brain> {
        self.convert(p, brain_id, None)
    }

    pub(crate) fn convert(&self, p: &Principal, brain_id: &str, stop: Option<Stop>) -> Result<Brain> {
        require_first_party(p)?;
        let brain = self.store.get_brain(brain_id)?.ok_or_else(|| Error::not_found("brain"))?;
        if self.is_encrypted(&brain) {
            return Err(Error::invalid("error-already-encrypted", "this brain is already encrypted"));
        }
        let access = self.access(p, &brain)?;
        if !access.any() {
            return Err(Error::not_found("brain"));
        }
        if access.level("") < Level::Owner {
            return Err(Error::forbidden());
        }
        let lock = self.write_lock(&brain.id);
        let guard = lock.lock().unwrap_or_else(|p| p.into_inner());

        // Checks the account, and makes a key that is thrown away unless
        // this is the first attempt.
        let (new_sealed, new_fingerprint) = self.new_brain_key(p, &brain)?;
        let earlier = self
            .store
            .sealed_brain_key(&brain.id, &p.user_id)?
            .filter(|_| self.is_converting(&brain))
            .and_then(|sealed| p.keys.as_ref()?.brain_key(&brain.id, Some(&sealed)).ok())
            .filter(|key| {
                self.store.key_check(&brain.id).ok().flatten().as_deref() == Some(&key.fingerprint()[..])
            });
        let key = match earlier {
            Some(key) => key,
            None => {
                self.store.begin_conversion(&brain.id, &p.user_id, &new_sealed, &new_fingerprint)?;
                p.keys
                    .as_ref()
                    .ok_or_else(Error::brain_locked)?
                    .brain_key(&brain.id, Some(&new_sealed))
                    .map_err(|e| Error::from_crypt(e, "the key of this brain"))?
            }
        };
        let cipher = Arc::new(BrainCipher::new(&brain.id, &key));

        let current = match self.encrypted_copy(p, &brain, &cipher) {
            Ok(current) => current,
            Err(e) => {
                // Nothing was switched: the brain is as clear as before.
                let _ = remove_dir(&incoming(&self.brain_dir(&brain)));
                let _ = remove_dir(&incoming(&self.history_dir(&brain)));
                self.store.abort_conversion(&brain.id)?;
                return Err(e);
            }
        };
        if stop == Some(Stop::BeforeSwitch) {
            return Err(Error::internal("interrupted"));
        }
        self.seal_for_members(&brain, &key)?;
        self.store.encrypt_brain_rows(&brain.id, &brain.slug, &p.user_id, &cipher, &current)?;
        if stop == Some(Stop::AfterSwitch) {
            return Err(Error::internal("interrupted"));
        }
        self.finish_conversion(&brain)?;
        self.open_converted(&brain, cipher);
        drop(guard);
        self.unlock(p, &brain)?;
        self.audit(p, "brain.encrypted", &brain.slug, "");
        self.emit(self.brains_changed_around(&brain.id));
        self.emit(Event::ScopeChanged { brain_id: brain.id.clone(), user_id: None });
        Ok(brain)
    }

    /// Writes every current file of a clear brain, encrypted, to a folder
    /// and a history next to its own, then reads each one back. Returns,
    /// by path, the blob and the commit of each file in the new history.
    fn encrypted_copy(
        &self,
        p: &Principal,
        brain: &Brain,
        cipher: &Arc<BrainCipher>,
    ) -> Result<HashMap<String, (String, String)>> {
        let out_of_date = || {
            Error::new(
                memex_core::ErrorKind::Conflict,
                "error-conversion-out-of-date",
                "files of this brain were changed on the server's disk since they were last indexed: \
                 run `memex reindex`, then try again",
            )
        };
        let (files_dir, history_dir) = (incoming(&self.brain_dir(brain)), incoming(&self.history_dir(brain)));
        remove_dir(&files_dir)?;
        remove_dir(&history_dir)?;
        let clear = self.vault(brain)?;
        let sealed = Vault::open_with(&files_dir, &history_dir, Some(cipher.clone()), self.vault_options())?;
        let author =
            Author { name: p.user_name.clone(), email: format!("{}@users.memex.invalid", p.user_id) };
        let files = self.store.list_files(&brain.id)?;
        let mut current = HashMap::new();
        for batch in files.chunks(200) {
            let mut ops = Vec::new();
            for file in batch {
                let path = NotePath::parse(&file.path)?;
                let bytes = clear.read(&path).map_err(|_| out_of_date())?;
                if content_hash(&bytes) != file.hash {
                    return Err(out_of_date());
                }
                ops.push(FileOp::Put { path, bytes });
            }
            let applied = sealed.apply(&ops, &author, "Encrypted change\n\nVia: web")?;
            for (file, blob) in batch.iter().zip(applied.blobs) {
                let blob = blob.ok_or_else(|| Error::internal("a file was not recorded"))?;
                current.insert(file.path.clone(), (blob, applied.commit.clone()));
            }
        }
        for dir in clear.scan()?.into_iter().filter(|e| e.is_dir) {
            sealed.create_dir(&NotePath::parse(&dir.path)?)?;
        }
        // The copy is only trusted once it was read back.
        for file in &files {
            let bytes = sealed.read(&NotePath::parse(&file.path)?)?;
            if content_hash(&bytes) != file.hash {
                return Err(Error::undecryptable("the encrypted copy of a file"));
            }
        }
        Ok(current)
    }

    /// A sealed copy of the key for every member who has a key pair, and a
    /// request for the others.
    fn seal_for_members(&self, brain: &Brain, key: &BrainKey) -> Result<()> {
        let mut members: Vec<String> =
            self.store.list_grants(&brain.id)?.into_iter().map(|g| g.user_id).collect();
        members.sort();
        members.dedup();
        for user_id in members {
            self.settle_key(brain, key, &user_id)?;
        }
        Ok(())
    }

    /// Finishes a conversion whose switch was made: puts the encrypted
    /// folders in place of the clear ones, then destroys the clear files,
    /// their history and their search index. Needs no key, changes nothing
    /// when there is nothing left to do, and can be interrupted and run
    /// again at any point.
    pub(crate) fn finish_conversion(&self, brain: &Brain) -> Result<()> {
        let dirs = [self.brain_dir(brain), self.history_dir(brain)];
        if !dirs.iter().any(|dir| incoming(dir).exists() || outgoing(dir).exists()) {
            return Ok(());
        }
        if self.store.enc_state(&brain.id)? != ENC_ENCRYPTED {
            return Ok(());
        }
        // One at a time: a member opening the brain finishes it as well.
        let _swapping = self.open_brains.swapping.lock().unwrap_or_else(|p| p.into_inner());
        self.forget(&brain.id);
        self.semantic_forget(&brain.id);
        for dir in &dirs {
            if incoming(dir).exists() {
                if dir.exists() && !outgoing(dir).exists() {
                    std::fs::rename(dir, outgoing(dir))?;
                }
                std::fs::rename(incoming(dir), dir)?;
            }
        }
        // The clear index goes before the clear files do, so that an
        // interruption cannot leave it behind unnoticed.
        remove_dir(&self.index_dir(brain))?;
        memex_search::request_rebuild(&self.index_dir(brain))?;
        // And the clear names the database held, from its unused pages.
        self.store.scrub_free_space()?;
        for dir in &dirs {
            remove_dir(&outgoing(dir))?;
        }
        Ok(())
    }

    /// Finishes, at start-up, the conversions that were interrupted after
    /// their switch.
    pub(crate) fn finish_conversions(&self) {
        for brain in self.store.list_brains().unwrap_or_default() {
            if let Err(e) = self.finish_conversion(&brain) {
                tracing::warn!("cannot finish the encryption of brain {}: {e}", brain.slug);
            }
        }
    }

    /// Removes what an unfinished conversion left next to a brain that is
    /// being deleted.
    pub(crate) fn discard_conversion(&self, brain: &Brain) {
        for dir in [self.brain_dir(brain), self.history_dir(brain)] {
            let _ = remove_dir(&incoming(&dir));
            let _ = remove_dir(&outgoing(&dir));
        }
    }
}
