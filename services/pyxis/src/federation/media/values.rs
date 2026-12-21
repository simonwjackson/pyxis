//! The four record values of the `media` domain (D71, D72).
//!
//! | Key | Value | Author | Meaning |
//! |---|---|---|---|
//! | `m/<version>/<track>` | [`Manifest`] | the origin | "I offer this version of this track" |
//! | `w/<version>/<track>` | [`Withdrawal`] | the origin | "I no longer permit copies of it" |
//! | `h/<file>` | [`Held`] | the holder | "I published a verified copy as file `<file>`" |
//! | `x/<file>` | [`Released`] | the holder | "file `<file>` is gone from me" |
//! | `c/<node>` | [`Capability`] | that node | "this is what I do with media" (D110) |
//!
//! A capability is the one key an author rewrites: its record with the highest `generation`
//! (the author raises it on every change) is its current advertisement; it is a fact about that core, never a rule
//! for another. //! Every key is written once per author and never edited, so every export is
//! `Basis::Independent` and needs no head versions. The record signature binds the account,
//! the key, the author and the value: a manifest record is the origin's signed statement
//! of track, version, length, digest and permission, and the whole record is the proof a
//! relay serves unchanged. No value carries a path, a credential, a token or artwork.
//!
//! Values are canonical JSON with a fixed field order. `decode` refuses a value that does
//! not re-encode to the same bytes or whose key is not the key of its value.

use serde::{Deserialize, Serialize};

use crate::federation::records::NodeId;

/// Largest file the mirror copies: 4 GiB, twice the largest provider download.
pub const MAX_MEDIA_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_TRACK_BYTES: usize = 256;
const MAX_ID_BYTES: usize = 64;

pub const PERMISSION_REPLICATE: &str = "replicate";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub track: String,
    /// The origin's media file id of this version.
    pub version: String,
    pub bytes: u64,
    /// blake3 of the bytes, lowercase hex.
    pub digest: String,
    pub format: Option<String>,
    pub lossless: bool,
    pub bitrate_kbps: Option<u32>,
    pub sample_rate_hz: Option<u32>,
    /// The origin's provenance kind of its file (`operatorImport`, `providerDownload`,
    /// `unknown`). A receiver copies only a kind that may be an origin's own file.
    pub provenance: String,
    /// `replicate`. Any other value is a forbidden offer that nobody copies.
    pub permission: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Withdrawal {
    pub track: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Held {
    pub file: String,
    pub track: String,
    pub version: String,
    /// The origin node of the version, as `NodeId` text; `None` when the holder is the
    /// origin.
    pub origin: Option<String>,
    pub digest: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Released {
    pub file: String,
}

/// One decoded value of the media domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Manifest(Manifest),
    Withdrawal(Withdrawal),
    Held(Held),
    Released(Released),
    Capability(Capability),
}

impl Manifest {
    pub fn key(&self) -> String {
        format!("m/{}/{}", self.version, self.track)
    }

    pub fn fidelity(&self) -> crate::media::Fidelity {
        crate::media::Fidelity {
            lossless: self.lossless,
            bitrate_kbps: self.bitrate_kbps,
            sample_rate_hz: self.sample_rate_hz,
        }
    }
}

impl Withdrawal {
    pub fn key(&self) -> String {
        format!("w/{}/{}", self.version, self.track)
    }
}

impl Held {
    pub fn key(&self) -> String {
        format!("h/{}", self.file)
    }
}

/// What one core advertises it does with media (D110). Local configuration, published as a
/// fact so peers choose sources and pull targets honestly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Capability {
    pub node: String,
    /// Raised by the node each time its configuration changes, so a return to earlier
    /// flags is a new value, never one an older record already carries.
    pub generation: u64,
    pub holds_media: bool,
    pub serves_media: bool,
    pub streams_from_peers: bool,
}

impl Capability {
    pub fn key(&self) -> String {
        format!("c/{}", self.node)
    }
}

impl Released {
    pub fn key(&self) -> String {
        format!("x/{}", self.file)
    }
}

