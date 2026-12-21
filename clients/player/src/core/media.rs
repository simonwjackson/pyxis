use super::Client;
use reqwest::{
    blocking::Response,
    header::{CONTENT_RANGE, RANGE},
    Url,
};
use std::{
    io::{self, Read, Seek, SeekFrom},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use symphonia::core::io::MediaSource;

pub struct Stream {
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
            token: self.token.clone(),
        }
    }
}
impl Stream {
    #[cfg(test)]
    pub fn opus_fixture() -> Self {
        Self {
            url: Url::parse("http://127.0.0.1:4592/t2.webm").unwrap(),
            token: None,
        }
    }
    pub fn open(self, stop: Arc<AtomicBool>) -> io::Result<Box<dyn MediaSource>> {
        let http = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(45))
            .build()
            .map_err(io::Error::other)?;
        let mut reader = Reader {
            source: self,
            http,
            response: None,
            pos: 0,
            len: None,
            stop,
        };
        reader.reopen(0)?;
        Ok(Box::new(reader))
    }
}
struct Reader {
    source: Stream,
    http: reqwest::blocking::Client,
    response: Option<Response>,
    pos: u64,
    len: Option<u64>,
    stop: Arc<AtomicBool>,
}
impl Reader {
    fn reopen(&mut self, pos: u64) -> io::Result<()> {
        let mut req = self
            .http
            .get(self.source.url.clone())
            .header(RANGE, format!("bytes={pos}-"));
        if let Some(token) = &self.source.token {
            req = req.bearer_auth(token);
        }
        let response = req.send().map_err(|e| {
            tracing::error!(timeout = e.is_timeout(), "media request failed");
            io::Error::other("stream request failed")
        })?;
        tracing::debug!(pos,status=response.status().as_u16(),content_type=?response.headers().get("content-type"),"stream response");
        match response.status().as_u16() {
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
                self.len = total.parse().ok();
            }
            200 if pos == 0 => self.len = None,
            _ => return Err(io::Error::other("stream unavailable")),
        }
        self.pos = pos;
        self.response = Some(response);
        Ok(())
    }
}
impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(io::Error::other("cancelled"));
        }
        if buf.is_empty() || self.len == Some(self.pos) {
            return Ok(0);
        }
        let mut n = self.response.as_mut().unwrap().read(buf)?;
        if n == 0 && self.len.is_some_and(|len| self.pos < len) {
            self.reopen(self.pos)?;
            n = self.response.as_mut().unwrap().read(buf)?;
            if n == 0 {
                return Err(io::Error::other("short stream"));
            }
        }
        self.pos += n as u64;
        Ok(n)
    }
}
impl Seek for Reader {
    fn seek(&mut self, where_to: SeekFrom) -> io::Result<u64> {
        let pos = match where_to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
            SeekFrom::End(n) => self.len.and_then(|l| l.checked_add_signed(n)),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        if pos != self.pos {
            if self.len == Some(pos) {
                self.pos = pos;
            } else {
                self.reopen(pos)?;
            }
        }
        Ok(pos)
    }
}
impl MediaSource for Reader {
    fn is_seekable(&self) -> bool {
        self.len.is_some()
    }
    fn byte_len(&self) -> Option<u64> {
        self.len
    }
}
