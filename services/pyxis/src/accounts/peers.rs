//! Device tokens that another core of the account issued (D152).
//!
//! Every core publishes, for each device it issued a token to, the token's BLAKE3 hash
//! (its verifier) in the federation `access` domain. A core that does not hold the device
//! locally asks those verifiers when a device token matches no local row. The answer is
//! a principal only while the device's replicated fact (D59) exists here and is not
//! revoked, so a revocation on any core stops the token on every core that holds it.
//!
//! This module defines the question; the federation engine answers it. `accounts` stays
//! below `federation`: the engine is attached at the composition root.

use std::sync::{Arc, OnceLock};

use super::continuation::device_key;
use super::{AccountError, Accounts, AuthContext, Principal};
use crate::db::store::AccountId;
use crate::library::rows::DeviceFact;

/// A device another member core issued a token to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerDevice {
    /// The local account the federated account is bound to on this core.
    pub account: String,
    pub device: String,
}

/// Verifiers that other cores of an account published.
pub trait PeerCredentials: Send + Sync {
    /// The device whose published verifier equals `token_hash`, if a current member
    /// published one.
    fn device(&self, token_hash: &str) -> Option<PeerDevice>;

    /// True while federation is configured and its engine is still opening.
    fn opening(&self) -> bool;
}

/// Where the verifiers appear once federation opens. Shared by every clone of
/// [`Accounts`].
pub(super) type PeerSlot = Arc<OnceLock<Arc<dyn PeerCredentials>>>;

impl Accounts {
    /// Accept device tokens other cores issued, through `peers`. The first call wins.
    pub fn attach_peers(&self, peers: Arc<dyn PeerCredentials>) {
        let _ = self.peers.set(peers);
    }

    /// The principal of a device token another core issued, or `None`.
    pub(super) fn peer_device(&self, bearer: &str) -> Result<Option<AuthContext>, AccountError> {
        let Some(peers) = self.peers.get() else {
            return Ok(None);
        };
        let Some(found) = peers.device(&super::tokens::hash(bearer)) else {
            return Ok(None);
        };
        let account = AccountId::new(&found.account);
        let fact = self
            .replica
            .base(&account, &device_key(&found.device))?
            .and_then(|value| serde_json::from_slice::<DeviceFact>(&value).ok());
        // Fail closed: a verifier without its device fact, or for a revoked device, is no
        // principal.
        if fact.is_none_or(|f| f.revoked_at.is_some()) {
            return Ok(None);
        }
        if self
            .store
            .get_account::<super::Account>(&found.account)?
            .is_none()
        {
            return Ok(None);
        }
        Ok(Some(AuthContext {
            account_id: account,
            principal: Principal::Device { id: found.device },
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{AccountError, ClaimOutcome};
    use crate::db::store::Store;

    /// Verifiers from no other core: federation is on, no peer published any, and the
    /// engine is still opening or failed to open.
    struct NoPeers {
        opening: bool,
    }

    impl PeerCredentials for NoPeers {
        fn device(&self, _: &str) -> Option<PeerDevice> {
            None
        }
        fn opening(&self) -> bool {
            self.opening
        }
    }

    #[test]
    fn a_revocation_before_federation_binds_the_account_is_refused_until_it_can_replicate() {
        let dir = tempfile::tempdir().unwrap();
        let accounts = Accounts::open(Store::open(dir.path()).unwrap()).unwrap();
        let ClaimOutcome::Ready(grant) = accounts.claim_device("phone").unwrap() else {
            panic!("claim");
        };
        crate::federation::guard::mark(dir.path(), &grant.account.id).unwrap();
        accounts.attach_peers(Arc::new(NoPeers { opening: true }));
        let auth = accounts.authenticate(&grant.bearer_token).unwrap().unwrap();

        let early = accounts.revoke_device(&auth, &grant.device.id);
        assert!(
            matches!(early, Err(AccountError::FederationStarting)),
            "{early:?}"
        );
        assert!(
            accounts
                .authenticate(&grant.bearer_token)
                .unwrap()
                .is_some(),
            "nothing was revoked anywhere"
        );

        accounts.replica.bind(&AccountId::new(&grant.account.id));
        assert_eq!(
            accounts.revoke_device(&auth, &grant.device.id).unwrap(),
            crate::accounts::RevokeOutcome::Revoked
        );
        assert!(accounts
            .authenticate(&grant.bearer_token)
            .unwrap()
            .is_none());
    }

    #[test]
    fn after_a_failed_federation_start_a_revocation_applies_here() {
        let dir = tempfile::tempdir().unwrap();
        let accounts = Accounts::open(Store::open(dir.path()).unwrap()).unwrap();
        let ClaimOutcome::Ready(grant) = accounts.claim_device("phone").unwrap() else {
            panic!("claim");
        };
        crate::federation::guard::mark(dir.path(), &grant.account.id).unwrap();
        accounts.attach_peers(Arc::new(NoPeers { opening: false }));
        let auth = accounts.authenticate(&grant.bearer_token).unwrap().unwrap();
        assert_eq!(
            accounts.revoke_device(&auth, &grant.device.id).unwrap(),
            crate::accounts::RevokeOutcome::HereOnly,
            "the outcome says the revoke stays here"
        );
        assert!(accounts
            .authenticate(&grant.bearer_token)
            .unwrap()
            .is_none());
    }
}