impl Value {
    pub fn key(&self) -> String {
        match self {
            Value::Manifest(v) => v.key(),
            Value::Withdrawal(v) => v.key(),
            Value::Held(v) => v.key(),
            Value::Released(v) => v.key(),
            Value::Capability(v) => v.key(),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        match self {
            Value::Manifest(v) => serde_json::to_vec(v),
            Value::Withdrawal(v) => serde_json::to_vec(v),
            Value::Held(v) => serde_json::to_vec(v),
            Value::Released(v) => serde_json::to_vec(v),
            Value::Capability(v) => serde_json::to_vec(v),
        }
        .expect("media values serialize")
    }

    /// Decode and check one value for its key. `Err` names what is wrong.
    pub fn decode(key: &str, bytes: &[u8]) -> Result<Value, &'static str> {
        let value = match key.split_once('/').map(|(prefix, _)| prefix) {
            Some("m") => Value::Manifest(parse(bytes)?),
            Some("w") => Value::Withdrawal(parse(bytes)?),
            Some("h") => Value::Held(parse(bytes)?),
            Some("x") => Value::Released(parse(bytes)?),
            Some("c") => Value::Capability(parse(bytes)?),
            _ => return Err("unknown media key kind"),
        };
        if value.encode() != bytes {
            return Err("media value is not canonical");
        }
        if value.key() != key {
            return Err("media key is not the key of its value");
        }
        value.check()?;
        Ok(value)
    }

    fn check(&self) -> Result<(), &'static str> {
        match self {
            Value::Manifest(m) => {
                track(&m.track)?;
                id(&m.version)?;
                digest(&m.digest)?;
                size(m.bytes)?;
                if let Some(format) = &m.format {
                    format_name(format)?;
                }
                if m.provenance.is_empty() || m.provenance.len() > 32 {
                    return Err("manifest provenance");
                }
                if m.permission.is_empty() || m.permission.len() > 32 {
                    return Err("manifest permission");
                }
                Ok(())
            }
            Value::Withdrawal(w) => {
                track(&w.track)?;
                id(&w.version)
            }
            Value::Held(h) => {
                id(&h.file)?;
                track(&h.track)?;
                id(&h.version)?;
                digest(&h.digest)?;
                size(h.bytes)?;
                match &h.origin {
                    Some(origin)
                        if origin
                            .parse::<NodeId>()
                            .map_or(true, |node| node.to_string() != *origin) =>
                    {
                        Err("held origin")
                    }
                    _ => Ok(()),
                }
            }
            Value::Released(r) => id(&r.file),
            Value::Capability(c) => match c.node.parse::<NodeId>() {
                Ok(node) if node.to_string() == c.node => Ok(()),
                _ => Err("capability node"),
            },
        }
    }
}

fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, &'static str> {
    serde_json::from_slice(bytes).map_err(|_| "media value does not decode")
}

fn track(value: &str) -> Result<(), &'static str> {
    if value.is_empty() || value.len() > MAX_TRACK_BYTES || value.chars().any(char::is_control) {
        return Err("media track id");
    }
    Ok(())
}

/// Version and file ids: the media store's ids (ULIDs, or older plain ids).
fn id(value: &str) -> Result<(), &'static str> {
    if value.is_empty()
        || value.len() > MAX_ID_BYTES
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err("media id");
    }
    Ok(())
}

fn is_hex(value: &str) -> bool {
    value
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, 'a'..='f'))
}

fn digest(value: &str) -> Result<(), &'static str> {
    if value.len() != 64 || !is_hex(value) {
        return Err("media digest");
    }
    Ok(())
}

fn size(bytes: u64) -> Result<(), &'static str> {
    if bytes == 0 || bytes > MAX_MEDIA_BYTES {
        return Err("media length");
    }
    Ok(())
}

fn format_name(value: &str) -> Result<(), &'static str> {
    if value.is_empty()
        || value.len() > 32
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '+' | '.' | '-'))
    {
        return Err("media format");
    }
    Ok(())
}
