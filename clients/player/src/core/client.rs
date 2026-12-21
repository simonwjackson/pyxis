use super::wire::*;
use reqwest::{redirect::Policy, Url};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::time::Duration;

pub(super) const CONTRACT: &str = "pyxis-rpc-v4";
const NAME: &str = "Pyxis player (asama)";

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Error {
    Unreachable,
    Timeout,
    AuthRequired,
    PairingRequired,
    Rejected,
    ExpiredCode,
    InvalidCode,
    Defect,
    Storage,
    Address,
    NoSources,
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Serialize)]
struct Request<P> {
    _tag: &'static str,
    payload: P,
}

#[derive(Deserialize)]
struct Response<T> {
    _tag: String,
    outcome: Outcome<T>,
}

#[derive(Deserialize)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
enum Outcome<T> {
    Ready(T),
    Applied(T),
    NotHost,
    NotDevice,
    UnknownSession,
    Conflict(Failure),
    Unavailable(Failure),
    Rejected(Failure),
    Invalid(Failure),
    InvalidCode,
    Expired,
    PairingRequired,
    NoSources,
}

impl<T> Response<T> {
    fn resolve(self, tag: &str) -> Result<T> {
        if self._tag != tag
            && !(self._tag == "rpc.failure" && matches!(self.outcome, Outcome::Rejected(_)))
        {
            return Err(Error::Defect);
        }
        match self.outcome {
            Outcome::NotHost | Outcome::NotDevice | Outcome::UnknownSession => Err(Error::Rejected),
            Outcome::Ready(value) | Outcome::Applied(value) => Ok(value),
            Outcome::PairingRequired => Err(Error::PairingRequired),
            Outcome::InvalidCode => Err(Error::InvalidCode),
            Outcome::Expired => Err(Error::ExpiredCode),
            Outcome::NoSources => Err(Error::NoSources),
            Outcome::Conflict(f)
            | Outcome::Rejected(f)
            | Outcome::Invalid(f)
            | Outcome::Unavailable(f) => Err(match f.code.as_str() {
                "auth.required" | "auth.invalidToken" => Error::AuthRequired,
                "contract.mismatch" => Error::Defect,
                _ if f.retryable => Error::Unreachable,
                _ => Error::Rejected,
            }),
        }
    }
}

#[derive(Clone)]
pub struct Client {
    pub(super) http: reqwest::Client,
    pub(super) url: Url,
    pub(super) token: Option<String>,
    pub(super) device_id: Option<String>,
}

impl Client {
    pub(super) fn new(address: &str, token: Option<String>) -> Result<Self> {
        let address = if address.contains("://") {
            address.to_owned()
        } else {
            format!("http://{address}")
        };
        let mut url = Url::parse(&address).map_err(|_| Error::Address)?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::Address);
        }
        url.set_path("/rpc");
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .redirect(Policy::none())
            .build()
            .map_err(|_| Error::Defect)?;
        Ok(Self {
            http,
            url,
            token,
            device_id: None,
        })
    }

    pub(super) async fn call<T: DeserializeOwned>(
        &self,
        tag: &'static str,
        payload: impl Serialize,
    ) -> Result<T> {
        let mut req = self
            .http
            .post(self.url.clone())
            .header("x-pyxis-contract", CONTRACT)
            .json(&Request { _tag: tag, payload });
        if let Some(token) = &self.token {
            if tag != "system.status.get" {
                req = req.bearer_auth(token);
            }
        }
        let started = std::time::Instant::now();
        let response = req.send().await.map_err(|e| {
            tracing::warn!(tag, timeout = e.is_timeout(), "RPC transport failed");
            network_error(e)
        })?;
        tracing::debug!(
            tag,
            status = response.status().as_u16(),
            ms = started.elapsed().as_millis() as u64,
            "RPC response"
        );
        match response.status().as_u16() {
            200 => response
                .json::<Response<T>>()
                .await
                .map_err(network_error)?
                .resolve(tag)
                .inspect_err(|error| tracing::warn!(tag, ?error, "RPC refused")),
            401 => Err(Error::AuthRequired),
            403 => Err(Error::Rejected),
            500..=599 => Err(Error::Unreachable),
            _ => Err(Error::Defect),
        }
    }

    pub(super) async fn status(&self) -> Result<Status> {
        let status: Status = self.call("system.status.get", Empty {}).await?;
        if status.contract_id != CONTRACT {
            return Err(Error::Defect);
        }
        Ok(status)
    }

    pub(super) async fn sign_in(&mut self, code: Option<&str>) -> Result<()> {
        self.status().await?;
        if self.token.is_some() {
            self.call::<serde::de::IgnoredAny>("account.settings.get", Empty {})
                .await?;
        } else {
            let tag = if code.is_some() {
                "auth.device.pair"
            } else {
                "auth.device.claim"
            };
            let grant: Grant = self.call(tag, Claim { name: NAME, code }).await?;
            self.token = Some(grant.bearer_token);
            self.device_id = Some(grant.device.id);
        }
        Ok(())
    }

    // albums.list has no cursor. albums.query returns the same complete tracks in pages.
    pub async fn albums(&self) -> Result<Vec<Album>> {
        let mut albums = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let query = Query {
                limit: 100,
                cursor: cursor.as_deref(),
            };
            let page: Page = self.call("library.albums.query", query).await?;
            albums.extend(page.albums);
            if page.cursor.is_none() {
                return Ok(albums);
            }
            if page.cursor == cursor {
                return Err(Error::Defect);
            }
            cursor = page.cursor;
        }
    }

    pub async fn shelves(&self) -> Result<Vec<Shelf>> {
        self.call("library.shelves.list", Empty {}).await
    }

    pub async fn listens(&self) -> Result<Vec<Event>> {
        let mut events = Vec::new();
        let mut cursor = None;
        // Recent history only. A continuation can contain the rest of the same day.
        while events.len() < 100 {
            let request = JournalRequest {
                kinds: ["trackPlayed"],
                cursor: cursor.as_deref(),
                limit: 50,
            };
            let page: Journal = self.call("listen.journal.list", request).await?;
            if page.events.is_empty() {
                break;
            }
            events.extend(page.events);
            if page.next_cursor.is_none() {
                break;
            }
            if cursor == page.next_cursor {
                return Err(Error::Defect);
            }
            cursor = page.next_cursor;
        }
        Ok(events)
    }

    pub async fn search(&self, query: &str) -> Result<Search> {
        self.call("source.search.run", SearchRequest { query })
            .await
    }

    pub async fn stations(&self) -> Result<Stations> {
        self.call("source.station.list", Empty {}).await
    }
}

fn network_error(error: reqwest::Error) -> Error {
    if error.is_timeout() {
        Error::Timeout
    } else if error.is_decode() || error.is_builder() {
        Error::Defect
    } else {
        Error::Unreachable
    }
}

#[cfg(test)]
mod tests;
