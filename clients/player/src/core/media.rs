use super::Client;
use reqwest::{
    blocking::Response,
    header::{CONTENT_RANGE, RANGE},
    Url,
};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    ops::Range,
    os::unix::fs::FileExt,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex, OnceLock,
    },
    time::Duration,
};
use symphonia::core::io::MediaSource;

#[derive(Clone)]
pub struct Stream {
    cache: Arc<OnceLock<io::Result<Arc<Cache>>>>,
    url: Url,
    token: Option<String>,
}
impl Client {
    pub fn stream(&self, id: &str) -> Stream {
        let mut url = self.url.clone();
        url.path_segments_mut()
            .expect("HTTP origin")
            .clear()
            .push("stream")
            .push(id);
        Stream {
            url,
            cache: Default::default(),
            token: self.token.clone(),
        }
    }
}
impl Stream {
    #[cfg(test)]
    pub fn opus_fixture() -> Self {
        Self {
            url: Url::parse("http://127.0.0.1:4592/t2.webm").unwrap(),
            cache: Default::default(),
            token: None,
        }
    }
    pub fn open(self, stop: Arc<AtomicBool>) -> io::Result<Box<dyn MediaSource>> {
        let cache = self
            .cache
            .get_or_init(|| self.download())
            .as_ref()
            .map_err(|e| io::Error::new(e.kind(), "stream setup failed"))?
            .clone();
        Ok(Box::new(Reader {
            cache,
            pos: 0,
            stop,
        }))
    }
    fn download(&self) -> io::Result<Arc<Cache>> {
        let http = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(45))
            .build()
            .map_err(io::Error::other)?;
        let (response, len, ranged) = self.request(&http, 0)?;
        let cache = Arc::new(Cache {
            file: tempfile::tempfile()?,
            len,
            ranged,
            state: Mutex::default(),
            changed: Condvar::new(),
        });
        // The worker must not own the stream's cache handle after track changes.
        let source = Stream {
            url: self.url.clone(),
            token: self.token.clone(),
            cache: Default::default(),
        };
        let target = cache.clone();
        std::thread::Builder::new()
            .name("media-download".into())
            .spawn(move || {
                if target.fill(&source, http, response).is_err() {
                    tracing::error!("media download failed");
                    target.state.lock().unwrap().failed = true;
                    target.changed.notify_all();
                }
            })?;
        Ok(cache)
    }
    fn request(
        &self,
        http: &reqwest::blocking::Client,
        pos: u64,
    ) -> io::Result<(Response, Option<u64>, bool)> {
        let mut req = http
            .get(self.url.clone())
            .header(RANGE, format!("bytes={pos}-"));
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        let response = req.send().map_err(|e| {
            tracing::error!(timeout = e.is_timeout(), "media request failed");
            io::Error::other("stream request failed")
        })?;
        tracing::debug!(pos,status=response.status().as_u16(),content_type=?response.headers().get("content-type"),"stream response");
        let (len, ranged) = match response.status().as_u16() {
            206 => {
                let (range, total) = response
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.split_once('/'))
                    .ok_or(io::ErrorKind::InvalidData)?;
                if !range.starts_with(&format!("bytes {pos}-")) {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                (total.parse().ok(), true)
            }
            200 if pos == 0 => (response.content_length(), false),
            _ => return Err(io::Error::other("stream unavailable")),
        };
        Ok((response, len, ranged))
    }
}

