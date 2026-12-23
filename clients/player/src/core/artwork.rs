use super::Client;
use image::{ImageReader, Limits, RgbaImage};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
};

const MAX_BYTES: usize = 5 * 1024 * 1024;
fn directory() -> Option<PathBuf> {
    let base = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    Some(base.join("pyxis-player/artwork"))
}
fn decode(bytes: Vec<u8>) -> Option<RgbaImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 << 20);
    reader.limits(limits);
    Some(
        reader
            .decode()
            .ok()?
            .thumbnail(COVER_PX, COVER_PX)
            .into_rgba8(),
    )
}
fn store(path: &Path, data: &[u8]) -> Option<()> {
    let root = path.parent()?;
    fs::create_dir_all(root).ok()?;
    let mut file = tempfile::NamedTempFile::new_in(root).ok()?;
    file.write_all(data).ok()?;
    file.persist(path).ok()?;
    // Trimming reads every file's metadata (272 on asama); once per PRUNE_EVERY writes
    // keeps the cache near its bound without that cost on each cover.
    static WRITES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    if WRITES
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .is_multiple_of(PRUNE_EVERY)
    {
        prune(root);
    }
    Some(())
}

const PRUNE_EVERY: usize = 64;

/// Delete the oldest covers past 128 MiB.
fn prune(root: &Path) -> Option<()> {
    let mut files = fs::read_dir(root)
        .ok()?
        .flatten()
        .filter_map(|e| {
            if e.path().extension()? != "cover" {
                return None;
            }
            let meta = e.metadata().ok()?;
            Some((meta.modified().ok()?, meta.len(), e.path()))
        })
        .collect::<Vec<_>>();
    files.sort_unstable();
    let mut total = 0;
    for (_, len, p) in files.into_iter().rev() {
        total += len;
        if total > 128 << 20 {
            let _ = fs::remove_file(p);
        }
    }
    Some(())
}
/// Covers draw at most this size: `decode` thumbnails every picture to it.
pub const COVER_PX: u32 = 256;

/// Where to fetch one picture, and the cache file it lands in.
struct Fetch {
    url: reqwest::Url,
    /// The core's own origin: the bearer token goes along.
    own: bool,
    /// A provider picture asked through the core's `/artwork` route, and the original
    /// to fall back to when the core predates the route.
    original: Option<reqwest::Url>,
    path: Option<PathBuf>,
}

impl Client {
    /// `size` asks the core for a provider picture at that many pixels (`GET /artwork`);
    /// None fetches the reference as it is (the original).
    fn cover(&self, reference: &str, size: Option<u32>) -> Option<Fetch> {
        let url = self.base().join(reference).ok()?;
        let own = url.origin() == self.base().origin();
        if !own && url.scheme() != "https" {
            return None;
        }
        let (url, own, original) = match size {
            Some(px) if !own => {
                let mut route = self.base().join("/artwork").ok()?;
                route
                    .query_pairs_mut()
                    .append_pair("src", url.as_str())
                    .append_pair("size", &px.to_string());
                (route, true, Some(url))
            }
            _ => (url, own, None),
        };
        let key = Sha256::new()
            .chain_update(self.base().as_str())
            .chain_update(self.token.as_deref()?)
            .chain_update(url.as_str())
            .finalize();
        let path = directory().map(|p| p.join(format!("{key:x}.cover")));
        Some(Fetch {
            url,
            own,
            original,
            path,
        })
    }
    /// A file URI of the original picture, for MPRIS and the lock screen.
    pub async fn art_uri(&self, reference: &str) -> Option<String> {
        let fetch = self.cover(reference, None)?;
        let path = fetch.path.clone()?;
        self.load(fetch).await?;
        if !path.is_file() {
            return None;
        }
        Some(reqwest::Url::from_file_path(path).ok()?.into())
    }
    /// A cover for the UI, fetched at the size it is drawn.
    pub async fn artwork(&self, reference: &str) -> Option<RgbaImage> {
        self.load(self.cover(reference, Some(COVER_PX))?).await
    }
    async fn load(&self, fetch: Fetch) -> Option<RgbaImage> {
        let started = std::time::Instant::now();
        let cached = fetch.path.clone();
        if let Some(img) = tokio::task::spawn_blocking(move || {
            let file = cached?;
            if fs::metadata(&file).ok()?.len() > MAX_BYTES as u64 {
                return None;
            }
            decode(fs::read(file).ok()?)
        })
        .await
        .ok()?
        {
            tracing::debug!(
                ms = started.elapsed().as_millis() as u64,
                "cover from cache"
            );
            return Some(img);
        }
        let data = match self.bytes(fetch.url, fetch.own).await {
            Some(data) => data,
            // A core without `/artwork`: the original still draws, only larger.
            None => self.bytes(fetch.original?, false).await?,
        };
        let fetched = started.elapsed();
        let (path, bytes) = (fetch.path, data.len());
        let img = tokio::task::spawn_blocking(move || {
            let img = decode(data.clone())?;
            if let Some(file) = path {
                store(&file, &data);
            }
            Some(img)
        })
        .await
        .ok()?;
        tracing::debug!(
            bytes,
            fetch_ms = fetched.as_millis() as u64,
            total_ms = started.elapsed().as_millis() as u64,
            "cover fetched"
        );
        img
    }
    /// The bytes at `url`, following one redirect from the core to an HTTPS image host.
    async fn bytes(&self, url: reqwest::Url, own: bool) -> Option<Vec<u8>> {
        let mut request = self.http.get(url.clone());
        // Provider CDNs must never receive the core's bearer token.
        if own {
            request = request.bearer_auth(self.token.as_ref()?);
        }
        let mut response = request.send().await.ok()?;
        if own && response.status().is_redirection() {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)?
                .to_str()
                .ok()?;
            let next = url.join(location).ok()?;
            if next.scheme() != "https" || next.origin() == self.base().origin() {
                return None;
            }
            response = self.http.get(next).send().await.ok()?;
        }
        let mut response = response.error_for_status().ok()?;
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if data.len() + chunk.len() > MAX_BYTES {
                return None;
            }
            data.extend_from_slice(&chunk);
        }
        Some(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_covers_go_through_the_core_at_cover_size_and_originals_stay_direct() {
        let client = Client::new("http://core:8080", Some("t".into())).unwrap();
        let original = "https://lh3.googleusercontent.com/abc=s0";
        let fetch = client.cover(original, Some(COVER_PX)).unwrap();
        assert!(fetch.own, "the route is the core's own origin");
        assert_eq!(fetch.url.path(), "/artwork");
        let query: Vec<_> = fetch.url.query_pairs().collect();
        assert_eq!(query[0].1, original);
        assert_eq!(query[1].1, "256");
        assert_eq!(fetch.original.unwrap().as_str(), original);
        let lock_screen = client.cover(original, None).unwrap();
        assert!(!lock_screen.own && lock_screen.url.as_str() == original);
        let library = client.cover("/library/art/1", Some(COVER_PX)).unwrap();
        assert!(library.own && library.original.is_none());
        assert!(client
            .cover("http://plain.example/a.jpg", Some(COVER_PX))
            .is_none());
    }
}
