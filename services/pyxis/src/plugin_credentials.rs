//! Encrypted per-account plugin configuration.
//!
//! ProseQL stores only XChaCha20-Poly1305 ciphertext and nonce. A random owner-only master
//! key lives beside the database and is part of the backed-up state. Account and plugin id
//! are authenticated as associated data, so swapping ciphertext between records fails.
//!
//! Each row also holds the edit it came from (D162): when, and on which core. The
//! federation domain `plugins` carries the latest edit of each plugin to every core of the
//! account; a removal stays as a row, so that it travels too.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use chrono::{SecondsFormat, Utc};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::db::schema;
use crate::db::store::{AccountId, Store, StoreError};
use crate::plugins::protocol::PluginValue;

#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("credential key I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("credential key must contain exactly 32 bytes")]
    InvalidKey,
    #[error("plugin configuration could not be encoded: {0}")]
    Encode(#[from] serde_json::Error),
    #[error("plugin configuration encryption failed")]
    Encrypt,
    #[error("plugin configuration decryption failed")]
    Decrypt,
    #[error("plugin credential record contains invalid base64")]
    InvalidEncoding,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CredentialRecord {
    id: String,
    account_id: String,
    plugin_id: String,
    /// Empty for a removal.
    ciphertext: String,
    nonce: String,
    revision: u64,
    updated_by: String,
    updated_at: String,
    /// When the edit this row holds was made, in Unix milliseconds. Absent on rows from
    /// before D162: `updated_at` stands for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edit_at: Option<u64>,
    /// The node id of the core that made the edit; absent for this core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edit_origin: Option<String>,
    /// A removal kept as a row, so that an older copy from another core cannot bring the
    /// configuration back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    removed: Option<bool>,
}

impl CredentialRecord {
    fn live(&self) -> bool {
        self.removed != Some(true)
    }

    fn edit(&self) -> Edit {
        let at = self.edit_at.unwrap_or_else(|| {
            chrono::DateTime::parse_from_rfc3339(&self.updated_at)
                .map(|t| u64::try_from(t.timestamp_millis()).unwrap_or_default())
                .unwrap_or_default()
        });
        Edit {
            at,
            origin: self.edit_origin.clone(),
        }
    }
}

/// One change of a plugin configuration: when, in Unix milliseconds, and on which core
/// (D162). Edits order by `(at, origin)`, so every core keeps the same latest edit. A
/// local edit is always later than every edit this core holds for that plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub at: u64,
    /// The node id of the core that made it; `None`: this core.
    pub origin: Option<String>,
}

impl Edit {
    /// The order key; `me` is this core's node id, the origin of a local edit.
    pub fn order<'a>(&'a self, me: &'a str) -> (u64, &'a str) {
        (self.at, self.origin.as_deref().unwrap_or(me))
    }
}

/// The latest edit of one plugin's configuration for one account.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub plugin_id: String,
    pub edit: Edit,
    /// `None`: the configuration was removed.
    pub config: Option<PluginValue>,
}

#[derive(Clone)]
pub struct CredentialVault {
    store: Store,
    key: Arc<[u8; 32]>,
    /// Held across the read and the write of a row, so a local edit and a peer's edit that
    /// arrive together never leave the earlier one in place.
    writing: Arc<Mutex<()>>,
}

impl CredentialVault {
    pub fn open(store: Store) -> Result<Self, CredentialError> {
        let key = load_or_create_key(&store.state_dir().join("credentials.key"))?;
        Ok(CredentialVault {
            store,
            key: Arc::new(key),
            writing: Arc::default(),
        })
    }

    pub(crate) fn source_cursors(&self) -> crate::source_cursors::SourceCursors {
        crate::source_cursors::SourceCursors::new(&self.key)
    }

    pub(crate) fn output_stream_tokens(&self) -> crate::stream::OutputStreamTokens {
        crate::stream::OutputStreamTokens::new(&self.key)
    }

    pub(crate) fn album_cursors(&self) -> crate::sealed_tokens::SealedTokens {
        crate::sealed_tokens::SealedTokens::new(&self.key, "pyxis album paging cursors v1", 30 * 60)
    }

    pub fn set(
        &self,
        account: &AccountId,
        plugin_id: &str,
        config: &PluginValue,
        updated_by: &str,
    ) -> Result<(), CredentialError> {
        let _held = self.lock();
        let existing = self.row(account, plugin_id)?;
        let edit = local_edit(existing.as_ref());
        self.write(account, plugin_id, Some(config), edit, updated_by, existing)
    }

    pub fn get(
        &self,
        account: &AccountId,
        plugin_id: &str,
    ) -> Result<Option<PluginValue>, CredentialError> {
        match self.row(account, plugin_id)? {
            Some(record) if record.live() => Ok(Some(self.open_record(account, &record)?)),
            _ => Ok(None),
        }
    }

    /// Remove the configuration. The row stays as a removal, so that the removal reaches
    /// the other cores of the account (D162). `false`: there was none.
    pub fn remove(&self, account: &AccountId, plugin_id: &str) -> Result<bool, CredentialError> {
        let _held = self.lock();
        let Some(existing) = self.row(account, plugin_id)?.filter(CredentialRecord::live) else {
            return Ok(false);
        };
        let edit = local_edit(Some(&existing));
        self.write(account, plugin_id, None, edit, "", Some(existing))?;
        Ok(true)
    }

    pub fn is_configured(
        &self,
        account: &AccountId,
        plugin_id: &str,
    ) -> Result<bool, CredentialError> {
        Ok(self
            .row(account, plugin_id)?
            .is_some_and(|record| record.live()))
    }