// Only the download thread touches HTTP after opening. Positional reads let
// a new decoder seek without changing the old decoder's file cursor.
struct Cache {
    file: File,
    len: Option<u64>,
    ranged: bool,
    state: Mutex<Progress>,
    changed: Condvar,
}
#[derive(Default)]
struct Progress {
    ranges: Vec<Range<u64>>,
    wanted: Option<u64>,
    failed: bool,
    eof: Option<u64>,
}
impl Progress {
    fn available(&self, pos: u64) -> Option<u64> {
        self.ranges
            .iter()
            .find(|r| r.contains(&pos))
            .map(|r| r.end - pos)
    }
    fn record(&mut self, mut next: Range<u64>) {
        self.ranges.retain(|r| {
            if r.end < next.start || r.start > next.end {
                return true;
            }
            next.start = next.start.min(r.start);
            next.end = next.end.max(r.end);
            false
        });
        self.ranges.push(next);
    }
}
impl Cache {
    fn fill(
        self: &Arc<Self>,
        source: &Stream,
        http: reqwest::blocking::Client,
        mut response: Response,
    ) -> io::Result<()> {
        let mut pos = 0;
        let mut buf = vec![0; 64 * 1024];
        while Arc::strong_count(self) > 1 {
            let n = response.read(&mut buf)?;
            if n > 0 {
                self.file.write_all_at(&buf[..n], pos)?;
            }
            let mut state = self.state.lock().unwrap();
            if n > 0 {
                state.record(pos..pos + n as u64);
                pos += n as u64;
            } else if self.len.is_none() {
                state.eof = Some(pos);
                self.changed.notify_all();
                return Ok(());
            }
            self.changed.notify_all();
            if self.len == Some(pos) && state.available(0) == self.len {
                return Ok(());
            }
            // A distant seek may leave a gap. Don't fetch it unless a reader
            // actually needs those bytes. The final reader can drop silently.
            while self.len == Some(pos)
                && !state.wanted.is_some_and(|at| state.available(at).is_none())
            {
                if Arc::strong_count(self) == 1 {
                    return Ok(());
                }
                state = self
                    .changed
                    .wait_timeout(state, Duration::from_millis(500))
                    .unwrap()
                    .0;
            }
            let wanted = state.wanted.take().filter(|&at| {
                self.ranged
                    && self.len.is_some()
                    && state.available(at).is_none()
                    && (at < pos || at > pos + 256 * 1024)
            });
            drop(state);
            if let Some(at) = wanted {
                pos = at;
                response = source.request(&http, pos)?.0;
            } else if n == 0 {
                return Err(io::Error::other("short stream"));
            }
        }
        Ok(())
    }
}
struct Reader {
    cache: Arc<Cache>,
    pos: u64,
    stop: Arc<AtomicBool>,
}
impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut state = self.cache.state.lock().unwrap();
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return Err(io::Error::other("cancelled"));
            }
            if buf.is_empty()
                || self
                    .cache
                    .len
                    .or(state.eof)
                    .is_some_and(|end| self.pos >= end)
            {
                return Ok(0);
            }
            if let Some(count) = state.available(self.pos) {
                drop(state);
                let n = buf.len().min(count as usize);
                self.cache.file.read_exact_at(&mut buf[..n], self.pos)?;
                self.pos += n as u64;
                return Ok(n);
            }
            if state.failed {
                return Err(io::Error::other("stream unavailable"));
            }
            state.wanted = Some(self.pos);
            self.cache.changed.notify_all();
            state = self
                .cache
                .changed
                .wait_timeout(state, Duration::from_millis(100))
                .unwrap()
                .0;
        }
    }
}
impl Seek for Reader {
    fn seek(&mut self, where_to: SeekFrom) -> io::Result<u64> {
        let pos = match where_to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
            SeekFrom::End(n) => self.cache.len.and_then(|l| l.checked_add_signed(n)),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        self.pos = pos;
        Ok(pos)
    }
}
impl MediaSource for Reader {
    fn is_seekable(&self) -> bool {
        self.cache.len.is_some()
    }
    fn byte_len(&self) -> Option<u64> {
        self.cache.len
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn downloaded_spans_do_not_expose_holes() {
        let mut p = Progress::default();
        p.record(0..116);
        p.record(266..500);
        assert_eq!(p.available(48), Some(68));
        assert_eq!(p.available(175), None);
        p.record(116..266);
        assert_eq!(p.available(175), Some(325));
        assert_eq!(p.available(500), None);
    }
}
