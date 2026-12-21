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
    Some(reader.decode().ok()?.thumbnail(256, 256).into_rgba8())
}
fn store(path: &Path, data: &[u8]) -> Option<()> {
    let root = path.parent()?;
    fs::create_dir_all(root).ok()?;
    let mut file = tempfile::NamedTempFile::new_in(root).ok()?;
    file.write_all(data).ok()?;
    file.persist(path).ok()?;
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
impl Client {
    fn cover(&self, reference: &str) -> Option<(reqwest::Url, bool, Option<PathBuf>)> {
        let url = self.url.join(reference).ok()?;
        let own = url.origin() == self.url.origin();
        if !own && url.scheme() != "https" {
            return None;
        }
        let key = Sha256::new()
            .chain_update(self.url.as_str())
            .chain_update(self.token.as_deref()?)
            .chain_update(url.as_str())
            .finalize();
        let path = directory().map(|p| p.join(format!("{key:x}.cover")));
        Some((url, own, path))
    }
    pub async fn art_uri(&self, reference: &str) -> Option<String> {
        let path = self.cover(reference)?.2?;
        self.artwork(reference).await?;
        if !path.is_file() {
            return None;
        }
        Some(reqwest::Url::from_file_path(path).ok()?.into())
    }
    pub async fn artwork(&self, reference: &str) -> Option<RgbaImage> {
        let (url, own, path) = self.cover(reference)?;
        let cached = path.clone();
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
            return Some(img);
        }
        let mut request = self.http.get(url);
        // Provider CDNs must never receive the core's bearer token.
        if own {
            request = request.bearer_auth(self.token.as_ref()?);
        }
        let mut response = request.send().await.ok()?.error_for_status().ok()?;
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if data.len() + chunk.len() > MAX_BYTES {
                return None;
            }
            data.extend_from_slice(&chunk);
        }
        tokio::task::spawn_blocking(move || {
            let img = decode(data.clone())?;
            if let Some(file) = path {
                store(&file, &data);
            }
            Some(img)
        })
        .await
        .ok()?
    }
}
