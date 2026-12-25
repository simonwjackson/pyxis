//! Values sealed to the node keys of an account's members (D162).
//!
//! A sealed value is readable only by the cores it names. One content key encrypts the
//! plaintext (XChaCha20-Poly1305); for each recipient the content key is wrapped under a
//! key agreed by X25519 between a one-off key and the recipient's node key, read as its
//! Montgomery form (the same use of an Ed25519 key as age's `ssh-ed25519` recipients; see
//! "On using the same key pair for Ed25519 and an X25519 based KEM", ePrint 2021/509).
//!
//! Sealing is deterministic: the content key and each one-off key come from the sealing
//! core's node key, the context and the plaintext. The same core sealing the same value to
//! the same members writes the same bytes, so an export that did not change writes no
//! record (`domain::Domain::export`). Two different values never share a content key.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};

use super::identity::NodeKey;
use super::records::NodeId;

/// More recipients than any account has cores; a bound on a value from a peer.
pub const MAX_RECIPIENTS: usize = 64;
const WRAPPED_KEY_BYTES: usize = 32 + 16;
const TAG_BYTES: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Sealed {
    /// Base64 of the encrypted plaintext.
    pub ciphertext: String,
    /// One per recipient, in node id order.
    pub to: Vec<Wrap>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Wrap {
    pub node: String,
    /// The public half of the one-off key, as an Ed25519 public key.
    pub ephemeral: String,
    /// Base64 of the wrapped content key.
    pub key: String,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SealError {
    #[error("the value is not sealed to this core")]
    NotForMe,
    #[error("the sealed value does not open")]
    Broken,
}

fn derived(context: &str, parts: &[&[u8]], out: &mut [u8]) {
    let mut hash = blake3::Hasher::new_derive_key(context);
    for part in parts {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    hash.finalize_xof().fill(out);
}

/// The X25519 agreement between `secret` and `public`, both read as Montgomery points.
/// `None` for a point of small order, whose agreement is all zeros.
fn agree(secret: &iroh::SecretKey, public: &NodeId) -> Option<[u8; 32]> {
    let shared = public
        .as_verifying_key()
        .to_montgomery()
        .mul_clamped(secret.as_signing_key().to_scalar_bytes())
        .to_bytes();
    (shared != [0; 32]).then_some(shared)
}

/// Key and nonce that wrap the content key for one recipient.
fn wrapping(shared: &[u8; 32], ephemeral: &NodeId, recipient: &NodeId) -> ([u8; 32], [u8; 24]) {
    let mut out = [0u8; 56];
    derived(
        "pyxis/federation/v1/sealed wrap",
        &[
            shared.as_slice(),
            ephemeral.as_bytes().as_slice(),
            recipient.as_bytes().as_slice(),
        ],
        &mut out,
    );
    let (key, nonce) = out.split_at(32);
    (key.try_into().unwrap(), nonce.try_into().unwrap())
}

fn content_nonce(content_key: &[u8; 32]) -> [u8; 24] {
    let mut nonce = [0u8; 24];
    derived(
        "pyxis/federation/v1/sealed content nonce",
        &[content_key.as_slice()],
        &mut nonce,
    );
    nonce
}

fn encrypt(key: &[u8; 32], nonce: &[u8; 24], msg: &[u8], aad: &[u8]) -> Vec<u8> {
    XChaCha20Poly1305::new(key.into())
        .encrypt(XNonce::from_slice(nonce), Payload { msg, aad })
        .expect("XChaCha20-Poly1305 encrypts any message below 256 GiB")
}

fn decrypt(key: &[u8; 32], nonce: &[u8; 24], msg: &[u8], aad: &[u8]) -> Result<Vec<u8>, SealError> {
    XChaCha20Poly1305::new(key.into())
        .decrypt(XNonce::from_slice(nonce), Payload { msg, aad })
        .map_err(|_| SealError::Broken)
}

/// Seal `plaintext` to `to` (duplicates count once). `context` is authenticated with it:
/// a value opens only under the context it was sealed with.
pub fn seal(node: &NodeKey, context: &[u8], plaintext: &[u8], to: &[NodeId]) -> Sealed {
    let secret = node.secret();
    let seed = secret.to_bytes();
    let mut content_key = [0u8; 32];
    derived(
        "pyxis/federation/v1/sealed content key",
        &[seed.as_slice(), context, plaintext],
        &mut content_key,
    );
    let ciphertext = encrypt(
        &content_key,
        &content_nonce(&content_key),
        plaintext,
        context,
    );
    let mut recipients: Vec<NodeId> = to.to_vec();
    recipients.sort_by_key(|node| node.to_string());
    recipients.dedup();
    let to = recipients
        .iter()
        .filter_map(|recipient| {
            let mut one_off = [0u8; 32];
            derived(
                "pyxis/federation/v1/sealed one-off key",
                &[
                    seed.as_slice(),
                    content_key.as_slice(),
                    recipient.as_bytes().as_slice(),
                ],
                &mut one_off,
            );
            let one_off = iroh::SecretKey::from_bytes(&one_off);
            let ephemeral = one_off.public();
            // A member's node key is a valid point; a small-order one would agree on zeros.
            let shared = agree(&one_off, recipient)?;
            let (key, nonce) = wrapping(&shared, &ephemeral, recipient);
            Some(Wrap {
                node: recipient.to_string(),
                ephemeral: ephemeral.to_string(),
                key: BASE64.encode(encrypt(&key, &nonce, &content_key, context)),
            })
        })
        .collect();
    Sealed {
        ciphertext: BASE64.encode(ciphertext),
        to,
    }
}

/// Open a value sealed to this core.
pub fn open(node: &NodeKey, context: &[u8], sealed: &Sealed) -> Result<Vec<u8>, SealError> {
    let me = node.id();
    let wrap = sealed
        .to
        .iter()
        .find(|wrap| wrap.node == me.to_string())
        .ok_or(SealError::NotForMe)?;
    let ephemeral: NodeId = wrap.ephemeral.parse().map_err(|_| SealError::Broken)?;
    let shared = agree(&node.secret(), &ephemeral).ok_or(SealError::Broken)?;
    let (key, nonce) = wrapping(&shared, &ephemeral, &me);
    let wrapped = BASE64.decode(&wrap.key).map_err(|_| SealError::Broken)?;
    let content_key: [u8; 32] = decrypt(&key, &nonce, &wrapped, context)?
        .try_into()
        .map_err(|_| SealError::Broken)?;
    let ciphertext = BASE64
        .decode(&sealed.ciphertext)
        .map_err(|_| SealError::Broken)?;
    decrypt(
        &content_key,
        &content_nonce(&content_key),
        &ciphertext,
        context,
    )
}

/// Shape check for a sealed value from a peer: recipients in strict node id order, each a
/// node id with a one-off public key and a wrapped key of the right size.
pub fn well_formed(sealed: &Sealed) -> bool {
    let ordered = sealed.to.windows(2).all(|pair| pair[0].node < pair[1].node);
    let wraps = sealed.to.iter().all(|wrap| {
        wrap.node
            .parse::<NodeId>()
            .is_ok_and(|n| n.to_string() == wrap.node)
            && wrap.ephemeral.parse::<NodeId>().is_ok()
            && BASE64
                .decode(&wrap.key)
                .is_ok_and(|key| key.len() == WRAPPED_KEY_BYTES)
    });
    let ciphertext = BASE64
        .decode(&sealed.ciphertext)
        .is_ok_and(|bytes| bytes.len() >= TAG_BYTES);
    ordered && wraps && ciphertext && sealed.to.len() <= MAX_RECIPIENTS
}

#[cfg(test)]
#[path = "sealed_tests.rs"]
mod tests;
