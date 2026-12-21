//! Where a local media file came from, and whether it may be copied to a peer (D70, D89).
//!
//! Every media file and candidate states its provenance. A media file row written before
//! provenance existed has none, which reads as [`Provenance::Unknown`], and an unknown
//! file is never copied by default. The policy that decides the default permission lives
//! in [`default_replication`] and nowhere else.
//!
//! What never copies, whatever the permission says: provider streams (a plugin candidate
//! has no bytes of ours), the stream byte cache (not a media file), credentials, file paths
//! and sealed tokens (never in a manifest) and artwork (not a media file).

use serde::{Deserialize, Serialize};

/// The `updatedBy` that `media import-local` (the 2026-11-24 recovery manifest) writes.
pub const OPERATOR_IMPORT_ACTOR: &str = "operator:zao-import-20261124";
/// The `updatedBy` that Soulseek fidelity upgrades write.
pub const PROVIDER_DOWNLOAD_ACTOR: &str = "provider:soulseek";

/// The origin of one local media file or candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Provenance {
    /// A row from before provenance was recorded. Never copied by default.
    Unknown,
    /// Staged by the operator from the operator's own files (`media import-local`).
    OperatorImport,
    /// Downloaded by a provider plugin, such as a Soulseek fidelity upgrade.
    ProviderDownload { plugin_id: String },
    /// A plugin candidate: bytes that only the provider serves. Never a file of ours.
    ProviderStream { plugin_id: String },
    /// A verified copy of another core's original, published by the media mirror.
    Mirror { origin: String },
}

/// Whether a peer may receive a copy of this file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Replication {
    Replicate,
    LocalOnly,
}

impl Provenance {
    /// The stored kind name. `None` for [`Provenance::Unknown`], which is stored as absence.
    pub fn kind(&self) -> Option<&'static str> {
        match self {
            Provenance::Unknown => None,
            Provenance::OperatorImport => Some("operatorImport"),
            Provenance::ProviderDownload { .. } => Some("providerDownload"),
            Provenance::ProviderStream { .. } => Some("providerStream"),
            Provenance::Mirror { .. } => Some("mirror"),
        }
    }

    /// The plugin id or origin node that the kind names, if any.
    pub fn detail(&self) -> Option<&str> {
        match self {
            Provenance::ProviderDownload { plugin_id }
            | Provenance::ProviderStream { plugin_id } => Some(plugin_id),
            Provenance::Mirror { origin } => Some(origin),
            Provenance::Unknown | Provenance::OperatorImport => None,
        }
    }

    /// Read back what [`Provenance::kind`] and [`Provenance::detail`] stored. A kind this
    /// build does not know reads as unknown, so it is never copied.
    pub fn from_stored(kind: Option<&str>, detail: Option<&str>) -> Provenance {
        let detail = || detail.unwrap_or_default().to_string();
        match kind {
            Some("operatorImport") => Provenance::OperatorImport,
            Some("providerDownload") => Provenance::ProviderDownload {
                plugin_id: detail(),
            },
            Some("providerStream") => Provenance::ProviderStream {
                plugin_id: detail(),
            },
            Some("mirror") => Provenance::Mirror { origin: detail() },
            _ => Provenance::Unknown,
        }
    }

    /// True for a file this core made itself, which only this core may offer as an origin.
    pub fn is_original(&self) -> bool {
        matches!(
            self,
            Provenance::OperatorImport | Provenance::ProviderDownload { .. } | Provenance::Unknown
        )
    }
}

/// The policy: the permission a new file of this provenance gets.
///
/// - Operator imports are the user's own files: copy.
/// - Provider downloads (Soulseek) copy between the cores of one account (D89, Simon's
///   decision; it supersedes D79). Soulseek still never uploads: the copies travel only
///   between members of the account over the media mirror. `media-permit --forbid`, per
///   file or for the whole kind, keeps any of them local.
/// - Unknown rows stay local.
/// - A provider stream has no bytes of ours to copy.
/// - A mirror copy may be relayed, always under its origin's signed manifest.
pub fn default_replication(provenance: &Provenance) -> Replication {
    match provenance {
        Provenance::OperatorImport | Provenance::Mirror { .. } => Replication::Replicate,
        // D89: Soulseek downloads copy between the account's own cores.
        Provenance::ProviderDownload { .. } => Replication::Replicate,
        Provenance::Unknown | Provenance::ProviderStream { .. } => Replication::LocalOnly,
    }
}

/// Whether an origin may offer a file of this provenance under a manifest at all, given
/// the permission it carries. A provider stream and a mirror copy are never offered as an
/// origin's own file.
pub fn offerable(provenance: &Provenance, replication: Replication) -> bool {
    replication == Replication::Replicate
        && matches!(
            provenance,
            Provenance::OperatorImport | Provenance::ProviderDownload { .. } | Provenance::Unknown
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_kinds_round_trip_and_strangers_read_as_unknown() {
        for provenance in [
            Provenance::Unknown,
            Provenance::OperatorImport,
            Provenance::ProviderDownload {
                plugin_id: "soulseek".into(),
            },
            Provenance::ProviderStream {
                plugin_id: "ytmusic".into(),
            },
            Provenance::Mirror {
                origin: "abc".into(),
            },
        ] {
            let back = Provenance::from_stored(provenance.kind(), provenance.detail());
            assert_eq!(back, provenance);
        }
        assert_eq!(
            Provenance::from_stored(Some("somethingNew"), None),
            Provenance::Unknown
        );
    }

    #[test]
    fn operator_imports_downloads_and_mirror_copies_replicate_by_default() {
        assert_eq!(
            default_replication(&Provenance::OperatorImport),
            Replication::Replicate
        );
        assert_eq!(
            default_replication(&Provenance::Unknown),
            Replication::LocalOnly
        );
        let soulseek = Provenance::ProviderDownload {
            plugin_id: "soulseek".into(),
        };
        assert_eq!(
            default_replication(&soulseek),
            Replication::Replicate,
            "D89: Soulseek files copy between the account's cores"
        );
        let stream = Provenance::ProviderStream {
            plugin_id: "ytmusic".into(),
        };
        assert!(!offerable(&stream, Replication::Replicate));
        let mirror = Provenance::Mirror {
            origin: "abc".into(),
        };
        assert!(!offerable(&mirror, Replication::Replicate));
        assert!(offerable(&soulseek, Replication::Replicate));
        assert!(
            !offerable(&soulseek, Replication::LocalOnly),
            "--forbid keeps it local"
        );
        // An explicit operator grant can make an unknown file offerable.
        assert!(offerable(&Provenance::Unknown, Replication::Replicate));
        assert!(!offerable(&Provenance::Unknown, Replication::LocalOnly));
    }
}