    /// The latest edit of every plugin configuration of the account, removals included,
    /// in plugin id order.
    pub fn entries(&self, account: &AccountId) -> Result<Vec<Entry>, CredentialError> {
        let records: Vec<CredentialRecord> =
            self.store.list(schema::PLUGIN_CREDENTIALS, account)?;
        let mut entries = Vec::with_capacity(records.len());
        for record in records {
            let config = match record.live() {
                true => Some(self.open_record(account, &record)?),
                false => None,
            };
            entries.push(Entry {
                plugin_id: record.plugin_id.clone(),
                edit: record.edit(),
                config,
            });
        }
        entries.sort_by(|a, b| a.plugin_id.cmp(&b.plugin_id));
        Ok(entries)
    }

    /// Keep an edit another core made when it is later than the one held here (D162).
    /// `me` is this core's node id. `false`: the held edit is the same or later, and
    /// nothing changed.
    pub fn apply(
        &self,
        account: &AccountId,
        plugin_id: &str,
        edit: Edit,
        config: Option<&PluginValue>,
        me: &str,
    ) -> Result<bool, CredentialError> {
        let _held = self.lock();
        let existing = self.row(account, plugin_id)?;
        if let Some(held) = &existing {
            if held.edit().order(me) >= edit.order(me) {
                return Ok(false);
            }
        }
        self.write(account, plugin_id, config, edit, "federation", existing)?;
        Ok(true)
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.writing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn row(
        &self,
        account: &AccountId,
        plugin_id: &str,
    ) -> Result<Option<CredentialRecord>, CredentialError> {
        Ok(self.store.get::<CredentialRecord>(
            schema::PLUGIN_CREDENTIALS,
            account,
            &credential_id(account, plugin_id),
        )?)
    }

    /// Write one edit as the row of `plugin_id`; `None` writes a removal. Call with the
    /// lock held.
    fn write(
        &self,
        account: &AccountId,
        plugin_id: &str,
        config: Option<&PluginValue>,
        edit: Edit,
        updated_by: &str,
        previous: Option<CredentialRecord>,
    ) -> Result<(), CredentialError> {
        let (ciphertext, nonce) = match config {
            Some(config) => self.seal(account, plugin_id, config)?,
            None => (String::new(), String::new()),
        };
        let id = credential_id(account, plugin_id);
        let record = CredentialRecord {
            id: id.clone(),
            account_id: String::new(),
            plugin_id: plugin_id.into(),
            ciphertext,
            nonce,
            revision: previous.map_or(1, |record| record.revision + 1),
            updated_by: updated_by.into(),
            updated_at: now(),
            edit_at: Some(edit.at),
            edit_origin: edit.origin,
            removed: config.is_none().then_some(true),
        };
        self.store
            .put(schema::PLUGIN_CREDENTIALS, account, &id, &record)?;
        Ok(())
    }

    fn seal(
        &self,
        account: &AccountId,
        plugin_id: &str,
        config: &PluginValue,
    ) -> Result<(String, String), CredentialError> {
        let plaintext = serde_json::to_vec(config)?;
        let mut nonce = [0_u8; 24];
        OsRng.fill_bytes(&mut nonce);
        let ciphertext = cipher(&self.key)
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &plaintext,
                    aad: aad(account, plugin_id).as_bytes(),
                },
            )
            .map_err(|_| CredentialError::Encrypt)?;
        Ok((BASE64.encode(ciphertext), BASE64.encode(nonce)))
    }

    fn open_record(
        &self,
        account: &AccountId,
        record: &CredentialRecord,
    ) -> Result<PluginValue, CredentialError> {
        let nonce = BASE64
            .decode(&record.nonce)
            .map_err(|_| CredentialError::InvalidEncoding)?;
        let nonce: [u8; 24] = nonce
            .try_into()
            .map_err(|_| CredentialError::InvalidEncoding)?;
        let ciphertext = BASE64
            .decode(&record.ciphertext)
            .map_err(|_| CredentialError::InvalidEncoding)?;
        let plaintext = cipher(&self.key)
            .decrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &ciphertext,
                    aad: aad(account, &record.plugin_id).as_bytes(),
                },
            )
            .map_err(|_| CredentialError::Decrypt)?;
        Ok(serde_json::from_slice(&plaintext)?)
    }
}

/// A local edit: now, and later than every edit this core holds for the plugin.
fn local_edit(previous: Option<&CredentialRecord>) -> Edit {
    let now = u64::try_from(crate::ambient::now().timestamp_millis()).unwrap_or_default();
    let after = previous.map_or(0, |record| record.edit().at + 1);
    Edit {
        at: now.max(after),
        origin: None,
    }
}

fn cipher(key: &[u8; 32]) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new(key.into())
}

fn aad(account: &AccountId, plugin_id: &str) -> String {
    format!("{}\0{plugin_id}", account.as_str())
}

fn credential_id(account: &AccountId, plugin_id: &str) -> String {
    blake3::hash(format!("plugin-credential\0{}\0{plugin_id}", account.as_str()).as_bytes())
        .to_hex()[..26]
        .to_string()
}

fn load_or_create_key(path: &Path) -> Result<[u8; 32], CredentialError> {
    match fs::read(path) {
        Ok(bytes) => return bytes.try_into().map_err(|_| CredentialError::InvalidKey),
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        Err(_) => {}
    }

    let mut key = [0_u8; 32];
    OsRng.fill_bytes(&mut key);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let bytes = fs::read(path)?;
            return bytes.try_into().map_err(|_| CredentialError::InvalidKey);
        }
        Err(error) => return Err(error.into()),
    };
    file.write_all(&key)?;
    file.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(key)
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true)
}
