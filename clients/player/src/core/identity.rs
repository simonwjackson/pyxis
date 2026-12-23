//! Telling a core of this account from any other process on an http port (D155).
//!
//! Over https, TLS names the host. Over plain http (loopback or a LAN address) anything
//! may listen on the port. Before this device sends its token there, the core must sign
//! a fresh random nonce with its node key (`system.identity.prove`), and the signature
//! must verify against the node id the account listed for that URL.
use super::{Client, Error};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

/// The core signs this, a zero byte and the 32 nonce bytes (`Purpose::ApiIdentity`).
const DOMAIN: &[u8] = b"pyxis/api/v1/identity";

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; N];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// The bytes a core signs for `nonce`.
pub(super) fn framed(nonce: &[u8; 32]) -> Vec<u8> {
    let mut bytes = DOMAIN.to_vec();
    bytes.push(0);
    bytes.extend_from_slice(nonce);
    bytes
}

/// True only when `signature` is `node`'s signature over `nonce`.
pub(super) fn verifies(node: &str, nonce: &[u8; 32], signature: &str) -> bool {
    let (Some(key), Some(signature)) = (unhex::<32>(node), unhex::<64>(signature)) else {
        return false;
    };
    let Ok(key) = VerifyingKey::from_bytes(&key) else {
        return false;
    };
    key.verify_strict(&framed(nonce), &Signature::from_bytes(&signature))
        .is_ok()
}

#[derive(Serialize)]
struct Prove {
    nonce: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Proof {
    node_id: String,
    signature: String,
}

impl Client {
    /// Whether the core this client talks to proves it is `node`, to a fresh nonce.
    /// Sends no token.
    pub(super) async fn proves(&self, node: &str) -> bool {
        let mut nonce = [0u8; 32];
        if getrandom::fill(&mut nonce).is_err() {
            return false;
        }
        let mut anonymous = self.clone();
        anonymous.token = None;
        let proof: Result<Proof, Error> = anonymous
            .call("system.identity.prove", Prove { nonce: hex(&nonce) })
            .await;
        proof.is_ok_and(|p| p.node_id == node && verifies(node, &nonce, &p.signature))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn only_the_listed_key_over_this_exact_nonce_verifies() {
        let key = SigningKey::from_bytes(&[3; 32]);
        let node = hex(key.verifying_key().as_bytes());
        let nonce = [9u8; 32];
        let signature = hex(&key.sign(&framed(&nonce)).to_bytes());
        assert!(verifies(&node, &nonce, &signature));
        assert!(!verifies(&node, &[8u8; 32], &signature), "another nonce");
        let other = hex(SigningKey::from_bytes(&[4; 32]).verifying_key().as_bytes());
        assert!(!verifies(&other, &nonce, &signature), "another node");
        let raw = hex(&key.sign(&nonce).to_bytes());
        assert!(
            !verifies(&node, &nonce, &raw),
            "a signature without the domain"
        );
        assert!(!verifies("zz", &nonce, &signature));
    }
}
