//! Search, provider reads and the account facts that Settings shows.
use super::{client::Error, wire::*, Client};

type Result<T> = std::result::Result<T, Error>;

/// Results per kind and source for one search. Search shows one row of each kind.
const SEARCH_LIMIT: u32 = 12;

/// How long the core may spend asking sources (`deadlineMs`). Library matches show at
/// once; provider results that miss this come back as retryable failures.
pub(super) const SEARCH_DEADLINE: std::time::Duration = std::time::Duration::from_secs(8);

/// A provider entity (album or artist) as one opaque string for the UI.
///
/// Library ids never start with `source:`, so one string field can carry either kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRef {
    pub plugin: String,
    pub external: String,
}

impl SourceRef {
    const PREFIX: &'static str = "source:";

    pub fn new(plugin: &str, external: &str) -> Self {
        Self {
            plugin: plugin.into(),
            external: external.into(),
        }
    }

    pub fn encode(&self) -> String {
        format!("{}{}:{}", Self::PREFIX, self.plugin, self.external)
    }

    pub fn decode(id: &str) -> Option<Self> {
        let (plugin, external) = id.strip_prefix(Self::PREFIX)?.split_once(':')?;
        (!plugin.is_empty() && !external.is_empty()).then(|| Self::new(plugin, external))
    }
}

impl Client {
    /// Provider search across every source (`source.search.run`).
    pub async fn search(&self, query: &str) -> Result<Search> {
        let request = SearchRequest {
            query,
            limit: SEARCH_LIMIT,
            deadline_ms: SEARCH_DEADLINE.as_millis() as u32,
        };
        self.call("source.search.run", request).await
    }

    /// Library albums whose title or artist matches the text (`library.albums.query`).
    pub async fn library_search(&self, text: &str) -> Result<Vec<Album>> {
        let request = TextQuery {
            text,
            limit: SEARCH_LIMIT,
        };
        let page: Page = self.call("library.albums.query", request).await?;
        Ok(page.albums)
    }

    /// A provider album with its tracks, without adding it (`source.album.get`).
    pub async fn source_album(&self, album: &SourceRef) -> Result<SourceAlbum> {
        let request = Entity {
            plugin_id: &album.plugin,
            external_id: &album.external,
        };
        self.call("source.album.get", request).await
    }

    /// The first page of a provider artist's albums (`source.artist.discography`).
    pub async fn discography(&self, artist: &SourceRef) -> Result<Vec<SearchAlbum>> {
        let request = Entity {
            plugin_id: &artist.plugin,
            external_id: &artist.external,
        };
        let page: SourcePage<SearchAlbum> = self.call("source.artist.discography", request).await?;
        Ok(page.items)
    }

    pub async fn plugins(&self) -> Result<Vec<Plugin>> {
        self.call("plugin.list", Empty {}).await
    }

    pub async fn accounts(&self) -> Result<Vec<Account>> {
        self.call("account.list", Empty {}).await
    }

    pub async fn account_settings(&self) -> Result<AccountSettings> {
        self.call("account.settings.get", Empty {}).await
    }

    /// Replace the source priority, if it is still at `revision` (`account.settings.set`).
    pub async fn set_source_priority(
        &self,
        revision: u32,
        order: &[String],
    ) -> Result<AccountSettings> {
        let request = SettingsSet {
            expected_revision: revision,
            source_priority: order,
        };
        self.call("account.settings.set", request).await
    }

    /// Rename this device on the core (`auth.device.rename`); the core's trimmed name.
    pub async fn rename_device(&self, name: &str) -> Result<String> {
        let renamed: RenamedDevice = self.call("auth.device.rename", Rename { name }).await?;
        Ok(renamed.name)
    }

    pub async fn output_targets(&self, plugin: &str) -> Result<Topology> {
        let request = PluginRequest { plugin_id: plugin };
        self.call("output.targets.list", request).await
    }

    /// Seed an album on a disposable core (`library.album.add`), for live probes.
    #[cfg(test)]
    pub async fn add_album(&self, album: serde_json::Value) -> Result<Album> {
        self.call("library.album.add", album).await
    }

    /// A one-time code another device types to join this account (`auth.pairing.create`).
    pub async fn pairing_code(&self) -> Result<PairingCode> {
        self.call("auth.pairing.create", Empty {}).await
    }
}

#[cfg(test)]
mod tests {
    use super::SourceRef;

    #[test]
    fn source_refs_round_trip_and_library_ids_do_not_decode() {
        let album = SourceRef::new("ytmusic", "MPREb_x:y/z");
        assert_eq!(album.encode(), "source:ytmusic:MPREb_x:y/z");
        assert_eq!(SourceRef::decode(&album.encode()), Some(album));
        assert_eq!(SourceRef::decode("01J9ZK3Q4W5E6R7T8Y9U0I1O2P"), None);
        assert_eq!(SourceRef::decode("source:ytmusic:"), None);
        assert_eq!(SourceRef::decode("source::abc"), None);
    }
}
