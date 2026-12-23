//! The durable node identity of one core (D43).
//!
//! One Ed25519 key per state directory, in `federation/node.key` with mode 0600. It
//! authenticates iroh connections and signs records. A signature starts with a fixed
//! purpose string and a zero byte, so a signature for one purpose never verifies for
//! another (as in Comics reader-node `signing.rs`).

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use iroh::{SecretKey, Signature};

use super::records::NodeId;

pub const SIGNATURE_BYTES: usize = Signature::LENGTH;

/// Each purpose is one statement shape. Add a variant; never reuse one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// A record of lane zero, written before lanes (D120).
    Record,
    /// A record of any other lane: the same fields plus the lane.
    LaneRecord,
    /// Proof to an API client that this core holds the node key (D155): exactly 32
    /// nonce bytes. Its framed bytes start with `pyxis/api/`, never `pyxis/federation/`,
    /// so it never verifies as a record; and never 64 spaces, the start of every TLS 1.3
    /// CertificateVerify content iroh's handshake signs.
    ApiIdentity,
}

impl Purpose {
    fn domain(self) -> &'static [u8] {
        match self {
            Purpose::Record => b"pyxis/federation/v1/record",
            Purpose::LaneRecord => b"pyxis/federation/v2/record",
            Purpose::ApiIdentity => b"pyxis/api/v1/identity",
        }
    }
}

fn framed(purpose: Purpose, message: &[u8]) -> Vec<u8> {
    let domain = purpose.domain();
    let mut bytes = Vec::with_capacity(domain.len() + 1 + message.len());
    bytes.extend_from_slice(domain);
    bytes.push(0);
    bytes.extend_from_slice(message);
    bytes
}

/// The node key. It never leaves this struct except into the local iroh endpoint.
#[derive(Clone)]
pub struct NodeKey {
    secret: SecretKey,
}

impl NodeKey {
    /// Load `dir/node.key`, or create it once. A key file that exists but cannot be read
    /// is an error, never a reason to make a new identity.
    pub fn load_or_create(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join("node.key");
        let secret = match fs::read(&path) {
            Ok(bytes) => {
                let bytes: [u8; 32] = bytes.try_into().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "node.key is not 32 bytes")
                })?;
                SecretKey::from_bytes(&bytes)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let secret = SecretKey::generate();
                let mut file = tempfile::NamedTempFile::new_in(dir)?;
                restrict(file.as_file())?;
                file.write_all(&secret.to_bytes())?;
                file.as_file().sync_all()?;
                file.persist_noclobber(&path).map_err(|error| error.error)?;
                fs::File::open(dir)?.sync_all()?;
                secret
            }
            Err(error) => return Err(error),
        };
        Ok(NodeKey { secret })
    }

    pub fn id(&self) -> NodeId {
        self.secret.public()
    }

    pub(crate) fn secret(&self) -> SecretKey {
        self.secret.clone()
    }

    pub fn sign(&self, purpose: Purpose, message: &[u8]) -> [u8; SIGNATURE_BYTES] {
        self.secret.sign(&framed(purpose, message)).to_bytes()
    }
}

#[cfg(unix)]
fn restrict(file: &fs::File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict(_file: &fs::File) -> io::Result<()> {
    Ok(())
}

/// True only when `signer` signed exactly `message` for `purpose`.
pub fn verify(signer: &NodeId, purpose: Purpose, message: &[u8], signature: &[u8]) -> bool {
    let Ok(bytes) = <[u8; SIGNATURE_BYTES]>::try_from(signature) else {
        return false;
    };
    signer
        .verify(&framed(purpose, message), &Signature::from_bytes(&bytes))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_created_once_and_reloaded() {
        let dir = tempfile::tempdir().unwrap();
        let first = NodeKey::load_or_create(dir.path()).unwrap();
        let second = NodeKey::load_or_create(dir.path()).unwrap();
        assert_eq!(first.id(), second.id());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join("node.key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        fs::write(dir.path().join("node.key"), b"short").unwrap();
        assert!(NodeKey::load_or_create(dir.path()).is_err());
    }

    #[test]
    fn an_identity_proof_can_never_be_a_record_or_handshake_signature() {
        let dir = tempfile::tempdir().unwrap();
        let key = NodeKey::load_or_create(dir.path()).unwrap();
        let nonce = [7u8; 32];
        let proof = key.sign(Purpose::ApiIdentity, &nonce);
        assert!(verify(&key.id(), Purpose::ApiIdentity, &nonce, &proof));
        for other in [Purpose::Record, Purpose::LaneRecord] {
            assert!(!verify(&key.id(), other, &nonce, &proof));
        }
        let framed = framed(Purpose::ApiIdentity, &nonce);
        assert!(framed.starts_with(b"pyxis/api/v1/identity\0"));
        assert!(!framed.starts_with(b"pyxis/federation/"));
        // TLS 1.3 signs 64 spaces, a context string and a zero byte first (RFC 8446 4.4.3).
        assert_ne!(framed[0], b' ');
        assert_eq!(framed.len(), b"pyxis/api/v1/identity".len() + 1 + 32);
    }

    #[test]
    fn a_signature_binds_signer_and_message() {
        let dir = tempfile::tempdir().unwrap();
        let key = NodeKey::load_or_create(dir.path()).unwrap();
        let signature = key.sign(Purpose::Record, b"listen");
        assert!(verify(&key.id(), Purpose::Record, b"listen", &signature));
        assert!(!verify(&key.id(), Purpose::Record, b"listeN", &signature));
        let other = SecretKey::generate().public();
        assert!(!verify(&other, Purpose::Record, b"listen", &signature));
        let raw = key.secret.sign(b"listen").to_bytes();
        assert!(!verify(&key.id(), Purpose::Record, b"listen", &raw));
    }
}
